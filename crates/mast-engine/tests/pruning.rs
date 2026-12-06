//! `Engine::prune` drops history without changing an answer. The property
//! tests cover that broadly; these scenarios show what is dropped and kept.

mod common;

use common::*;
use mast_engine::{Engine, Evaluation, Retention, RuleState};
use mast_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

/// Sixty days of a phone and a laptop under a daily video limit.
fn two_months(rule: &Rule) -> World {
    let mut w = World::new();
    let start = t().minus(60 * DAY);
    w.rule(&phone(), Some(start), rule);
    for day in 0..60 {
        let morning = start.plus(day * DAY);
        for hour in 0..6 {
            let at = morning.plus(hour * HOUR);
            w.usage(&phone(), at, 4, &youtube());
            w.usage(&phone(), at.plus(10 * MIN), 9, &dialer());
            w.usage(&laptop(), at, 5, &youtube());
            w.open(&phone(), at, "com.google.android.youtube");
            w.heartbeat(&laptop(), at.plus(20 * MIN));
            w.heartbeat(&phone(), at.plus(20 * MIN));
            w.contribution(
                &laptop(),
                at.plus(20 * MIN),
                &rule.id,
                morning.minus(6 * HOUR),
                300.0 * (hour + 1) as f64,
            );
        }
    }
    w
}

fn limit() -> Rule {
    block("limit", me(), video(), seconds_today_over(1200.0), DAY)
}

type Answer = (Evaluation, Vec<bool>, Vec<RuleState>);

/// What the engine says at a few times from `from` on.
fn answers(engine: &mut Engine, w: &World, from: TimeMs) -> Vec<Answer> {
    [0, MIN, 3 * HOUR, DAY, 6 * DAY, 40 * DAY]
        .into_iter()
        .map(|later| {
            let now = w.now(from.plus(later));
            let evaluation = engine.evaluate(&w.facts, &now);
            let decisions = [youtube(), dialer(), maps()]
                .iter()
                .map(|a| engine.decide(&w.facts, &now, a).is_allowed())
                .collect();
            (evaluation, decisions, engine.rules(&w.facts, &now))
        })
        .collect()
}

#[test]
fn pruning_drops_old_history_and_keeps_every_answer() {
    let w = two_months(&limit());
    let mut whole = w.engine.clone();
    let mut pruned = w.engine.clone();
    let before = pruned.len();
    let report = pruned.prune(&w.facts, &w.now(t()), &Retention::default());

    assert_eq!(report.kept, pruned.len());
    assert_eq!(report.kept + report.dropped.len(), before);
    // Nine days of 60 are kept, and the latest of what is replaced.
    assert!(report.kept < before / 4, "kept {} of {before}", report.kept);
    assert_eq!(answers(&mut pruned, &w, t()), answers(&mut whole, &w, t()));

    // Nothing more to drop straight away.
    let again = pruned.prune(&w.facts, &w.now(t()), &Retention::default());
    assert!(again.dropped.is_empty());
    assert_eq!(again.kept, report.kept);
}

#[test]
fn what_is_dropped_is_old_and_what_is_kept_is_listed() {
    let w = two_months(&limit());
    let mut pruned = w.engine.clone();
    let report = pruned.prune(&w.facts, &w.now(t()), &Retention::default());
    let dropped = |e: &Decoded| report.dropped.contains(&e.id);
    let keep_from = t().minus(9 * DAY);

    for event in &w.log {
        let received = event.received.unwrap();
        match event.body.kind.as_str() {
            // Rules are never dropped.
            "core/rule" => assert!(!dropped(event)),
            // Another device's usage is only ever read through contributions.
            "core/usage" if event.sender == laptop() => {
                assert_eq!(dropped(event), received < keep_from)
            }
            "core/usage" | "core/session" => assert_eq!(
                dropped(event),
                received < keep_from,
                "{} received {received:?}",
                event.body.kind
            ),
            _ => {}
        }
    }
    // One heartbeat per device and one contribution are left.
    let left = |kind: &str| {
        w.log
            .iter()
            .filter(|e| e.body.kind == kind && !dropped(e))
            .count()
    };
    assert_eq!(left("core/heartbeat"), 2);
    assert_eq!(left("core/contribution"), 1);
}

#[test]
fn a_snapshot_after_pruning_is_smaller_and_restores_to_the_same_answers() {
    let w = two_months(&limit());
    let mut whole = w.engine.clone();
    let full = serde_json::to_string(&whole.snapshot()).unwrap();
    let mut pruned = w.engine.clone();
    pruned.prune(&w.facts, &w.now(t()), &Retention::default());
    let small = serde_json::to_string(&pruned.snapshot()).unwrap();
    assert!(small.len() < full.len() / 4);

    let mut restored = Engine::restore(&serde_json::from_str(&small).unwrap()).unwrap();
    assert_eq!(restored.len(), pruned.len());
    assert_eq!(
        answers(&mut restored, &w, t()),
        answers(&mut whole, &w, t())
    );
}

