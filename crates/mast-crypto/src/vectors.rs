//! Generates the test vectors in `testdata/vectors/` from fixed seeds and
//! checks that the files on disk match. Regenerate them with
//! `MAST_UPDATE_VECTORS=1 cargo test -p mast-crypto vectors` (local cargo: a
//! remote build doesn't bring files back). `testdata/vectors/README.md`
//! describes each file.

use std::convert::Infallible;
use std::path::PathBuf;

use hpke::rand_core::{TryCryptoRng, TryRng};
use mast_model::{
    signed_input, stream_id_input, AccountId, Action, AddBlockCap, Aggregate, Attestation, Body,
    Cancel, Capabilities, ClientId, ClientKind, Cmp, Condition, Context, ContextIs, Contribution,
    CoreEvent, Directory, DirectoryEntry, Envelope, EventId, Exit, GrantPayload, Heartbeat, Label,
    Mapping, MappingOp, Matcher, Notification, PairingRequest, PairingResponse, PersonId, Proposal,
    Receipt, ReceiptKind, Report, Retire, RetireTerms, RevocationPayload, Rule, RuleCaps, RuleId,
    RuleKind, RuleTime, Schedule, Scope, Session, SessionCause, SessionKind, Silence,
    SilencePolicy, Snapshot, Source, StreamClass, StreamId, StreamKeyPayload, StreamOp, Target,
    TimeMs, Total, Usage, Window, Zone, ALL_STREAMS, SLOT_CONTEXT,
};
use serde::Serialize;
use serde_json::{json, Value};

use crate::encoding::{b64, from_b64, hkdf32, sha256, sha256_b64};
use crate::event::{decode_event, seal_event_with};
use crate::ids::ulid;
use crate::keys::{AccountSecret, EncKeyPair, Identity, SignPublicKey};
use crate::pairing::PairingSecret;
use crate::request::{sign_request, verify_websocket_request};
use crate::signed::{sign_payload, SignedPayload};
use crate::stream_key::{unwrap_stream_key, wrap_stream_key_with};
use crate::GrantSet;

/// 1 December 2026, 04:40 UTC: the base of every time in the vectors.
const T0: i64 = 1_796_100_000_000;

/// Hands out fixed bytes as randomness, so HPKE's ephemeral key is
/// reproducible: the hpke crate derives it with `DeriveKeyPair(ikm_e)` from
/// the first 32 bytes it draws.
struct FixedRng(Vec<u8>);

