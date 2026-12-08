//! The web app's account against a small account made here: a root device
//! and the web app, admitted with a limited grant.

use std::collections::BTreeMap;

use killjoy_crypto::{
    new_account_id, new_event_id, sign_grant, sign_payload, AccountSecret, Identity, PersonKey,
};
use killjoy_model::{
    AddBlockCap, ClientKind, GrantPayload, PersonId, RuleCaps, StreamClass, StreamOp, TimeMs,
    ALL_STREAMS,
};
use serde_json::{json, Value};

use super::*;

const HOUR: i64 = 3_600_000;

struct World {
    device: Identity,
    web: Identity,
    person: PersonId,
    /// The person key and the root device's grant, to admit another device
    /// of the person; only [`World::new`] keeps them.
    admit: Option<(PersonKey, GrantPayload)>,
    secret: AccountSecret,
    core: Core,
    seq: u64,
}

impl World {
    /// A device made the account at t=1000 and admitted the web app at
    /// t=2000, reading `summary`, `rules`, `state` and the device's
    /// `detail`, appending to `rules`, adding blocks retirable within a day
    /// and starting retirements.
    fn new() -> Self {
        Self::reading_detail(true)
    }

    /// As [`World::new`], with or without the device's `detail` stream.
    fn reading_detail(detail: bool) -> Self {
        let device = Identity::generate();
        let web = Identity::generate();
        let account = new_account_id();
        let person_key = PersonKey::generate();
        let person = person_key.person_id();
        let secret = AccountSecret::generate();
        let root = GrantPayload {
            v: 2,
            account: account.clone(),
            client: device.client_id().clone(),
            sign_key: device.sign_key().to_b64(),
            enc_key: device.enc_key().to_b64(),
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
            issued_at: TimeMs(1_000),
            expires_at: None,
            issuer: device.client_id().clone(),
        };
        let stream = |class, owner| secret.stream_id(class, owner).to_string();
        let mut streams: BTreeMap<String, Vec<StreamOp>> = BTreeMap::new();
        for s in [
            stream(StreamClass::Summary, None),
            stream(StreamClass::State, None),
        ] {
            streams.insert(s, vec![StreamOp::Read]);
        }
        if detail {
            streams.insert(
                stream(StreamClass::Detail, Some(device.client_id())),
                vec![StreamOp::Read],
            );
        }
        streams.insert(
            stream(StreamClass::Rules, None),
            vec![StreamOp::Read, StreamOp::Append],
        );
        let grant = GrantPayload {
            client: web.client_id().clone(),
            sign_key: web.sign_key().to_b64(),
            enc_key: web.enc_key().to_b64(),
            kind: ClientKind::App,
            streams,
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: Some(24 * HOUR as u64),
                }),
                add_allow: false,
                retire: true,
            }),
            issue: false,
            issued_at: TimeMs(2_000),
            ..root.clone()
        };
        let setup = json!({
            "account": account,
            "me": web.client_id(),
            "person": person,
            "roots": [device.sign_key().to_b64()],
            "secret": secret.to_b64().to_string(),
            "name": "web",
            "zone": "Etc/UTC",
            "own_ext": killjoy_crypto::ext_stream_for(&account, web.client_id()),
        });
        let mut core = Core::new(&setup.to_string()).unwrap();
        let listed = json!({
            "grants": [
                { "grant": sign_grant(&device, &root, Some(&person_key)), "registered_at": 1_000 },
                { "grant": sign_payload(&device, &grant), "registered_at": 2_000 },
            ],
            "revocations": [],
        });
        assert!(core.set_grants(&listed.to_string(), 3_000.0).unwrap());
        World {
            device,
            web,
            person,
            admit: Some((person_key, root)),
            secret,
            core,
            seq: 0,
        }
    }

    /// An event as the SDK hands it over, verified and decrypted.
    fn event(
        &mut self,
        sender: &Identity,
        class: StreamClass,
        kind: &str,
        time: i64,
        received: i64,
        data: Value,
    ) -> Value {
        self.seq += 1;
        let owner = (class == StreamClass::Detail).then(|| sender.client_id());
        json!({
            "id": new_event_id(TimeMs(time)),
            "stream": self.secret.stream_id(class, owner),
            "sender": sender.client_id(),
            "seq": self.seq,
            "received": received,
            "type": kind,
            "time": time,
            "data": data,
        })
    }

    fn ingest(&mut self, events: Vec<Value>) -> Value {
        serde_json::from_str(&self.core.ingest(&Value::Array(events).to_string()).unwrap()).unwrap()
    }

    fn rules(&mut self, now: i64) -> Vec<Value> {
        let at = json!({ "now": now, "last_heard": now }).to_string();
        let rules: Value = serde_json::from_str(&self.core.rules(&at).unwrap()).unwrap();
        rules["rules"].as_array().unwrap().clone()
    }

    fn block(&self, app: &str, delay_ms: i64) -> Value {
        let rule = json!({
            "kind": "block",
            "target": { "any": [{ "app": app }] },
            "action": [{ "do": "block" }],
            "retire": { "delay_ms": delay_ms },
        });
        serde_json::from_str(&self.core.new_rule(&rule.to_string()).unwrap()).unwrap()
    }
}

#[test]
fn a_devices_block_is_in_force_as_the_device_would_say() {
    let mut w = World::new();
    let rule = w.block("org.example.game", 2 * HOUR);
    assert_eq!(rule["owner"], json!(w.person));
    let device = w.device.clone();
    let event = w.event(
        &device,
        StreamClass::Rules,
        "core/rule",
        10_000,
        10_000,
        rule.clone(),
    );
    let out = w.ingest(vec![event]);
    assert_eq!(out["stored"], 1);
    assert_eq!(out["rules_changed"], true);
    let rules = w.rules(20_000);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0]["rule"]["id"], rule["id"]);
    assert_eq!(rules[0]["in_force"], true);

    let decide = json!({ "app": "org.example.game" }).to_string();
    let at = json!({ "now": 20_000 }).to_string();
    let decision: Value = serde_json::from_str(&w.core.decide(&decide, &at).unwrap()).unwrap();
    assert_eq!(decision["allowed"], false);
}

