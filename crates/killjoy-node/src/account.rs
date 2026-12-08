//! The account as this device holds it: its identity, the account's ids and
//! secret, the grants and revocations, and the stream keys.
//!
//! A standalone device holds all of these too, made the way account creation
//! makes them but never sent anywhere. That way the rest of the node works the
//! same with or without a relay.

use std::collections::BTreeMap;

use killjoy_api::{GrantSpec, GrantSummary};
use killjoy_crypto::{
    new_account_id, new_ext_stream_id, sign_grant, sign_payload, unwrap_stream_key,
    wrap_stream_key, AccountSecret, EncKeyPair, EncPublicKey, Identity, PersonKey, Signed,
};
use killjoy_engine::Facts;
use killjoy_model::{
    AccountId, AddBlockCap, ClientId, ClientKind, DirectoryEntry, GrantPayload, PersonId, RuleCaps,
    StreamClass, StreamId, StreamKeyPayload, StreamOp, TimeMs, ALL_STREAMS, GRANT_VERSION,
};
use killjoy_store::{AccountInfo, Store, StoredGrant, StoredRevocation, StoredStreamKey};
use killjoy_view::Roster;
use serde::{Deserialize, Serialize};

use crate::error::{NodeError, Result};

/// The key in the store's key-value table holding [`Settings`].
const SETTINGS_KEY: &str = "node/settings";
/// The cut-off for version 1 grants (`GrantSet::first_v2`) once this device
/// has learned it. Pinned on every load (`docs/protocol.md`, "Grant version 1").
const FIRST_V2_KEY: &str = "node/first_v2";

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

/// The grant payload of a person's first device: a device grant with every
/// right, for the person of `person_key`, issued by `issuer`.
pub(crate) fn first_device_grant(
    identity: &Identity,
    account: &AccountId,
    person_key: &PersonKey,
    issuer: &ClientId,
    now: TimeMs,
) -> GrantPayload {
    GrantPayload {
        v: GRANT_VERSION,
        account: account.clone(),
        client: identity.client_id().clone(),
        sign_key: identity.sign_key().to_b64(),
        enc_key: identity.enc_key().to_b64(),
        kind: ClientKind::Device,
        person: person_key.person_id(),
        person_key: Some(person_key.public_key().to_b64()),
        streams: device_streams(),
        rules: Some(device_rule_caps()),
        issue: true,
        issued_at: now,
        expires_at: None,
        issuer: issuer.clone(),
    }
}

/// The account material, loaded from or saved to the store.
pub(crate) struct Account {
    pub identity: Identity,
    pub id: AccountId,
    pub person: PersonId,
    /// base64url Ed25519 root keys.
    pub roots: Vec<String>,
    /// This device's own grant.
    pub grant: String,
    pub settings: Settings,
    /// The account's clients: grants, revocations and listed `ext` streams.
    pub roster: Roster,
    /// Private keys by stream and epoch.
    pub private: BTreeMap<(StreamId, u32), EncKeyPair>,
    /// The key to seal to for each stream: the latest epoch whose record verifies.
    pub public: BTreeMap<StreamId, (u32, EncPublicKey)>,
}

impl Account {
    pub fn me(&self) -> &ClientId {
        self.identity.client_id()
    }

    pub fn standalone(&self) -> bool {
        self.settings.relay.is_none()
    }

    /// The person key named in this device's own grant, which every grant
    /// it issues for its person must name too. `None` for a person from
    /// before grant version 2.
    pub fn person_key(&self) -> Result<Option<String>> {
        Ok(Signed::<GrantPayload>::parse(&self.grant, &self.id)?
            .payload
            .person_key)
    }

