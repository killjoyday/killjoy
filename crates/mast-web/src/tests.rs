//! The web app's account against a small account made here: a root device
//! and the web app, admitted with a limited grant.

use std::collections::BTreeMap;

use mast_crypto::{
    new_account_id, new_event_id, new_person_id, sign_payload, AccountSecret, Identity,
};
use mast_model::{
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
        let device = Identity::generate();
        let web = Identity::generate();
        let account = new_account_id();
        let person = new_person_id();
        let secret = AccountSecret::generate();
        let root = GrantPayload {
            v: 1,
            account: account.clone(),
            client: device.client_id().clone(),
            sign_key: device.sign_key().to_b64(),
            enc_key: device.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: person.clone(),
            name: "laptop".into(),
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
            stream(StreamClass::Detail, Some(device.client_id())),
        ] {
            streams.insert(s, vec![StreamOp::Read]);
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
            name: "web".into(),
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
        });
        let mut core = Core::new(&setup.to_string()).unwrap();
        let listed = json!({
            "grants": [
                { "grant": sign_payload(&device, &root), "registered_at": 1_000 },
                { "grant": sign_payload(&device, &grant), "registered_at": 2_000 },
            ],
            "revocations": [],
        });
        assert!(core.set_grants(&listed.to_string(), 3_000.0).unwrap());
        World {
            device,
            web,
            person,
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
    w.ingest(vec![old, front, active, idle]);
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
    let revocation = mast_model::RevocationPayload {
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
    let rule_id = "r_videolimit00000000000000";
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