#[test]
fn a_retirement_from_the_web_waits_out_the_rules_delay() {
    let mut w = World::new();
    let rule = w.block("org.example.game", 2 * HOUR);
    let (device, web) = (w.device.clone(), w.web.clone());
    let added = w.event(
        &device,
        StreamClass::Rules,
        "core/rule",
        10_000,
        10_000,
        rule.clone(),
    );
    let retire = w.event(
        &web,
        StreamClass::Rules,
        "core/retire",
        20_000,
        20_000,
        json!({ "rule": rule["id"] }),
    );
    let out = w.ingest(vec![added, retire]);
    assert_eq!(out["stored"], 2, "{out}");

    let rules = w.rules(30_000);
    assert_eq!(rules[0]["in_force"], true);
    assert_eq!(rules[0]["retiring"][0]["at"], json!(20_000 + 2 * HOUR));

    let later = w.rules(20_000 + 2 * HOUR - 1);
    assert_eq!(later[0]["in_force"], true);
    let after = w.rules(20_000 + 2 * HOUR);
    assert_eq!(after[0]["in_force"], false);
    assert!(after[0]["retired"].is_number());
}

/// An acceptance or an approval changes what is in force, so the screens
/// are told at once rather than at the next periodic refresh.
#[test]
fn an_attestation_changes_the_rules() {
    let mut w = World::new();
    let device = w.device.clone();
    let accept = w.event(
        &device,
        StreamClass::Rules,
        "core/attestation",
        10_000,
        10_000,
        json!({ "kind": "accept", "subject": "0000000000000000000000000a" }),
    );
    assert_eq!(w.ingest(vec![accept])["rules_changed"], true);
    let approval = w.event(
        &device,
        StreamClass::State,
        "core/attestation",
        11_000,
        11_000,
        json!({ "kind": "approval", "subject": "0000000000000000000000000b" }),
    );
    assert_eq!(w.ingest(vec![approval])["rules_changed"], true);
}

#[test]
fn an_event_heard_twice_counts_once() {
    let mut w = World::new();
    let rule = w.block("org.example.game", 2 * HOUR);
    let (device, web) = (w.device.clone(), w.web.clone());
    let added = w.event(
        &device,
        StreamClass::Rules,
        "core/rule",
        10_000,
        10_000,
        rule.clone(),
    );
    let retire = w.event(
        &web,
        StreamClass::Rules,
        "core/retire",
        20_000,
        20_000,
        json!({ "rule": rule["id"] }),
    );
    w.ingest(vec![added, retire.clone()]);
    // The echo of the web app's own write, from the relay.
    let again = w.ingest(vec![retire]);
    assert_eq!(again["stored"], 1);
    assert_eq!(again["rules_changed"], false);
    let rules = w.rules(30_000);
    assert_eq!(rules[0]["retiring"].as_array().unwrap().len(), 1);
}

#[test]
fn a_block_beyond_the_web_apps_cap_is_dropped() {
    let mut w = World::new();
    let rule = w.block("org.example.game", 7 * 24 * HOUR);
    let web = w.web.clone();
    let event = w.event(&web, StreamClass::Rules, "core/rule", 10_000, 10_000, rule);
    let out = w.ingest(vec![event]);
    assert_eq!(out["stored"], 0);
    assert_eq!(
        out["dropped"][0]["reason"],
        "block exceeds sender's retirement delay cap"
    );
    assert!(w.rules(20_000).is_empty());
}

/// Usage comes from what devices observed, `core/foreground` intervals
/// with `core/presence`, worked out as a device works it out, and from the
/// `core/usage` events devices recorded before; labels are the catalogue's
/// with the account's mappings.
#[test]
fn usage_is_derived_from_each_devices_detail_stream() {
    let mut w = World::new();
    let device = w.device.clone();
    const YOUTUBE: &str = "com.google.android.youtube";
    // Recorded the old way: ten minutes.
    let old = w.event(
        &device,
        StreamClass::Detail,
        "core/usage",
        HOUR,
        HOUR + 1,
        json!({ "seconds": 600, "app": YOUTUBE }),
    );
    // Observed: twenty minutes in front, the last ten of them idle and
    // silent, so only the first ten count.
    let front = w.event(
        &device,
        StreamClass::Detail,
        "core/foreground",
        2 * HOUR,
        2 * HOUR + 20 * 60_000,
        json!({ "duration_ms": 20 * 60_000, "app": YOUTUBE }),
    );
    let active = w.event(
        &device,
        StreamClass::Detail,
        "core/presence",
        2 * HOUR,
        2 * HOUR + 10 * 60_000,
        json!({ "duration_ms": 10 * 60_000, "state": "active" }),
    );
    let idle = w.event(
        &device,
        StreamClass::Detail,
        "core/presence",
        2 * HOUR + 10 * 60_000,
        2 * HOUR + 20 * 60_000,
        json!({ "duration_ms": 10 * 60_000, "state": "idle" }),
    );
    // Grants carry no names: the device names itself in its directory.
    let directory = w.event(
        &device,
        StreamClass::State,
        "core/directory",
        HOUR,
        HOUR,
        json!({ "streams": [{
            "stream": killjoy_crypto::new_ext_stream_id(),
            "class": "ext",
            "owner": device.client_id(),
            "name": "laptop",
        }] }),
    );
    w.ingest(vec![directory, old, front, active, idle]);
    let summary = |query: Value| -> Value {
        serde_json::from_str(
            &w.core
                .usage_summary(&query.to_string(), (3 * HOUR) as f64)
                .unwrap(),
        )
        .unwrap()
    };
    let by_category = summary(json!({ "from": 0, "to": 3 * HOUR, "group_by": "category" }));
    assert_eq!(by_category["total_seconds"], 1200);
    assert_eq!(by_category["groups"][0]["key"], "video");

    let by_device = summary(json!({ "from": 0, "to": 3 * HOUR, "group_by": "device" }));
    assert_eq!(by_device["groups"][0]["name"], "laptop");

    // Only time the person was active: the old event says nothing about
    // presence, so it is left out.
    let active_only = summary(json!({
        "from": 0, "to": 3 * HOUR, "group_by": "category", "active": true
    }));
    assert_eq!(active_only["total_seconds"], 600);

    let query = json!({ "from": 0, "to": 3 * HOUR }).to_string();
    let detail: Value = serde_json::from_str(&w.core.usage_detail(&query).unwrap()).unwrap();
    let intervals = detail["intervals"].as_array().unwrap();
    assert_eq!(intervals.len(), 2);
    assert_eq!(intervals[0]["basis"], Value::Null);
    assert_eq!(intervals[1]["basis"], "active");
    assert_eq!(intervals[1]["end"], 2 * HOUR + 10 * 60_000);
}

