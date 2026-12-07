//! Tests for disjunctive event buyouts (`RetireTerms::or_event`), cross-target
//! usage aggregates (`Aggregate::target`), exit display metadata, and bedtime
//! / lock_now fallback allowlists.

mod common;

use std::collections::BTreeMap;

use common::*;
use mast_engine::{templates, Retention};
use mast_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

#[test]
fn retire_or_event_buys_out_delay_not_before_and_approver_and_survives_prune() {
    let mut w = World::new();
    let mut rule = block("buyout", me(), video(), Condition::Always, 7 * DAY);
    rule.retire.not_before = Some(t().plus(30 * DAY));
    rule.retire.approver = Some(partner());
    rule.retire.or_event = Some(RetireEvent {
        kind: "app.pay/buyout".into(),
        from: focus_app(),
        matching: BTreeMap::from([("rule".into(), rule.id.to_string())]),
    });

    // A buyout received *before* the rule does not retire it.
    w.app_event(
        &focus_app(),
        t().minus(MIN),
        "app.pay/buyout",
        serde_json::json!({ "rule": rule.id.to_string() }),
    );
    w.rule(&phone(), Some(t()), &rule);

    // In force, and holds_until must be None because a buyout could arrive any moment.
    let eval = w.eval(t().plus(MIN));
    assert_eq!(eval.blocks.len(), 1);
    assert_eq!(eval.blocks[0].holds_until, None);
    assert!(w.blocked(t().plus(MIN), &youtube()));

    // Wrong sender is ignored.
    w.app_event(
        &phone(),
        t().plus(2 * MIN),
        "app.pay/buyout",
        serde_json::json!({ "rule": rule.id.to_string() }),
    );
    assert!(w.blocked(t().plus(3 * MIN), &youtube()));

    // Wrong matching field is ignored.
    w.app_event(
        &focus_app(),
        t().plus(4 * MIN),
        "app.pay/buyout",
        serde_json::json!({ "rule": rid("other").to_string() }),
    );
    assert!(w.blocked(t().plus(5 * MIN), &youtube()));

    // Matching stamped buyout retires the block immediately at its received time.
    let buyout_time = t().plus(10 * MIN);
    w.app_event(
        &focus_app(),
        buyout_time,
        "app.pay/buyout",
        serde_json::json!({ "rule": rule.id.to_string() }),
    );
    assert!(w.blocked(buyout_time.minus(1), &youtube()));
    assert!(!w.blocked(buyout_time, &youtube()));

    // Pruning well past retention keeps the buyout event so the rule stays retired.
    let far_future = t().plus(40 * DAY);
    let now = w.now(far_future);
    w.engine.prune(&w.facts, &now, &Retention::default());
    assert!(w.engine.decide(&w.facts, &now, &youtube()).is_allowed());
}

#[test]
fn cross_target_aggregate_in_unless_supports_shared_earned_time_and_fails_closed() {
    let mut w = World::new();
    let mut rule = block("earncross", me(), video(), seconds_today_over(600.0), HOUR);
    rule.min_version = 2;
    rule.on_silence = Silence {
        policy: SilencePolicy::CountAsUsage,
        after_ms: (15 * MIN) as u64,
    };
    rule.unless = Some(Exit {
        when: Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            target: Some(Target::Any(vec![Matcher::Category("reading".into())])),
            window: Window::Day,
            scope: Scope::Shared,
            cmp: Cmp::AtLeast,
            value: 1800.0,
        }),
        grants_ms: None,
        label: Some("Read 30 minutes today".into()),
        url: Some("https://read.example/".into()),
    });

    let reading_act = labelled("org.koreader", "koreader", "reading");
    w.rule(&phone(), Some(t()), &rule);
    w.usage(&phone(), t().plus(MIN), 12, &youtube());

    // Video is blocked; laptop silence must NOT count as reading time in `unless`.
    w.last_heard = Some(t().plus(2 * HOUR));
    assert!(w.blocked(t().plus(2 * HOUR), &youtube()));

    // Mapping YouTube into `reading` AFTER the block must wait out the block's delay
    // (View::allow), so it cannot immediately satisfy `unless`.
    w.mapping(
        &phone(),
        Some(t().plus(2 * HOUR)),
        MappingOp::Add,
        Matcher::Service("youtube".into()),
        Label::Category("reading".into()),
    );
    w.last_heard = Some(t().plus(2 * HOUR + 30 * MIN));
    assert!(w.blocked(t().plus(2 * HOUR + 30 * MIN), &youtube()));

    // Real reading time (16m = 960s on phone + 900s contribution from laptop = 1860s >= 1800s)
    // lifts the block across devices.
    w.usage(&phone(), t().plus(20 * MIN), 16, &reading_act);
    let check_time = t().plus(2 * HOUR + 30 * MIN);
    let day_start = mast_engine::day_start(&rule.time, "Etc/UTC", check_time).unwrap();
    w.send(
        &laptop(),
        &state_stream(),
        Some(t().plus(2 * HOUR + 25 * MIN)),
        CoreEvent::Contribution(Contribution {
            rule: rule.id.clone(),
            aggregate: 1,
            window_start: day_start,
            value: 900.0,
        }),
    );

    let eval = w.eval(check_time);
    assert!(
        eval.blocks.is_empty(),
        "earned reading time should lift video block"
    );
    // Phone published contributions for both aggregate 0 (video) and aggregate 1 (reading).
    assert_eq!(eval.contributions.len(), 2);
    assert_eq!(eval.contributions[0].aggregate, 0);
    assert!((eval.contributions[0].value - 720.0).abs() < 1e-6);
    assert_eq!(eval.contributions[1].aggregate, 1);
    assert!((eval.contributions[1].value - 960.0).abs() < 1e-6);
    assert!(!w.blocked(check_time, &youtube()));

    // Explain reports both aggregates accurately.
    let explained = w
        .engine
        .explain(&w.facts, &w.now(check_time), &rule.id)
        .unwrap();
    assert_eq!(explained.aggregates.len(), 2);
    assert_eq!(explained.aggregates[0].index, 0);
    assert!((explained.aggregates[0].own - 720.0).abs() < 1e-6);
    assert_eq!(explained.aggregates[1].index, 1);
    assert!((explained.aggregates[1].own - 960.0).abs() < 1e-6);
    assert_eq!(explained.aggregates[1].contributions.len(), 1);
}

#[test]
fn bedtime_and_lock_now_allowlists_apply_to_rule_target_too() {
    let mut w = World::new();
    let basics = templates::Basics {
        id: rid("bedtime"),
        person: me(),
        time: RuleTime::default(),
        retire: RetireTerms::default(),
    };
    let rule = templates::bedtime(
        basics,
        vec![],
        0,
        23 * 60 + 59,
        vec![Matcher::App("com.android.dialer".into())],
    );
    assert_eq!(
        rule.target,
        Target::AllExcept(vec![Matcher::App("com.android.dialer".into())])
    );
    w.rule(&phone(), Some(t()), &rule);
    // Dialer is allowed even by `decide` (so Block fallback respects allowlist).
    assert!(!w.blocked(t().plus(HOUR), &dialer()));
    assert!(w.blocked(t().plus(HOUR), &youtube()));
    assert!(matches!(
        rule.action.last(),
        Some(Action::Block { close: true })
    ));
}
