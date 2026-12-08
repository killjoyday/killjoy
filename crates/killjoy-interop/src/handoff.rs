//! Hand-off mode: one account shared between this binary and another
//! implementation of the protocol, such as the TypeScript SDK's tests.
//!
//! Each command does one side's part and leaves a small JSON file for the
//! other side to read:
//!
//!   killjoy-interop handoff create <relay-url> <state-file> [signup-token]
//!       Creates an account as its root device, announces the core streams'
//!       keys and writes a few events. The state file holds the device, so
//!       later commands can act as it.
//!   killjoy-interop handoff admit <relay-url> <state-file> <pairing-code> <spec-json>
//!       Admits the client waiting under the pairing code. The spec is
//!       `{"read":["summary",…],"append":["rules",…],"rules":{…}}`; an app or
//!       agent also gets an `ext` stream of its own. A device gets everything.
//!   killjoy-interop handoff read <relay-url> <state-file> <out-file>
//!       Reads every event as the device, verifying each sender's grant and
//!       signature, and feeds them to the rule engine. Writes what it read
//!       and which rules the engine counts.
//!   killjoy-interop handoff pair-begin <relay-url> <client-file> <kind> <name>
//!       Starts pairing as a new client. Prints the pairing code.
//!   killjoy-interop handoff pair-finish <relay-url> <client-file> <out-file>
//!       Waits for the answer, checks it, reads what the grant allows,
//!       writes an event of its own, and writes what it read and wrote.
//!
//! The files hold private keys of throwaway test accounts. Don't use this
//! against an account that matters.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use killjoy_crypto::{
    b64, decode_event, from_b64, new_account_id, new_event_id, new_ext_stream_id, seal_event,
    sign_grant, sign_payload, unwrap_stream_key, wrap_stream_key, AccountSecret, EncKeyPair,
    EncPublicKey, GrantSet, Identity, PairingSecret, PersonKey, SignPublicKey, Signed,
};
use killjoy_engine::{ClientFacts, Engine, Facts, Now, StreamFacts};
use killjoy_model::{
    AccountId, AddBlockCap, Body, ClientId, ClientKind, CoreEvent, Decoded, EventId, GrantPayload,
    PairingRequest, PairingResponse, PersonId, RuleCaps, StreamClass, StreamId, StreamKeyPayload,
    StreamOp, TimeMs, ALL_STREAMS,
};
use killjoy_sync::{FetchEventsParams, RelayClient, RelayErrorCode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// The first epoch of every stream, as the node numbers them.
const FIRST_EPOCH: u32 = 1;

#[derive(Serialize, Deserialize)]
struct StoredKey {
    epoch: u32,
    /// base64url of the X25519 private key.
    secret: String,
}

/// An event this side wrote, for the other side to look for.
#[derive(Serialize, Deserialize)]
struct Written {
    id: EventId,
    stream: StreamId,
    #[serde(rename = "type")]
    kind: String,
    data: Value,
}

/// The root device of a hand-off account.
#[derive(Serialize, Deserialize)]
struct DeviceState {
    account: AccountId,
    person: PersonId,
    /// The person's public key, which every grant for the person names.
    person_key: String,
    account_secret: String,
    /// base64url of the device's identity.
    identity: String,
    client: ClientId,
    /// Private keys of every stream this device announced, by stream id.
    keys: BTreeMap<String, Vec<StoredKey>>,
    /// The `ext` streams this device created, with their owners.
    ext: BTreeMap<String, ClientId>,
    written: Vec<Written>,
}

/// A client that is pairing.
#[derive(Serialize, Deserialize)]
struct ClientState {
    identity: String,
    code: String,
    kind: ClientKind,
    name: String,
}

#[derive(Deserialize)]
struct AdmitSpec {
    #[serde(default)]
    read: Vec<String>,
    #[serde(default)]
    append: Vec<String>,
    #[serde(default)]
    rules: Option<RuleCaps>,
}

fn read_json<T: for<'de> Deserialize<'de>>(path: &str) -> Result<T> {
    let text = fs::read_to_string(path).with_context(|| format!("read {path}"))?;
    serde_json::from_str(&text).with_context(|| format!("parse {path}"))
}

fn write_json<T: Serialize>(path: &str, value: &T) -> Result<()> {
    let text = serde_json::to_string_pretty(value)?;
    fs::write(path, text).with_context(|| format!("write {path}"))
}

fn load_identity(encoded: &str) -> Result<Arc<Identity>> {
    Ok(Arc::new(Identity::from_bytes(&from_b64(encoded)?)?))
}

fn enc_key_pair(secret_b64: &str) -> Result<EncKeyPair> {
    let bytes: [u8; 32] = from_b64(secret_b64)?
        .try_into()
        .map_err(|_| anyhow!("a stream key is 32 bytes"))?;
    Ok(EncKeyPair::from_bytes(&bytes))
}

fn core_class(name: &str) -> Option<StreamClass> {
    match name {
        "summary" => Some(StreamClass::Summary),
        "rules" => Some(StreamClass::Rules),
        "state" => Some(StreamClass::State),
        _ => None,
    }
}

async fn relay_now(relay: &RelayClient) -> Result<TimeMs> {
    Ok(relay.get_time().await?.now)
}

/// The account's grants as the relay lists them, with every grant's payload.
/// The account's grants as the relay lists them. `first_v2` is a cut-off
/// for version 1 grants handed over in a pairing answer: it is pinned first,
/// and a listing that contradicts it is refused, as a device joining does.
async fn load_grants(
    relay: &RelayClient,
    account: &AccountId,
    roots: &[String],
    first_v2: Option<TimeMs>,
) -> Result<(GrantSet, Vec<GrantPayload>)> {
    let listed = relay.get_grants(account).await?;
    let roots = roots
        .iter()
        .map(|key| SignPublicKey::from_b64(key))
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut set = GrantSet::new(account.clone(), roots);
    if let Some(first_v2) = first_v2 {
        set.pin_first_v2(first_v2);
    }
    let mut payloads = Vec::new();
    for grant in &listed.grants {
        set.add_grant(&grant.grant, grant.registered_at)?;
        payloads.push(Signed::<GrantPayload>::parse(&grant.grant, account)?.payload);
    }
    let disputes = set.take_disputes();
    ensure!(
        first_v2.is_none() || (disputes.is_empty() && set.earliest_version_2() == first_v2),
        "the grant listing contradicts the cut-off in the pairing answer: {disputes:?}"
    );
    for revocation in &listed.revocations {
        set.add_revocation(&revocation.revocation, revocation.registered_at)?;
    }
    Ok((set, payloads))
}

/// Every client holding a valid grant at `now`, with that grant.
fn valid_clients(
    set: &GrantSet,
    payloads: &[GrantPayload],
    now: TimeMs,
) -> BTreeMap<ClientId, GrantPayload> {
    let clients: BTreeSet<&ClientId> = payloads.iter().map(|grant| &grant.client).collect();
    clients
        .into_iter()
        .filter_map(|client| {
            set.grant_at(client, now)
                .map(|grant| (client.clone(), grant.clone()))
        })
        .collect()
}

/// Reads every event the caller may read, checking each sender's grant at the
/// event's `received` time and its signature. Events that fail are listed,
/// not passed on.
async fn read_events(
    relay: &RelayClient,
    account: &AccountId,
    set: &GrantSet,
    keys: &BTreeMap<(StreamId, u32), EncKeyPair>,
) -> Result<(Vec<Decoded>, Vec<Value>)> {
    let mut decoded = Vec::new();
    let mut skipped = Vec::new();
    let mut after = 0;
    loop {
        let page = relay
            .fetch_events(
                account,
                &FetchEventsParams {
                    after,
                    limit: Some(500),
                    streams: Vec::new(),
                },
            )
            .await?;
        for envelope in &page.events {
            let received = envelope.received.unwrap_or(TimeMs(0));
            let result = (|| -> Result<Decoded> {
                set.verify_event(envelope, received)?;
                let sender_key = set
                    .sign_key(&envelope.sender)
                    .ok_or_else(|| anyhow!("sender has no grant"))?;
                let key = keys
                    .get(&(envelope.stream.clone(), envelope.epoch))
                    .ok_or_else(|| anyhow!("no key for epoch {}", envelope.epoch))?;
                let event = decode_event(envelope, &sender_key, key)?;
                // A core event must be one the model accepts.
                CoreEvent::from_body(&event.body)?;
                Ok(event)
            })();
            match result {
                Ok(event) => decoded.push(event),
                Err(error) => skipped.push(json!({
                    "id": envelope.id,
                    "stream": envelope.stream,
                    "sender": envelope.sender,
                    "error": format!("{error:#}"),
                })),
            }
        }
        after = page.next;
        if !page.more {
            return Ok((decoded, skipped));
        }
    }
}

fn event_json(event: &Decoded) -> Value {
    json!({
        "id": event.id,
        "stream": event.stream,
        "sender": event.sender,
        "seq": event.seq,
        "received": event.received,
        "type": event.body.kind,
        "time": event.body.time,
        "data": event.body.data,
    })
}

struct Device {
    state: DeviceState,
    identity: Arc<Identity>,
    secret: AccountSecret,
    relay: RelayClient,
}

impl Device {
    fn open(relay_url: &str, path: &str) -> Result<Self> {
        let state: DeviceState = read_json(path)?;
        let identity = load_identity(&state.identity)?;
        let secret = AccountSecret::from_b64(&state.account_secret)?;
        let relay = RelayClient::new(relay_url, identity.clone())?;
        Ok(Self {
            state,
            identity,
            secret,
            relay,
        })
    }

    fn roots(&self) -> Vec<String> {
        vec![self.identity.sign_key().to_b64()]
    }

    fn stream(&self, class: StreamClass) -> StreamId {
        let owner = (class == StreamClass::Detail).then(|| self.identity.client_id());
        self.secret.stream_id(class, owner)
    }

    fn keys(&self) -> Result<BTreeMap<(StreamId, u32), EncKeyPair>> {
        let mut keys = BTreeMap::new();
        for (stream, epochs) in &self.state.keys {
            for key in epochs {
                keys.insert(
                    (StreamId::parse(stream.clone())?, key.epoch),
                    enc_key_pair(&key.secret)?,
                );
            }
        }
        Ok(keys)
    }

    fn latest_key(&self, stream: &StreamId) -> Result<(u32, EncKeyPair)> {
        let key = self
            .state
            .keys
            .get(stream.as_str())
            .and_then(|epochs| epochs.last())
            .ok_or_else(|| anyhow!("no key for stream {stream}"))?;
        Ok((key.epoch, enc_key_pair(&key.secret)?))
    }

    /// Announces the first epoch of `stream` and wraps it to this device and
    /// to `readers`.
    async fn announce(
        &mut self,
        stream: &StreamId,
        readers: &[(ClientId, EncPublicKey)],
    ) -> Result<()> {
        let key = EncKeyPair::generate();
        let record = sign_payload(
            &self.identity,
            &StreamKeyPayload {
                v: 1,
                account: self.state.account.clone(),
                stream: stream.clone(),
                epoch: FIRST_EPOCH,
                enc_key: key.public_key().to_b64(),
                issued_at: relay_now(&self.relay).await?,
                issuer: self.identity.client_id().clone(),
            },
        );
        self.relay
            .put_stream_key(&self.state.account, stream, FIRST_EPOCH, &record)
            .await?;
        let me = (
            self.identity.client_id().clone(),
            self.identity.enc_key().clone(),
        );
        for (reader, reader_key) in readers.iter().chain([&me]) {
            let wrapped = wrap_stream_key(&key, stream, FIRST_EPOCH, reader, reader_key)?;
            self.relay
                .put_wrapped_key(&self.state.account, stream, FIRST_EPOCH, reader, &wrapped)
                .await?;
        }
        self.state.keys.insert(
            stream.to_string(),
            vec![StoredKey {
                epoch: FIRST_EPOCH,
                secret: b64(&key.to_bytes()[..]),
            }],
        );
        Ok(())
    }

    async fn publish(
        &mut self,
        stream: &StreamId,
        kind: &str,
        data: Value,
        slot: Option<&str>,
    ) -> Result<()> {
        let now = relay_now(&self.relay).await?;
        let body = Body {
            kind: kind.to_owned(),
            time: now,
            data: data.clone(),
        };
        // What this side writes must be valid by its own model.
        CoreEvent::from_body(&body)?;
        let (epoch, key) = self.latest_key(stream)?;
        let envelope = seal_event(
            &self.identity,
            stream,
            epoch,
            key.public_key(),
            new_event_id(now),
            slot,
            &body,
        )?;
        let response = self
            .relay
            .append_events(&self.state.account, std::slice::from_ref(&envelope))
            .await?;
        ensure!(
            response.rejected.is_empty(),
            "relay rejected {kind}: {:?}",
            response.rejected
        );
        self.state.written.push(Written {
            id: envelope.id,
            stream: stream.clone(),
            kind: kind.to_owned(),
            data,
        });
        Ok(())
    }
}

async fn create(relay_url: &str, path: &str, signup_token: Option<&str>) -> Result<()> {
    let identity = Arc::new(Identity::generate());
    let relay = RelayClient::new(relay_url, identity.clone())?;
    let account = new_account_id();
    let person_key = PersonKey::generate();
    let person = person_key.person_id();
    let secret = AccountSecret::generate();
    let root = sign_grant(
        &identity,
        &GrantPayload {
            v: 2,
            account: account.clone(),
            client: identity.client_id().clone(),
            sign_key: identity.sign_key().to_b64(),
            enc_key: identity.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: person.clone(),
            person_key: Some(person_key.public_key().to_b64()),
            streams: [(
                ALL_STREAMS.to_owned(),
                vec![StreamOp::Append, StreamOp::Read],
            )]
            .into(),
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: None,
                }),
                add_allow: true,
                retire: true,
            }),
            issue: true,
            issued_at: relay_now(&relay).await?,
            expires_at: None,
            issuer: identity.client_id().clone(),
        },
        Some(&person_key),
    );
    relay.create_account(&account, &root, signup_token).await?;

    let mut device = Device {
        state: DeviceState {
            account,
            person: person.clone(),
            person_key: person_key.public_key().to_b64(),
            account_secret: secret.to_b64().to_string(),
            identity: b64(&identity.to_bytes()[..]),
            client: identity.client_id().clone(),
            keys: BTreeMap::new(),
            ext: BTreeMap::new(),
            written: Vec::new(),
        },
        identity,
        secret,
        relay,
    };
    let summary = device.stream(StreamClass::Summary);
    let rules = device.stream(StreamClass::Rules);
    let state = device.stream(StreamClass::State);
    let detail = device.stream(StreamClass::Detail);
    for stream in [&summary, &rules, &state, &detail] {
        device.announce(stream, &[]).await?;
    }

    let total = |category: &str, seconds: u32| json!({ "day": "2026-12-06", "category": category, "seconds": seconds });
    device
        .publish(
            &summary,
            "core/total",
            total("video", 600),
            Some("total/2026-12-06/c/video"),
        )
        .await?;
    device
        .publish(
            &summary,
            "core/total",
            total("social", 300),
            Some("total/2026-12-06/c/social"),
        )
        .await?;
    // Replaces the first one through its slot.
    device
        .publish(
            &summary,
            "core/total",
            total("video", 5400),
            Some("total/2026-12-06/c/video"),
        )
        .await?;
    device.state.written.remove(0);
    device
        .publish(
            &detail,
            "core/usage",
            json!({ "seconds": 90, "app": "org.example.video", "category": "video" }),
            None,
        )
        .await?;
    let clock = relay_now(&device.relay).await?;
    device
        .publish(
            &state,
            "core/heartbeat",
            json!({ "version": 1, "clock": clock, "platform": "interop" }),
            Some("heartbeat"),
        )
        .await?;
    device
        .publish(
            &rules,
            "core/rule",
            json!({
                "id": killjoy_crypto::new_rule_id(),
                "kind": "block",
                "owner": person,
                "subject": person,
                "name": "The device's own block",
                "target": { "any": [{ "category": "social" }] },
                "action": [{ "do": "block" }],
            }),
            None,
        )
        .await?;
    write_json(path, &device.state)?;
    println!("created {}", device.state.account);
    Ok(())
}