impl TryRng for FixedRng {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut bytes = [0; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut bytes = [0; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, dst: &mut [u8]) -> Result<(), Infallible> {
        let taken: Vec<u8> = self.0.drain(..dst.len()).collect();
        dst.copy_from_slice(&taken);
        Ok(())
    }
}

impl TryCryptoRng for FixedRng {}

fn seed(label: &str) -> [u8; 32] {
    sha256(format!("mast test vector: {label}").as_bytes())
}

/// A deterministic identity and its description.
fn identity(label: &str) -> (Identity, Value) {
    let (sign_seed, enc_secret) = (
        seed(&format!("{label}/sign")),
        seed(&format!("{label}/enc")),
    );
    let identity = Identity::from_seeds(&sign_seed, &enc_secret);
    let value = json!({
        "sign_seed": b64(&sign_seed),
        "enc_secret": b64(&enc_secret),
        "sign_key": identity.sign_key().to_b64(),
        "enc_key": identity.enc_key().to_b64(),
        "client": identity.client_id(),
    });
    (identity, value)
}

fn stream_key(label: &str) -> (EncKeyPair, Value) {
    let secret = seed(label);
    let key = EncKeyPair::from_bytes(&secret);
    let value = json!({ "secret": b64(&secret), "public": key.public_key().to_b64() });
    (key, value)
}

fn id<T>(make: fn(String) -> T, prefix: &str, label: &str) -> T {
    make(format!("{prefix}{}", crate::base32(&seed(label)[..16])))
}

/// A signed value with everything needed to verify it without a private key.
fn signed<T: SignedPayload>(issuer: &Identity, payload: &T) -> Value {
    let value = sign_payload(issuer, payload);
    let (payload_b64, sig) = value.split_once('.').expect("signed values have a dot");
    json!({
        "payload": payload,
        "payload_b64": payload_b64,
        "signing_input": signed_input(T::CONTEXT, payload_b64),
        "sig": sig,
        "signer_key": issuer.sign_key().to_b64(),
        "value": value,
    })
}

fn json_string(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("plain data serializes")
}

fn event() -> Value {
    let (sender, sender_value) = identity("event sender");
    let (key, key_value) = stream_key("event stream key");
    let stream =
        AccountSecret::from_bytes(seed("account secret")).stream_id(StreamClass::State, None);
    let id = ulid(
        TimeMs(T0),
        seed("event id")[..10].try_into().expect("10 bytes"),
    );
    let body = Body {
        kind: "core/heartbeat".into(),
        time: TimeMs(T0 - 2_000),
        data: json!({ "version": "0.1.0", "clock": T0 - 2_000 }),
    };
    let ikm_e = seed("event ikm_e");
    let envelope = seal_event_with(
        &sender,
        &stream,
        1,
        key.public_key(),
        id,
        Some("heartbeat"),
        &body,
        &mut FixedRng(ikm_e.to_vec()),
    )
    .expect("sealing to a valid key works");
    assert_eq!(
        decode_event(&envelope, sender.sign_key(), &key)
            .expect("the vector decodes")
            .body,
        body
    );
    let raw_body = from_b64(&envelope.body).expect("own encoding");
    let body_sha256 = sha256_b64(&raw_body);
    json!({
        "sender": sender_value,
        "stream_key": key_value,
        "slot_key": "heartbeat",
        "plaintext": json_string(&body),
        "aad": Envelope::aad(&envelope.id, &envelope.stream, &envelope.sender, envelope.epoch, envelope.slot.as_deref()),
        "ikm_e": b64(&ikm_e),
        "body_sha256": body_sha256,
        "signing_input": envelope.signing_input(&body_sha256),
        "sig": envelope.sig,
        "signer_key": sender.sign_key().to_b64(),
        "envelope": envelope,
    })
}

fn grants() -> Value {
    let account: AccountId = id(AccountId::new_unchecked, "a_", "account");
    let person: PersonId = id(PersonId::new_unchecked, "p_", "person");
    let (root, root_value) = identity("root");
    let (device, device_value) = identity("device");
    let (app, app_value) = identity("app");
    let (late_app, late_app_value) = identity("late app");
    let ext: StreamId = id(StreamId::new_unchecked, "s_", "app stream");

    let grant = |subject: &Identity, issuer: &Identity, kind, issued_at| GrantPayload {
        v: 1,
        account: account.clone(),
        client: subject.client_id().clone(),
        sign_key: subject.sign_key().to_b64(),
        enc_key: subject.enc_key().to_b64(),
        kind,
        person: person.clone(),
        name: String::new(),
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
        issued_at: TimeMs(issued_at),
        expires_at: None,
        issuer: issuer.client_id().clone(),
    };
    let root_grant = GrantPayload {
        name: "Laptop".into(),
        ..grant(&root, &root, ClientKind::Device, T0)
    };
    let device_grant = GrantPayload {
        name: "Pixel 9".into(),
        ..grant(&device, &root, ClientKind::Device, T0 + 1_000)
    };
    let app_grant = |subject: &Identity, name: &str, issued_at| GrantPayload {
        name: name.into(),
        streams: [(ext.as_str().to_owned(), vec![StreamOp::Append])].into(),
        rules: None,
        issue: false,
        expires_at: Some(TimeMs(T0 + 365 * TimeMs::DAY)),
        ..grant(subject, &device, ClientKind::App, issued_at)
    };
    let revocation = RevocationPayload {
        v: 1,
        account: account.clone(),
        client: device.client_id().clone(),
        revoked_at: TimeMs(T0 + 10_000),
        issuer: root.client_id().clone(),
    };

    let grants = [
        ("root", &root, root_grant, T0),
        ("device", &root, device_grant, T0 + 1_000),
        (
            "app",
            &device,
            app_grant(&app, "Focus timer", T0 + 2_000),
            T0 + 2_000,
        ),
        // Claims an issue time before the revocation, but was registered after it.
        (
            "late_app",
            &device,
            app_grant(&late_app, "Late app", T0 + 5_000),
            T0 + 20_000,
        ),
    ];
    let revocations = [("device", &root, revocation, T0 + 10_500)];

    let mut set = GrantSet::new(account.clone(), vec![*root.sign_key()]);
    let mut grant_values = Vec::new();
    for (label, issuer, payload, registered_at) in &grants {
        let mut value = signed(issuer, payload);
        set.add_grant(
            value["value"].as_str().expect("string"),
            TimeMs(*registered_at),
        )
        .expect("vector grants are well formed");
        value["label"] = json!(label);
        value["registered_at"] = json!(registered_at);
        grant_values.push(value);
    }
    let mut revocation_values = Vec::new();
    for (label, issuer, payload, registered_at) in &revocations {
        let mut value = signed(issuer, payload);
        set.add_revocation(
            value["value"].as_str().expect("string"),
            TimeMs(*registered_at),
        )
        .expect("vector revocations are well formed");
        value["label"] = json!(label);
        value["registered_at"] = json!(registered_at);
        revocation_values.push(value);
    }

    let checks = [
        ("root", root.client_id(), T0, true),
        ("device", device.client_id(), T0 + 999, false),
        // The revocation says `revoked_at` T0 + 10 s; what counts is when the
        // relay registered it, half a second later.
        ("device", device.client_id(), T0 + 10_000, true),
        ("device", device.client_id(), T0 + 10_499, true),
        ("device", device.client_id(), T0 + 10_500, false),
        ("app", app.client_id(), T0 + 30_000, true),
        ("late_app", late_app.client_id(), T0 + 30_000, false),
    ]
    .map(|(label, client, at, valid): (&str, &ClientId, i64, bool)| {
        assert_eq!(
            set.grant_at(client, TimeMs(at)).is_some(),
            valid,
            "{label} at {at}"
        );
        json!({ "label": label, "client": client, "at": at, "valid": valid })
    });

    json!({
        "account": account,
        "roots": [root.sign_key().to_b64()],
        "clients": {
            "root": root_value,
            "device": device_value,
            "app": app_value,
            "late_app": late_app_value,
        },
        "grants": grant_values,
        "revocations": revocation_values,
        "checks": checks,
    })
}

fn request() -> Value {
    let (client, client_value) = identity("request client");
    let account: AccountId = id(AccountId::new_unchecked, "a_", "account");
    let requests = [
        (
            "GET",
            format!("/v1/accounts/{account}/events?after=41&limit=100"),
            String::new(),
        ),
        (
            "POST",
            format!("/v1/accounts/{account}/revocations"),
            r#"{"revocation":"e30.AA"}"#.to_owned(),
        ),
    ]
    .map(|(method, path, body)| {
        let time = TimeMs(T0 + 60_000);
        let auth = sign_request(&client, method, &path, time, body.as_bytes());
        let body_sha256 = sha256_b64(body.as_bytes());
        json!({
            "method": method,
            "path_and_query": path,
            "time": time,
            "body": body,
            "body_sha256": body_sha256,
            "signing_input": mast_model::request_signing_input(method, &path, time, &body_sha256),
            "sig": auth.signature,
            "signer_key": client.sign_key().to_b64(),
            "headers": auth
                .headers()
                .into_iter()
                .map(|(name, value)| (name.to_owned(), Value::from(value)))
                .collect::<serde_json::Map<_, _>>(),
        })
    });
    let websocket_requests = [
        format!("/v1/accounts/{account}/subscribe?after=5"),
        format!("/v1/accounts/{account}/subscribe"),
    ]
    .map(|path| {
        let time = TimeMs(T0 + 60_000);
        let auth = sign_request(&client, "GET", &path, time, b"");
        let sent_path_and_query = auth.append_query(&path);
        assert_eq!(
            verify_websocket_request(&sent_path_and_query, client.sign_key(), time)
                .expect("websocket vector verifies"),
            path
        );
        let body_sha256 = sha256_b64(b"");
        json!({
            "method": "GET",
            "path_and_query": path,
            "sent_path_and_query": sent_path_and_query,
            "time": time,
            "body": "",
            "body_sha256": body_sha256,
            "signing_input": mast_model::request_signing_input("GET", &path, time, &body_sha256),
            "sig": auth.signature,
            "signer_key": client.sign_key().to_b64(),
            "query": auth
                .query_params()
                .into_iter()
                .map(|(name, value)| (name.to_owned(), Value::from(value)))
                .collect::<serde_json::Map<_, _>>(),
        })
    });
    json!({
        "client": client_value,
        "requests": requests,
        "websocket_requests": websocket_requests,
    })
}

fn stream_keys() -> Value {
    let account: AccountId = id(AccountId::new_unchecked, "a_", "account");
    let (issuer, issuer_value) = identity("device");
    let (reader, reader_value) = identity("app");
    let (key, key_value) = stream_key("rules stream key epoch 2");
    let stream =
        AccountSecret::from_bytes(seed("account secret")).stream_id(StreamClass::Rules, None);
    let epoch = 2;
    let record = signed(
        &issuer,
        &StreamKeyPayload {
            v: 1,
            account: account.clone(),
            stream: stream.clone(),
            epoch,
            enc_key: key.public_key().to_b64(),
            issued_at: TimeMs(T0 + 3_000),
            issuer: issuer.client_id().clone(),
        },
    );
    let ikm_e = seed("keywrap ikm_e");
    let wrapped = wrap_stream_key_with(
        &key,
        &stream,
        epoch,
        reader.client_id(),
        reader.enc_key(),
        &mut FixedRng(ikm_e.to_vec()),
    )
    .expect("wrapping to a valid key works");
    let unwrapped =
        unwrap_stream_key(&reader, &wrapped, &stream, epoch).expect("the vector unwraps");
    assert_eq!(unwrapped.public_key(), key.public_key());
    json!({
        "account": account,
        "stream": stream,
        "epoch": epoch,
        "issuer": issuer_value,
        "stream_key": key_value,
        "record": record,
        "reader": reader_value,
        "wrap": {
            "info": mast_model::KEYWRAP_CONTEXT,
            "aad": mast_model::keywrap_aad(&stream, epoch, reader.client_id()),
            "plaintext": b64(key.to_bytes().as_ref()),
            "ikm_e": b64(&ikm_e),
            "wrapped": wrapped,
        },
    })
}

fn pairing() -> Value {
    let secret_bytes: [u8; 10] = seed("pairing secret")[..10].try_into().expect("10 bytes");
    let secret = PairingSecret::from_bytes(secret_bytes);
    let (device, _) = identity("new device");
    let request = PairingRequest {
        sign_key: device.sign_key().to_b64(),
        enc_key: device.enc_key().to_b64(),
        name: "Pixel 9".into(),
        kind: ClientKind::Device,
    };
    let response = PairingResponse {
        relay: "https://relay.example".into(),
        account: id(AccountId::new_unchecked, "a_", "account"),
        person: id(PersonId::new_unchecked, "p_", "person"),
        grant: "e30.AA".into(),
        roots: vec![identity("root").0.sign_key().to_b64()],
        account_secret: b64(&seed("account secret")),
    };
    let request_nonce: [u8; 12] = seed("pairing request nonce")[..12].try_into().expect("12");
    let response_nonce: [u8; 12] = seed("pairing response nonce")[..12].try_into().expect("12");
    let request_box = secret.seal(&request, request_nonce);
    let response_box = secret.seal(&response, response_nonce);
    assert_eq!(secret.open_request(&request_box).as_ref(), Ok(&request));
    assert_eq!(secret.open_response(&response_box).as_ref(), Ok(&response));
    json!({
        "secret": b64(&secret_bytes),
        "code": secret.code().as_str(),
        "id": secret.id(),
        "key": b64(hkdf32(&secret_bytes, mast_model::PAIRING_CONTEXT).as_ref()),
        "request": {
            "plaintext": json_string(&request),
            "nonce": b64(&request_nonce),
            "box": request_box,
        },
        "response": {
            "plaintext": json_string(&response),
            "nonce": b64(&response_nonce),
            "box": response_box,
        },
    })
}

fn derivation() -> Value {
    let account_secret = seed("account secret");
    let secret = AccountSecret::from_bytes(account_secret);
    let (device, device_value) = identity("device");
    let owner = device.client_id();
    let streams = [
        (StreamClass::Summary, None),
        (StreamClass::Rules, None),
        (StreamClass::State, None),
        (StreamClass::Detail, Some(owner)),
    ]
    .map(|(class, owner)| {
        json!({
            "class": class,
            "owner": owner,
            "input": stream_id_input(class, owner),
            "id": secret.stream_id(class, owner),
        })
    });
    let sign_seed = seed("device/sign");
    let randomness: [u8; 10] = seed("event id")[..10].try_into().expect("10 bytes");
    json!({
        "account_secret": b64(&account_secret),
        "streams": streams,
        "client": device_value,
        "slot": {
            "sign_seed": b64(&sign_seed),
            "slot_secret": b64(hkdf32(&sign_seed, SLOT_CONTEXT).as_ref()),
            "logical_key": "total/2026-12-01",
            "slot": device.slot("total/2026-12-01"),
        },
        "event_id": {
            "time": T0,
            "randomness": b64(&randomness),
            "id": ulid(TimeMs(T0), randomness),
        },
    })
}

/// An event with no slot, sent by an app to its `ext` stream: the path a
/// connected app or agent takes. Same fields as `event.json`, without
/// `slot_key`.
fn event_unslotted() -> Value {
    let (sender, sender_value) = identity("app");
    let (key, key_value) = stream_key("app stream key");
    let stream: StreamId = id(StreamId::new_unchecked, "s_", "app stream");
    let id = ulid(
        TimeMs(T0 + 40_000),
        seed("unslotted event id")[..10]
            .try_into()
            .expect("10 bytes"),
    );
    let body = Body {
        kind: "app.focus/session".into(),
        time: TimeMs(T0 + 39_000),
        data: json!({ "minutes": 25 }),
    };
    let ikm_e = seed("unslotted event ikm_e");
    let envelope = seal_event_with(
        &sender,
        &stream,
        3,
        key.public_key(),
        id,
        None,
        &body,
        &mut FixedRng(ikm_e.to_vec()),
    )
    .expect("sealing to a valid key works");
    assert_eq!(envelope.slot, None);
    assert_eq!(
        decode_event(&envelope, sender.sign_key(), &key)
            .expect("the vector decodes")
            .body,
        body
    );
    let raw_body = from_b64(&envelope.body).expect("own encoding");
    let body_sha256 = sha256_b64(&raw_body);
    json!({
        "sender": sender_value,
        "stream_key": key_value,
        "plaintext": json_string(&body),
        "aad": Envelope::aad(&envelope.id, &envelope.stream, &envelope.sender, envelope.epoch, None),
        "ikm_e": b64(&ikm_e),
        "body_sha256": body_sha256,
        "signing_input": envelope.signing_input(&body_sha256),
        "sig": envelope.sig,
        "signer_key": sender.sign_key().to_b64(),
        "envelope": envelope,
    })
}

/// Fails to compile when an enum of the model gains a variant, as a reminder
/// to add a sample of it to [`model`]. Structs need no such guard: [`model`]
/// names every field of every struct, so a new field fails to compile there.
#[allow(dead_code)]
fn every_variant_has_a_sample(
    event: &CoreEvent,
    enums: (
        &Matcher,
        &Target,
        &Condition,
        &Source,
        &Window,
        &Scope,
        &Cmp,
        &Action,
    ),
    more: (
        &Zone,
        &SilencePolicy,
        &RuleKind,
        &SessionKind,
        &SessionCause,
        &ReceiptKind,
        &MappingOp,
        &Label,
    ),
    wire: (&ClientKind, &StreamOp, &StreamClass),
) {
    match event {
        CoreEvent::Usage(_)
        | CoreEvent::Session(_)
        | CoreEvent::Notification(_)
        | CoreEvent::Context(_)
        | CoreEvent::Receipt(_)
        | CoreEvent::Report(_)
        | CoreEvent::Total(_)
        | CoreEvent::Rule(_)
        | CoreEvent::Retire(_)
        | CoreEvent::Cancel(_)
        | CoreEvent::Mapping(_)
        | CoreEvent::Contribution(_)
        | CoreEvent::Heartbeat(_)
        | CoreEvent::Capabilities(_)
        | CoreEvent::Attestation(_)
        | CoreEvent::Proposal(_)
        | CoreEvent::Snapshot(_)
        | CoreEvent::Directory(_) => {}
    }
    match enums.0 {
        Matcher::Category(_)
        | Matcher::Service(_)
        | Matcher::App(_)
        | Matcher::Domain(_)
        | Matcher::Section { .. }
        | Matcher::Device(_)
        | Matcher::Local { .. } => {}
    }
    match enums.1 {
        Target::Any(_) | Target::AllExcept(_) => {}
    }
    match enums.2 {
        Condition::Always
        | Condition::All(_)
        | Condition::Any(_)
        | Condition::Not(_)
        | Condition::Aggregate(_)
        | Condition::Schedule(_)
        | Condition::Between { .. }
        | Condition::Context(_) => {}
    }
    match enums.3 {
        Source::TargetSeconds
        | Source::TargetOpens
        | Source::TargetItems
        | Source::Events { .. } => {}
    }
    match enums.4 {
        Window::Day | Window::Week | Window::Hour | Window::Session | Window::RollingMs(_) => {}
    }
    match enums.5 {
        Scope::Shared | Scope::Local => {}
    }
    match enums.6 {
        Cmp::Over | Cmp::AtLeast | Cmp::Under => {}
    }
    match enums.7 {
        Action::Inform
        | Action::Wait { .. }
        | Action::Intent
        | Action::Task { .. }
        | Action::Grayscale
        | Action::SlowNetwork { .. }
        | Action::HideSection
        | Action::HoldNotifications
        | Action::Block { .. }
        | Action::LockOut { .. } => {}
    }
    match more.0 {
        Zone::Device | Zone::Fixed(_) => {}
    }
    match more.1 {
        SilencePolicy::Ignore | SilencePolicy::CountAsUsage | SilencePolicy::Enforce => {}
    }
    match more.2 {
        RuleKind::Block | RuleKind::Allow => {}
    }
    match more.3 {
        SessionKind::Unlock | SessionKind::Open => {}
    }
    match more.4 {
        SessionCause::Notification
        | SessionCause::Link
        | SessionCause::Launcher
        | SessionCause::Unknown => {}
    }
    match more.5 {
        ReceiptKind::Enforced
        | ReceiptKind::Attempt
        | ReceiptKind::ExitUsed
        | ReceiptKind::Unenforced
        | ReceiptKind::Tamper => {}
    }
    match more.6 {
        MappingOp::Add | MappingOp::Remove => {}
    }
    match more.7 {
        Label::Category(_) | Label::Service(_) => {}
    }
    match wire.0 {
        ClientKind::Device | ClientKind::App | ClientKind::Agent => {}
    }
    match wire.1 {
        StreamOp::Append | StreamOp::Read => {}
    }
    match wire.2 {
        StreamClass::Summary
        | StreamClass::Rules
        | StreamClass::State
        | StreamClass::Detail
        | StreamClass::Ext => {}
    }
}

/// One sample of every JSON shape in the model, with every field present and
/// every enum variant used, so another implementation's types can be checked
/// against exactly what this one writes. Nothing here is cryptographic; it
/// lives with the other vectors because they are generated and checked the
/// same way.
///
/// Every struct literal below names all its fields (no `..`), so adding a
/// field to the model fails to compile here until its sample has it.
fn model() -> Value {
    let account: AccountId = id(AccountId::new_unchecked, "a_", "account");
    let person: PersonId = id(PersonId::new_unchecked, "p_", "person");
    let partner: PersonId = id(PersonId::new_unchecked, "p_", "partner");
    let (root, _) = identity("root");
    let (device, _) = identity("device");
    let (app, _) = identity("app");
    let (agent, _) = identity("agent");
    let ext: StreamId = id(StreamId::new_unchecked, "s_", "app stream");
    let secret = AccountSecret::from_bytes(seed("account secret"));
    let rule_id = |label: &str| id(RuleId::new_unchecked, "r_", label);
    let event_id = |label: &str| -> EventId {
        ulid(TimeMs(T0), seed(label)[..10].try_into().expect("10 bytes"))
    };
    let aggregate = |source, window, scope, cmp, value| {
        Condition::Aggregate(Aggregate {
            source,
            window,
            scope,
            cmp,
            value,
        })
    };

    let block = Rule {
        id: rule_id("rule: video budget"),
        kind: RuleKind::Block,
        owner: person.clone(),
        subject: person.clone(),
        name: "Video budget".into(),
        target: Target::Any(vec![
            Matcher::Category("video".into()),
            Matcher::Service("youtube".into()),
            Matcher::App("com.google.android.youtube".into()),
            Matcher::Domain("youtube.com".into()),
            Matcher::Section {
                service: "youtube".into(),
                section: "shorts".into(),
            },
            Matcher::Device(device.client_id().clone()),
            Matcher::Local {
                device: device.client_id().clone(),
                token: "opaque-token".into(),
            },
        ]),
        when: Condition::All(vec![
            aggregate(
                Source::TargetSeconds,
                Window::Day,
                Scope::Shared,
                Cmp::Over,
                2700.0,
            ),
            Condition::Any(vec![
                Condition::Schedule(Schedule {
                    days: vec![1, 2, 3, 4, 5],
                    start: 22 * 60,
                    end: 6 * 60,
                }),
                Condition::Not(Box::new(Condition::Context(ContextIs {
                    key: "location".into(),
                    is: "home".into(),
                }))),
                Condition::Always,
            ]),
            Condition::Between {
                from: TimeMs(T0),
                to: TimeMs(T0 + 2 * TimeMs::HOUR),
            },
            aggregate(
                Source::TargetOpens,
                Window::Week,
                Scope::Local,
                Cmp::AtLeast,
                20.0,
            ),
            aggregate(
                Source::TargetItems,
                Window::Hour,
                Scope::Local,
                Cmp::Under,
                15.5,
            ),
            aggregate(
                Source::TargetSeconds,
                Window::Session,
                Scope::Local,
                Cmp::Over,
                600.0,
            ),
        ]),
        unless: Some(Exit {
            when: aggregate(
                Source::Events {
                    kind: "app.workout/finished".into(),
                    from: Some(app.client_id().clone()),
                    field: Some("minutes".into()),
                    matching: [("kind".to_owned(), "run".to_owned())].into(),
                },
                Window::RollingMs(86_400_000),
                Scope::Shared,
                Cmp::AtLeast,
                30.0,
            ),
            grants_ms: Some(1_800_000),
        }),
        action: vec![
            Action::Inform,
            Action::Wait { seconds: 20 },
            Action::Intent,
            Action::Task {
                kind: "math".into(),
            },
            Action::Grayscale,
            Action::SlowNetwork { kbps: 150 },
            Action::HideSection,
            Action::HoldNotifications,
            Action::Block { close: true },
            Action::LockOut {
                allow: vec![Matcher::App("com.android.dialer".into())],
                screen_off: true,
            },
        ],
        time: RuleTime {
            zone: Zone::Fixed("Europe/Lisbon".into()),
            day_resets: 240,
        },
        on_silence: Silence {
            policy: SilencePolicy::CountAsUsage,
            after_ms: 900_000,
        },
        min_version: 1,
        retire: RetireTerms {
            delay_ms: 86_400_000,
            not_before: Some(TimeMs(T0 + 7 * TimeMs::DAY)),
            approver: Some(partner.clone()),
        },
    };
    let allow = Rule {
        id: rule_id("rule: always allowed"),
        kind: RuleKind::Allow,
        owner: person.clone(),
        subject: person.clone(),
        name: "Phone and maps".into(),
        target: Target::AllExcept(vec![Matcher::Category("social".into())]),
        when: Condition::Always,
        unless: None,
        action: Vec::new(),
        time: RuleTime {
            zone: Zone::Device,
            day_resets: 240,
        },
        on_silence: Silence {
            policy: SilencePolicy::Ignore,
            after_ms: 900_000,
        },
        min_version: 1,
        retire: RetireTerms {
            delay_ms: 0,
            not_before: None,
            approver: None,
        },
    };
    // What an agent with an `add_block` cap of one hour may add.
    let capped = Rule {
        id: rule_id("rule: agent block"),
        kind: RuleKind::Block,
        owner: person.clone(),
        subject: person.clone(),
        name: "Wind down".into(),
        target: Target::Any(vec![Matcher::Category("video".into())]),
        when: Condition::Always,
        unless: None,
        action: vec![Action::Block { close: false }],
        time: RuleTime {
            zone: Zone::Device,
            day_resets: 240,
        },
        on_silence: Silence {
            policy: SilencePolicy::Enforce,
            after_ms: 600_000,
        },
        min_version: 1,
        retire: RetireTerms {
            delay_ms: 3_600_000,
            not_before: None,
            approver: None,
        },
    };
    for rule in [&block, &allow, &capped] {
        rule.validate().expect("sample rules are valid");
    }

    let session = |kind, cause| {
        CoreEvent::Session(Session {
            kind,
            app: Some("org.mozilla.firefox".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            cause,
        })
    };
    let receipt = |kind| {
        CoreEvent::Receipt(Receipt {
            kind,
            rule: Some(block.id.clone()),
            action: Some("slow_network".into()),
            app: Some("com.google.android.youtube".into()),
            detail: Some("tried twice".into()),
        })
    };
    let events = vec![
        CoreEvent::Usage(Usage {
            seconds: 300,
            app: Some("org.mozilla.firefox".into()),
            domain: Some("youtube.com".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            section: Some("shorts".into()),
            title: Some("A video".into()),
            items: Some(12),
            typing: Some(false),
            media: Some(true),
        }),
        session(SessionKind::Unlock, SessionCause::Notification),
        session(SessionKind::Open, SessionCause::Link),
        session(SessionKind::Open, SessionCause::Launcher),
        session(SessionKind::Open, SessionCause::Unknown),
        CoreEvent::Notification(Notification {
            app: "org.signal".into(),
            service: Some("signal".into()),
        }),
        CoreEvent::Context(Context {
            key: "location".into(),
            value: "home".into(),
        }),
        receipt(ReceiptKind::Enforced),
        receipt(ReceiptKind::Attempt),
        receipt(ReceiptKind::ExitUsed),
        receipt(ReceiptKind::Unenforced),
        receipt(ReceiptKind::Tamper),
        CoreEvent::Report(Report {
            kind: "rating".into(),
            text: Some("not worth it".into()),
            value: Some(2.5),
            app: Some("com.google.android.youtube".into()),
        }),
        CoreEvent::Total(Total {
            day: "2026-12-01".into(),
            category: Some("video".into()),
            service: None,
            seconds: 5400,
        }),
        CoreEvent::Total(Total {
            day: "2026-12-01".into(),
            category: None,
            service: Some("youtube".into()),
            seconds: 3600,
        }),
        CoreEvent::Rule(block.clone()),
        CoreEvent::Rule(allow),
        CoreEvent::Rule(capped.clone()),
        CoreEvent::Retire(Retire {
            rule: block.id.clone(),
        }),
        CoreEvent::Cancel(Cancel {
            retire: event_id("retire event"),
        }),
        CoreEvent::Mapping(Mapping {
            op: MappingOp::Add,
            member: Matcher::Domain("vimeo.com".into()),
            label: Label::Category("video".into()),
        }),
        CoreEvent::Mapping(Mapping {
            op: MappingOp::Remove,
            member: Matcher::App("com.vimeo.android".into()),
            label: Label::Service("vimeo".into()),
        }),
        CoreEvent::Contribution(Contribution {
            rule: block.id.clone(),
            aggregate: 1,
            window_start: TimeMs(T0 - 40 * TimeMs::MINUTE),
            value: 1234.5,
        }),
        CoreEvent::Heartbeat(Heartbeat {
            version: 1,
            clock: TimeMs(T0 - 2_000),
            platform: "linux".into(),
            rules: None,
        }),
        CoreEvent::Capabilities(Capabilities {
            platform: "linux".into(),
            observe: vec!["foreground".into(), "idle".into()],
            enforce: vec!["block".into(), "inform".into()],
        }),
        CoreEvent::Attestation(Attestation {
            kind: "approval".into(),
            subject: Some(event_id("retire event").to_string()),
            value: Some(1.0),
            detail: Some("ok by me".into()),
        }),
        CoreEvent::Proposal(Proposal {
            add: Some(capped),
            retire: Some(block.id.clone()),
            reason: "Video is over three hours today.".into(),
        }),
        CoreEvent::Snapshot(Snapshot {
            upto: 1042,
            state: json!({ "events": [], "exit_memory": {} }),
        }),
        CoreEvent::Directory(Directory {
            streams: [
                (StreamClass::Summary, None, "summary"),
                (StreamClass::Rules, None, "rules"),
                (StreamClass::State, None, "state"),
                (StreamClass::Detail, Some(device.client_id()), "Pixel 9"),
                (StreamClass::Ext, Some(app.client_id()), "Focus timer"),
            ]
            .into_iter()
            .map(|(class, owner, name)| DirectoryEntry {
                stream: match class {
                    StreamClass::Ext => ext.clone(),
                    _ => secret.stream_id(class, owner),
                },
                class,
                owner: owner.cloned(),
                name: name.into(),
            })
            .collect(),
        }),
    ];
    let bodies: Vec<Value> = events
        .iter()
        .enumerate()
        .map(|(i, event)| {
            let body = event.to_body(TimeMs(T0 + i as i64 * 1_000));
            assert_eq!(
                CoreEvent::from_body(&body)
                    .expect("sample reads back")
                    .as_ref(),
                Some(event)
            );
            json!(body)
        })
        .collect();

    let grant = |subject: &Identity, issuer: &Identity, kind, issue, streams, rules, expires_at| {
        GrantPayload {
            v: 1,
            account: account.clone(),
            client: subject.client_id().clone(),
            sign_key: subject.sign_key().to_b64(),
            enc_key: subject.enc_key().to_b64(),
            kind,
            person: person.clone(),
            name: "A client".into(),
            streams,
            rules,
            issue,
            issued_at: TimeMs(T0),
            expires_at,
            issuer: issuer.client_id().clone(),
        }
    };
    let grants = vec![
        grant(
            &device,
            &root,
            ClientKind::Device,
            true,
            [(
                ALL_STREAMS.to_owned(),
                vec![StreamOp::Append, StreamOp::Read],
            )]
            .into(),
            Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: None,
                }),
                add_allow: true,
                retire: true,
            }),
            None,
        ),
        grant(
            &app,
            &device,
            ClientKind::App,
            false,
            [(ext.as_str().to_owned(), vec![StreamOp::Append])].into(),
            None,
            Some(TimeMs(T0 + 365 * TimeMs::DAY)),
        ),
        grant(
            &agent,
            &device,
            ClientKind::Agent,
            false,
            [
                (
                    ext.as_str().to_owned(),
                    vec![StreamOp::Append, StreamOp::Read],
                ),
                (
                    secret
                        .stream_id(StreamClass::Summary, None)
                        .as_str()
                        .to_owned(),
                    vec![StreamOp::Read],
                ),
                (
                    secret
                        .stream_id(StreamClass::Rules, None)
                        .as_str()
                        .to_owned(),
                    vec![StreamOp::Append, StreamOp::Read],
                ),
            ]
            .into(),
            Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: Some(3_600_000),
                }),
                add_allow: false,
                retire: false,
            }),
            Some(TimeMs(T0 + 30 * TimeMs::DAY)),
        ),
    ];
    let pairing_requests: Vec<PairingRequest> = [
        (&device, ClientKind::Device, "Pixel 9"),
        (&app, ClientKind::App, "Focus timer"),
        (&agent, ClientKind::Agent, "Coach"),
    ]
    .into_iter()
    .map(|(client, kind, name)| PairingRequest {
        sign_key: client.sign_key().to_b64(),
        enc_key: client.enc_key().to_b64(),
        name: name.into(),
        kind,
    })
    .collect();

    json!({
        "bodies": bodies,
        "grants": grants,
        "revocations": [RevocationPayload {
            v: 1,
            account: account.clone(),
            client: app.client_id().clone(),
            revoked_at: TimeMs(T0 + 10_000),
            issuer: device.client_id().clone(),
        }],
        "stream_keys": [StreamKeyPayload {
            v: 1,
            account: account.clone(),
            stream: ext.clone(),
            epoch: 3,
            enc_key: stream_key("app stream key").0.public_key().to_b64(),
            issued_at: TimeMs(T0 + 3_000),
            issuer: device.client_id().clone(),
        }],
        "pairing_requests": pairing_requests,
        "pairing_responses": [PairingResponse {
            relay: "https://relay.example".into(),
            account: account.clone(),
            person: person.clone(),
            grant: "e30.AA".into(),
            roots: vec![root.sign_key().to_b64()],
            account_secret: b64(&seed("account secret")),
        }],
        "envelopes": [Envelope {
            id: event_id("envelope sample"),
            stream: ext,
            sender: app.client_id().clone(),
            epoch: 3,
            slot: Some(app.slot("sample")),
            body: b64(b"not a real body"),
            sig: b64(&[0u8; 64]),
            seq: Some(1042),
            received: Some(TimeMs(T0 + 41_000)),
        }],
    })
}

