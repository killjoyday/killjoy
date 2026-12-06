//! Generates the test vectors in `testdata/vectors/` from fixed seeds and
//! checks that the files on disk match. Regenerate them with
//! `MAST_UPDATE_VECTORS=1 cargo test -p mast-crypto vectors` (local cargo: a
//! remote build doesn't bring files back). `testdata/vectors/README.md`
//! describes each file.

use std::convert::Infallible;
use std::path::PathBuf;

use hpke::rand_core::{TryCryptoRng, TryRng};
use mast_model::{
    signed_input, stream_id_input, AccountId, AddBlockCap, Body, ClientId, ClientKind,
    GrantPayload, PairingRequest, PairingResponse, PersonId, RevocationPayload, RuleCaps,
    StreamClass, StreamId, StreamKeyPayload, StreamOp, TimeMs, ALL_STREAMS, SLOT_CONTEXT,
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
        "aad": mast_model::Envelope::aad(&envelope.id, &envelope.stream, &envelope.sender, envelope.epoch, envelope.slot.as_deref()),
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

fn all() -> Vec<(&'static str, Value)> {
    vec![
        ("event.json", event()),
        ("grants.json", grants()),
        ("request.json", request()),
        ("stream_key.json", stream_keys()),
        ("pairing.json", pairing()),
        ("derivation.json", derivation()),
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
    // One event, four grants, one revocation, two header requests, two WebSocket requests, one stream key record.
    assert_eq!(count, 11);
}