#[test]
fn a_slotted_event_replaces_the_one_before() {
    let mut w = World::new();
    let device = w.device.clone();
    let mut first = w.event(
        &device,
        StreamClass::State,
        "core/capabilities",
        1_000,
        5_000,
        json!({ "platform": "linux", "observe": [], "enforce": [] }),
    );
    first["slot"] = json!("caps");
    let mut second = w.event(
        &device,
        StreamClass::State,
        "core/capabilities",
        2_000,
        6_000,
        json!({ "platform": "linux", "observe": ["foreground"], "enforce": ["block"] }),
    );
    second["slot"] = json!("caps");
    w.ingest(vec![first, second]);
    assert_eq!(w.core.len(), 1);
    let devices: Value = serde_json::from_str(&w.core.devices(7_000.0).unwrap()).unwrap();
    let laptop = devices["devices"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["kind"] == "device")
        .unwrap()
        .clone();
    assert_eq!(laptop["capabilities"]["enforce"], json!(["block"]));
}

#[test]
fn a_revocation_ends_what_the_client_sent_after_it() {
    let mut w = World::new();
    let rule = w.block("org.example.game", HOUR);
    let web = w.web.clone();
    let late = w.event(&web, StreamClass::Rules, "core/rule", 9_000, 9_000, rule);
    w.ingest(vec![late]);
    assert_eq!(w.rules(10_000).len(), 1);
    let revocation = killjoy_model::RevocationPayload {
        v: 1,
        account: w.core.roster.account().clone(),
        client: w.web.client_id().clone(),
        revoked_at: TimeMs(8_000),
        issuer: w.device.client_id().clone(),
    };
    let listed = json!({
        "grants": [],
        "revocations": [{ "revocation": sign_payload(&w.device, &revocation), "registered_at": 8_500 }],
    });
    assert!(w.core.set_grants(&listed.to_string(), 10_000.0).unwrap());
    assert!(w.rules(10_000).is_empty());
}

#[test]
fn explain_rule_lists_other_devices_detail_pieces() {
    let mut w = World::new();
    let device = w.device.clone();
    let rule_id = "r_videolimitaaaaaaaaaaaaaaaa";
    let rule = json!({
        "id": rule_id,
        "owner": w.person,
        "subject": w.person,
        "kind": "block",
        "name": "Video hour",
        "target": { "any": [{ "category": "video" }] },
        "when": {
            "aggregate": {
                "source": "target_seconds",
                "window": "day",
                "scope": "shared",
                "cmp": "over",
                "value": 3600.0
            }
        },
        "action": [{ "do": "block" }],
        "time": { "zone": "UTC", "day_resets": 0 },
        "retire": { "delay_ms": 0 }
    });
    let rule_ev = w.event(&device, StreamClass::Rules, "core/rule", 1_000, 1_000, rule);
    let front = w.event(
        &device,
        StreamClass::Detail,
        "core/foreground",
        2 * HOUR,
        2 * HOUR + 15 * 60_000,
        json!({
            "duration_ms": 15 * 60_000,
            "app": "org.mozilla.firefox",
            "domain": "youtube.com",
            "audible": true
        }),
    );
    let active = w.event(
        &device,
        StreamClass::Detail,
        "core/presence",
        2 * HOUR,
        2 * HOUR + 10 * 60_000,
        json!({ "duration_ms": 10 * 60_000, "state": "active" }),
    );
    let idle = w.event(
        &device,
        StreamClass::Detail,
        "core/presence",
        2 * HOUR + 10 * 60_000,
        2 * HOUR + 15 * 60_000,
        json!({ "duration_ms": 5 * 60_000, "state": "idle" }),
    );
    let contrib = w.event(
        &device,
        StreamClass::State,
        "core/contribution",
        2 * HOUR + 15 * 60_000,
        2 * HOUR + 15 * 60_000,
        json!({
            "rule": rule_id,
            "aggregate": 0,
            "window_start": 0,
            "value": 900.0
        }),
    );
    w.ingest(vec![rule_ev, front, active, idle, contrib]);

    let at = json!({ "now": 3 * HOUR }).to_string();
    let explained: Value =
        serde_json::from_str(&w.core.explain_rule(rule_id, &at).unwrap()).unwrap();
    let agg = &explained["aggregates"][0];
    assert_eq!(agg["value"], 900.0);
    assert_eq!(agg["own"], 0.0);
    assert_eq!(agg["counted"].as_array().unwrap().len(), 0);
    let other = agg["other_counted"].as_array().unwrap();
    assert_eq!(other.len(), 2);
    assert_eq!(other[0]["device"], device.client_id().as_str());
    assert_eq!(other[0]["basis"], "active");
    assert_eq!(other[0]["domain"], "youtube.com");
    assert_eq!(other[1]["basis"], "audible");
}

