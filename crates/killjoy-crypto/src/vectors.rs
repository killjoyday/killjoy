//! Generates the test vectors in `testdata/vectors/` from fixed seeds and
//! checks that the files on disk match. Regenerate them with
//! `KILLJOY_UPDATE_VECTORS=1 cargo test -p killjoy-crypto vectors` (local cargo: a
//! remote build doesn't bring files back). `testdata/vectors/README.md`
//! describes each file.

use std::convert::Infallible;
use std::path::PathBuf;

use hpke::rand_core::{TryCryptoRng, TryRng};
use killjoy_model::{
    signed_input, stream_id_input, AccountId, Action, AddBlockCap, Aggregate, Attestation, Body,
    Cancel, Capabilities, ClientKind, Cmp, Condition, Context, ContextIs, Contribution, CoreEvent,
    Directory, DirectoryEntry, Envelope, EventId, Exit, Floating, Foreground, Front, GrantPayload,
    Heartbeat, Label, Mapping, MappingOp, Matcher, Notification, PairingRequest, PairingResponse,
    PersonAdmitted, PersonAnswer, PersonId, PersonInvite, Presence, PresenceState, Proposal,
    PrunePayload, Receipt, ReceiptKind, Release, Report, Retire, RetireEvent, RetireTerms,
    RevocationPayload, Rule, RuleCaps, RuleId, RuleKind, RuleTime, Schedule, Scope, Session,
    SessionCause, SessionKind, Silence, SilencePolicy, Snapshot, Source, StreamClass, StreamId,
    StreamKeyPayload, StreamOp, Target, TimeMs, Total, Usage, Window, Zone, ALL_STREAMS,
    GRANT_CONTEXT, PERSON_CONTEXT, SLOT_CONTEXT,
};
use serde::Serialize;
use serde_json::{json, Value};

use crate::encoding::{b64, from_b64, hkdf32, sha256, sha256_b64};
use crate::error::CryptoError;
use crate::event::{decode_event, seal_event_with};
use crate::ids::{ext_stream_for, ulid};
use crate::keys::{AccountSecret, EncKeyPair, Identity, PersonKey, SignPublicKey};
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
    sha256(format!("killjoy test vector: {label}").as_bytes())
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
        "signing_input": signed_input(payload.context(), payload_b64),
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
    // A valid heartbeat, so a reader that checks core bodies accepts it.
    let body = CoreEvent::Heartbeat(Heartbeat {
        wants_keys: Vec::new(),
        version: 1,
        clock: TimeMs(T0 - 2_000),
        platform: "linux".into(),
        rules: None,
    })
    .to_body(TimeMs(T0 - 2_000));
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
        "malformed_envelopes": malformed_envelopes(&envelope),
        "slot_types": slot_types(),
    })
}

/// Envelopes that must not parse, each `envelope` with one field changed.
/// The signing input joins fields with line feeds, so each id must have its
/// exact form, and a slot must be 1 to 64 base64url characters: an empty
/// slot would sign the same as none.
fn malformed_envelopes(envelope: &Envelope) -> Value {
    let base = serde_json::to_value(envelope).expect("plain data");
    let cases = [
        ("empty slot", "slot", json!("")),
        ("slot of 65 characters", "slot", json!("A".repeat(65))),
        ("slot with a line feed", "slot", json!("abc\ndef")),
        ("slot with padding", "slot", json!("YWJj=")),
        ("slot in standard base64", "slot", json!("ab+/")),
        (
            "lower-case event id",
            "id",
            json!(envelope.id.as_str().to_lowercase()),
        ),
        (
            "event id with a line feed",
            "id",
            json!(format!("{}\n", envelope.id)),
        ),
        (
            "stream without its prefix",
            "stream",
            json!(&envelope.stream.as_str()[2..]),
        ),
        (
            "sender in upper case",
            "sender",
            json!(envelope.sender.as_str().to_uppercase()),
        ),
    ];
    Value::Array(
        cases
            .into_iter()
            .map(|(label, field, value)| {
                let mut changed = base.clone();
                changed[field] = value;
                assert!(
                    serde_json::from_value::<Envelope>(changed.clone()).is_err(),
                    "{label} parses"
                );
                json!({ "label": label, "envelope": changed })
            })
            .collect(),
    )
}

/// Which event types may carry a slot. Only the replaced core types and
/// types outside `core/` may: a slotted rule could be deleted by its sender.
fn slot_types() -> Value {
    let types = [
        "core/total",
        "core/contribution",
        "core/heartbeat",
        "core/capabilities",
        "core/snapshot",
        "core/directory",
        "core/usage",
        "core/foreground",
        "core/floating",
        "core/presence",
        "core/session",
        "core/notification",
        "core/context",
        "core/receipt",
        "core/report",
        "core/rule",
        "core/retire",
        "core/cancel",
        "core/release",
        "core/mapping",
        "core/attestation",
        "core/proposal",
        "core/unknown",
        "app.focus/session",
    ];
    Value::Array(
        types
            .into_iter()
            .map(
                |kind| json!({ "type": kind, "may_have_slot": killjoy_model::may_have_slot(kind) }),
            )
            .collect(),
    )
}

/// A signed grant, with the person's signature when `person` is given.
fn signed_grant(issuer: &Identity, payload: &GrantPayload, person: Option<&PersonKey>) -> Value {
    let mut value = signed(issuer, payload);
    if let Some(person) = person {
        let payload_b64 = value["payload_b64"].as_str().expect("string").to_owned();
        let person_sig = person.sign_grant(&payload_b64);
        value["person_signing_input"] = json!(signed_input(PERSON_CONTEXT, &payload_b64));
        value["person_sig"] = json!(person_sig);
        value["person_key"] = json!(person.public_key().to_b64());
        let wire = format!("{}.{person_sig}", value["value"].as_str().expect("string"));
        value["value"] = json!(wire);
    }
    value
}

/// A person key seeded by `label`, and its description.
fn person_key(label: &str) -> (PersonKey, Value) {
    let seed = seed(&format!("{label}/person"));
    let key = PersonKey::from_seed(&seed);
    let value = json!({
        "seed": b64(&seed),
        "person_key": key.public_key().to_b64(),
        "person": key.person_id(),
    });
    (key, value)
}

/// One account's grants and revocations, added in registration order, with
/// the grant that applies to each client at some times.
struct GrantVectors<'a> {
    account: &'a AccountId,
    root: &'a Identity,
    set: GrantSet,
    grants: Vec<Value>,
    revocations: Vec<Value>,
    by_label: std::collections::HashMap<&'static str, GrantPayload>,
}

impl<'a> GrantVectors<'a> {
    fn new(account: &'a AccountId, root: &'a Identity) -> Self {
        Self {
            account,
            root,
            set: GrantSet::new(account.clone(), vec![*root.sign_key()]),
            grants: Vec::new(),
            revocations: Vec::new(),
            by_label: std::collections::HashMap::new(),
        }
    }

