//! The account's clients as one client of it knows them: the grants and
//! revocations that verified, the `ext` streams devices listed, and what the
//! engine needs to know about each client and stream.
//!
//! A device node keeps one in its account, and the web app keeps one in the
//! browser. Both build the engine's [`Facts`] here, so they judge the same
//! events the same way.

use std::collections::{BTreeMap, BTreeSet};

use killjoy_api::GrantSummary;
use killjoy_crypto::{AccountSecret, GrantSet, SignPublicKey, Signed};
use killjoy_engine::{ClientFacts, Facts, RulesFrom, StreamFacts};
use killjoy_model::{
    AccountId, ClientId, ClientKind, Directory, GrantPayload, PersonId, RevocationPayload,
    StreamClass, StreamId, StreamOp, TimeMs, ALL_STREAMS,
};

use crate::ViewError;

/// The account's clients, from the grants and revocations the relay lists.
#[derive(Debug, Clone)]
pub struct Roster {
    /// The client this roster belongs to: a device, or the web app.
    pub me: ClientId,
    /// Derives the account's stream ids. It encrypts nothing.
    pub secret: AccountSecret,
    /// The `ext` stream this client's own events go to, if it has one.
    pub own_ext: Option<StreamId>,
    pub grants: GrantSet,
    /// Every grant that verified, parsed, with its `registered_at`.
    pub grant_list: Vec<(GrantPayload, TimeMs)>,
    /// Every revocation that verified, parsed.
    pub revocations: Vec<(RevocationPayload, TimeMs)>,
    /// `ext` streams devices listed in their directories, with their owner.
    pub ext_streams: BTreeMap<StreamId, ClientId>,
    /// Clients' display names, from the directories that listed them. Names
    /// are not in grants, so the relay never sees them.
    pub names: BTreeMap<ClientId, String>,
    /// Client ids accepted as keepers (from encrypted `core/directory` events
    /// or pinned when joining from a bundle). Active and revoked keepers stay
    /// here so a keeper never triggers silence checks or appears on Devices.
    pub keepers: BTreeSet<ClientId>,
    /// Keepers known directly (for example from the bundle this client joined
    /// with, before `state` syncs).
    pinned_keepers: BTreeSet<ClientId>,
    /// Raw `(sender, candidate_keeper)` claims from `core/directory` events,
    /// re-checked whenever grants arrive so arrival order never matters.
    directory_keepers: BTreeSet<(ClientId, ClientId)>,
    /// Raw `(sender, stream, owner, name)` `ext` entries from `core/directory`
    /// events, in arrival order, re-checked whenever grants arrive so a
    /// directory naming a newly admitted app or agent still applies if it
    /// arrives before the client's grant.
    directory_streams: Vec<(ClientId, StreamId, ClientId, String)>,
    grant_texts: BTreeSet<String>,
    revocation_texts: BTreeSet<String>,
}

