//! The account as this device holds it: its identity, the account's ids and
//! secret, the grants and revocations, and the stream keys.
//!
//! A standalone device holds all of these too, made the way account creation
//! makes them but never sent anywhere. That way the rest of the node works the
//! same with or without a relay.

use std::collections::{BTreeMap, BTreeSet};

use mast_api::{GrantSpec, GrantSummary};
use mast_crypto::{
    new_account_id, new_ext_stream_id, new_person_id, sign_payload, unwrap_stream_key,
    wrap_stream_key, AccountSecret, EncKeyPair, EncPublicKey, GrantSet, Identity, SignPublicKey,
    Signed,
};
use mast_engine::{ClientFacts, Facts, RulesFrom, StreamFacts};
use mast_model::{
    AccountId, AddBlockCap, ClientId, ClientKind, DirectoryEntry, GrantPayload, PersonId,
    RevocationPayload, RuleCaps, StreamClass, StreamId, StreamKeyPayload, StreamOp, TimeMs,
    ALL_STREAMS,
};
use mast_store::{AccountInfo, Store, StoredGrant, StoredRevocation, StoredStreamKey};
use serde::{Deserialize, Serialize};

use crate::error::{NodeError, Result};

/// The key in the store's key-value table holding [`Settings`].
const SETTINGS_KEY: &str = "node/settings";

/// Node settings that aren't secret and aren't part of [`AccountInfo`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Settings {
    pub device_name: String,
    /// `None` when standalone.
    pub relay: Option<String>,
    /// This device's own `ext` stream, for events added through the local API.
    pub ext_stream: StreamId,
}

/// Every right a device of the account has. Devices are equals.
pub(crate) fn device_streams() -> BTreeMap<String, Vec<StreamOp>> {
    [(
        ALL_STREAMS.to_owned(),
        vec![StreamOp::Append, StreamOp::Read],
    )]
    .into()
}

pub(crate) fn device_rule_caps() -> RuleCaps {
    RuleCaps {
        add_block: Some(AddBlockCap {
            max_retire_ms: None,
        }),
        add_allow: true,
        retire: true,
    }
}

/// The account material, loaded from or saved to the store.
pub(crate) struct Account {
    pub identity: Identity,
    pub id: AccountId,
    pub person: PersonId,
    pub secret: AccountSecret,
    /// base64url Ed25519 root keys.
    pub roots: Vec<String>,
    /// This device's own grant.
    pub grant: String,
    pub settings: Settings,
    pub grants: GrantSet,
    /// Every grant that verified, parsed, with its `registered_at`.
    pub grant_list: Vec<(GrantPayload, TimeMs)>,
    /// Every revocation that verified, parsed.
    pub revocations: Vec<(RevocationPayload, TimeMs)>,
    /// Private keys by stream and epoch.
    pub private: BTreeMap<(StreamId, u32), EncKeyPair>,
    /// The key to seal to for each stream: the latest epoch whose record verifies.
    pub public: BTreeMap<StreamId, (u32, EncPublicKey)>,
    /// `ext` streams other devices listed in their directories, with their owner.
    pub ext_streams: BTreeMap<StreamId, ClientId>,
    grant_texts: BTreeSet<String>,
    revocation_texts: BTreeSet<String>,
}

impl Account {
    pub fn me(&self) -> &ClientId {
        self.identity.client_id()
    }

    pub fn standalone(&self) -> bool {
        self.settings.relay.is_none()
    }