/// A rule counted on each device: the browser has no usage of its own, so
/// it counts the rule as the device does, from the intervals the device sent.
#[test]
fn a_rule_counted_per_device_shows_each_devices_count() {
    let mut w = World::new();
    let device = w.device.clone();
    let rule_id = "r_videoeachdeviceaaaaaaaaaaa";
    let rule = json!({
        "id": rule_id,
        "owner": w.person,
        "subject": w.person,
        "kind": "block",
        "name": "Video hour on each device",
        "target": { "any": [{ "category": "video" }] },
        "when": {
            "aggregate": {
                "source": "target_seconds",
                "window": "day",
                "scope": "local",
                "cmp": "over",
                "value": 3600.0
            }
        },
        "action": [{ "do": "block" }],
        "time": { "zone": "UTC", "day_resets": 0 },
        "retire": { "delay_ms": 0 }
    });
    let rule_ev = w.event(&device, StreamClass::Rules, "core/rule", 1_000, 1_000, rule);
    let front = w.event(
        &device,
        StreamClass::Detail,
        "core/foreground",
        2 * HOUR,
        2 * HOUR + 15 * 60_000,
        // As a device records it: with the catalogue's labels.
        json!({
            "duration_ms": 15 * 60_000,
            "app": "com.google.android.youtube",
            "service": "youtube",
            "category": "video"
        }),
    );
    let active = w.event(
        &device,
        StreamClass::Detail,
        "core/presence",
        2 * HOUR,
        2 * HOUR + 15 * 60_000,
        json!({ "duration_ms": 15 * 60_000, "state": "active" }),
    );
    w.ingest(vec![rule_ev, front, active]);

    let rules = w.rules(3 * HOUR);
    let progress = &rules[0]["progress"];
    assert_eq!(progress["value"], 900.0);
    assert_eq!(progress["limit"], 3600.0);
    assert_eq!(progress.get("shared"), None);
    let by_device = progress["by_device"].as_array().unwrap();
    assert_eq!(by_device.len(), 1);
    assert_eq!(by_device[0]["device"], device.client_id().as_str());
    assert_eq!(by_device[0]["value"], 900.0);

    let at = json!({ "now": 3 * HOUR }).to_string();
    let explained: Value =
        serde_json::from_str(&w.core.explain_rule(rule_id, &at).unwrap()).unwrap();
    let agg = &explained["aggregates"][0];
    assert_eq!(agg["value"], 900.0);
    assert_eq!(agg["own"], 0.0);
    assert_eq!(
        agg["contributions"][0]["device"],
        device.client_id().as_str()
    );
    assert_eq!(agg["contributions"][0]["value"], 900.0);
    let other = agg["other_counted"].as_array().unwrap();
    assert_eq!(other.len(), 1);
    assert_eq!(other[0]["device"], device.client_id().as_str());
    assert_eq!(other[0]["app"], "com.google.android.youtube");
}

/// Without the right to read a device's usage, the browser can't count a
/// rule counted on each device, and reports no progress rather than zero.
#[test]
fn a_rule_counted_per_device_has_no_progress_without_readable_usage() {
    for detail in [true, false] {
        let mut w = World::reading_detail(detail);
        let device = w.device.clone();
        let rule = json!({
            "id": "r_videoeachdevicebbbbbbbbbbb",
            "owner": w.person,
            "subject": w.person,
            "kind": "block",
            "target": { "any": [{ "category": "video" }] },
            "when": { "aggregate": {
                "source": "target_seconds", "window": "day", "scope": "local", "cmp": "over", "value": 60.0
            } },
            "action": [{ "do": "block" }],
            "time": { "zone": "UTC", "day_resets": 0 },
            "retire": { "delay_ms": 0 }
        });
        let rule_ev = w.event(&device, StreamClass::Rules, "core/rule", 1_000, 1_000, rule);
        w.ingest(vec![rule_ev]);
        let progress = &w.rules(3 * HOUR)[0]["progress"];
        if detail {
            assert_eq!(progress["by_device"][0]["value"], 0.0);
        } else {
            assert_eq!(*progress, Value::Null);
        }
    }
}