fn all() -> Vec<(&'static str, Value)> {
    vec![
        ("event.json", event()),
        ("grants.json", grants()),
        ("request.json", request()),
        ("stream_key.json", stream_keys()),
        ("pairing.json", pairing()),
        ("derivation.json", derivation()),
        ("event_unslotted.json", event_unslotted()),
        ("model.json", model()),
    ]
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/vectors")
}

#[test]
fn vectors_match_files() {
    let update = std::env::var_os("MAST_UPDATE_VECTORS").is_some();
    for (name, value) in all() {
        let text = serde_json::to_string_pretty(&value).expect("json") + "\n";
        let path = dir().join(name);
        if update {
            std::fs::write(&path, text).expect("write vector");
        } else {
            let on_disk = std::fs::read_to_string(&path).unwrap_or_default();
            assert!(
                on_disk == text,
                "{} differs from what the code generates. If the change is intended, \
                 regenerate with `MAST_UPDATE_VECTORS=1 cargo test -p mast-crypto vectors`.",
                path.display()
            );
        }
    }
}

/// Every object with a `signing_input` must verify from its own public
/// fields, so other implementations have everything they need.
#[test]
fn every_signature_verifies_from_public_fields() {
    fn walk(value: &Value, count: &mut usize) {
        match value {
            Value::Object(map) => {
                if let Some(input) = map.get("signing_input") {
                    let key = SignPublicKey::from_b64(map["signer_key"].as_str().expect("key"))
                        .expect("valid key");
                    key.verify_b64(
                        input.as_str().expect("string").as_bytes(),
                        map["sig"].as_str().expect("sig"),
                    )
                    .expect("signature verifies");
                    *count += 1;
                }
                map.values().for_each(|v| walk(v, count));
            }
            Value::Array(items) => items.iter().for_each(|v| walk(v, count)),
            _ => {}
        }
    }
    let mut count = 0;
    for (_, value) in all() {
        walk(&value, &mut count);
    }
    // Two events, four grants, one revocation, two header requests, two
    // WebSocket requests, one stream key record.
    assert_eq!(count, 12);
}