    /// Whether this device is one of the account's roots, the only devices
    /// that may add a person.
    pub fn is_root(&self) -> bool {
        self.roots.contains(&self.identity.sign_key().to_b64())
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
        let secret = AccountSecret::generate();
        // The person key signs the root grant and is dropped at the end of
        // this function: nothing needs it again. See "Persons" in
        // docs/protocol.md.
        let person_key = PersonKey::generate();
        let person = person_key.person_id();
        let payload = first_device_grant(&identity, &id, &person_key, identity.client_id(), now);
        let grant = sign_grant(&identity, &payload, Some(&person_key));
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
        let mut roster = Roster::new(
            id.clone(),
            &roots,
            identity.client_id().clone(),
            secret,
            Some(settings.ext_stream.clone()),
        )?;
        // Grants carry no names; this device knows its own before any
        // directory, including its own, comes back from the relay.
        roster
            .names
            .insert(identity.client_id().clone(), settings.device_name.clone());
        Ok(Self {
            roster,
            identity,
            id,
            person,
            roots,
            grant,
            settings,
            private: BTreeMap::new(),
            public: BTreeMap::new(),
        })
    }

    /// Builds the account a pairing response describes, for a joining device.
    pub fn joined(
        identity: Identity,
        response: &killjoy_model::PairingResponse,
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
        let mut account = Self::assemble(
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
        )?;
        // The admitting device's cut-off, before any listing, so that a relay
        // withholding the account's first version 2 grant can't move it
        // (`docs/security.md`, question F). An older device sends none, and
        // the first listing sets it, as before.
        if let Some(first_v2) = response.first_v2 {
            account.roster.grants.pin_first_v2(first_v2);
        }
        Ok(account)
    }

    /// For a device joining with the cut-off the admitting device handed
    /// over: refuses the relay's listing unless it agrees, that is, unless
    /// it lists the account's first version 2 grant at exactly that time and
    /// no version 1 grant at or after it. An honest relay and an honest
    /// device always agree. When they don't, this device can't tell which
    /// one isn't telling the truth (a relay withholding the first version 2
    /// grant looks the same as a device handing over too early a cut-off),
    /// and a device that hasn't joined loses nothing by staying out.
    pub fn refuse_contradicted_cut_off(&mut self) -> Result<()> {
        let disputes = self.roster.grants.take_disputes();
        let handed = self.roster.grants.first_v2();
        let earliest = self.roster.grants.earliest_version_2();
        if disputes.is_empty() && earliest == handed {
            return Ok(());
        }
        let mut problems: Vec<String> = disputes.iter().map(ToString::to_string).collect();
        if problems.is_empty() {
            problems.push(earliest.map_or_else(
                || "it lists no version 2 grant".into(),
                |at| {
                    format!(
                        "the earliest version 2 grant it lists was registered at {}",
                        at.0
                    )
                },
            ));
        }
        Err(NodeError::Conflict(format!(
            "the relay's grant listing contradicts the cut-off {} the admitting device \
             handed over, so this device didn't join: {}",
            handed.map_or(0, |at| at.0),
            problems.join("; ")
        )))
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
        // The cut-off for version 1 grants this device learned before, so the
        // relay can't move it by listing the grants differently now.
        if let Some(first_v2) = store.kv_get_json::<TimeMs>(FIRST_V2_KEY)? {
            account.roster.grants.pin_first_v2(first_v2);
        }
        account.add_grants(&store.list_grants()?)?;
        // Disputes in what was stored were recorded when they were listed.
        account.roster.grants.take_disputes();
        account.save_first_v2(store)?;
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
        store.set_account_secret(self.roster.secret.as_bytes())?;
        store.set_account_info(&AccountInfo {
            account: self.id.clone(),
            person: self.person.clone(),
            relay_url: self.settings.relay.clone().unwrap_or_default(),
            grant: self.grant.clone(),
            roots: self.roots.clone(),
        })?;
        store.kv_set_json(SETTINGS_KEY, &self.settings)?;
        self.save_first_v2(store)
    }