/// An account made with version 1 grants keeps its rules when it moves to
/// version 2: the version 1 grants registered before the first version 2
/// grant stay valid, so a block a version 1 device added stays in force,
/// while a version 1 grant registered after that point counts for nothing.
#[test]
fn an_account_made_with_version_1_grants_upgrades_without_losing_a_block() {
    let device = Identity::generate();
    let laptop = Identity::generate();
    let late = Identity::generate();
    let web = Identity::generate();
    let account = new_account_id();
    let person = killjoy_crypto::new_person_id();
    let secret = AccountSecret::generate();
    let everything = |client: &Identity, issued_at: i64| GrantPayload {
        v: 1,
        account: account.clone(),
        client: client.client_id().clone(),
        sign_key: client.sign_key().to_b64(),
        enc_key: client.enc_key().to_b64(),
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
        issuer: device.client_id().clone(),
    };
    // Version 1: the root, then a laptop of the same person.
    let root = everything(&device, 1_000);
    let laptop_grant = everything(&laptop, 2_000);
    // After the upgrade: the web app under a version 2 grant from the root
    // (a keyless person from version 1 keeps no person key), and a version
    // 1 grant someone registered after it.
    let web_grant = GrantPayload {
        v: 2,
        client: web.client_id().clone(),
        sign_key: web.sign_key().to_b64(),
        enc_key: web.enc_key().to_b64(),
        kind: ClientKind::App,
        issue: false,
        issued_at: TimeMs(5_000),
        ..root.clone()
    };
    let late_grant = everything(&late, 6_000);
    let setup = json!({
        "account": account,
        "me": web.client_id(),
        "person": person,
        "roots": [device.sign_key().to_b64()],
        "secret": secret.to_b64().to_string(),
        "name": "web",
        "zone": "Etc/UTC",
    });
    let mut core = Core::new(&setup.to_string()).unwrap();
    let listed = json!({
        "grants": [
            { "grant": sign_payload(&device, &root), "registered_at": 1_000 },
            { "grant": sign_payload(&device, &laptop_grant), "registered_at": 2_000 },
            { "grant": sign_payload(&device, &web_grant), "registered_at": 5_000 },
            { "grant": sign_payload(&device, &late_grant), "registered_at": 6_000 },
        ],
        "revocations": [],
    });
    assert!(core.set_grants(&listed.to_string(), 7_000.0).unwrap());
    let mut w = World {
        device,
        web,
        person,
        secret,
        core,
        seq: 0,
        admit: None,
    };
    let block = w.block("org.example.game", 2 * HOUR);
    let from_laptop = w.event(
        &laptop,
        StreamClass::Rules,
        "core/rule",
        3_000,
        3_000,
        block.clone(),
    );
    let other = w.block("org.example.chat", 2 * HOUR);
    let from_late = w.event(&late, StreamClass::Rules, "core/rule", 8_000, 8_000, other);
    w.ingest(vec![from_laptop, from_late]);
    let rules = w.rules(10_000);
    assert_eq!(rules.len(), 1, "only the laptop's block counts: {rules:?}");
    assert_eq!(rules[0]["rule"]["id"], block["id"]);
    assert_eq!(rules[0]["in_force"], true);
}