async fn admit(relay_url: &str, path: &str, code: &str, spec: &str) -> Result<()> {
    let mut device = Device::open(relay_url, path)?;
    let spec: AdmitSpec = serde_json::from_str(spec).context("parse the admit spec")?;
    let pairing = PairingSecret::from_code(code)?;
    let sealed = device.relay.get_pairing_request(&pairing.id()).await?;
    let request: PairingRequest = pairing.open_request(&sealed.data)?;
    let sign_key = SignPublicKey::from_b64(&request.sign_key)?;
    let enc_key = EncPublicKey::from_b64(&request.enc_key)?;
    let client = sign_key.client_id();
    let is_device = request.kind == ClientKind::Device;

    let mut streams: BTreeMap<String, Vec<StreamOp>> = BTreeMap::new();
    let mut own = None;
    if is_device {
        streams.insert(
            ALL_STREAMS.to_owned(),
            vec![StreamOp::Append, StreamOp::Read],
        );
    } else {
        let ext = new_ext_stream_id();
        streams.insert(ext.to_string(), vec![StreamOp::Append, StreamOp::Read]);
        own = Some(ext);
        for (names, op) in [
            (&spec.append, StreamOp::Append),
            (&spec.read, StreamOp::Read),
        ] {
            for name in names {
                let stream = match name.as_str() {
                    "detail" => device.stream(StreamClass::Detail),
                    other => device.stream(
                        core_class(other).ok_or_else(|| anyhow!("unknown stream class {other}"))?,
                    ),
                };
                streams.entry(stream.to_string()).or_default().push(op);
            }
        }
    }
    let rules = if is_device {
        Some(RuleCaps {
            add_block: Some(AddBlockCap {
                max_retire_ms: None,
            }),
            add_allow: true,
            retire: true,
        })
    } else {
        spec.rules
    };
    let grant = sign_payload(
        &device.identity,
        &GrantPayload {
            v: 2,
            account: device.state.account.clone(),
            client: client.clone(),
            sign_key: request.sign_key.clone(),
            enc_key: request.enc_key.clone(),
            kind: request.kind,
            person: device.state.person.clone(),
            person_key: Some(device.state.person_key.clone()),
            streams: streams.clone(),
            rules,
            issue: is_device,
            issued_at: relay_now(&device.relay).await?,
            expires_at: None,
            issuer: device.identity.client_id().clone(),
        },
    );
    device
        .relay
        .register_grant(&device.state.account, &grant)
        .await?;

    if let Some(ext) = &own {
        device
            .announce(ext, &[(client.clone(), enc_key.clone())])
            .await?;
        device.state.ext.insert(ext.to_string(), client.clone());
        let entries: Vec<Value> = device
            .state
            .ext
            .iter()
            .map(|(stream, owner)| json!({ "stream": stream, "class": "ext", "owner": owner }))
            .collect();
        let state = device.stream(StreamClass::State);
        device
            .publish(
                &state,
                "core/directory",
                json!({ "streams": entries }),
                Some("directory"),
            )
            .await?;
    }
    // Wrap every key the grant lets the client read.
    for ((stream, epoch), key) in device.keys()? {
        let readable = streams.iter().any(|(name, ops)| {
            (name == ALL_STREAMS || name == stream.as_str()) && ops.contains(&StreamOp::Read)
        });
        if readable && Some(&stream) != own.as_ref() {
            let wrapped = wrap_stream_key(&key, &stream, epoch, &client, &enc_key)?;
            device
                .relay
                .put_wrapped_key(&device.state.account, &stream, epoch, &client, &wrapped)
                .await?;
        }
    }
    // This device made the account, so its root grant is the account's
    // first version 2 grant, which the relay can't leave out of its listing.
    let (set, _) = load_grants(&device.relay, &device.state.account, &device.roots(), None).await?;
    let response = pairing.seal_response(&PairingResponse {
        relay: relay_url.to_owned(),
        account: device.state.account.clone(),
        person: device.state.person.clone(),
        grant,
        roots: device.roots(),
        account_secret: device.state.account_secret.clone(),
        ext_stream: own.clone(),
        first_v2: set.first_v2(),
    });
    device
        .relay
        .put_pairing_response(&pairing.id(), &response)
        .await?;
    write_json(path, &device.state)?;
    println!("admitted {client}");
    Ok(())
}