    fn grant(
        &mut self,
        label: &'static str,
        client: &str,
        issuer: &Identity,
        payload: GrantPayload,
        person: Option<&PersonKey>,
        registered_at: i64,
    ) {
        let mut value = signed_grant(issuer, &payload, person);
        self.set
            .add_grant(
                value["value"].as_str().expect("string"),
                TimeMs(registered_at),
            )
            .expect("vector grants are well formed");
        self.by_label.insert(label, payload);
        value["label"] = json!(label);
        value["client"] = json!(client);
        value["registered_at"] = json!(registered_at);
        self.grants.push(value);
    }

    fn revoke(
        &mut self,
        label: &str,
        issuer: &Identity,
        client: &Identity,
        revoked_at: i64,
        registered_at: i64,
    ) {
        let payload = RevocationPayload {
            v: 1,
            account: self.account.clone(),
            client: client.client_id().clone(),
            revoked_at: TimeMs(revoked_at),
            issuer: issuer.client_id().clone(),
        };
        let mut value = signed(issuer, &payload);
        self.set
            .add_revocation(
                value["value"].as_str().expect("string"),
                TimeMs(registered_at),
            )
            .expect("vector revocations are well formed");
        value["label"] = json!(label);
        value["registered_at"] = json!(registered_at);
        self.revocations.push(value);
    }

    fn checks<'c>(
        &self,
        who: impl Fn(&str) -> &'c Identity,
        checks: &[(&str, i64, Option<&str>)],
    ) -> Value {
        Value::Array(
            checks
                .iter()
                .map(|(label, at, grant)| {
                    let client = who(label).client_id();
                    let applies = self.set.grant_at(client, TimeMs(*at));
                    assert_eq!(
                        applies,
                        grant.map(|grant| &self.by_label[grant]),
                        "{label} at {at}"
                    );
                    json!({
                        "label": label,
                        "client": client,
                        "at": at,
                        "valid": grant.is_some(),
                        "grant": grant,
                    })
                })
                .collect(),
        )
    }

    fn finish(self, clients: Value, checks: Value) -> Value {
        json!({
            "account": self.account,
            "first_v2": self.set.first_v2(),
            "roots": [self.root.sign_key().to_b64()],
            "clients": clients,
            "grants": self.grants,
            "revocations": self.revocations,
            "checks": checks,
        })
    }
}