/// Decision F in the browser, as on a device: the web app's own addition to
/// a category is kept and counts against the blocks it could have added
/// itself, not against a week-long one.
#[test]
fn the_web_apps_mapping_counts_only_against_blocks_within_its_cap() {
    let mut w = World::new();
    let games = |w: &World, name: &str, delay_ms: i64| {
        let rule = json!({
            "kind": "block",
            "name": name,
            "target": { "any": [{ "category": "games" }] },
            "action": [{ "do": "block" }],
            "retire": { "delay_ms": delay_ms },
        });
        serde_json::from_str::<Value>(&w.core.new_rule(&rule.to_string()).unwrap()).unwrap()
    };
    let (hour, week) = (games(&w, "hour", HOUR), games(&w, "week", 7 * 24 * HOUR));
    let (device, web) = (w.device.clone(), w.web.clone());
    let events = vec![
        w.event(&device, StreamClass::Rules, "core/rule", 10_000, 10_000, hour.clone()),
        w.event(&device, StreamClass::Rules, "core/rule", 10_000, 10_000, week),
        w.event(
            &web,
            StreamClass::Rules,
            "core/mapping",
            11_000,
            11_000,
            json!({ "op": "add", "member": { "app": "org.example.chess" }, "label": { "category": "games" } }),
        ),
    ];
    let out = w.ingest(events);
    assert_eq!(out["stored"], 3, "{out}");
    let decide = json!({ "app": "org.example.chess" }).to_string();
    let at = json!({ "now": 20_000 }).to_string();
    let decision: Value = serde_json::from_str(&w.core.decide(&decide, &at).unwrap()).unwrap();
    let by: Vec<&Value> = decision["restrictions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| &r["rule"])
        .collect();
    assert_eq!(by, vec![&hour["id"]]);
}

/// An account that moved from version 1 grants to version 2, as the relay
/// lists it to a browser: a root and a laptop under version 1, the web app
/// under version 2, and `late`, a version 1 grant an honest relay would
/// never list after the web app's.
struct Upgraded {
    device: Identity,
    laptop: Identity,
    late: Identity,
    web: Identity,
    person: PersonId,
    secret: AccountSecret,
    setup: Value,
    root: String,
    laptop_grant: String,
    web_grant: String,
    late_grant: String,
}

impl Upgraded {
    fn new() -> Self {
        let device = Identity::generate();
        let laptop = Identity::generate();
        let late = Identity::generate();
        let web = Identity::generate();
        let account = new_account_id();
        let person = killjoy_crypto::new_person_id();
        let secret = AccountSecret::generate();
        let everything = |client: &Identity, issued_at: i64| GrantPayload {
            v: 1,
            account: account.clone(),
            client: client.client_id().clone(),
            sign_key: client.sign_key().to_b64(),
            enc_key: client.enc_key().to_b64(),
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
            issuer: device.client_id().clone(),
        };
        let root = everything(&device, 1_000);
        let web_grant = GrantPayload {
            v: 2,
            client: web.client_id().clone(),
            sign_key: web.sign_key().to_b64(),
            enc_key: web.enc_key().to_b64(),
            kind: ClientKind::App,
            issue: false,
            issued_at: TimeMs(5_000),
            ..root.clone()
        };
        let setup = json!({
            "account": account,
            "me": web.client_id(),
            "person": person,
            "roots": [device.sign_key().to_b64()],
            "secret": secret.to_b64().to_string(),
            "name": "web",
            "zone": "Etc/UTC",
        });
        Upgraded {
            root: sign_payload(&device, &root),
            laptop_grant: sign_payload(&device, &everything(&laptop, 2_000)),
            web_grant: sign_payload(&device, &web_grant),
            late_grant: sign_payload(&device, &everything(&late, 6_000)),
            device,
            laptop,
            late,
            web,
            person,
            secret,
            setup,
        }
    }

    /// A visit: the core opened with what the browser saved before
    /// (`first_v2`), given the relay's listing with these registration times
    /// for the laptop's, the web app's and `late`'s grants.
    fn visit(&self, first_v2: Option<i64>, laptop_at: i64, web_at: i64, late_at: i64) -> World {
        let mut setup = self.setup.clone();
        if let Some(first_v2) = first_v2 {
            setup["first_v2"] = json!(first_v2);
        }
        let mut core = Core::new(&setup.to_string()).unwrap();
        let listed = json!({
            "grants": [
                { "grant": self.root, "registered_at": 1_000 },
                { "grant": self.laptop_grant, "registered_at": laptop_at },
                { "grant": self.web_grant, "registered_at": web_at },
                { "grant": self.late_grant, "registered_at": late_at },
            ],
            "revocations": [],
        });
        core.set_grants(&listed.to_string(), 20_000.0).unwrap();
        World {
            device: self.device.clone(),
            web: self.web.clone(),
            person: self.person.clone(),
            secret: self.secret.clone(),
            core,
            seq: 0,
            admit: None,
        }
    }

    /// A block from the laptop at t=3000 and one from `late` at t=8000.
    /// Returns which of their rule ids are in force at t=10000.
    fn in_force(&self, w: &mut World) -> (bool, bool) {
        let from_laptop = w.block("org.example.game", 2 * HOUR);
        let from_late = w.block("org.example.chat", 2 * HOUR);
        let a = w.event(
            &self.laptop,
            StreamClass::Rules,
            "core/rule",
            3_000,
            3_000,
            from_laptop.clone(),
        );
        let b = w.event(
            &self.late,
            StreamClass::Rules,
            "core/rule",
            8_000,
            8_000,
            from_late.clone(),
        );
        w.ingest(vec![a, b]);
        let rules = w.rules(10_000);
        let held = |rule: &Value| {
            rules
                .iter()
                .any(|r| r["rule"]["id"] == rule["id"] && r["in_force"] == json!(true))
        };
        (held(&from_laptop), held(&from_late))
    }
}

fn disputes(w: &World) -> Vec<Value> {
    serde_json::from_str::<Vec<Value>>(&w.core.disputes().unwrap()).unwrap()
}

/// Second review, finding 4, in the browser: a relay that lists the first
/// version 2 grant earlier on a later visit, to cut off a version 1 device,
/// is not followed once the browser saved the cut-off, and the browser says
/// so. A browser with nothing saved can't tell and takes the relay's order.
#[test]
fn a_saved_cut_off_holds_against_a_backdated_version_2_grant() {
    let account = Upgraded::new();
    // The first visit, listed honestly: the cut-off is the web app's grant.
    let first = account.visit(None, 2_000, 5_000, 6_000);
    assert_eq!(first.core.first_v2(), Some(5_000.0));
    assert!(disputes(&first)
        .iter()
        .all(|d| d["kind"] == "late_version1"));

    // A later visit: the relay lists the web app's grant before the laptop's.
    let mut pinned = account.visit(Some(5_000), 2_000, 1_500, 6_000);
    assert_eq!(pinned.core.first_v2(), Some(5_000.0));
    assert_eq!(
        account.in_force(&mut pinned),
        (true, false),
        "the laptop's block still counts"
    );
    let found = disputes(&pinned);
    assert!(
        found.iter().any(|d| d["kind"] == "earlier_version2"
            && d["client"] == json!(account.web.client_id())
            && d["listed_at"] == 1_500
            && d["cut_off"] == 5_000),
        "{found:?}"
    );

    // With nothing saved the same listing is the account's order: the
    // laptop's grant is listed after the cut-off and its block doesn't count.
    let mut fresh = account.visit(None, 2_000, 1_500, 6_000);
    assert_eq!(fresh.core.first_v2(), Some(1_500.0));
    assert_eq!(account.in_force(&mut fresh), (false, false));
}

/// The other direction: a relay that lists the first version 2 grant later
/// on a later visit, to make a version 1 grant it made up count, is not
/// followed either.
#[test]
fn a_saved_cut_off_holds_against_a_version_2_grant_moved_later() {
    let account = Upgraded::new();
    let mut pinned = account.visit(Some(5_000), 2_000, 9_000, 6_000);
    assert_eq!(pinned.core.first_v2(), Some(5_000.0));
    assert_eq!(
        account.in_force(&mut pinned),
        (true, false),
        "the late version 1 grant still doesn't count"
    );
    // Listed after the cut-off, the web app's grant moves nothing and is no
    // dispute in itself; the version 1 grant listed after the cut-off is.
    let found = disputes(&pinned);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found.iter().any(|d| d["kind"] == "late_version1"
        && d["client"] == json!(account.late.client_id())
        && d["listed_at"] == 6_000
        && d["cut_off"] == 5_000));

    // Unpinned, the relay's order is taken and the made-up grant counts.
    let mut fresh = account.visit(None, 2_000, 9_000, 6_000);
    assert_eq!(fresh.core.first_v2(), Some(9_000.0));
    assert_eq!(account.in_force(&mut fresh), (true, true));
    assert!(disputes(&fresh).is_empty());
}

