//! Failing closed, and getting the same answer however events arrive.

mod common;

use common::*;
use killjoy_engine::{Engine, EngineError, Evaluation};
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

/// A rule body from a future model version that this build can't parse.
fn future_rule(
    w: &mut World,
    received: TimeMs,
    edit: impl FnOnce(&mut serde_json::Value),
) -> EventId {
    let rule = block("future", me(), video(), Condition::Always, HOUR);
    let mut event = w.event(
        &laptop(),
        &rules_stream(),
        Some(received),
        received,
        CoreEvent::Rule(rule),
    );
    event.body.data["min_version"] = serde_json::json!(MODEL_VERSION + 1);
    event.body.data["when"] = serde_json::json!({ "quantum_entangled": {} });
    edit(&mut event.body.data);
    let id = event.id.clone();
    w.push(event);
    id
}

#[test]
fn a_rule_for_a_newer_model_blocks_its_target() {
    let mut w = World::new();
    future_rule(&mut w, t(), |_| {});
    let blocks = w.eval(t()).blocks;
    assert_eq!(blocks.len(), 1);
    assert!(blocks[0].unreadable);
    assert_eq!(blocks[0].action, vec![Action::Block { close: false }]);
    assert!(w.blocked(t(), &youtube()));
    assert!(!w.blocked(t(), &dialer()));
    // Its retirement terms still work.
    w.retire(&phone(), Some(t()), &rid("future"));
    assert!(!w.blocked(t().plus(HOUR), &youtube()));
}

#[test]
fn an_unreadable_target_is_everything_and_unreadable_terms_never_end() {
    let mut w = World::new();
    future_rule(&mut w, t(), |data| {
        data["target"] = serde_json::json!({ "galaxy": "andromeda" });
        data["retire"] = serde_json::json!({ "delay_ms": "a while" });
    });
    assert!(w.blocked(t(), &dialer()));
    w.retire(&phone(), Some(t()), &rid("future"));
    assert!(w.blocked(t().plus(30 * DAY), &dialer()));
}

#[test]
fn an_unreadable_allow_is_ignored() {
    let mut w = World::new();
    let a = allow("future", me(), video());
    let mut event = w.event(
        &phone(),
        &rules_stream(),
        Some(t().minus(DAY)),
        t(),
        CoreEvent::Rule(a),
    );
    event.body.data["min_version"] = serde_json::json!(MODEL_VERSION + 1);
    w.push(event);
    w.rule(
        &laptop(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, 0),
    );
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn an_unknown_zone_fails_closed() {
    let mut w = World::new();
    let mut fixed = block("mars", me(), video(), seconds_today_over(3600.0), DAY);
    fixed.time.zone = Zone::Fixed("Mars/Olympus_Mons".into());
    w.rule(&phone(), Some(t()), &fixed);
    assert!(
        w.blocked(t(), &youtube()),
        "no usage, but the zone is unknown"
    );
    assert!(w.eval(t()).blocks[0].unreadable);

    let mut w = World::new();
    let mut device = block("device", me(), video(), seconds_today_over(3600.0), DAY);
    device.time.zone = Zone::Device;
    w.rule(&phone(), Some(t()), &device);
    assert!(!w.blocked(t(), &youtube()));
    w.zone = "Nowhere/Special".into();
    assert!(w.blocked(t(), &youtube()));
}

/// A scenario touching most kinds of event.
fn busy_world() -> World {
    let mut w = World::new();
    let mut budget = block("budget", me(), video(), seconds_today_over(1800.0), DAY);
    budget.on_silence = Silence {
        policy: SilencePolicy::CountAsUsage,
        after_ms: 15 * MIN as u64,
    };
    budget.unless = Some(Exit {
        when: Condition::Aggregate(Aggregate {
            source: Source::Events {
                kind: "app.tag/scan".into(),
                from: None,
                from_person: None,
                field: None,
                matching: Default::default(),
            },
            window: Window::RollingMs(10 * MIN as u64),
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 1.0,
            target: None,
        }),
        grants_ms: Some(20 * MIN as u64),
        label: None,
        url: None,
    });
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &budget);
    let old = block("old", me(), everything(), Condition::Always, HOUR);
    w.rule(&laptop(), Some(at("2026-12-07T04:30:00Z")), &old);
    w.retire(&phone(), Some(at("2026-12-07T09:00:00Z")), &old.id);
    w.rule(
        &phone(),
        Some(at("2026-12-07T09:30:00Z")),
        &allow(
            "maps",
            me(),
            Target::Any(vec![Matcher::Category("navigation".into())]),
        ),
    );
    w.mapping(
        &agent(),
        Some(at("2026-12-07T08:00:00Z")),
        MappingOp::Add,
        Matcher::Service("tiktok".into()),
        Label::Category("video".into()),
    );
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 12, &youtube());
    w.usage(
        &phone(),
        at("2026-12-07T08:30:00Z"),
        5,
        &labelled("tiktok", "tiktok", "social"),
    );
    w.heartbeat(&laptop(), at("2026-12-07T09:50:00Z"));
    w.contribution(
        &laptop(),
        at("2026-12-07T09:50:00Z"),
        &budget.id,
        at("2026-12-07T04:00:00Z"),
        600.0,
    );
    w.app_event(
        &focus_app(),
        at("2026-12-07T10:20:00Z"),
        "app.tag/scan",
        serde_json::json!({}),
    );
    w.exit_receipt(&laptop(), Some(at("2026-12-07T10:21:00Z")), &budget.id);
    w
}