    /// Makes everything account creation makes: ids, the account secret, a
    /// self-issued root grant and a key for each of this device's streams.
    /// Standalone (`relay` is `None`) the root grant is taken as registered at
    /// `now`; with a relay, the caller adds it as the relay lists it.
    pub fn generate(
        identity: Identity,
        device_name: String,
        relay: Option<String>,
        now: TimeMs,
    ) -> Result<(Self, Vec<OwnKey>)> {
        let registered_at = now;
        let id = new_account_id();
        let person = new_person_id();
        let secret = AccountSecret::generate();
        let payload = GrantPayload {
            v: 1,
            account: id.clone(),
            client: identity.client_id().clone(),
            sign_key: identity.sign_key().to_b64(),
            enc_key: identity.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: person.clone(),
            name: device_name.clone(),
            streams: device_streams(),
            rules: Some(device_rule_caps()),
            issue: true,
            issued_at: registered_at,
            expires_at: None,
            issuer: identity.client_id().clone(),
        };
        let grant = sign_payload(&identity, &payload);
        let roots = vec![identity.sign_key().to_b64()];
        let mut account = Self::assemble(
            identity,
            id,
            person,
            secret,
            roots,
            grant.clone(),
            Settings {
                device_name,
                relay,
                ext_stream: new_ext_stream_id(),
            },
        )?;
        if account.standalone() {
            account.add_grants(&[StoredGrant {
                grant,
                registered_at,
            }])?;
        }
        let me = account.me().clone();
        let mut streams = vec![
            account.stream(StreamClass::Summary, None),
            account.stream(StreamClass::Rules, None),
            account.stream(StreamClass::State, None),
            account.stream(StreamClass::Detail, Some(&me)),
            account.settings.ext_stream.clone(),
        ];
        streams.dedup();
        let keys = streams
            .into_iter()
            .map(|stream| account.new_key(stream, 1, registered_at))
            .collect();
        Ok((account, keys))
    }

    fn assemble(
        identity: Identity,
        id: AccountId,
        person: PersonId,
        secret: AccountSecret,
        roots: Vec<String>,
        grant: String,
        settings: Settings,
    ) -> Result<Self> {
        let root_keys = roots
            .iter()
            .map(|root| SignPublicKey::from_b64(root))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(Self {
            grants: GrantSet::new(id.clone(), root_keys),
            identity,
            id,
            person,
            secret,
            roots,
            grant,
            settings,
            grant_list: Vec::new(),
            revocations: Vec::new(),
            private: BTreeMap::new(),
            public: BTreeMap::new(),
            ext_streams: BTreeMap::new(),
            grant_texts: BTreeSet::new(),
            revocation_texts: BTreeSet::new(),
        })
    }

    /// Builds the account a pairing response describes, for a joining device.
    pub fn joined(
        identity: Identity,
        response: &mast_model::PairingResponse,
        device_name: String,
        relay: String,
    ) -> Result<Self> {
        let secret = AccountSecret::from_b64(&response.account_secret)?;
        let signed = Signed::<GrantPayload>::parse(&response.grant, &response.account)?;
        if signed.payload.client != *identity.client_id() {
            return Err(NodeError::Conflict(
                "the pairing response holds a grant for another client".into(),
            ));
        }
        Self::assemble(
            identity,
            response.account.clone(),
            response.person.clone(),
            secret,
            response.roots.clone(),
            response.grant.clone(),
            Settings {
                device_name,
                relay: Some(relay),
                ext_stream: new_ext_stream_id(),
            },
        )
    }