#[test]
fn a_long_rolling_window_keeps_the_usage_it_reads() {
    let mut rule = limit();
    rule.when = Condition::Aggregate(Aggregate {
        source: Source::TargetSeconds,
        window: Window::RollingMs(30 * DAY as u64),
        scope: Scope::Local,
        cmp: Cmp::Over,
        value: 40_000.0,
    });
    let w = two_months(&rule);
    let mut whole = w.engine.clone();
    let mut pruned = w.engine.clone();
    let report = pruned.prune(&w.facts, &w.now(t()), &Retention::default());
    let dropped = |e: &Decoded| report.dropped.contains(&e.id);

    for event in &w.log {
        if event.body.kind == "core/usage" && event.sender == phone() {
            let end = event.body.time.plus(9 * MIN);
            if end >= t().minus(30 * DAY) {
                assert!(!dropped(event));
            }
            if end < t().minus(31 * DAY) {
                assert!(dropped(event));
            }
        }
    }
    // 30 days of 24 minutes of video is 43,200 seconds: over the limit.
    assert!(w.blocked(t(), &youtube()));
    assert_eq!(answers(&mut pruned, &w, t()), answers(&mut whole, &w, t()));
}

#[test]
fn a_rule_added_after_pruning_is_exact_within_the_kept_days() {
    let mut w = two_months(&limit());
    let mut pruned = w.engine.clone();
    pruned.prune(&w.facts, &w.now(t()), &Retention::default());

    // A weekly limit that nothing asked for when the history was pruned.
    let mut weekly = block("weekly", me(), video(), Condition::Always, DAY);
    weekly.when = Condition::Aggregate(Aggregate {
        source: Source::TargetSeconds,
        window: Window::Week,
        scope: Scope::Local,
        cmp: Cmp::Over,
        value: 3600.0,
    });
    let rule = w.event(
        &phone(),
        &rules_stream(),
        Some(t().plus(MIN)),
        t().plus(MIN),
        CoreEvent::Rule(weekly),
    );
    let mut whole = w.engine.clone();
    whole.apply(&rule);
    pruned.apply(&rule);
    let later = t().plus(MIN);
    assert_eq!(
        answers(&mut pruned, &w, later),
        answers(&mut whole, &w, later)
    );
}

#[test]
fn unsent_events_and_the_current_session_survive() {
    let mut rule = limit();
    rule.when = Condition::Aggregate(Aggregate {
        source: Source::TargetSeconds,
        window: Window::Session,
        scope: Scope::Local,
        cmp: Cmp::Over,
        value: 1200.0,
    });
    let mut w = World::new();
    let start = t().minus(40 * DAY);
    w.rule(&phone(), Some(start), &rule);
    // Unlocked 40 days ago and never locked since; used on and off.
    let unlock = w.send(
        &phone(),
        &detail(&phone()),
        Some(start),
        CoreEvent::Session(Session {
            kind: SessionKind::Unlock,
            app: None,
            service: None,
            category: None,
            cause: SessionCause::Unknown,
        }),
    );
    let old = w.usage(&phone(), start.plus(HOUR), 15, &youtube());
    let recent = w.usage(&phone(), t().minus(HOUR), 10, &youtube());
    let unsent = w.retire(&phone(), None, &rule.id);

    let mut whole = w.engine.clone();
    let mut pruned = w.engine.clone();
    let report = pruned.prune(&w.facts, &w.now(t()), &Retention::default());
    for id in [&unlock, &old, &recent, &unsent] {
        assert!(!report.dropped.contains(id));
    }
    assert!(w.blocked(t(), &youtube()));
    assert_eq!(answers(&mut pruned, &w, t()), answers(&mut whole, &w, t()));
}

/// Finding 4 of `docs/security.md` made grants part of how old events are
/// judged. A grant registered after a prune can only change what the client
/// sends from then on, so the pruned engine still answers as the whole one.
/// (Rules, and every other event a grant could matter to, are kept forever.)
#[test]
fn a_grant_registered_after_a_prune_answers_as_without_it() {
    let mut w = two_months(&limit());
    w.rule(
        &agent(),
        Some(t().minus(30 * DAY)),
        &block(
            "agent",
            me(),
            Target::Any(vec![Matcher::App("com.tiktok".into())]),
            Condition::Always,
            HOUR,
        ),
    );
    let mut whole = w.engine.clone();
    let mut pruned = w.engine.clone();
    pruned.prune(&w.facts, &w.now(t()), &Retention::default());
    w.facts
        .clients
        .get_mut(&agent())
        .unwrap()
        .rules
        .push(mast_engine::RulesFrom {
            from: t().plus(MIN),
            rules: None,
        });
    assert_eq!(answers(&mut pruned, &w, t()), answers(&mut whole, &w, t()));
    assert!(w.blocked(t().plus(DAY), &app("com.tiktok")));
}