/// Design question F (`docs/security.md`), shown on the code devices and
/// the web app share (`killjoy_view::Roster`, `GrantSet`, the engine): in an
/// account upgraded from version 1, a relay withholds the first version 2
/// grant from the web app. The SDK joins only on a listing that puts the
/// first version 2 grant exactly at the cut-off the admitting device handed
/// over in the pairing answer, saves that cut-off with the stored account,
/// and the core starts from it; so a listing that withholds the grant later
/// moves nothing: a rule someone else made about this person after it
/// waits for acceptance, as it does where the grant is listed.
///
/// Still open, and shown here: a reader with no cut-off from anywhere (one
/// admitted by a device on an older build, which hands none over) learns it
/// from the listing, so withholding moves it to the next version 2 grant
/// listed, and for good: the rule counts there unasked, and still does once
/// the withheld grant is handed over, which is only reported.
#[test]
fn a_cut_off_from_the_pairing_answer_holds_when_the_first_version_2_grant_is_withheld() {
    let root = Identity::generate();
    let partner = Identity::generate();
    let tablet = Identity::generate();
    let web = Identity::generate();
    let account = new_account_id();
    let person = killjoy_crypto::new_person_id();
    let partner_person = killjoy_crypto::new_person_id();
    let secret = AccountSecret::generate();
    let device = |client: &Identity, person: &PersonId, v: u32, issued_at: i64| GrantPayload {
        v,
        account: account.clone(),
        client: client.client_id().clone(),
        sign_key: client.sign_key().to_b64(),
        enc_key: client.enc_key().to_b64(),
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
        issuer: root.client_id().clone(),
    };
    // Version 1: the root, and a device of another person the root made.
    // Then the first version 2 grant (a tablet, at 5000) and the web app's
    // (at 7000).
    let grants = [
        (
            sign_payload(&root, &device(&root, &person, 1, 1_000)),
            1_000,
        ),
        (
            sign_payload(&root, &device(&partner, &partner_person, 1, 2_000)),
            2_000,
        ),
        (
            sign_payload(&root, &device(&tablet, &person, 2, 5_000)),
            5_000,
        ),
        (
            sign_payload(
                &root,
                &GrantPayload {
                    kind: ClientKind::App,
                    issue: false,
                    ..device(&web, &person, 2, 7_000)
                },
            ),
            7_000,
        ),
    ];
    let listing = |skip_tablet: bool| {
        let grants: Vec<Value> = grants
            .iter()
            .enumerate()
            .filter(|(i, _)| !(skip_tablet && *i == 2))
            .map(|(_, (grant, at))| json!({ "grant": grant, "registered_at": at }))
            .collect();
        json!({ "grants": grants, "revocations": [] }).to_string()
    };
    let open = |first_v2: Option<i64>| {
        let mut setup = json!({
            "account": account,
            "me": web.client_id(),
            "person": person,
            "roots": [root.sign_key().to_b64()],
            "secret": secret.to_b64().to_string(),
            "name": "web",
            "zone": "Etc/UTC",
        });
        if let Some(first_v2) = first_v2 {
            setup["first_v2"] = json!(first_v2);
        }
        World {
            device: root.clone(),
            web: web.clone(),
            person: person.clone(),
            secret: secret.clone(),
            core: Core::new(&setup.to_string()).unwrap(),
            seq: 0,
            admit: None,
        }
    };
    // The partner's block on this person's game, received at 6000: after
    // the first version 2 grant, so it needs this person's acceptance.
    let partner_rule = |w: &mut World| {
        let mut rule = w.block("org.example.game", 2 * HOUR);
        rule["owner"] = json!(partner_person);
        let event = w.event(
            &partner,
            StreamClass::Rules,
            "core/rule",
            6_000,
            6_000,
            rule.clone(),
        );
        w.ingest(vec![event]);
        let rules = w.rules(10_000);
        let state = rules
            .iter()
            .find(|r| r["rule"]["id"] == rule["id"])
            .cloned()
            .expect("the partner's rule is listed");
        state["in_force"] == json!(true)
    };

    // Listed honestly, the rule waits for acceptance.
    let mut honest = open(None);
    honest.core.set_grants(&listing(false), 10_000.0).unwrap();
    assert_eq!(honest.core.first_v2(), Some(5_000.0));
    assert!(!partner_rule(&mut honest), "unaccepted, it doesn't count");

    // Joined with the cut-off from the pairing answer, a visit with the
    // tablet's grant withheld moves nothing: the rule waits.
    let mut paired = open(Some(5_000));
    paired.core.set_grants(&listing(true), 10_000.0).unwrap();
    assert_eq!(paired.core.first_v2(), Some(5_000.0));
    assert!(!partner_rule(&mut paired), "unaccepted, it doesn't count");
    assert!(
        disputes(&paired).is_empty(),
        "nothing listed contradicts it"
    );
    // Handed over later, the tablet's grant agrees with it.
    paired.core.set_grants(&listing(false), 11_000.0).unwrap();
    assert!(disputes(&paired).is_empty());
    assert!(paired
        .rules(11_000)
        .iter()
        .all(|r| r["in_force"] != json!(true)));

    // Left over: with no cut-off handed over (an older admitting device)
    // and the tablet's grant withheld, the cut-off is the web app's grant
    // and the rule counts unasked.
    let mut withheld = open(None);
    withheld.core.set_grants(&listing(true), 10_000.0).unwrap();
    assert_eq!(withheld.core.first_v2(), Some(7_000.0));
    assert!(partner_rule(&mut withheld), "it counts unasked");

    // Handed over later, the tablet's grant is reported and not followed:
    // the rule still counts. So it does on the next visit.
    withheld.core.set_grants(&listing(false), 11_000.0).unwrap();
    assert_eq!(withheld.core.first_v2(), Some(7_000.0));
    assert!(disputes(&withheld)
        .iter()
        .any(|d| d["kind"] == "earlier_version2"
            && d["client"] == json!(tablet.client_id())
            && d["listed_at"] == 5_000));
    assert!(withheld
        .rules(11_000)
        .iter()
        .any(|r| r["in_force"] == json!(true)));
    let mut later = open(Some(7_000));
    later.core.set_grants(&listing(false), 12_000.0).unwrap();
    assert!(partner_rule(&mut later), "still counts on a later visit");
}

