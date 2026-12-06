//! The account's clients as one client of it knows them: the grants and
//! revocations that verified, the `ext` streams devices listed, and what the
//! engine needs to know about each client and stream.
//!
//! A device node keeps one in its account, and the web app keeps one in the
//! browser. Both build the engine's [`Facts`] here, so they judge the same
//! events the same way.

use std::collections::{BTreeMap, BTreeSet};

use mast_api::GrantSummary;
use mast_crypto::{AccountSecret, GrantSet, SignPublicKey, Signed};
use mast_engine::{ClientFacts, Facts, RulesFrom, StreamFacts};
use mast_model::{
    AccountId, ClientId, ClientKind, DirectoryEntry, GrantPayload, RevocationPayload, StreamClass,
    StreamId, StreamOp, TimeMs, ALL_STREAMS,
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
    /// another kind or person than one of its earlier grants is refused: the
    /// engine knows one kind and person per client, and judges each event by
    /// the rule rights in force when it was received, so a re-issued grant
    /// can't recast what the client did. Returns whether anything was added.
    pub fn add_grants<'a>(&mut self, grants: impl IntoIterator<Item = (&'a str, TimeMs)>) -> bool {
        let mut pending: Vec<(&str, TimeMs)> = grants
            .into_iter()
            .filter(|(g, _)| !self.grant_texts.contains(*g))
            .collect();
        pending.sort_by_key(|(_, registered_at)| *registered_at);
        let mut added = false;
        loop {
            let before = pending.len();
            pending.retain(|(g, registered_at)| {
                if self.recasts(g) {
                    self.grant_texts.insert((*g).to_owned());
                    return false;
                }
                match self.grants.add_grant(g, *registered_at) {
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
                }
            });
            if pending.is_empty() || pending.len() == before {
                return added;
            }
        }
    }

    /// Whether `grant` gives its client another kind or person than a grant
    /// already held for it.
    fn recasts(&self, grant: &str) -> bool {
        Signed::<GrantPayload>::parse(grant, self.grants.account()).is_ok_and(|signed| {
            let new = &signed.payload;
            self.grant_list.iter().any(|(old, _)| {
                old.client == new.client && (old.kind != new.kind || old.person != new.person)
            })
        })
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
    /// but no earlier than the latest registration, so a slightly slow clock
    /// estimate doesn't reject a record whose issuer was registered a moment
    /// ago.
    pub fn check_time(&self, now: TimeMs) -> TimeMs {
        self.grant_list
            .iter()
            .map(|(_, at)| *at)
            .max()
            .map_or(now, |latest| latest.max(now))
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
                let class = StreamId::parse(stream_str)
                    .ok()
                    .and_then(|id| facts.streams.get(&id).map(|s| s.class))
                    .unwrap_or(StreamClass::Ext);
                if ops.contains(&StreamOp::Read) {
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
            if grant.kind == ClientKind::Device {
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

    /// The `ext` streams a device lists in its `core/directory`, and the
    /// names it gives their owners. Accepts a device naming itself as owner,
    /// or an issuing device naming an admitted `app` or `agent` whose grant
    /// allows appending to that stream. Directories are read oldest first, so
    /// the newest name for a client wins.
    pub fn note_directory(&mut self, sender: &ClientId, entries: &[DirectoryEntry]) -> bool {
        let sender_can_issue = self
            .grant_list
            .iter()
            .any(|(g, _)| &g.client == sender && g.kind == ClientKind::Device && g.issue);
        let mut changed = false;
        for entry in entries {
            if entry.class != StreamClass::Ext {
                continue;
            }
            let Some(owner) = &entry.owner else {
                continue;
            };
            let allowed = owner == sender
                || (sender_can_issue
                    && self.grant_list.iter().any(|(g, _)| {
                        &g.client == owner
                            && g.kind != ClientKind::Device
                            && g.allows(&entry.stream, StreamOp::Append)
                    }));
            if allowed {
                changed |= self
                    .ext_streams
                    .insert(entry.stream.clone(), owner.clone())
                    .is_none();
                if !entry.name.is_empty() {
                    changed |= self
                        .names
                        .insert(owner.clone(), entry.name.clone())
                        .as_ref()
                        != Some(&entry.name);
                }
            }
        }
        changed
    }
}