    /// Loads the account from the store. `None` if the store has none yet.
    pub fn load(store: &Store, now: TimeMs) -> Result<Option<Self>> {
        let (Some(identity), Some(info), Some(secret), Some(settings)) = (
            store.get_identity_key()?,
            store.get_account_info()?,
            store.get_account_secret()?,
            store.kv_get_json::<Settings>(SETTINGS_KEY)?,
        ) else {
            return Ok(None);
        };
        let identity = Identity::from_bytes(&identity)?;
        let secret: [u8; 32] = secret
            .as_slice()
            .try_into()
            .map_err(|_| NodeError::Internal("stored account secret is not 32 bytes".into()))?;
        let mut account = Self::assemble(
            identity,
            info.account,
            info.person,
            AccountSecret::from_bytes(secret),
            info.roots,
            info.grant,
            settings,
        )?;
        account.add_grants(&store.list_grants()?)?;
        account.add_revocations(&store.list_revocations()?)?;
        for key in store.list_stream_keys(None)? {
            if let Some(bytes) = store.get_stream_private_key(&key.stream, key.epoch)? {
                let bytes: [u8; 32] = bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| NodeError::Internal("stored stream key is not 32 bytes".into()))?;
                account.private.insert(
                    (key.stream.clone(), key.epoch),
                    EncKeyPair::from_bytes(&bytes),
                );
            }
        }
        account.refresh_public(&store.list_stream_keys(None)?, now);
        Ok(Some(account))
    }

    /// Saves everything but grants, revocations and stream keys, which are
    /// saved as they arrive.
    pub fn save(&self, store: &Store) -> Result<()> {
        store.set_identity_key(self.identity.to_bytes().as_ref())?;
        store.set_account_secret(self.secret.as_bytes())?;
        store.set_account_info(&AccountInfo {
            account: self.id.clone(),
            person: self.person.clone(),
            relay_url: self.settings.relay.clone().unwrap_or_default(),
            grant: self.grant.clone(),
            roots: self.roots.clone(),
        })?;
        store.kv_set_json(SETTINGS_KEY, &self.settings)?;
        Ok(())
    }

    /// The id of a core stream.
    pub fn stream(&self, class: StreamClass, owner: Option<&ClientId>) -> StreamId {
        self.secret.stream_id(class, owner)
    }

    pub fn detail_stream(&self) -> StreamId {
        self.stream(StreamClass::Detail, Some(self.me()))
    }

    /// Makes a key for one stream epoch and keeps it.
    pub fn new_key(&mut self, stream: StreamId, epoch: u32, now: TimeMs) -> OwnKey {
        let key = self.make_key(stream, epoch, now);
        self.keep_key(&key);
        key
    }

    /// Starts sealing to a key this device made.
    pub fn keep_key(&mut self, key: &OwnKey) {
        self.private
            .insert((key.stream.clone(), key.epoch), key.pair.clone());
        self.public.insert(
            key.stream.clone(),
            (key.epoch, key.pair.public_key().clone()),
        );
    }

    /// Makes a key for one stream epoch and a signed record announcing it,
    /// without using it yet.
    pub fn make_key(&self, stream: StreamId, epoch: u32, now: TimeMs) -> OwnKey {
        let pair = EncKeyPair::generate();
        let record = sign_payload(
            &self.identity,
            &StreamKeyPayload {
                v: 1,
                account: self.id.clone(),
                stream: stream.clone(),
                epoch,
                enc_key: pair.public_key().to_b64(),
                issued_at: now,
                issuer: self.me().clone(),
            },
        );
        OwnKey {
            stream,
            epoch,
            pair,
            record,
        }
    }

    /// Saves a key this device made.
    pub fn save_key(store: &Store, key: &OwnKey) -> Result<()> {
        store.put_stream_key(&key.stream, key.epoch, &key.record)?;
        store.set_stream_private_key(&key.stream, key.epoch, key.pair.to_bytes().as_ref())?;
        Ok(())
    }

    /// Adds grants in registration order. A grant whose issuer is unknown is
    /// retried after the others, and skipped if it still can't be placed.
    /// A grant that gives a client another kind or person than its earlier
    /// grants is refused: the engine knows one kind and person per client,
    /// and judges each event by the rule rights in force when it was
    /// received, so a re-issued grant can't recast what the client did.
    /// Returns whether anything was added.
    pub fn add_grants(&mut self, grants: &[StoredGrant]) -> Result<bool> {
        let mut pending: Vec<&StoredGrant> = grants
            .iter()
            .filter(|g| !self.grant_texts.contains(&g.grant))
            .collect();
        pending.sort_by_key(|g| g.registered_at);
        let mut added = false;
        loop {
            let before = pending.len();
            pending.retain(|g| {
                if self.recasts(g) {
                    self.grant_texts.insert(g.grant.clone());
                    return false;
                }
                match self.grants.add_grant(&g.grant, g.registered_at) {
                    Ok(()) => {
                        if let Ok(signed) = Signed::<GrantPayload>::parse(&g.grant, &self.id) {
                            self.grant_list.push((signed.payload, g.registered_at));
                        }
                        self.grant_texts.insert(g.grant.clone());
                        added = true;
                        false
                    }
                    Err(_) => true,
                }
            });
            if pending.is_empty() || pending.len() == before {
                return Ok(added);
            }
        }
    }

    /// Whether `grant` gives its client another kind or person than a grant
    /// already held for it.
    fn recasts(&self, grant: &StoredGrant) -> bool {
        Signed::<GrantPayload>::parse(&grant.grant, &self.id).is_ok_and(|signed| {
            let new = &signed.payload;
            self.grant_list.iter().any(|(old, _)| {
                old.client == new.client && (old.kind != new.kind || old.person != new.person)
            })
        })
    }

    /// Adds revocations whose issuer is known and whose signature verifies.
    /// Returns the clients newly revoked.
    pub fn add_revocations(&mut self, revocations: &[StoredRevocation]) -> Result<Vec<ClientId>> {
        let mut pending: Vec<&StoredRevocation> = revocations
            .iter()
            .filter(|r| !self.revocation_texts.contains(&r.revocation))
            .collect();
        pending.sort_by_key(|r| r.registered_at);
        let mut revoked = Vec::new();
        for r in pending {
            if self
                .grants
                .add_revocation(&r.revocation, r.registered_at)
                .is_ok()
            {
                if let Ok(signed) = Signed::<RevocationPayload>::parse(&r.revocation, &self.id) {
                    revoked.push(signed.payload.client.clone());
                    self.revocations.push((signed.payload, r.registered_at));
                }
                self.revocation_texts.insert(r.revocation.clone());
            }
        }
        Ok(revoked)
    }

    /// The time at which to check stream key records: now, but no earlier
    /// than the latest registration, so a slightly slow clock estimate doesn't
    /// reject a record whose issuer was registered a moment ago.
    fn check_time(&self, now: TimeMs) -> TimeMs {
        self.grant_list
            .iter()
            .map(|(_, at)| *at)
            .max()
            .map_or(now, |latest| latest.max(now))
    }

    /// Picks, for each stream, the latest epoch whose record verifies.
    pub fn refresh_public(&mut self, records: &[StoredStreamKey], now: TimeMs) {
        let at = self.check_time(now);
        for key in records {
            if self
                .public
                .get(&key.stream)
                .is_some_and(|(epoch, _)| *epoch >= key.epoch)
            {
                continue;
            }
            let Ok(payload) = self.grants.verify_stream_key(&key.record, at) else {
                continue;
            };
            if payload.stream != key.stream || payload.epoch != key.epoch {
                continue;
            }
            if let Ok(public) = EncPublicKey::from_b64(&payload.enc_key) {
                self.public.insert(key.stream.clone(), (key.epoch, public));
            }
        }
    }

    /// Unwraps a stream key wrapped to this device and keeps it, if it is
    /// the key `record` announces for that stream epoch. A wrapped key isn't
    /// signed, so anyone who knows this device's public key, the relay
    /// included, can wrap one. Kept, a wrong key would stop this device from
    /// ever reading the epoch (it wouldn't ask again) and would be wrapped on
    /// to every client it admits. Refused, the right one is fetched at the
    /// next refresh.
    pub fn unwrap_key(
        &mut self,
        record: &StoredStreamKey,
        wrapped: &str,
        now: TimeMs,
    ) -> Result<EncKeyPair> {
        let (stream, epoch) = (&record.stream, record.epoch);
        let announced = self
            .grants
            .verify_stream_key(&record.record, self.check_time(now))?;
        if announced.stream != *stream || announced.epoch != epoch {
            return Err(NodeError::Conflict(
                "a stream key record names another stream or epoch".into(),
            ));
        }
        let pair = unwrap_stream_key(&self.identity, wrapped, stream, epoch)?;
        if pair.public_key().to_b64() != announced.enc_key {
            return Err(NodeError::Conflict(format!(
                "the key wrapped for {stream} epoch {epoch} is not the one its record announces"
            )));
        }
        self.private.insert((stream.clone(), epoch), pair.clone());
        Ok(pair)
    }

    /// Wraps every private key this device holds that `grant` allows `reader`
    /// to read.
    pub fn wrap_allowed_to(
        &self,
        reader: &ClientId,
        reader_key: &EncPublicKey,
        grant: &GrantPayload,
    ) -> Result<Vec<(StreamId, u32, String)>> {
        self.private
            .iter()
            .filter(|((stream, _), _)| grant.allows(stream, StreamOp::Read))
            .map(|((stream, epoch), pair)| {
                Ok((
                    stream.clone(),
                    *epoch,
                    wrap_stream_key(pair, stream, *epoch, reader, reader_key)?,
                ))
            })
            .collect()
    }

    /// Builds the `streams` map for a limited (`app` or `agent`) grant from a
    /// [`GrantSpec`] and its newly generated `ext_stream`.
    pub fn build_limited_streams(
        &self,
        spec: &GrantSpec,
        ext_stream: &StreamId,
        now: TimeMs,
    ) -> Result<BTreeMap<String, Vec<StreamOp>>> {
        let mut streams: BTreeMap<String, Vec<StreamOp>> = BTreeMap::new();
        let mut add_op = |stream: StreamId, op: StreamOp| {
            let ops = streams.entry(stream.to_string()).or_default();
            if !ops.contains(&op) {
                ops.push(op);
            }
        };

        // Every app/agent may append to its own `ext` stream.
        add_op(ext_stream.clone(), StreamOp::Append);

        for class in &spec.write {
            match class {
                StreamClass::Ext => add_op(ext_stream.clone(), StreamOp::Append),
                StreamClass::Rules => {
                    add_op(self.stream(StreamClass::Rules, None), StreamOp::Append);
                }
                StreamClass::Summary | StreamClass::State | StreamClass::Detail => {
                    return Err(NodeError::bad(format!(
                        "apps and agents may only write to ext or rules streams, not {class:?}"
                    )));
                }
            }
        }

        if spec
            .rules
            .as_ref()
            .is_some_and(|r| r.add_block.is_some() || r.add_allow || r.retire)
        {
            add_op(self.stream(StreamClass::Rules, None), StreamOp::Append);
        }

        let clients = self.clients(now);
        for class in &spec.read {
            match class {
                StreamClass::Summary => {
                    add_op(self.stream(StreamClass::Summary, None), StreamOp::Read);
                }
                StreamClass::Rules => {
                    add_op(self.stream(StreamClass::Rules, None), StreamOp::Read);
                }
                StreamClass::State => {
                    add_op(self.stream(StreamClass::State, None), StreamOp::Read);
                }
                StreamClass::Detail => {
                    for (client, (grant, _)) in &clients {
                        if grant.kind == ClientKind::Device {
                            add_op(
                                self.stream(StreamClass::Detail, Some(client)),
                                StreamOp::Read,
                            );
                        }
                    }
                }
                StreamClass::Ext => {
                    add_op(ext_stream.clone(), StreamOp::Read);
                    add_op(self.settings.ext_stream.clone(), StreamOp::Read);
                    for stream in self.ext_streams.keys() {
                        add_op(stream.clone(), StreamOp::Read);
                    }
                }
            }
        }

        Ok(streams)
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
        let mut facts = Facts::new(self.me().clone());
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
                },
            );
        }
        let own_ext = (self.settings.ext_stream.clone(), self.me().clone());
        for (stream, owner) in self.ext_streams.iter().chain([(&own_ext.0, &own_ext.1)]) {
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

    /// The `ext` streams a device lists in its `core/directory`. Accepts a
    /// device naming itself as owner, or an issuing device naming an admitted
    /// `app` or `agent` whose grant allows appending to that stream.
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
            }
        }
        changed
    }

    /// The directory this device publishes: its own `ext` stream plus any
    /// non-device `ext` streams known from grants.
    pub fn directory(&self, now: TimeMs) -> mast_model::Directory {
        let mut entries = vec![DirectoryEntry {
            stream: self.settings.ext_stream.clone(),
            class: StreamClass::Ext,
            owner: Some(self.me().clone()),
            name: self.settings.device_name.clone(),
        }];
        let facts = self.facts(now);
        for (client, (grant, valid)) in self.clients(now) {
            if !valid || grant.kind == ClientKind::Device {
                continue;
            }
            for (stream_str, ops) in &grant.streams {
                if stream_str == ALL_STREAMS || !ops.contains(&StreamOp::Append) {
                    continue;
                }
                if let Ok(stream_id) = StreamId::parse(stream_str) {
                    if facts
                        .streams
                        .get(&stream_id)
                        .is_some_and(|s| s.class == StreamClass::Ext)
                        && !entries.iter().any(|e| e.stream == stream_id)
                    {
                        entries.push(DirectoryEntry {
                            stream: stream_id,
                            class: StreamClass::Ext,
                            owner: Some(client.clone()),
                            name: grant.name.clone(),
                        });
                    }
                }
            }
        }
        mast_model::Directory { streams: entries }
    }

    /// The valid devices that may read `stream`, with their encryption keys.
    pub fn readers(&self, stream: &StreamId, now: TimeMs) -> Vec<(ClientId, EncPublicKey)> {
        self.clients(now)
            .into_iter()
            .filter(|(_, (grant, valid))| *valid && grant.allows(stream, StreamOp::Read))
            .filter_map(|(client, (grant, _))| {
                EncPublicKey::from_b64(&grant.enc_key)
                    .ok()
                    .map(|key| (client, key))
            })
            .collect()
    }
}