impl Roster {
    /// An empty roster for `account`, whose root keys are `roots` (base64url).
    pub fn new(
        account: AccountId,
        roots: &[String],
        me: ClientId,
        secret: AccountSecret,
        own_ext: Option<StreamId>,
    ) -> Result<Self, ViewError> {
        let root_keys = roots
            .iter()
            .map(|root| SignPublicKey::from_b64(root))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            grants: GrantSet::new(account, root_keys),
            me,
            secret,
            own_ext,
            grant_list: Vec::new(),
            revocations: Vec::new(),
            ext_streams: BTreeMap::new(),
            names: BTreeMap::new(),
            keepers: BTreeSet::new(),
            pinned_keepers: BTreeSet::new(),
            directory_keepers: BTreeSet::new(),
            directory_streams: Vec::new(),
            grant_texts: BTreeSet::new(),
            revocation_texts: BTreeSet::new(),
        })
    }

    pub fn account(&self) -> &AccountId {
        self.grants.account()
    }

    pub fn stream(&self, class: StreamClass, owner: Option<&ClientId>) -> StreamId {
        self.secret.stream_id(class, owner)
    }

    /// Adds grants, given as their text and `registered_at`, whose chains
    /// verify, trying again until no more verify. A grant that gives a client
    /// another kind or person than its first grant is taken into the
    /// [`GrantSet`], which never finds it valid ([`GrantSet::recasts`]), and
    /// left out of `grant_list`: the engine knows one kind and person per
    /// client, and judges each event by the rule rights in force when it was
    /// received, so a re-issued grant can't recast what the client did.
    /// Returns whether `grant_list` changed.
    pub fn add_grants<'a>(&mut self, grants: impl IntoIterator<Item = (&'a str, TimeMs)>) -> bool {
        let mut pending: Vec<(&str, TimeMs)> = grants
            .into_iter()
            .filter(|(g, _)| !self.grant_texts.contains(*g))
            .collect();
        pending.sort_by_key(|(_, registered_at)| *registered_at);
        let start = self.grant_list.clone();
        let mut added = false;
        loop {
            let before = pending.len();
            pending.retain(
                |(g, registered_at)| match self.grants.add_grant(g, *registered_at) {
                    Ok(()) => {
                        if let Ok(signed) = Signed::<GrantPayload>::parse(g, self.grants.account())
                        {
                            self.grant_list.push((signed.payload, *registered_at));
                        }
                        self.grant_texts.insert((*g).to_owned());
                        added = true;
                        false
                    }
                    Err(_) => true,
                },
            );
            if pending.is_empty() || pending.len() == before {
                break;
            }
        }
        // A grant listed later can be registered earlier than one already
        // held, and so become the client's first: judge them all again.
        let set = &self.grants;
        self.grant_list.retain(|(grant, _)| !set.recasts(grant));
        let keepers_changed = self.recompute_keepers();
        let streams_changed = self.recompute_directory_streams();
        (added && self.grant_list != start) || keepers_changed || streams_changed
    }

    /// Marks `keeper` as a known keeper immediately (for example, the keeper
    /// in the bundle this client just joined from, or one this device just
    /// created).
    pub fn pin_keeper(&mut self, keeper: ClientId) {
        self.pinned_keepers.insert(keeper.clone());
        self.keepers.insert(keeper);
    }

    /// Whether `client` is a keeper (`docs/protocol.md`, "Keepers").
    pub fn is_keeper(&self, client: &ClientId) -> bool {
        self.keepers.contains(client)
    }

    /// All keepers (active and revoked) known for `person`, sorted.
    pub fn keepers_of(&self, person: &PersonId) -> Vec<ClientId> {
        self.keepers
            .iter()
            .filter(|id| {
                self.grant_list
                    .iter()
                    .any(|(g, _)| &g.client == *id && &g.person == person)
            })
            .cloned()
            .collect()
    }

    /// The currently valid keeper of `person` at `now`, if any (newest by
    /// registration if several ever existed).
    pub fn active_keeper(&self, person: &PersonId, now: TimeMs) -> Option<ClientId> {
        let at = self.check_time(now);
        self.grant_list
            .iter()
            .filter(|(g, _)| {
                g.person == *person
                    && g.kind == ClientKind::Device
                    && self.is_keeper(&g.client)
                    && self.grants.grant_at(&g.client, at).is_some()
            })
            .max_by_key(|(_, registered_at)| *registered_at)
            .map(|(g, _)| g.client.clone())
    }

    /// Recomputes `self.keepers` from pinned keepers and accepted
    /// `core/directory` keeper claims. A claim `(sender, candidate)` is
    /// accepted only if `sender` is an issuing device, `candidate != sender`,
    /// `candidate` is not a root, and `candidate` is an issuing device of
    /// `sender`'s person (`docs/protocol.md`, "Keepers").
    fn recompute_keepers(&mut self) -> bool {
        let mut next = self.pinned_keepers.clone();
        for (sender, candidate) in &self.directory_keepers {
            if sender == candidate || self.grants.is_root_client(candidate) {
                continue;
            }
            let Some(sender_person) = self
                .grant_list
                .iter()
                .find(|(g, _)| &g.client == sender && g.kind == ClientKind::Device && g.issue)
                .map(|(g, _)| &g.person)
            else {
                continue;
            };
            let valid_keeper = self.grant_list.iter().any(|(g, _)| {
                &g.client == candidate
                    && g.kind == ClientKind::Device
                    && g.issue
                    && &g.person == sender_person
            });
            if valid_keeper {
                next.insert(candidate.clone());
            }
        }
        let changed = next != self.keepers;
        self.keepers = next;
        changed
    }

    /// Adds revocations, given as their text and `registered_at`, whose
    /// issuer is known and whose signature verifies. Returns the clients
    /// newly revoked.
    pub fn add_revocations<'a>(
        &mut self,
        revocations: impl IntoIterator<Item = (&'a str, TimeMs)>,
    ) -> Vec<ClientId> {
        let mut pending: Vec<(&str, TimeMs)> = revocations
            .into_iter()
            .filter(|(r, _)| !self.revocation_texts.contains(*r))
            .collect();
        pending.sort_by_key(|(_, registered_at)| *registered_at);
        let mut revoked = Vec::new();
        for (r, registered_at) in pending {
            if self.grants.add_revocation(r, registered_at).is_ok() {
                if let Ok(signed) = Signed::<RevocationPayload>::parse(r, self.grants.account()) {
                    revoked.push(signed.payload.client.clone());
                    self.revocations.push((signed.payload, registered_at));
                }
                self.revocation_texts.insert(r.to_owned());
            }
        }
        revoked
    }

    /// The time at which to judge grants and stream key records "now": now,
    /// but no earlier than the latest grant or revocation registration, so a
    /// slightly slow clock estimate doesn't reject a grant registered a moment
    /// ago or miss a revocation registered a moment ago.
    pub fn check_time(&self, now: TimeMs) -> TimeMs {
        self.grant_list
            .iter()
            .map(|(_, at)| *at)
            .chain(self.revocations.iter().map(|(_, at)| *at))
            .fold(now, TimeMs::max)
    }

    /// Summarizes a [`GrantPayload`] into stream classes, rule caps, issuing
    /// right and expiry for `GET /devices` and `POST /pairing/accept`.
    pub fn grant_summary(&self, grant: &GrantPayload, now: TimeMs) -> GrantSummary {
        let all_classes = [
            StreamClass::Summary,
            StreamClass::Rules,
            StreamClass::State,
            StreamClass::Detail,
            StreamClass::Ext,
        ];
        let mut read = Vec::new();
        let mut write = Vec::new();
        if let Some(ops) = grant.streams.get(ALL_STREAMS) {
            if ops.contains(&StreamOp::Read) {
                read.extend(all_classes);
            }
            if ops.contains(&StreamOp::Append) {
                write.extend(all_classes);
            }
        } else {
            let facts = self.facts(now);
            let push_unique = |list: &mut Vec<StreamClass>, class: StreamClass| {
                if !list.contains(&class) {
                    list.push(class);
                }
            };
            for (stream_str, ops) in &grant.streams {
                let stream_fact = StreamId::parse(stream_str)
                    .ok()
                    .and_then(|id| facts.streams.get(&id));
                let class = stream_fact.map(|s| s.class).unwrap_or(StreamClass::Ext);
                // An app or agent can read its own `ext` stream so it stays
                // stateless across restarts; don't report that as reading
                // other clients' `ext` streams.
                let is_own_ext = class == StreamClass::Ext
                    && grant.kind != ClientKind::Device
                    && (stream_fact.is_some_and(|s| s.owner.as_ref() == Some(&grant.client))
                        || (stream_fact.is_none() && ops.contains(&StreamOp::Append)));
                if ops.contains(&StreamOp::Read) && !is_own_ext {
                    push_unique(&mut read, class);
                }
                if ops.contains(&StreamOp::Append) {
                    push_unique(&mut write, class);
                }
            }
            // Keep canonical class order.
            let order = |c: &StreamClass| {
                all_classes
                    .iter()
                    .position(|x| x == c)
                    .unwrap_or(usize::MAX)
            };
            read.sort_by_key(order);
            write.sort_by_key(order);
        }
        GrantSummary {
            read,
            write,
            rules: grant.rules.clone(),
            issue: grant.issue,
            expires_at: grant.expires_at,
        }
    }

    /// The payload of the newest grant of each client, valid now if it has a
    /// valid one, otherwise the newest registered.
    pub fn clients(&self, now: TimeMs) -> BTreeMap<ClientId, (GrantPayload, bool)> {
        let mut out = BTreeMap::new();
        // `grant_list` is in registration order, so the last grant seen for a
        // client is its newest.
        for (payload, _) in &self.grant_list {
            out.insert(payload.client.clone(), (payload.clone(), false));
        }
        let at = self.check_time(now);
        for (client, entry) in out.iter_mut() {
            if let Some(grant) = self.grants.grant_at(client, at) {
                *entry = (grant.clone(), true);
            }
        }
        out
    }

    /// Whether `client` holds a valid grant at `now`: it isn't revoked and
    /// its grant hasn't run out.
    pub fn holds_grant(&self, client: &ClientId, now: TimeMs) -> bool {
        self.grants.grant_at(client, self.check_time(now)).is_some()
    }

    /// The rule rights `client` held over time, for the engine to judge each
    /// of its events by the grant in force when the relay received it. The
    /// grant in force can change only when one of its grants is registered
    /// or expires, or when it is revoked, so those are the moments listed.
    ///
    /// The first grant reaches back to the start of time. The relay accepts
    /// nothing from a client before its first grant is registered, so this
    /// decides nothing for what the relay sends. It lets this device's own
    /// earlier events count: those of a standalone install migrated into a
    /// new account, which keep their original stamps.
    fn rules_history(&self, client: &ClientId) -> Vec<RulesFrom> {
        let mut moments: Vec<TimeMs> = self
            .grant_list
            .iter()
            .filter(|(grant, _)| &grant.client == client)
            .flat_map(|(grant, registered_at)| [Some(*registered_at), grant.expires_at])
            .chain(
                self.revocations
                    .iter()
                    .filter(|(revocation, _)| &revocation.client == client)
                    .map(|(_, registered_at)| Some(*registered_at)),
            )
            .flatten()
            .collect();
        moments.sort_unstable();
        moments.dedup();
        let mut history: Vec<RulesFrom> = Vec::new();
        for from in moments {
            let rules = self
                .grants
                .grant_at(client, from)
                .and_then(|grant| grant.rules.clone());
            if history.last().is_none_or(|last| last.rules != rules) {
                history.push(RulesFrom { from, rules });
            }
        }
        if let Some(first) = history.first_mut() {
            first.from = TimeMs(i64::MIN);
        }
        history
    }

    /// What the engine needs to know about clients and streams.
    pub fn facts(&self, now: TimeMs) -> Facts {
        let mut facts = Facts::new(self.me.clone());
        // Rules about someone else need their subject's acceptance from the
        // account's first version 2 grant on. Before it, persons couldn't be
        // trusted to accept anything, and the rules made then count as they
        // did (`docs/protocol.md`, "Accepting a rule about you").
        facts.consent_from = self.grants.first_v2().unwrap_or(TimeMs(i64::MAX));
        for class in [StreamClass::Summary, StreamClass::Rules, StreamClass::State] {
            facts
                .streams
                .insert(self.stream(class, None), StreamFacts { class, owner: None });
        }
        let clients = self.clients(now);
        for (client, (grant, _)) in &clients {
            let keeper = self.is_keeper(client);
            if grant.kind == ClientKind::Device && !keeper {
                facts.streams.insert(
                    self.stream(StreamClass::Detail, Some(client)),
                    StreamFacts {
                        class: StreamClass::Detail,
                        owner: Some(client.clone()),
                    },
                );
            }
            facts.clients.insert(
                client.clone(),
                ClientFacts {
                    kind: grant.kind,
                    person: grant.person.clone(),
                    rules: self.rules_history(client),
                    revoked: self.grants.revoked_at(client),
                    root: self.grants.is_root_client(client),
                    keeper,
                },
            );
        }
        let own_ext = self.own_ext.as_ref().map(|stream| (stream, &self.me));
        for (stream, owner) in self.ext_streams.iter().chain(own_ext) {
            facts.streams.entry(stream.clone()).or_insert(StreamFacts {
                class: StreamClass::Ext,
                owner: Some(owner.clone()),
            });
        }
        // Any non-core stream an app or agent's grant lets it append to is its
        // `ext` stream, so devices can classify and accept its events even
        // before a `core/directory` arrives.
        for (client, (grant, _)) in &clients {
            if grant.kind == ClientKind::Device {
                continue;
            }
            for (stream_str, ops) in &grant.streams {
                if stream_str == ALL_STREAMS || !ops.contains(&StreamOp::Append) {
                    continue;
                }
                if let Ok(stream_id) = StreamId::parse(stream_str) {
                    facts.streams.entry(stream_id).or_insert(StreamFacts {
                        class: StreamClass::Ext,
                        owner: Some(client.clone()),
                    });
                }
            }
        }
        facts
    }

    /// A client's display name, or an empty string if no directory this
    /// client accepted has named it.
    pub fn name(&self, client: &ClientId) -> String {
        self.names.get(client).cloned().unwrap_or_default()
    }

    /// Re-evaluates recorded `core/directory` `ext` stream entries against the
    /// current `grant_list` in arrival order so the newest accepted name wins.
    fn recompute_directory_streams(&mut self) -> bool {
        let mut changed = false;
        for (sender, stream, owner, name) in &self.directory_streams {
            let allowed =
                owner == sender
                    || (self.grant_list.iter().any(|(g, _)| {
                        &g.client == sender && g.kind == ClientKind::Device && g.issue
                    }) && self.grant_list.iter().any(|(g, _)| {
                        &g.client == owner
                            && g.kind != ClientKind::Device
                            && g.allows(stream, StreamOp::Append)
                    }));
            if allowed {
                changed |= self
                    .ext_streams
                    .insert(stream.clone(), owner.clone())
                    .is_none();
                if !name.is_empty() {
                    changed |=
                        self.names.insert(owner.clone(), name.clone()).as_ref() != Some(name);
                }
            }
        }
        changed
    }

    /// The `ext` streams and keepers a device lists in its `core/directory`,
    /// and the names it gives stream owners. Accepts a device naming itself
    /// as owner, an issuing device naming an admitted `app` or `agent` whose
    /// grant allows appending to that stream, and an issuing device marking a
    /// non-root issuing device of its own person as a keeper. Directories are
    /// read oldest first, so the newest name for a client wins.
    pub fn note_directory(&mut self, sender: &ClientId, directory: &Directory) -> bool {
        let mut added_streams = false;
        for entry in &directory.streams {
            if entry.class != StreamClass::Ext {
                continue;
            }
            let Some(owner) = &entry.owner else {
                continue;
            };
            self.directory_streams
                .retain(|(s, st, o, _)| !(s == sender && st == &entry.stream && o == owner));
            self.directory_streams.push((
                sender.clone(),
                entry.stream.clone(),
                owner.clone(),
                entry.name.clone(),
            ));
            added_streams = true;
        }
        let mut changed = if added_streams {
            self.recompute_directory_streams()
        } else {
            false
        };
        if !directory.keepers.is_empty() {
            for keeper in &directory.keepers {
                self.directory_keepers
                    .insert((sender.clone(), keeper.clone()));
            }
            changed |= self.recompute_keepers();
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use killjoy_crypto::{new_account_id, sign_grant, Identity, PersonKey};
    use killjoy_model::{AddBlockCap, RuleCaps, GRANT_VERSION};

    use super::*;

    fn device_grant(
        account: &AccountId,
        subject: &Identity,
        issuer: &Identity,
        person_key: &PersonKey,
        person_sign: bool,
    ) -> String {
        let payload = GrantPayload {
            v: GRANT_VERSION,
            account: account.clone(),
            client: subject.client_id().clone(),
            sign_key: subject.sign_key().to_b64(),
            enc_key: subject.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: person_key.person_id(),
            person_key: Some(person_key.public_key().to_b64()),
            streams: BTreeMap::from([(
                ALL_STREAMS.to_owned(),
                vec![StreamOp::Append, StreamOp::Read],
            )]),
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: None,
                }),
                add_allow: true,
                retire: true,
            }),
            issue: true,
            issued_at: TimeMs(100),
            expires_at: None,
            issuer: issuer.client_id().clone(),
        };
        sign_grant(issuer, &payload, person_sign.then_some(person_key))
    }

    #[test]
    fn keeper_directory_acceptance_rules_and_facts() {
        let account = new_account_id();
        let root = Identity::generate();
        let alice_key = PersonKey::generate();
        let bob_key = PersonKey::generate();
        let alice_keeper = Identity::generate();
        let bob_device = Identity::generate();
        let secret = AccountSecret::generate();

        let mut roster = Roster::new(
            account.clone(),
            &[root.sign_key().to_b64()],
            root.client_id().clone(),
            secret,
            None,
        )
        .unwrap();

        let g_root = device_grant(&account, &root, &root, &alice_key, true);
        let g_keeper = device_grant(&account, &alice_keeper, &root, &alice_key, false);
        let g_bob = device_grant(&account, &bob_device, &root, &bob_key, true);

        // Directory arriving before the keeper's grant resolves once the grant arrives.
        roster.add_grants([(g_root.as_str(), TimeMs(10)), (g_bob.as_str(), TimeMs(20))]);
        assert!(!roster.note_directory(
            root.client_id(),
            &Directory {
                streams: Vec::new(),
                keepers: vec![alice_keeper.client_id().clone()],
            },
        ));
        assert!(!roster.is_keeper(alice_keeper.client_id()));

        assert!(roster.add_grants([(g_keeper.as_str(), TimeMs(30))]));
        assert!(roster.is_keeper(alice_keeper.client_id()));
        assert_eq!(
            roster.active_keeper(&alice_key.person_id(), TimeMs(40)),
            Some(alice_keeper.client_id().clone())
        );

        // Root cannot be marked as a keeper; sender cannot mark itself; Bob cannot mark Alice's devices.
        assert!(!roster.note_directory(
            root.client_id(),
            &Directory {
                streams: Vec::new(),
                keepers: vec![root.client_id().clone(), bob_device.client_id().clone()],
            },
        ));
        assert!(!roster.note_directory(
            bob_device.client_id(),
            &Directory {
                streams: Vec::new(),
                keepers: vec![root.client_id().clone(), bob_device.client_id().clone()],
            },
        ));
        assert!(!roster.is_keeper(root.client_id()));
        assert!(!roster.is_keeper(bob_device.client_id()));

        // Facts mark the keeper and omit its Detail stream.
        let facts = roster.facts(TimeMs(40));
        assert!(facts.clients[alice_keeper.client_id()].keeper);
        assert!(!facts.clients[root.client_id()].keeper);
        let keeper_detail = roster.stream(StreamClass::Detail, Some(alice_keeper.client_id()));
        assert!(!facts.streams.contains_key(&keeper_detail));
        let root_detail = roster.stream(StreamClass::Detail, Some(root.client_id()));
        assert!(facts.streams.contains_key(&root_detail));

        // `Reader::devices` omits keepers (both active and revoked).
        let history = crate::MemoryHistory::new();
        let labeler = crate::Labeler::new(killjoy_catalog::Catalog::builtin());
        let reader = crate::Reader {
            history: &history,
            roster: &roster,
            facts: &facts,
            labeler: &labeler,
            zone: "UTC",
            name: "Root",
            open: Vec::new(),
        };
        let listed = reader.devices(TimeMs(40)).unwrap();
        assert!(!listed
            .devices
            .iter()
            .any(|d| d.id == *alice_keeper.client_id()));
        assert!(listed.devices.iter().any(|d| d.id == *root.client_id()));
        assert!(listed
            .devices
            .iter()
            .any(|d| d.id == *bob_device.client_id()));
    }

    #[test]
    fn keeper_directory_names_agent_even_if_directory_arrives_before_grant() {
        let account = new_account_id();
        let root = Identity::generate();
        let alice_key = PersonKey::generate();
        let keeper = Identity::generate();
        let agent = Identity::generate();
        let agent_ext = killjoy_crypto::ext_stream_for(&account, agent.client_id());

        let root_grant = device_grant(&account, &root, &root, &alice_key, true);
        let keeper_grant = device_grant(&account, &keeper, &root, &alice_key, false);
        let agent_grant = sign_grant(
            &keeper,
            &GrantPayload {
                v: GRANT_VERSION,
                account: account.clone(),
                client: agent.client_id().clone(),
                sign_key: agent.sign_key().to_b64(),
                enc_key: agent.enc_key().to_b64(),
                kind: ClientKind::Agent,
                person: alice_key.person_id(),
                person_key: Some(alice_key.public_key().to_b64()),
                streams: BTreeMap::from([(
                    agent_ext.to_string(),
                    vec![StreamOp::Append, StreamOp::Read],
                )]),
                rules: None,
                issue: false,
                issued_at: TimeMs(120),
                expires_at: None,
                issuer: keeper.client_id().clone(),
            },
            None,
        );

        let secret = AccountSecret::generate();
        let mut roster = Roster::new(
            account,
            &[root.sign_key().to_b64()],
            root.client_id().clone(),
            secret,
            None,
        )
        .unwrap();
        roster.add_grants([
            (root_grant.as_str(), TimeMs(10)),
            (keeper_grant.as_str(), TimeMs(20)),
        ]);

        // Keeper's `core/directory` arrives over WebSocket before `GET /grants`
        // has fetched the new agent's grant.
        assert!(!roster.note_directory(
            keeper.client_id(),
            &Directory {
                streams: vec![killjoy_model::DirectoryEntry {
                    stream: agent_ext.clone(),
                    class: StreamClass::Ext,
                    owner: Some(agent.client_id().clone()),
                    name: "Claude".into(),
                }],
                keepers: Vec::new(),
            },
        ));
        assert_eq!(roster.name(agent.client_id()), "");

        // Once the grant arrives, the recorded directory entry resolves the name.
        assert!(roster.add_grants([(agent_grant.as_str(), TimeMs(30))]));
        assert_eq!(roster.name(agent.client_id()), "Claude");
        assert_eq!(roster.ext_streams.get(&agent_ext), Some(agent.client_id()));
    }
}