fn grants() -> Value {
    let account: AccountId = id(AccountId::new_unchecked, "a_", "account");
    let (root_person, person_value) = person_key("root");
    let (partner_key, partner_value) = person_key("partner");
    let person = root_person.person_id();
    let partner = partner_key.person_id();
    let ext: StreamId = id(StreamId::new_unchecked, "s_", "app stream");
    let clients = [
        "root",
        "device",
        "app",
        "late_app",
        "phone",
        "partner_phone",
        "unsigned_partner",
        "forged_partner",
        "partner_laptop",
        "partner_agent",
        "tablet",
        "tablet_app",
        "phone2",
        "phone3",
        "deep_app",
        "malformed",
    ]
    .map(|label| {
        // Seeded by the label with spaces: "late app", as other vectors share.
        let (identity, value) = identity(&label.replace('_', " "));
        (label, identity, value)
    });
    let who = |label: &str| -> &Identity {
        &clients
            .iter()
            .find(|(l, _, _)| *l == label)
            .expect("a known client")
            .1
    };
    let (root, device, phone, tablet) = (who("root"), who("device"), who("phone"), who("tablet"));

    // A device grant with every right: the only kind that may have `issue`.
    let full = |subject: &Identity, issuer: &Identity, issued_at| GrantPayload {
        v: 2,
        account: account.clone(),
        client: subject.client_id().clone(),
        sign_key: subject.sign_key().to_b64(),
        enc_key: subject.enc_key().to_b64(),
        kind: ClientKind::Device,
        person: person.clone(),
        person_key: Some(root_person.public_key().to_b64()),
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
    let partners = |grant: GrantPayload| GrantPayload {
        person: partner.clone(),
        person_key: Some(partner_key.public_key().to_b64()),
        ..grant
    };
    let app_grant = |subject: &Identity, issuer: &Identity, issued_at| GrantPayload {
        kind: ClientKind::App,
        streams: [(ext.as_str().to_owned(), vec![StreamOp::Append])].into(),
        rules: None,
        issue: false,
        expires_at: Some(TimeMs(T0 + 365 * TimeMs::DAY)),
        ..full(subject, issuer, issued_at)
    };

    let mut v = GrantVectors::new(&account, root);
    v.grant(
        "root",
        "root",
        root,
        full(root, root, T0),
        Some(&root_person),
        T0,
    );
    v.grant(
        "device",
        "device",
        root,
        full(device, root, T0 + 1_000),
        None,
        T0 + 1_000,
    );
    v.grant(
        "app",
        "app",
        device,
        app_grant(who("app"), device, T0 + 2_000),
        None,
        T0 + 2_000,
    );
    // Says `revoked_at` T0 + 10 s; what counts is when the relay
    // registered it, half a second later.
    v.revoke("device", root, device, T0 + 10_000, T0 + 10_500);
    // Claims an issue time before the revocation, but was registered after it.
    v.grant(
        "late_app",
        "late_app",
        device,
        app_grant(who("late_app"), device, T0 + 5_000),
        None,
        T0 + 20_000,
    );
    v.grant(
        "phone",
        "phone",
        root,
        full(phone, root, T0 + 40_000),
        None,
        T0 + 40_000,
    );
    // The root adds another person's first device, which that person's key signed.
    v.grant(
        "partner_phone",
        "partner_phone",
        root,
        partners(full(who("partner_phone"), root, T0 + 41_000)),
        Some(&partner_key),
        T0 + 41_000,
    );
    // Without the person's signature the root can't.
    v.grant(
        "unsigned_partner",
        "unsigned_partner",
        root,
        partners(full(who("unsigned_partner"), root, T0 + 41_500)),
        None,
        T0 + 41_500,
    );
    // A device that isn't a root can't, even with the signature.
    v.grant(
        "forged_partner",
        "forged_partner",
        phone,
        partners(full(who("forged_partner"), phone, T0 + 42_000)),
        Some(&partner_key),
        T0 + 42_000,
    );
    // The partner's first device adds a second, which adds an agent: each
    // is the person's delegation to the next.
    v.grant(
        "partner_laptop",
        "partner_laptop",
        who("partner_phone"),
        partners(full(
            who("partner_laptop"),
            who("partner_phone"),
            T0 + 42_500,
        )),
        None,
        T0 + 42_500,
    );
    // A narrower grant for the root, issued by another device. A root
    // holds its root grant and no other, so this one never applies.
    v.grant(
        "root_regrant",
        "root",
        phone,
        GrantPayload {
            streams: [(ALL_STREAMS.to_owned(), vec![StreamOp::Read])].into(),
            rules: None,
            issue: false,
            ..full(root, phone, T0 + 43_000)
        },
        None,
        T0 + 43_000,
    );
    // Only a root may revoke a root, so this counts for nothing.
    v.revoke("root_by_phone", phone, root, T0 + 44_000, T0 + 44_000);
    // A device without `issue` can't issue.
    v.grant(
        "tablet",
        "tablet",
        root,
        GrantPayload {
            issue: false,
            ..full(tablet, root, T0 + 45_000)
        },
        None,
        T0 + 45_000,
    );
    v.grant(
        "tablet_app",
        "tablet_app",
        tablet,
        app_grant(who("tablet_app"), tablet, T0 + 46_000),
        None,
        T0 + 46_000,
    );
    // Any device that may issue may revoke a client that isn't a root.
    v.revoke("tablet", phone, tablet, T0, T0 + 47_000);
    // A chain is at most four grants long: root, phone, phone2, phone3.
    v.grant(
        "phone2",
        "phone2",
        phone,
        full(who("phone2"), phone, T0 + 48_000),
        None,
        T0 + 48_000,
    );
    v.grant(
        "phone3",
        "phone3",
        who("phone2"),
        full(who("phone3"), who("phone2"), T0 + 48_500),
        None,
        T0 + 48_500,
    );
    v.grant(
        "deep_app",
        "deep_app",
        who("phone3"),
        app_grant(who("deep_app"), who("phone3"), T0 + 49_000),
        None,
        T0 + 49_000,
    );
    // The partner's first device is lost and revoked; the second still admits.
    v.revoke(
        "partner_phone",
        root,
        who("partner_phone"),
        T0 + 49_500,
        T0 + 49_500,
    );
    v.grant(
        "partner_agent",
        "partner_agent",
        who("partner_laptop"),
        GrantPayload {
            kind: ClientKind::Agent,
            ..partners(app_grant(
                who("partner_agent"),
                who("partner_laptop"),
                T0 + 50_000,
            ))
        },
        None,
        T0 + 50_000,
    );

    // Third review, question B: a client keeps the kind and person of its
    // first grant. Another person's issuing device registers an app grant
    // for this person's phone under its own person, and the phone's own
    // person re-issues the app as an agent. A relay refuses both now; listed
    // anyway, neither ever applies, and the first grants stand.
    v.grant(
        "phone_as_partner_app",
        "phone",
        who("partner_laptop"),
        partners(app_grant(phone, who("partner_laptop"), T0 + 51_000)),
        None,
        T0 + 51_000,
    );
    v.grant(
        "app_as_agent",
        "app",
        phone,
        GrantPayload {
            kind: ClientKind::Agent,
            ..app_grant(who("app"), phone, T0 + 52_000)
        },
        None,
        T0 + 52_000,
    );

    let checks = v.checks(
        who,
        &[
            ("root", T0, Some("root")),
            ("device", T0 + 999, None),
            ("device", T0 + 1_000, Some("device")),
            ("device", T0 + 10_000, Some("device")),
            ("device", T0 + 10_499, Some("device")),
            ("device", T0 + 10_500, None),
            // The app outlives the device that issued it.
            ("app", T0 + 30_000, Some("app")),
            ("late_app", T0 + 30_000, None),
            ("phone", T0 + 40_000, Some("phone")),
            ("partner_phone", T0 + 41_000, Some("partner_phone")),
            ("unsigned_partner", T0 + 41_500, None),
            ("forged_partner", T0 + 42_000, None),
            ("partner_laptop", T0 + 42_500, Some("partner_laptop")),
            ("root", T0 + 43_000, Some("root")),
            ("root", T0 + 50_000, Some("root")),
            ("tablet", T0 + 45_000, Some("tablet")),
            ("tablet_app", T0 + 46_000, None),
            // Revoked at T0 by its own word, registered at T0 + 47 s.
            ("tablet", T0 + 46_999, Some("tablet")),
            ("tablet", T0 + 47_000, None),
            ("phone2", T0 + 48_000, Some("phone2")),
            ("phone3", T0 + 48_500, Some("phone3")),
            ("deep_app", T0 + 49_000, None),
            ("partner_phone", T0 + 49_500, None),
            ("partner_laptop", T0 + 50_000, Some("partner_laptop")),
            ("partner_agent", T0 + 50_000, Some("partner_agent")),
            ("phone", T0 + 51_000, Some("phone")),
            ("app", T0 + 52_000, Some("app")),
        ],
    );

    // Grants no verifier accepts at all.
    let malformed = who("malformed");
    let refuse = |label: &str, value: Value| -> Value {
        let mut value = value;
        assert!(
            matches!(
                GrantSet::new(account.clone(), vec![*root.sign_key()])
                    .add_grant(value["value"].as_str().expect("string"), TimeMs(T0)),
                Err(CryptoError::Malformed { what: "grant", .. })
            ),
            "{label} is accepted"
        );
        value["label"] = json!(label);
        value
    };
    let mut malformed_grants: Vec<Value> = [
        // Only a device grant with every right may carry `issue`.
        (
            "agent with issue",
            GrantPayload {
                kind: ClientKind::Agent,
                rules: None,
                ..full(malformed, root, T0)
            },
        ),
        (
            "capped add_block with issue",
            GrantPayload {
                rules: Some(RuleCaps {
                    add_block: Some(AddBlockCap {
                        max_retire_ms: Some(86_400_000),
                    }),
                    add_allow: true,
                    retire: true,
                }),
                ..full(malformed, root, T0)
            },
        ),
        (
            "append only with issue",
            GrantPayload {
                streams: [(ALL_STREAMS.to_owned(), vec![StreamOp::Append])].into(),
                ..full(malformed, root, T0)
            },
        ),
        (
            "no rules with issue",
            GrantPayload {
                rules: None,
                ..full(malformed, root, T0)
            },
        ),
        // `person` must be derived from `person_key`.
        (
            "person not derived from person_key",
            GrantPayload {
                person: partner.clone(),
                ..full(malformed, root, T0)
            },
        ),
        // Version 1 had no person keys.
        (
            "version 1 with a person_key",
            GrantPayload {
                v: 1,
                ..full(malformed, root, T0)
            },
        ),
    ]
    .into_iter()
    .map(|(label, payload)| refuse(label, signed(root, &payload)))
    .collect();
    // A person signature that doesn't verify: the partner signed a payload
    // naming the root's person.
    malformed_grants.push(refuse(
        "person signature by another key",
        signed_grant(root, &full(malformed, root, T0), Some(&partner_key)),
    ));
    // A person signature on a grant with no person key.
    malformed_grants.push(refuse(
        "person signature without person_key",
        signed_grant(
            root,
            &GrantPayload {
                person_key: None,
                ..full(malformed, root, T0)
            },
            Some(&root_person),
        ),
    ));
    // A name, which version 2 keeps out of grants.
    malformed_grants.push(refuse("version 2 with a name", {
        let mut payload = serde_json::to_value(full(malformed, root, T0)).expect("plain data");
        payload["name"] = json!("Pixel 9");
        let payload_b64 = b64(&serde_json::to_vec(&payload).expect("plain data"));
        let signing_input = signed_input(GRANT_CONTEXT, &payload_b64);
        let sig = root.sign_b64(signing_input.as_bytes());
        json!({
            "payload": payload,
            "payload_b64": payload_b64,
            "signing_input": signing_input,
            "sig": sig,
            "signer_key": root.sign_key().to_b64(),
            "value": format!("{payload_b64}.{sig}"),
        })
    }));

    let client_values = clients
        .iter()
        .map(|(label, _, value)| ((*label).to_owned(), value.clone()))
        .collect::<serde_json::Map<_, _>>();
    let mut out = v.finish(Value::Object(client_values), checks);
    out["persons"] = json!({ "root": person_value, "partner": partner_value });
    out["malformed_grants"] = Value::Array(malformed_grants);
    out["version_1"] = version_1_grants();
    out
}

/// An account made under grant version 1, upgraded: its old grants, the
/// first version 2 grant, and what is valid on either side of it.
fn version_1_grants() -> Value {
    let account: AccountId = id(AccountId::new_unchecked, "a_", "version 1 account");
    let person: PersonId = id(PersonId::new_unchecked, "p_", "version 1 person");
    let partner: PersonId = id(PersonId::new_unchecked, "p_", "version 1 partner");
    let clients = [
        "v1_root",
        "v1_partner_phone",
        "v1_laptop",
        "v1_late",
        "v1_partner_agent",
        "v1_forged",
    ]
    .map(|label| {
        let (identity, value) = identity(&label.replace('_', " "));
        (label, identity, value)
    });
    let who = |label: &str| -> &Identity {
        &clients
            .iter()
            .find(|(l, _, _)| *l == label)
            .expect("a known client")
            .1
    };
    let root = who("v1_root");
    let full = |subject: &Identity, issuer: &Identity, v: u32, person: &PersonId, issued_at| {
        GrantPayload {
            v,
            account: account.clone(),
            client: subject.client_id().clone(),
            sign_key: subject.sign_key().to_b64(),
            enc_key: subject.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: person.clone(),
            person_key: None,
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
        }
    };
    let mut v = GrantVectors::new(&account, root);
    v.grant(
        "v1_root",
        "v1_root",
        root,
        full(root, root, 1, &person, T0),
        None,
        T0,
    );
    // Version 1 let a root issue for anyone.
    v.grant(
        "v1_partner_phone",
        "v1_partner_phone",
        root,
        full(who("v1_partner_phone"), root, 1, &partner, T0 + 1_000),
        None,
        T0 + 1_000,
    );
    // The account's first version 2 grant: a device of the root's person,
    // which has no person key.
    v.grant(
        "v1_laptop",
        "v1_laptop",
        root,
        full(who("v1_laptop"), root, 2, &person, T0 + 10_000),
        None,
        T0 + 10_000,
    );
    // A version 1 grant registered after that counts for nothing.
    v.grant(
        "v1_late",
        "v1_late",
        root,
        full(who("v1_late"), root, 1, &partner, T0 + 20_000),
        None,
        T0 + 20_000,
    );
    // The partner's device still adds clients for the partner.
    v.grant(
        "v1_partner_agent",
        "v1_partner_agent",
        who("v1_partner_phone"),
        GrantPayload {
            kind: ClientKind::Agent,
            rules: None,
            issue: false,
            ..full(
                who("v1_partner_agent"),
                who("v1_partner_phone"),
                2,
                &partner,
                T0 + 30_000,
            )
        },
        None,
        T0 + 30_000,
    );
    // The root can't add one for the partner, who has no key to sign with.
    v.grant(
        "v1_forged",
        "v1_forged",
        root,
        full(who("v1_forged"), root, 2, &partner, T0 + 31_000),
        None,
        T0 + 31_000,
    );
    // The laptop makes the partner's phone an app of the root's person, as
    // version 2's same-person rule would allow for a new client. It keeps
    // the kind and person of its first grant, a version 1 one.
    v.grant(
        "v1_recast",
        "v1_partner_phone",
        who("v1_laptop"),
        GrantPayload {
            kind: ClientKind::App,
            rules: None,
            issue: false,
            ..full(
                who("v1_partner_phone"),
                who("v1_laptop"),
                2,
                &person,
                T0 + 35_000,
            )
        },
        None,
        T0 + 35_000,
    );
    let checks = v.checks(
        who,
        &[
            ("v1_root", T0, Some("v1_root")),
            ("v1_partner_phone", T0 + 1_000, Some("v1_partner_phone")),
            ("v1_laptop", T0 + 10_000, Some("v1_laptop")),
            ("v1_late", T0 + 20_000, None),
            ("v1_partner_phone", T0 + 40_000, Some("v1_partner_phone")),
            ("v1_root", T0 + 40_000, Some("v1_root")),
            ("v1_partner_agent", T0 + 30_000, Some("v1_partner_agent")),
            ("v1_forged", T0 + 31_000, None),
        ],
    );
    let client_values = clients
        .iter()
        .map(|(label, _, value)| ((*label).to_owned(), value.clone()))
        .collect::<serde_json::Map<_, _>>();
    v.finish(Value::Object(client_values), checks)
}

fn socket_requests() -> Value {
    use killjoy_model::{SocketOp, SocketRequest};
    let (client, _) = identity("request client");
    let account: AccountId = id(AccountId::new_unchecked, "a_", "account");
    let time = TimeMs(T0 + 60_000);
    let frames = [
        (1, SocketOp::Events, "POST", "events", r#"{"events":[]}"#),
        (2, SocketOp::Grants, "GET", "grants", ""),
        (3, SocketOp::Streams, "GET", "streams", ""),
    ]
    .map(|(id, op, method, route, body)| {
        let path = format!("/v1/accounts/{account}/{route}");
        let auth = sign_request(&client, method, &path, time, body.as_bytes());
        SocketRequest {
            id,
            op,
            time,
            body: body.into(),
            signature: auth.signature,
        }
    });
    json!({"account": account, "client": client.client_id(), "sign_key": client.sign_key().to_b64(), "frames": frames})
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
            "signing_input": killjoy_model::request_signing_input(method, &path, time, &body_sha256),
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
            "signing_input": killjoy_model::request_signing_input("GET", &path, time, &body_sha256),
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
    // The issuer is the device of grants.json, revoked at T0 + 10.5 s.
    // Judged with that file's grants and revocations, the record is one to
    // encrypt to until then and one to read under after.
    let listed = grants();
    let mut set = GrantSet::new(
        account.clone(),
        listed["roots"]
            .as_array()
            .expect("roots")
            .iter()
            .map(|r| SignPublicKey::from_b64(r.as_str().expect("root")).expect("root key"))
            .collect(),
    );
    for grant in listed["grants"].as_array().expect("grants") {
        // Some of grants.json's grants are refused on purpose.
        let _ = set.add_grant(
            grant["value"].as_str().expect("value"),
            TimeMs(grant["registered_at"].as_i64().expect("time")),
        );
    }
    for revocation in listed["revocations"].as_array().expect("revocations") {
        let _ = set.add_revocation(
            revocation["value"].as_str().expect("value"),
            TimeMs(revocation["registered_at"].as_i64().expect("time")),
        );
    }
    let record_value = record["value"].as_str().expect("record");
    let checks: Vec<Value> = [T0 + 3_000, T0 + 10_499, T0 + 10_500]
        .into_iter()
        .map(|at| {
            json!({
                "use": "encrypt",
                "at": at,
                "valid": set.verify_stream_key(record_value, TimeMs(at)).is_ok(),
            })
        })
        .chain([json!({
            "use": "read",
            "valid": set.verify_stream_key_to_read(record_value).is_ok(),
        })])
        .collect();
    json!({
        "account": account,
        "stream": stream,
        "epoch": epoch,
        "issuer": issuer_value,
        "stream_key": key_value,
        "record": record,
        "reader": reader_value,
        "wrap": {
            "info": killjoy_model::KEYWRAP_CONTEXT,
            "aad": killjoy_model::keywrap_aad(&stream, epoch, reader.client_id()),
            "plaintext": b64(key.to_bytes().as_ref()),
            "ikm_e": b64(&ikm_e),
            "wrapped": wrapped,
        },
        "checks": checks,
    })
}

fn prune() -> Value {
    let account: AccountId = id(AccountId::new_unchecked, "a_", "account");
    let (client, client_value) = identity("device");
    let stream = AccountSecret::from_bytes(seed("account secret"))
        .stream_id(StreamClass::Detail, Some(client.client_id()));
    let record = signed(
        &client,
        &PrunePayload {
            v: 1,
            account: account.clone(),
            client: client.client_id().clone(),
            stream: stream.clone(),
            before: 1042,
            issued_at: TimeMs(T0 + 60_000),
            issuer: None,
        },
    );
    // A record clearing a revoked app's own `ext` stream, whose id is
    // derived from the app's client id, signed by the device as issuer.
    let (app, _) = identity("app");
    let ext = ext_stream_for(&account, app.client_id());
    let clear = signed(
        &client,
        &PrunePayload {
            v: 1,
            account: account.clone(),
            client: app.client_id().clone(),
            stream: ext.clone(),
            before: 2048,
            issued_at: TimeMs(T0 + 120_000),
            issuer: Some(client.client_id().clone()),
        },
    );
    json!({
        "account": account,
        "client": client_value,
        "stream": stream,
        "record": record,
        "ext_stream": {
            "client": app.client_id(),
            "input": format!("killjoy/ext/v1\n{account}\n{}", app.client_id()),
            "stream": ext,
        },
        "clear": clear,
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
        ext_stream: None,
        first_v2: Some(TimeMs(T0)),
    };
    let request_nonce: [u8; 12] = seed("pairing request nonce")[..12].try_into().expect("12");
    let response_nonce: [u8; 12] = seed("pairing response nonce")[..12].try_into().expect("12");
    let request_box = secret.seal(killjoy_model::PAIRING_CONTEXT, &request, request_nonce);
    let response_box = secret.seal(killjoy_model::PAIRING_CONTEXT, &response, response_nonce);
    assert_eq!(secret.open_request(&request_box).as_ref(), Ok(&request));
    assert_eq!(secret.open_response(&response_box).as_ref(), Ok(&response));
    json!({
        "secret": b64(&secret_bytes),
        "code": secret.code().as_str(),
        "id": secret.id(),
        "key": b64(hkdf32(&secret_bytes, killjoy_model::PAIRING_CONTEXT).as_ref()),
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
        "invite": invite(&secret, &secret_bytes),
    })
}

/// The two mailboxes of "Adding a person", under the same secret.
fn invite(secret: &PairingSecret, secret_bytes: &[u8; 10]) -> Value {
    let root = identity("root").0;
    let invite = PersonInvite {
        relay: "https://relay.example".into(),
        account: id(AccountId::new_unchecked, "a_", "account"),
        roots: vec![root.sign_key().to_b64()],
        account_secret: b64(&seed("account secret")),
        issuer: root.client_id().clone(),
    };
    let answer = PersonAnswer {
        name: "Partner's phone".into(),
        payload: "e30".into(),
        person_sig: b64(&[0u8; 64]),
    };
    let admitted = PersonAdmitted {
        grant: "e30.AA.AA".into(),
        first_v2: Some(TimeMs(T0)),
    };
    let nonce = |label: &str| -> [u8; 12] { seed(label)[..12].try_into().expect("12") };
    let boxed = |context: &str, plaintext: Value, label: &str| {
        let n = nonce(label);
        json!({
            "plaintext": json_string(&plaintext),
            "nonce": b64(&n),
            "box": secret.seal(context, &plaintext, n),
        })
    };
    use killjoy_model::{INVITE_CONTEXT, INVITE_GRANT_CONTEXT};
    json!({
        "id": secret.invite_id(),
        "key": b64(hkdf32(secret_bytes, INVITE_CONTEXT).as_ref()),
        "grant_id": secret.invite_grant_id(),
        "grant_key": b64(hkdf32(secret_bytes, INVITE_GRANT_CONTEXT).as_ref()),
        "invite": boxed(INVITE_CONTEXT, json!(invite), "invite nonce"),
        "answer": boxed(INVITE_CONTEXT, json!(answer), "answer nonce"),
        "admitted": boxed(INVITE_GRANT_CONTEXT, json!(admitted), "admitted nonce"),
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
        | CoreEvent::Foreground(_)
        | CoreEvent::Floating(_)
        | CoreEvent::Presence(_)
        | CoreEvent::Session(_)
        | CoreEvent::Notification(_)
        | CoreEvent::Context(_)
        | CoreEvent::Receipt(_)
        | CoreEvent::Report(_)
        | CoreEvent::Total(_)
        | CoreEvent::Rule(_)
        | CoreEvent::Retire(_)
        | CoreEvent::Cancel(_)
        | CoreEvent::Release(_)
        | CoreEvent::Mapping(_)
        | CoreEvent::Place(_)
        | CoreEvent::Location(_)
        | CoreEvent::Contribution(_)
        | CoreEvent::Heartbeat(_)
        | CoreEvent::Capabilities(_)
        | CoreEvent::Attestation(_)
        | CoreEvent::UnlockRequest(_)
        | CoreEvent::UnlockAnswer(_)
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
        | Condition::Context(_)
        | Condition::Device(_)
        | Condition::Place(_) => {}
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
    let (root_person, _) = person_key("root");
    let person: PersonId = root_person.person_id();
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
            target: None,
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
                Condition::Not(Box::new(Condition::Context(ContextIs::new(
                    "location", "home",
                )))),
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
            Condition::Aggregate(Aggregate {
                source: Source::TargetSeconds,
                target: Some(Target::Any(vec![Matcher::Category("reading".into())])),
                window: Window::Session,
                scope: Scope::Local,
                cmp: Cmp::Over,
                value: 600.0,
            }),
        ]),
        unless: Some(Exit {
            when: aggregate(
                Source::Events {
                    kind: "app.workout/finished".into(),
                    from: Some(app.client_id().clone()),
                    from_person: None,
                    field: Some("minutes".into()),
                    matching: [("kind".to_owned(), "run".to_owned())].into(),
                },
                Window::RollingMs(86_400_000),
                Scope::Shared,
                Cmp::AtLeast,
                30.0,
            ),
            grants_ms: Some(1_800_000),
            label: Some("Log 30m of workout".into()),
            url: Some("https://workout.example/log".into()),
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
        min_version: 2,
        retire: RetireTerms {
            delay_ms: 86_400_000,
            not_before: Some(TimeMs(T0 + 7 * TimeMs::DAY)),
            approver: Some(partner.clone()),
            or_event: Some(RetireEvent {
                kind: "app.pay/buyout".into(),
                from: app.client_id().clone(),
                matching: [("rule".to_owned(), rule_id("rule: video budget").to_string())].into(),
            }),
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
            or_event: None,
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
            or_event: None,
        },
    };
    // A v3 approval-exit rule naming a person (`from_person`).
    let approval_rule = Rule {
        id: rule_id("rule: partner approval"),
        kind: RuleKind::Block,
        owner: person.clone(),
        subject: person.clone(),
        name: "Ask Alex first".into(),
        target: Target::Any(vec![Matcher::Category("video".into())]),
        when: Condition::Always,
        unless: Some(Exit {
            when: aggregate(
                Source::Events {
                    kind: killjoy_model::UNLOCK_ANSWER.into(),
                    from: None,
                    from_person: Some(partner.clone()),
                    field: None,
                    matching: [
                        (
                            "rule".to_owned(),
                            rule_id("rule: partner approval").to_string(),
                        ),
                        ("decision".to_owned(), "grant".to_owned()),
                    ]
                    .into(),
                },
                Window::RollingMs(1_800_000),
                Scope::Local,
                Cmp::AtLeast,
                1.0,
            ),
            grants_ms: None,
            label: Some("500 new words in the thesis doc".into()),
            url: None,
        }),
        action: vec![Action::Block { close: false }],
        time: RuleTime {
            zone: Zone::Device,
            day_resets: 240,
        },
        on_silence: Silence {
            policy: SilencePolicy::Ignore,
            after_ms: 900_000,
        },
        min_version: 3,
        retire: RetireTerms {
            delay_ms: 86_400_000,
            not_before: None,
            approver: None,
            or_event: None,
        },
    };
    for rule in [&block, &allow, &capped, &approval_rule] {
        rule.validate().expect("sample rules are valid");
    }

    let session = |kind, cause| {
        CoreEvent::Session(Session {
            kind,
            app: Some("org.mozilla.firefox".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            domain: None,
            section: None,
            from: None,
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
        CoreEvent::Foreground(Foreground {
            duration_ms: 754_250,
            app: Some("org.mozilla.firefox".into()),
            domain: Some("youtube.com".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            section: Some("shorts".into()),
            title: Some("A video".into()),
            audible: true,
            video: true,
            items: Some(12),
        }),
        CoreEvent::Foreground(Foreground {
            duration_ms: 60_000,
            app: Some("org.example.notes".into()),
            ..Foreground::default()
        }),
        CoreEvent::Floating(Floating {
            duration_ms: 600_000,
            app: Some("org.mozilla.firefox".into()),
            domain: Some("youtube.com".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            section: Some("shorts".into()),
            over: Some(Front {
                app: Some("org.example.notes".into()),
                domain: Some("notes.example".into()),
                service: Some("notes".into()),
                category: Some("productivity".into()),
                section: Some("inbox".into()),
            }),
        }),
        CoreEvent::Floating(Floating {
            duration_ms: 45_000,
            app: Some("com.google.android.youtube".into()),
            ..Floating::default()
        }),
        CoreEvent::Presence(Presence {
            duration_ms: 120_000,
            state: PresenceState::Active,
        }),
        CoreEvent::Presence(Presence {
            duration_ms: 300_000,
            state: PresenceState::Idle,
        }),
        CoreEvent::Presence(Presence {
            duration_ms: 1_500,
            state: PresenceState::Locked,
        }),
        session(SessionKind::Unlock, SessionCause::Notification),
        session(SessionKind::Open, SessionCause::Link),
        session(SessionKind::Open, SessionCause::Launcher),
        session(SessionKind::Open, SessionCause::Unknown),
        // An open of one section of a site, from another.
        CoreEvent::Session(Session::open(
            Front {
                app: Some("org.mozilla.firefox".into()),
                domain: Some("youtube.com".into()),
                service: Some("youtube".into()),
                category: Some("video".into()),
                section: Some("shorts".into()),
            },
            Some(Front {
                app: Some("org.mozilla.firefox".into()),
                domain: Some("youtube.com".into()),
                service: Some("youtube".into()),
                category: Some("video".into()),
                section: Some("feed".into()),
            }),
            SessionCause::Link,
        )),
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
        CoreEvent::Rule(approval_rule.clone()),
        CoreEvent::Retire(Retire {
            rule: block.id.clone(),
        }),
        CoreEvent::Cancel(Cancel {
            retire: event_id("retire event"),
        }),
        // Gives up what devices are missing of a revoked device's rules,
        // naming the prefix of its rules log the signer holds.
        CoreEvent::Release(Release {
            client: device.client_id().clone(),
            rules: killjoy_model::RulesLog {
                count: 2,
                hash: b64(&seed("released rules log")),
            },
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
            wants_keys: Vec::new(),
            version: 1,
            clock: TimeMs(T0 - 2_000),
            platform: "linux".into(),
            rules: None,
        }),
        // A heartbeat that also carries its sender's rules log and asks for
        // a stream key.
        CoreEvent::Heartbeat(Heartbeat {
            wants_keys: vec![killjoy_model::WantedKey {
                stream: id(StreamId::new_unchecked, "s_", "app stream"),
                epoch: 2,
            }],
            version: 1,
            clock: TimeMs(T0 - 1_000),
            platform: "android".into(),
            rules: Some(killjoy_model::RulesLog {
                count: 3,
                hash: b64(&seed("rules log")),
            }),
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
            day: None,
        }),
        // A device's acceptance of a rule about its person, which goes in the
        // `rules` stream ("Accepting a rule about you").
        CoreEvent::Attestation(Attestation::accept(&event_id("rule event"))),
        // A claim of earned time, which names the rule-day it was earned for
        // ("Using a way through").
        CoreEvent::Attestation(Attestation {
            kind: Attestation::EARNED.into(),
            subject: Some(block.id.to_string()),
            value: None,
            detail: Some(killjoy_model::earn_detail(
                &["org.example.notes".into()],
                &[],
                30,
            )),
            day: Some(TimeMs(1_796_536_800_000)),
        }),
        CoreEvent::UnlockRequest(killjoy_model::UnlockRequest {
            rule: approval_rule.id.clone(),
            note: Some("Finished 500 words in Notion".into()),
            expires_at: TimeMs(T0 + TimeMs::HOUR),
        }),
        CoreEvent::UnlockAnswer(killjoy_model::UnlockAnswer {
            rule: approval_rule.id.clone(),
            request: Some(event_id("unlock request")),
            decision: killjoy_model::UnlockDecision::Grant,
            note: Some("Looks good!".into()),
        }),
        CoreEvent::UnlockAnswer(killjoy_model::UnlockAnswer {
            rule: approval_rule.id.clone(),
            request: Some(event_id("unlock request 2")),
            decision: killjoy_model::UnlockDecision::Decline,
            note: Some("Only 200 words so far.".into()),
        }),
        CoreEvent::Proposal(Proposal {
            add: Some(capped),
            retire: Some(block.id.clone()),
            mapping: None,
            place: None,
            reason: "Video is over three hours today.".into(),
        }),
        // An agent asking for a new app to be put under a category.
        CoreEvent::Proposal(Proposal {
            add: None,
            retire: None,
            mapping: Some(Mapping {
                op: MappingOp::Add,
                member: Matcher::App("com.example.puzzles".into()),
                label: Label::Category("games".into()),
            }),
            place: None,
            reason: "This new app is a game.".into(),
        }),
        // Model v4: reusable place zones (circles + Wi-Fi), slotted location
        // fixes, and a rule using Device, Place, and strict Context conditions.
        CoreEvent::Place(killjoy_model::Place {
            op: MappingOp::Add,
            name: "Office".into(),
            zone: killjoy_model::PlaceZone::Circle {
                lat: -33.8688,
                lon: 151.2093,
                radius_m: 150.0,
            },
        }),
        CoreEvent::Place(killjoy_model::Place {
            op: MappingOp::Add,
            name: "Office".into(),
            zone: killjoy_model::PlaceZone::Wifi {
                ssid: "CorpWiFi".into(),
            },
        }),
        CoreEvent::Location(killjoy_model::Location::fix(-33.8688, 151.2093, Some(12.5))),
        CoreEvent::Location(killjoy_model::Location::unavailable()),
        CoreEvent::Rule(Rule {
            id: rule_id("place and device block"),
            kind: RuleKind::Block,
            owner: person.clone(),
            subject: person.clone(),
            name: "No video at office on Android".into(),
            target: Target::Any(vec![Matcher::Category("video".into())]),
            when: Condition::All(vec![
                Condition::Device(killjoy_model::DeviceMatch::Platform("android".into())),
                Condition::Device(killjoy_model::DeviceMatch::Client(
                    device.client_id().clone(),
                )),
                Condition::Place(killjoy_model::PlaceCondition {
                    name: "Office".into(),
                    scope: Scope::Shared,
                    max_age_ms: Some(900_000),
                }),
                Condition::Context(ContextIs {
                    key: "focus_mode".into(),
                    is: "dnd".into(),
                    fail_closed: true,
                    max_age_ms: Some(600_000),
                }),
            ]),
            unless: None,
            action: vec![Action::Block { close: true }],
            time: RuleTime::default(),
            on_silence: Silence::default(),
            min_version: 4,
            retire: RetireTerms::default(),
        }),
        CoreEvent::Proposal(Proposal {
            add: None,
            retire: None,
            mapping: None,
            place: Some(killjoy_model::Place {
                op: MappingOp::Add,
                name: "Office".into(),
                zone: killjoy_model::PlaceZone::Wifi {
                    ssid: "OfficeGuest".into(),
                },
            }),
            reason: "Add the office Wi-Fi network.".into(),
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
            keepers: vec![identity("keeper").0.client_id().clone()],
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
            v: 2,
            account: account.clone(),
            client: subject.client_id().clone(),
            sign_key: subject.sign_key().to_b64(),
            enc_key: subject.enc_key().to_b64(),
            kind,
            person: person.clone(),
            person_key: Some(root_person.public_key().to_b64()),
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
        "prunes": [PrunePayload {
            v: 1,
            account: account.clone(),
            client: device.client_id().clone(),
            stream: ext.clone(),
            before: 1042,
            issued_at: TimeMs(T0 + 60_000),
            issuer: None,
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
        "person_invites": [PersonInvite {
            relay: "https://relay.example".into(),
            account: account.clone(),
            roots: vec![root.sign_key().to_b64()],
            account_secret: b64(&seed("account secret")),
            issuer: root.client_id().clone(),
        }],
        "person_answers": [PersonAnswer {
            name: "Partner's phone".into(),
            payload: "e30".into(),
            person_sig: b64(&[0u8; 64]),
        }],
        "person_admitted": [PersonAdmitted {
            grant: "e30.AA.AA".into(),
            first_v2: Some(TimeMs(T0)),
        }],
        "pairing_responses": [PairingResponse {
            relay: "https://relay.example".into(),
            account: account.clone(),
            person: person.clone(),
            grant: "e30.AA".into(),
            roots: vec![root.sign_key().to_b64()],
            account_secret: b64(&seed("account secret")),
            ext_stream: Some(ext.clone()),
            first_v2: Some(TimeMs(T0)),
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

fn account_link() -> Value {
    use crate::account_link::{
        link_check_code, open_link_answer, open_link_bundle, seal_link_answer_with,
        seal_link_bundle_with, AccountBundle, LinkId,
    };
    use crate::signed::sign_grant;
    use killjoy_model::{AttachAnswer, AttachOffer, GRANT_VERSION};
    use std::collections::BTreeMap;

    let id_bytes: [u8; 16] = seed("account-link/id")[..16].try_into().unwrap();
    let link_id = LinkId::from_bytes(id_bytes);
    let (device_key, _) = stream_key("account-link/device-key");
    let (page_key, _) = stream_key("account-link/page-key");
    let check_code = link_check_code(&link_id, device_key.public_key());

    let account = id(AccountId::new_unchecked, "a_", "account-link/account");
    let (root, _) = identity("account-link/root");
    let person_key = PersonKey::from_seed(&seed("account-link/person"));
    let (keeper, _) = identity("account-link/keeper");
    let secret = AccountSecret::from_bytes(seed("account-link/secret"));
    let keeper_payload = GrantPayload {
        v: GRANT_VERSION,
        account: account.clone(),
        client: keeper.client_id().clone(),
        sign_key: keeper.sign_key().to_b64(),
        enc_key: keeper.enc_key().to_b64(),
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
        issued_at: TimeMs(T0 + 1_000),
        expires_at: None,
        issuer: root.client_id().clone(),
    };
    let keeper_grant = sign_grant(&root, &keeper_payload, None);
    let bundle = AccountBundle::build(
        "https://relay.killjoy.day".into(),
        account,
        vec![root.sign_key().to_b64()],
        &secret,
        person_key.person_id(),
        Some(TimeMs(T0)),
        &keeper,
        keeper_grant,
    );
    let join_plain = serde_json::to_string(&bundle).expect("bundle json");
    let join_box = seal_link_answer_with(
        device_key.public_key(),
        &link_id,
        join_plain.as_bytes(),
        &mut FixedRng(seed("account-link/join-ephemeral").to_vec()),
    )
    .expect("seal join");
    assert_eq!(
        open_link_answer(&device_key, &link_id, &join_box)
            .expect("open join")
            .as_slice(),
        join_plain.as_bytes()
    );

    let attach = AttachAnswer {
        attach: AttachOffer {
            key: page_key.public_key().to_b64(),
            signup_ticket: None,
        },
    };
    let attach_plain = serde_json::to_string(&attach).expect("attach json");
    let attach_box = seal_link_answer_with(
        device_key.public_key(),
        &link_id,
        attach_plain.as_bytes(),
        &mut FixedRng(seed("account-link/attach-ephemeral").to_vec()),
    )
    .expect("seal attach");
    assert_eq!(
        open_link_answer(&device_key, &link_id, &attach_box)
            .expect("open attach")
            .as_slice(),
        attach_plain.as_bytes()
    );

    let bundle_plain = join_plain.clone();
    let bundle_box = seal_link_bundle_with(
        page_key.public_key(),
        &link_id,
        bundle_plain.as_bytes(),
        &mut FixedRng(seed("account-link/bundle-ephemeral").to_vec()),
    )
    .expect("seal bundle");
    assert_eq!(
        open_link_bundle(&page_key, &link_id, &bundle_box)
            .expect("open bundle")
            .as_slice(),
        bundle_plain.as_bytes()
    );

    json!({
        "link": {
            "id": link_id.to_base32(),
            "device_sk": b64(device_key.to_bytes().as_ref()),
            "device_pk": device_key.public_key().to_b64(),
            "check_code": check_code,
            "join_plain": join_plain,
            "join_box": join_box,
            "attach_plain": attach_plain,
            "attach_box": attach_box,
            "page_sk": b64(page_key.to_bytes().as_ref()),
            "page_pk": page_key.public_key().to_b64(),
            "bundle_plain": bundle_plain,
            "bundle_box": bundle_box,
        }
    })
}

fn all() -> Vec<(&'static str, Value)> {
    vec![
        ("event.json", event()),
        ("grants.json", grants()),
        ("request.json", request()),
        ("socket.json", socket_requests()),
        ("stream_key.json", stream_keys()),
        ("prune.json", prune()),
        ("pairing.json", pairing()),
        ("derivation.json", derivation()),
        ("event_unslotted.json", event_unslotted()),
        ("model.json", model()),
        ("account_link.rs.json", account_link()),
    ]
}

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../testdata/vectors")
}

#[test]
fn vectors_match_files() {
    let update = std::env::var_os("KILLJOY_UPDATE_VECTORS").is_some();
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
                 regenerate with `KILLJOY_UPDATE_VECTORS=1 cargo test -p killjoy-crypto vectors`.",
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
                if let Some(input) = map.get("person_signing_input") {
                    let key = SignPublicKey::from_b64(map["person_key"].as_str().expect("key"))
                        .expect("valid key");
                    key.verify_b64(
                        input.as_str().expect("string").as_bytes(),
                        map["person_sig"].as_str().expect("sig"),
                    )
                    .expect("person signature verifies");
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
    // Two events, nineteen grants, four revocations, nine malformed grants,
    // six version 1 account grants, two header requests, two WebSocket
    // requests, one stream key record, two prune records (one clearing a
    // revoked app's stream); and five person signatures.
    assert_eq!(count, 52);
}

/// Checks every `testdata/vectors/account_link*.json` file so that after
/// `account_link.ts.json` lands from the accounts-service branch, Rust checks
/// both its own vectors and the TypeScript vectors.
#[test]
fn account_link_vectors_verify() {
    use crate::account_link::{
        link_check_code, open_link_answer, open_link_bundle, AccountBundle, AccountLink,
        LinkAnswer, LinkId,
    };

    let mut checked = 0usize;
    for entry in std::fs::read_dir(dir()).expect("read vectors dir") {
        let path = entry.expect("dir entry").path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !name.starts_with("account_link") || !name.ends_with(".json") {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("read vector");
        let value: Value = serde_json::from_str(&text).expect("parse vector json");
        let link = &value["link"];

        let link_id = LinkId::from_base32(link["id"].as_str().expect("id")).expect("valid link id");
        let device_sk: [u8; 32] = from_b64(link["device_sk"].as_str().expect("device_sk"))
            .expect("b64")
            .try_into()
            .expect("32 bytes");
        let device_key = EncKeyPair::from_bytes(&device_sk);
        assert_eq!(
            device_key.public_key().to_b64(),
            link["device_pk"].as_str().expect("device_pk"),
            "{name}: device_pk"
        );
        assert_eq!(
            link_check_code(&link_id, device_key.public_key()),
            link["check_code"].as_str().expect("check_code"),
            "{name}: check_code"
        );

        let page_sk: [u8; 32] = from_b64(link["page_sk"].as_str().expect("page_sk"))
            .expect("b64")
            .try_into()
            .expect("32 bytes");
        let page_key = EncKeyPair::from_bytes(&page_sk);
        assert_eq!(
            page_key.public_key().to_b64(),
            link["page_pk"].as_str().expect("page_pk"),
            "{name}: page_pk"
        );

        let join_plain = link["join_plain"].as_str().expect("join_plain");
        let join_box = link["join_box"].as_str().expect("join_box");
        let opened_join = open_link_answer(&device_key, &link_id, join_box).expect("open join_box");
        assert_eq!(
            std::str::from_utf8(&opened_join).expect("utf8"),
            join_plain,
            "{name}: join_plain"
        );
        let account_link = AccountLink::from_parts(link_id.clone(), device_key.clone());
        match account_link
            .open_answer(join_box)
            .expect("parse join answer")
        {
            LinkAnswer::Join(bundle) => {
                bundle.keeper_identity().expect("valid keeper identity");
                bundle.account_secret().expect("valid account secret");
            }
            LinkAnswer::Attach(_) => panic!("{name}: expected join bundle"),
        }

        let attach_plain = link["attach_plain"].as_str().expect("attach_plain");
        let attach_box = link["attach_box"].as_str().expect("attach_box");
        let opened_attach =
            open_link_answer(&device_key, &link_id, attach_box).expect("open attach_box");
        assert_eq!(
            std::str::from_utf8(&opened_attach).expect("utf8"),
            attach_plain,
            "{name}: attach_plain"
        );
        match account_link
            .open_answer(attach_box)
            .expect("parse attach answer")
        {
            LinkAnswer::Attach(offer) => {
                assert_eq!(
                    offer.key,
                    page_key.public_key().to_b64(),
                    "{name}: offer key"
                );
            }
            LinkAnswer::Join(_) => panic!("{name}: expected attach offer"),
        }

        let bundle_plain = link["bundle_plain"].as_str().expect("bundle_plain");
        let bundle_box = link["bundle_box"].as_str().expect("bundle_box");
        let opened_bundle =
            open_link_bundle(&page_key, &link_id, bundle_box).expect("open bundle_box");
        assert_eq!(
            std::str::from_utf8(&opened_bundle).expect("utf8"),
            bundle_plain,
            "{name}: bundle_plain"
        );
        let bundle: AccountBundle = serde_json::from_str(bundle_plain).expect("parse bundle_plain");
        bundle.keeper_identity().expect("valid bundle keeper");

        // Re-sealing with our implementation must also open cleanly.
        let resealed = account_link
            .seal_bundle(page_key.public_key(), &bundle)
            .expect("reseal bundle");
        let reopened = open_link_bundle(&page_key, &link_id, &resealed).expect("reopen");
        let reparsed: AccountBundle = serde_json::from_slice(&reopened).expect("reparse resealed");
        assert_eq!(reparsed, bundle, "{name}: round-trip bundle");

        // Agent link answers (`admitted_plain` / `admitted_box`) exist only in
        // `account_link.ts.json` (the Rust core does not run agent links), so
        // verify the HPKE box when present.
        if let (Some(admitted_plain), Some(admitted_box)) = (
            link["admitted_plain"].as_str(),
            link["admitted_box"].as_str(),
        ) {
            let opened_admitted =
                open_link_answer(&device_key, &link_id, admitted_box).expect("open admitted_box");
            assert_eq!(
                std::str::from_utf8(&opened_admitted).expect("utf8"),
                admitted_plain,
                "{name}: admitted_plain"
            );
        }

        checked += 1;
    }
    assert!(checked >= 1, "expected at least account_link.rs.json");
}

#[test]
#[ignore = "writes target/tmp/model.json for rcargo --pull"]
fn write_model_vector() {
    let text = serde_json::to_string_pretty(&model()).expect("json") + "\n";
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/tmp/model.json");
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).expect("create target/tmp");
    }
    std::fs::write(&out, text).expect("write vector");
}