/// A stream key this device made, with its signed record.
#[derive(Clone)]
pub(crate) struct OwnKey {
    pub stream: StreamId,
    pub epoch: u32,
    pub pair: EncKeyPair,
    pub record: String,
}

#[cfg(test)]
mod security_tests {
    use super::*;

    /// Finding of the security review (`docs/security.md`): what a client's
    /// events may do is judged by the grant it held when the relay received
    /// them. Registering a narrower grant for a client later must not take
    /// back the blocks it already added.
    #[test]
    fn a_narrower_grant_does_not_reach_back() {
        let root = Identity::generate();
        let (mut account, _) =
            Account::generate(root.clone(), "root".into(), None, TimeMs(1_000)).unwrap();
        let agent = Identity::generate();
        let (id, person) = (account.id.clone(), account.person.clone());
        let grant = |rules: Option<RuleCaps>, at: i64| StoredGrant {
            grant: sign_payload(
                &root,
                &GrantPayload {
                    v: 1,
                    account: id.clone(),
                    client: agent.client_id().clone(),
                    sign_key: agent.sign_key().to_b64(),
                    enc_key: agent.enc_key().to_b64(),
                    kind: ClientKind::Agent,
                    person: person.clone(),
                    name: "agent".into(),
                    streams: device_streams(),
                    rules,
                    issue: false,
                    issued_at: TimeMs(at),
                    expires_at: None,
                    issuer: root.client_id().clone(),
                },
            ),
            registered_at: TimeMs(at),
        };
        let may_block = Some(RuleCaps {
            add_block: Some(AddBlockCap {
                max_retire_ms: None,
            }),
            add_allow: false,
            retire: false,
        });
        account
            .add_grants(&[grant(may_block.clone(), 2_000)])
            .unwrap();
        // The agent adds a block at 3 000. At 4 000 its grant is replaced by
        // one with no rule rights.
        account.add_grants(&[grant(None, 4_000)]).unwrap();

        let facts = account.facts(TimeMs(5_000));
        let rights_at_3000 = facts.clients[agent.client_id()]
            .rules_at(Some(TimeMs(3_000)))
            .cloned();
        assert_eq!(
            rights_at_3000, may_block,
            "the engine is told the agent has no rule rights, so its block from 3 000 stops counting"
        );
    }