/// A proposal goes with its sender (`docs/protocol.md`, "Clearing a revoked
/// client's stream"): once the client that asked is removed, what it asked
/// for and nobody answered is no longer listed, so a device that joins
/// after its stream was cleared, and never sees it, agrees with the rest.
#[test]
fn a_proposal_from_a_removed_client_is_no_longer_listed() {
    let mut w = World::new();
    let own = w
        .core
        .roster
        .own_ext
        .clone()
        .expect("the web app has a stream");
    let proposal = json!({
        "id": new_event_id(TimeMs(4_000)),
        "stream": own,
        "sender": w.web.client_id(),
        "seq": 1,
        "received": 4_000,
        "type": "core/proposal",
        "time": 4_000,
        "data": { "add": w.block("org.example.game", HOUR), "reason": "please" },
    });
    assert_eq!(w.ingest(vec![proposal])["stored"], 1);
    let listed = |w: &World| {
        let proposals: Value = serde_json::from_str(&w.core.proposals(9_000.0).unwrap()).unwrap();
        proposals["proposals"].as_array().unwrap().len()
    };
    assert_eq!(listed(&w), 1);
    let revocation = killjoy_model::RevocationPayload {
        v: 1,
        account: w.core.roster.account().clone(),
        client: w.web.client_id().clone(),
        revoked_at: TimeMs(8_000),
        issuer: w.device.client_id().clone(),
    };
    let revoked = json!({
        "grants": [],
        "revocations": [{ "revocation": sign_payload(&w.device, &revocation), "registered_at": 8_500 }],
    });
    w.core.set_grants(&revoked.to_string(), 9_000.0).unwrap();
    assert_eq!(listed(&w), 0);
}

/// Giving up a revoked device's missing rules (`docs/protocol.md`), as the
/// web app reads it: another device of the person is missing a block, the
/// root device revokes it and releases it, and the web app shows the block
/// on everything until the week is up and lifts it then.
#[test]
fn the_web_app_follows_a_release_of_a_lost_devices_missing_rules() {
    const WEEK: i64 = killjoy_model::RELEASE_DELAY_MS;
    let mut w = World::new();
    let lost = Identity::generate();
    let grant = GrantPayload {
        client: lost.client_id().clone(),
        sign_key: lost.sign_key().to_b64(),
        enc_key: lost.enc_key().to_b64(),
        issued_at: TimeMs(2_500),
        ..w.admit.as_ref().unwrap().1.clone()
    };
    let listed = json!({
        "grants": [{ "grant": sign_grant(&w.device, &grant, Some(&w.admit.as_ref().unwrap().0)), "registered_at": 2_500 }],
        "revocations": [],
    });
    assert!(w.core.set_grants(&listed.to_string(), 3_000.0).unwrap());
    // Its heartbeat counts a rules event that never reached the relay.
    let log = killjoy_crypto::rules_log(&[(new_event_id(TimeMs(3_500)), TimeMs(3_500))]);
    let beat = w.event(
        &lost,
        StreamClass::State,
        "core/heartbeat",
        4_000,
        4_000,
        json!({ "version": 1, "clock": 4_000, "platform": "test", "rules": log }),
    );
    w.ingest(vec![beat]);
    let missing: Vec<ClientId> = serde_json::from_str(&w.core.rules_missing().unwrap()).unwrap();
    assert_eq!(&missing, &[lost.client_id().clone()]);

    let revocation = killjoy_model::RevocationPayload {
        v: 1,
        account: w.core.roster.account().clone(),
        client: lost.client_id().clone(),
        revoked_at: TimeMs(5_000),
        issuer: w.device.client_id().clone(),
    };
    let listed = json!({
        "grants": [],
        "revocations": [{ "revocation": sign_payload(&w.device, &revocation), "registered_at": 5_000 }],
    });
    w.core.set_grants(&listed.to_string(), 5_500.0).unwrap();
    let device = w.device.clone();
    let release = w.event(
        &device,
        StreamClass::Rules,
        "core/release",
        6_000,
        6_000,
        json!({ "client": lost.client_id(), "rules": killjoy_crypto::rules_log(&[]) }),
    );
    let release_id = release["id"].as_str().unwrap().to_owned();
    w.ingest(vec![release]);

    let releases = |w: &World, now: i64| -> Value {
        let at = json!({ "now": now, "last_heard": now }).to_string();
        serde_json::from_str(&w.core.releases(&at).unwrap()).unwrap()
    };
    let view = releases(&w, 7_000);
    assert_eq!(view["missing"][0]["blocking"], true);
    assert_eq!(view["missing"][0]["released_at"], 6_000 + WEEK);
    assert_eq!(view["releases"][0]["event"], release_id.as_str());
    assert_eq!(view["releases"][0]["counts_here"], true);

    let everything = |w: &mut World, now: i64| {
        let id = killjoy_engine::missing_rule_id(lost.client_id()).to_string();
        w.rules(now)
            .iter()
            .any(|r| r["rule"]["id"] == id.as_str() && r["in_force"] == true)
    };
    assert!(everything(&mut w, 6_000 + WEEK - 1));
    assert!(!everything(&mut w, 6_000 + WEEK));
    assert_eq!(releases(&w, 6_000 + WEEK)["missing"][0]["blocking"], false);
}

#[test]
fn lookup_catalog_finds_services_and_categories() {
    let raw = crate::lookup_catalog(r#"{"query":"youtube"}"#).expect("lookup");
    let parsed: Value = serde_json::from_str(&raw).expect("json");
    assert!(parsed["services"]
        .as_array()
        .unwrap()
        .iter()
        .any(|s| s["id"] == "youtube"));

    let video_raw = crate::lookup_catalog(r#"{"category":"video","limit":5}"#).expect("video");
    let video: Value = serde_json::from_str(&video_raw).expect("json");
    assert!(video["categories"]
        .as_array()
        .unwrap()
        .iter()
        .any(|c| c["path"] == "video"));
    assert!(video["services"].as_array().unwrap().len() <= 5);
}