async fn read(relay_url: &str, path: &str, out: &str) -> Result<()> {
    let device = Device::open(relay_url, path)?;
    let account = &device.state.account;
    let now = relay_now(&device.relay).await?;
    let (set, payloads) = load_grants(&device.relay, account, &device.roots(), None).await?;
    let (events, skipped) = read_events(&device.relay, account, &set, &device.keys()?).await?;

    // What the engine can't learn from events: who the clients are and which
    // stream is which.
    let mut facts = Facts::new(device.identity.client_id().clone());
    facts.consent_from = set.first_v2().unwrap_or(killjoy_model::TimeMs(i64::MAX));
    for (client, grant) in valid_clients(&set, &payloads, now) {
        if grant.kind == ClientKind::Device {
            facts.streams.insert(
                device.secret.stream_id(StreamClass::Detail, Some(&client)),
                StreamFacts {
                    class: StreamClass::Detail,
                    owner: Some(client.clone()),
                },
            );
        }
        facts.clients.insert(
            client,
            ClientFacts::new(grant.kind, grant.person, grant.rules),
        );
    }
    for class in [StreamClass::Summary, StreamClass::Rules, StreamClass::State] {
        facts
            .streams
            .insert(device.stream(class), StreamFacts { class, owner: None });
    }
    for (stream, owner) in &device.state.ext {
        facts.streams.insert(
            StreamId::parse(stream.clone())?,
            StreamFacts {
                class: StreamClass::Ext,
                owner: Some(owner.clone()),
            },
        );
    }
    let mut engine = Engine::new();
    for event in &events {
        engine.apply(event);
    }
    let rules: Vec<Value> = engine
        .rules(
            &facts,
            &Now {
                time: now,
                zone: "UTC".to_owned(),
                last_heard: Some(now),
            },
        )
        .into_iter()
        .map(|state| {
            json!({
                "id": state.rule.id,
                "event": state.event,
                "unreadable": state.unreadable,
                "applies_here": state.applies_here,
                "retire_delay_ms": state.rule.retire.delay_ms,
            })
        })
        .collect();
    write_json(
        out,
        &json!({
            "events": events.iter().map(event_json).collect::<Vec<_>>(),
            "skipped": skipped,
            "rules": rules,
        }),
    )?;
    println!("read {} events, {} rules count", events.len(), rules.len());
    Ok(())
}