const TIMES: [&str; 7] = [
    "2026-12-07T09:00:00Z",
    "2026-12-07T09:45:00Z",
    "2026-12-07T10:05:00Z",
    "2026-12-07T10:15:00Z",
    "2026-12-07T10:25:00Z",
    "2026-12-07T10:45:00Z",
    "2026-12-08T04:30:00Z",
];

/// Every answer the engine gives at each of [`TIMES`], in order.
fn answers(engine: &mut Engine, w: &World) -> Vec<(Evaluation, Vec<bool>)> {
    TIMES
        .iter()
        .map(|time| {
            let now = w.now(at(time));
            let evaluation = engine.evaluate(&w.facts, &now);
            let decisions = [
                youtube(),
                dialer(),
                maps(),
                labelled("tiktok", "tiktok", "social"),
            ]
            .iter()
            .map(|a| engine.decide(&w.facts, &now, a).is_allowed())
            .collect();
            (evaluation, decisions)
        })
        .collect()
}

#[test]
fn the_busy_world_exercises_something() {
    let mut w = busy_world();
    let results = answers(&mut w.engine.clone(), &w);
    // Sanity: the scenario isn't trivially all-allowed or all-blocked.
    let flat: Vec<bool> = results.iter().flat_map(|(_, d)| d.clone()).collect();
    assert!(flat.contains(&true) && flat.contains(&false));
    assert!(results.iter().any(|(e, _)| !e.contributions.is_empty()));
    let _ = w.eval(t());
}

#[test]
fn events_applied_twice_and_out_of_order_give_the_same_answers() {
    let w = busy_world();
    let mut in_order = Engine::new();
    for event in &w.log {
        in_order.apply(event);
    }
    let mut shuffled = Engine::new();
    for event in w.log.iter().rev() {
        shuffled.apply(event);
    }
    for event in w.log.iter().step_by(2) {
        assert!(!shuffled.apply(event), "a second copy changes nothing");
    }
    assert_eq!(in_order.len(), shuffled.len());
    assert_eq!(answers(&mut in_order, &w), answers(&mut shuffled, &w));
}

#[test]
fn snapshot_and_restore_give_identical_answers() {
    let w = busy_world();
    let mut original = w.engine.clone();
    // Build some exit memory first.
    answers(&mut original, &w);
    let text = serde_json::to_string(&original.snapshot()).unwrap();
    let mut restored = Engine::restore(&serde_json::from_str(&text).unwrap()).unwrap();
    assert_eq!(restored.len(), original.len());
    assert_eq!(answers(&mut original, &w), answers(&mut restored, &w));
}

#[test]
fn restore_rejects_a_bad_snapshot() {
    assert!(matches!(
        Engine::restore(&serde_json::json!({ "version": 99, "events": [] })),
        Err(EngineError::Snapshot(_))
    ));
    assert!(Engine::restore(&serde_json::json!("nonsense")).is_err());
}

/// The snapshot format is the first engine's, so a snapshot written before
/// the engine was rebuilt still restores.
#[test]
fn a_snapshot_from_the_first_engine_restores() {
    let w = busy_world();
    let mut first = killjoy_engine::reference::Engine::new();
    for event in &w.log {
        first.apply(event);
    }
    // Some exit memory, which the snapshot carries.
    let mut current = w.engine.clone();
    for minutes in [0, 30, 90, 600] {
        let now = w.now(t().plus(minutes * MIN));
        assert_eq!(
            first.evaluate(&w.facts, &now),
            current.evaluate(&w.facts, &now)
        );
    }
    assert_eq!(first.snapshot(), current.snapshot());
    let text = serde_json::to_string(&first.snapshot()).unwrap();
    let mut restored = Engine::restore(&serde_json::from_str(&text).unwrap()).unwrap();
    assert_eq!(answers(&mut restored, &w), answers(&mut current, &w));
}