    /// A device's own events from before its first grant, such as those of a
    /// standalone install migrated into an account, count by that grant.
    #[test]
    fn the_first_grant_covers_earlier_events() {
        let root = Identity::generate();
        let (account, _) =
            Account::generate(root.clone(), "root".into(), None, TimeMs(1_000)).unwrap();
        let facts = account.facts(TimeMs(5_000));
        let me = &facts.clients[root.client_id()];
        assert!(me.rules_at(Some(TimeMs(0))).is_some());
        assert_eq!(me.rules_at(Some(TimeMs(0))), me.rules_at(None));
    }

    /// A client's kind and person are fixed by its first grant. A later grant
    /// that makes an agent a device, or a client of one person another's, is
    /// refused, so a re-issued grant can't recast what the client sent.
    #[test]
    fn a_grant_cannot_recast_a_client() {
        let root = Identity::generate();
        let (mut account, _) =
            Account::generate(root.clone(), "root".into(), None, TimeMs(1_000)).unwrap();
        let agent = Identity::generate();
        let id = account.id.clone();
        let grant = |kind: ClientKind, person: PersonId, at: i64| StoredGrant {
            grant: sign_payload(
                &root,
                &GrantPayload {
                    v: 1,
                    account: id.clone(),
                    client: agent.client_id().clone(),
                    sign_key: agent.sign_key().to_b64(),
                    enc_key: agent.enc_key().to_b64(),
                    kind,
                    person,
                    name: "agent".into(),
                    streams: device_streams(),
                    rules: None,
                    issue: false,
                    issued_at: TimeMs(at),
                    expires_at: None,
                    issuer: root.client_id().clone(),
                },
            ),
            registered_at: TimeMs(at),
        };
        let person = account.person.clone();
        assert!(account
            .add_grants(&[grant(ClientKind::Agent, person.clone(), 2_000)])
            .unwrap());
        // Both refused, whether they arrive one by one or together.
        assert!(!account
            .add_grants(&[grant(ClientKind::Device, person.clone(), 3_000)])
            .unwrap());
        assert!(!account
            .add_grants(&[
                grant(ClientKind::Agent, new_person_id(), 4_000),
                grant(ClientKind::Device, person, 5_000),
            ])
            .unwrap());
        let facts = account.facts(TimeMs(6_000));
        assert_eq!(facts.clients[agent.client_id()].kind, ClientKind::Agent);
        assert_eq!(facts.clients[agent.client_id()].person, account.person);
    }

    /// From the TypeScript SDK lane: a wrapped stream key isn't signed, so
    /// the node keeps one only if its public half is the `enc_key` of the
    /// signed record for that stream epoch.
    #[test]
    fn a_wrapped_key_must_be_the_one_its_record_announces() {
        let identity = Identity::generate();
        let (mut account, keys) =
            Account::generate(identity, "device".into(), None, TimeMs(1_000)).unwrap();
        let key = &keys[0];
        let record = StoredStreamKey {
            stream: key.stream.clone(),
            epoch: key.epoch,
            record: key.record.clone(),
        };
        account.private.clear();
        let me = account.me().clone();
        let my_key = account.identity.enc_key().clone();
        let wrap = |pair: &EncKeyPair| {
            wrap_stream_key(pair, &key.stream, key.epoch, &me, &my_key).unwrap()
        };

        let planted = wrap(&EncKeyPair::generate());
        assert!(account
            .unwrap_key(&record, &planted, TimeMs(2_000))
            .is_err());
        assert!(account.private.is_empty());

        let right = wrap(&key.pair);
        assert!(account.unwrap_key(&record, &right, TimeMs(2_000)).is_ok());
        assert!(account
            .private
            .contains_key(&(key.stream.clone(), key.epoch)));
    }
}