async fn pair_begin(relay_url: &str, path: &str, kind: &str, name: &str) -> Result<()> {
    let kind: ClientKind =
        serde_json::from_value(json!(kind)).context("kind is device, app or agent")?;
    let identity = Arc::new(Identity::generate());
    let relay = RelayClient::new(relay_url, identity.clone())?;
    let pairing = PairingSecret::generate();
    let request = pairing.seal_request(&PairingRequest {
        sign_key: identity.sign_key().to_b64(),
        enc_key: identity.enc_key().to_b64(),
        name: name.to_owned(),
        kind,
    });
    relay.put_pairing_request(&pairing.id(), &request).await?;
    write_json(
        path,
        &ClientState {
            identity: b64(&identity.to_bytes()[..]),
            code: pairing.code().to_string(),
            kind,
            name: name.to_owned(),
        },
    )?;
    // The last line of output is the code, for the caller to pass on.
    println!("{}", *pairing.code());
    Ok(())
}

async fn pair_finish(relay_url: &str, path: &str, out: &str) -> Result<()> {
    let state: ClientState = read_json(path)?;
    let identity = load_identity(&state.identity)?;
    let me = identity.client_id().clone();
    let relay = RelayClient::new(relay_url, identity.clone())?;
    let pairing = PairingSecret::from_code(&state.code)?;

    let mut sealed = None;
    for _ in 0..240 {
        match relay.get_pairing_response(&pairing.id()).await {
            Ok(response) => {
                sealed = Some(response.data);
                break;
            }
            Err(error) if error.relay_code() == Some(RelayErrorCode::NotFound) => {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Err(error) => return Err(error.into()),
        }
    }
    let sealed = sealed.ok_or_else(|| anyhow!("no device answered the pairing"))?;
    let response = pairing.open_response(&sealed)?;
    let account = response.account.clone();
    let own = Signed::<GrantPayload>::parse(&response.grant, &account)?.payload;
    ensure!(
        own.client == me,
        "the answer carries a grant for another client"
    );
    ensure!(
        own.sign_key == identity.sign_key().to_b64() && own.enc_key == identity.enc_key().to_b64(),
        "the answer's grant names other keys"
    );
    let secret = AccountSecret::from_b64(&response.account_secret)?;
    let ext_stream = response.ext_stream.clone();

    // The roots come from the pairing answer, never from the relay.
    let now = relay_now(&relay).await?;
    let (set, payloads) = load_grants(&relay, &account, &response.roots, response.first_v2).await?;
    let grant = set
        .grant_at(&me, now)
        .ok_or_else(|| anyhow!("this client's grant is not valid"))?
        .clone();

    let mut publics: BTreeMap<StreamId, (u32, EncPublicKey)> = BTreeMap::new();
    let mut keys = BTreeMap::new();
    for record in relay.list_streams(&account).await?.streams {
        let payload = set.verify_stream_key(&record.record, now)?;
        ensure!(
            payload.stream == record.stream && payload.epoch == record.epoch,
            "a key record is listed under another stream or epoch"
        );
        let public = EncPublicKey::from_b64(&payload.enc_key)?;
        if publics
            .get(&record.stream)
            .is_none_or(|(epoch, _)| *epoch < record.epoch)
        {
            publics.insert(record.stream.clone(), (record.epoch, public.clone()));
        }
        if grant.allows(&record.stream, StreamOp::Read) {
            let wrapped = relay
                .get_wrapped_key(&account, &record.stream, record.epoch, &me)
                .await
                .with_context(|| {
                    format!("wrapped key of {} epoch {}", record.stream, record.epoch)
                })?;
            let key = unwrap_stream_key(&identity, &wrapped.wrapped, &record.stream, record.epoch)?;
            ensure!(
                key.public_key().to_bytes() == public.to_bytes(),
                "a wrapped key is not the announced one"
            );
            keys.insert((record.stream, record.epoch), key);
        }
    }
    let (events, skipped) = read_events(&relay, &account, &set, &keys).await?;

    // Write something of this client's own.
    let mut written = Vec::new();
    let mut publish = async |stream: &StreamId,
                             key: &EncPublicKey,
                             epoch: u32,
                             kind: &str,
                             data: Value|
           -> Result<()> {
        let now = relay_now(&relay).await?;
        let body = Body {
            kind: kind.to_owned(),
            time: now,
            data: data.clone(),
        };
        CoreEvent::from_body(&body)?;
        let envelope = seal_event(
            &identity,
            stream,
            epoch,
            key,
            new_event_id(now),
            None,
            &body,
        )?;
        let response = relay
            .append_events(&account, std::slice::from_ref(&envelope))
            .await?;
        ensure!(
            response.rejected.is_empty(),
            "relay rejected {kind}: {:?}",
            response.rejected
        );
        written.push(Written {
            id: envelope.id,
            stream: stream.clone(),
            kind: kind.to_owned(),
            data,
        });
        Ok(())
    };
    if grant.kind == ClientKind::Device {
        // A device announces its own detail stream, readable by every device.
        let detail = secret.stream_id(StreamClass::Detail, Some(&me));
        let key = EncKeyPair::generate();
        let record = sign_payload(
            &identity,
            &StreamKeyPayload {
                v: 1,
                account: account.clone(),
                stream: detail.clone(),
                epoch: FIRST_EPOCH,
                enc_key: key.public_key().to_b64(),
                issued_at: now,
                issuer: me.clone(),
            },
        );
        relay
            .put_stream_key(&account, &detail, FIRST_EPOCH, &record)
            .await?;
        for (client, other) in valid_clients(&set, &payloads, now) {
            if other.kind == ClientKind::Device {
                let reader_key = EncPublicKey::from_b64(&other.enc_key)?;
                let wrapped = wrap_stream_key(&key, &detail, FIRST_EPOCH, &client, &reader_key)?;
                relay
                    .put_wrapped_key(&account, &detail, FIRST_EPOCH, &client, &wrapped)
                    .await?;
            }
        }
        publish(
            &detail,
            key.public_key(),
            FIRST_EPOCH,
            "core/usage",
            json!({ "seconds": 45, "app": "org.example.rust", "category": "work" }),
        )
        .await?;
        let summary = secret.stream_id(StreamClass::Summary, None);
        let (epoch, public) = publics
            .get(&summary)
            .ok_or_else(|| anyhow!("the summary stream has no key"))?;
        publish(
            &summary,
            public,
            *epoch,
            "core/total",
            json!({ "day": "2026-12-06", "category": "work", "seconds": 45 }),
        )
        .await?;
    } else {
        // An app or agent writes to the stream the pairing answer named as
        // its own, which its grant must let it append to.
        let own = ext_stream
            .clone()
            .filter(|stream| grant.allows(stream, StreamOp::Append))
            .ok_or_else(|| anyhow!("the pairing answer gives this client no stream of its own"))?;
        let (epoch, public) = publics
            .get(&own)
            .ok_or_else(|| anyhow!("this client's stream has no key"))?;
        publish(
            &own,
            public,
            *epoch,
            "app.rust/hello",
            json!({ "from": state.name, "n": 1 }),
        )
        .await?;
    }

    write_json(
        out,
        &json!({
            "client": me,
            "grant": grant,
            "events": events.iter().map(event_json).collect::<Vec<_>>(),
            "skipped": skipped,
            "written": written,
        }),
    )?;
    println!("joined {account} as {me}; read {} events", events.len());
    Ok(())
}

pub async fn run(args: &[String]) -> Result<()> {
    let arg = |index: usize| -> Result<&str> {
        args.get(index)
            .map(String::as_str)
            .ok_or_else(|| anyhow!("missing argument; see the top of handoff.rs for usage"))
    };
    match arg(0)? {
        "create" => create(arg(1)?, arg(2)?, args.get(3).map(String::as_str)).await,
        "admit" => admit(arg(1)?, arg(2)?, arg(3)?, arg(4)?).await,
        "read" => read(arg(1)?, arg(2)?, arg(3)?).await,
        "pair-begin" => pair_begin(arg(1)?, arg(2)?, arg(3)?, arg(4)?).await,
        "pair-finish" => pair_finish(arg(1)?, arg(2)?, arg(3)?).await,
        other => bail!("unknown hand-off command {other}"),
    }
}