    /// The id of a core stream.
    pub fn stream(&self, class: StreamClass, owner: Option<&ClientId>) -> StreamId {
        self.roster.stream(class, owner)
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

    /// Saves the cut-off for version 1 grants once this device knows it, so
    /// that it is pinned from then on (`GrantSet::add_grant`). It is this
    /// account's: a device that joins another account, or makes one, replaces
    /// the one it saved before, or drops it if the new account has none yet.
    pub fn save_first_v2(&self, store: &Store) -> Result<()> {
        let saved = store.kv_get_json::<TimeMs>(FIRST_V2_KEY)?;
        match self.roster.grants.first_v2() {
            Some(first_v2) if saved != Some(first_v2) => {
                store.kv_set_json(FIRST_V2_KEY, &first_v2)?
            }
            None if saved.is_some() => store.kv_delete(FIRST_V2_KEY)?,
            _ => {}
        }
        Ok(())
    }

    /// Adds grants in registration order; see [`Roster::add_grants`].
    pub fn add_grants(&mut self, grants: &[StoredGrant]) -> Result<bool> {
        Ok(self
            .roster
            .add_grants(grants.iter().map(|g| (g.grant.as_str(), g.registered_at))))
    }

    /// Adds revocations whose issuer is known and whose signature verifies.
    /// Returns the clients newly revoked.
    pub fn add_revocations(&mut self, revocations: &[StoredRevocation]) -> Result<Vec<ClientId>> {
        Ok(self.roster.add_revocations(
            revocations
                .iter()
                .map(|r| (r.revocation.as_str(), r.registered_at)),
        ))
    }

    fn check_time(&self, now: TimeMs) -> TimeMs {
        self.roster.check_time(now)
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
            let Ok(payload) = self.roster.grants.verify_stream_key(&key.record, at) else {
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
    ///
    /// The record is checked for reading, not for encrypting: its issuer
    /// must have been a device that may issue, not still be one. A key a
    /// device made before it was revoked still opens what was sealed to it
    /// then; refusing it made a device that joined later drop those events
    /// and count their senders as missing rules (`docs/security.md`, "Stream
    /// keys of a revoked device").
    pub fn unwrap_key(&mut self, record: &StoredStreamKey, wrapped: &str) -> Result<EncKeyPair> {
        let (stream, epoch) = (&record.stream, record.epoch);
        let announced = self
            .roster
            .grants
            .verify_stream_key_to_read(&record.record)?;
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

        // Every app/agent may append to and read its own `ext` stream, so it
        // can stay stateless across restarts (for example, reading its own
        // prior `core/unlock_answer` events) without seeing other clients'
        // `ext` streams.
        add_op(ext_stream.clone(), StreamOp::Append);
        add_op(ext_stream.clone(), StreamOp::Read);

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
                        if grant.kind == ClientKind::Device && !self.roster.is_keeper(client) {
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
                    for stream in self.roster.ext_streams.keys() {
                        add_op(stream.clone(), StreamOp::Read);
                    }
                }
            }
        }

        Ok(streams)
    }

    pub fn grant_summary(&self, grant: &GrantPayload, now: TimeMs) -> GrantSummary {
        self.roster.grant_summary(grant, now)
    }

    pub fn clients(&self, now: TimeMs) -> BTreeMap<ClientId, (GrantPayload, bool)> {
        self.roster.clients(now)
    }

    pub fn facts(&self, now: TimeMs) -> Facts {
        self.roster.facts(now)
    }

    pub fn note_directory(
        &mut self,
        sender: &ClientId,
        directory: &killjoy_model::Directory,
    ) -> bool {
        self.roster.note_directory(sender, directory)
    }

    /// The directory this device publishes: its own `ext` stream, any
    /// non-device `ext` streams known from grants, and all keepers known for
    /// this device's person (active and revoked).
    pub fn directory(&self, now: TimeMs) -> killjoy_model::Directory {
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
                            name: self.roster.name(&client),
                            owner: Some(client.clone()),
                        });
                    }
                }
            }
        }
        killjoy_model::Directory {
            streams: entries,
            keepers: self.roster.keepers_of(&self.person),
        }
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
    use killjoy_crypto::new_person_id;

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
        let person_key = account.person_key().unwrap();
        let grant = |rules: Option<RuleCaps>, at: i64| StoredGrant {
            grant: sign_payload(
                &root,
                &GrantPayload {
                    v: GRANT_VERSION,
                    account: id.clone(),
                    client: agent.client_id().clone(),
                    sign_key: agent.sign_key().to_b64(),
                    enc_key: agent.enc_key().to_b64(),
                    kind: ClientKind::Agent,
                    person: person.clone(),
                    person_key: person_key.clone(),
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
        let person_key = account.person_key().unwrap();
        let grant = |kind: ClientKind, person: PersonId, at: i64| StoredGrant {
            grant: sign_payload(
                &root,
                &GrantPayload {
                    v: GRANT_VERSION,
                    account: id.clone(),
                    client: agent.client_id().clone(),
                    sign_key: agent.sign_key().to_b64(),
                    enc_key: agent.enc_key().to_b64(),
                    kind,
                    person,
                    person_key: person_key.clone(),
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
        assert!(account.unwrap_key(&record, &planted).is_err());
        assert!(account.private.is_empty());

        let right = wrap(&key.pair);
        assert!(account.unwrap_key(&record, &right).is_ok());
        assert!(account
            .private
            .contains_key(&(key.stream.clone(), key.epoch)));
    }

    /// Found on an emulator (2026-12-07): device B rotates the `rules`
    /// stream's key while it is valid, and is later revoked. A device that
    /// loads B's key afterwards must still be able to read what was sealed to
    /// it, or it drops B's events and counts their sender as missing rules.
    /// Encrypting to B's key is another matter: that is judged now.
    #[test]
    fn a_revoked_devices_key_still_reads_what_was_sealed_to_it() {
        let root = Identity::generate();
        let (mut account, _) =
            Account::generate(root.clone(), "root".into(), None, TimeMs(1_000)).unwrap();
        let b = Identity::generate();
        let payload = GrantPayload {
            v: GRANT_VERSION,
            account: account.id.clone(),
            client: b.client_id().clone(),
            sign_key: b.sign_key().to_b64(),
            enc_key: b.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: account.person.clone(),
            person_key: account.person_key().unwrap(),
            streams: device_streams(),
            rules: Some(device_rule_caps()),
            issue: true,
            issued_at: TimeMs(2_000),
            expires_at: None,
            issuer: root.client_id().clone(),
        };
        account
            .add_grants(&[StoredGrant {
                grant: sign_payload(&root, &payload),
                registered_at: TimeMs(2_000),
            }])
            .unwrap();

        // B announces epoch 2 of the rules stream and wraps it to the root.
        let stream = account.stream(StreamClass::Rules, None);
        let pair = EncKeyPair::generate();
        let record = StoredStreamKey {
            stream: stream.clone(),
            epoch: 2,
            record: sign_payload(
                &b,
                &StreamKeyPayload {
                    v: 1,
                    account: account.id.clone(),
                    stream: stream.clone(),
                    epoch: 2,
                    enc_key: pair.public_key().to_b64(),
                    issued_at: TimeMs(3_000),
                    issuer: b.client_id().clone(),
                },
            ),
        };
        let wrapped = wrap_stream_key(
            &pair,
            &stream,
            2,
            account.me(),
            &account.identity.enc_key().clone(),
        )
        .unwrap();

        // The root revokes B at 4 000.
        let revocation = sign_payload(
            &root,
            &killjoy_model::RevocationPayload {
                v: 1,
                account: account.id.clone(),
                client: b.client_id().clone(),
                revoked_at: TimeMs(4_000),
                issuer: root.client_id().clone(),
            },
        );
        account
            .add_revocations(&[StoredRevocation {
                revocation,
                registered_at: TimeMs(4_000),
            }])
            .unwrap();

        // Later, the key is still B's word for epoch 2, and reads it.
        account
            .unwrap_key(&record, &wrapped)
            .expect("a key a revoked device made while valid still reads");
        assert!(account.private.contains_key(&(stream.clone(), 2)));
        // But nothing is sealed to it.
        account.public.remove(&stream);
        account.refresh_public(std::slice::from_ref(&record), TimeMs(5_000));
        assert!(!account.public.contains_key(&stream));
    }
}
