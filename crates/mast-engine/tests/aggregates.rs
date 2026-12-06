//! Sums and counts over windows, and shared aggregates through contributions.

mod common;

use common::*;
use mast_engine::templates::{self, Basics};
use mast_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

fn window() -> TimeMs {
    at("2026-12-07T04:00:00Z")
}

/// 30 minutes of video a day, shared across devices.
fn limit(w: &mut World) -> Rule {
    let rule = block("limit", me(), video(), seconds_today_over(1800.0), DAY);
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &rule);
    rule
}

#[test]
fn contributions_from_my_other_devices_add_up() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 10, &youtube());
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        1500.0,
    );
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn a_contribution_for_another_window_is_ignored() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.contribution(
        &laptop(),
        at("2026-12-07T03:00:00Z"),
        &rule.id,
        window().minus(DAY),
        3000.0,
    );
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn only_the_latest_contribution_from_a_device_counts() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        1000.0,
    );
    w.contribution(
        &laptop(),
        at("2026-12-07T09:30:00Z"),
        &rule.id,
        window(),
        1500.0,
    );
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn contributions_from_other_people_and_other_rules_are_ignored() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.contribution(
        &partner_phone(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        3000.0,
    );
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rid("other"),
        window(),
        3000.0,
    );
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn local_scope_uses_only_this_device() {
    let mut w = World::new();
    let rule = block(
        "local",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::Over,
            value: 1800.0,
        }),
        DAY,
    );
    w.rule(&phone(), Some(window()), &rule);
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        3000.0,
    );
    w.usage(&laptop(), at("2026-12-07T08:00:00Z"), 45, &youtube());
    assert!(!w.blocked(t(), &youtube()));
    assert!(w.eval(t()).contributions.is_empty());
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 31, &youtube());
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn this_device_publishes_its_own_value() {
    let mut w = World::new();
    let rule = limit(&mut w);
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 10, &youtube());
    w.usage(&phone(), at("2026-12-07T08:30:00Z"), 10, &dialer());
    w.usage(&laptop(), at("2026-12-07T08:00:00Z"), 10, &youtube());
    w.contribution(
        &laptop(),
        at("2026-12-07T09:00:00Z"),
        &rule.id,
        window(),
        600.0,
    );
    let contributions = w.eval(t()).contributions;
    assert_eq!(
        contributions,
        vec![Contribution {
            rule: rule.id,
            aggregate: 0,
            window_start: window(),
            value: 600.0,
        }]
    );
}

#[test]
fn usage_across_the_day_reset_is_split() {
    let mut w = World::new();
    limit(&mut w);
    // 03:40 to 04:20: only the 20 minutes after 04:00 count today.
    w.usage(&phone(), at("2026-12-07T03:40:00Z"), 40, &youtube());
    assert!(!w.blocked(t(), &youtube()));
    w.usage(&phone(), at("2026-12-07T09:00:00Z"), 15, &youtube());
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn the_day_window_resets_and_says_when() {
    let mut w = World::new();
    limit(&mut w);
    w.usage(&phone(), at("2026-12-07T08:00:00Z"), 40, &youtube());
    let evaluation = w.eval(t());
    assert_eq!(evaluation.blocks.len(), 1);
    assert_eq!(evaluation.next_change, Some(at("2026-12-08T04:00:00Z")));
    assert!(!w.blocked(at("2026-12-08T04:00:00Z"), &youtube()));
}

#[test]
fn events_sources_filter_by_sender_and_data() {
    let mut w = World::new();
    let mut matching = std::collections::BTreeMap::new();
    matching.insert("subject".to_string(), "maths".to_string());
    let homework = block(
        "homework",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::Events {
                kind: "app.school/due".into(),
                from: Some(focus_app()),
                field: None,
                matching,
            },
            window: Window::Day,
            scope: Scope::Shared,
            cmp: Cmp::AtLeast,
            value: 1.0,
        }),
        0,
    );
    w.rule(&phone(), Some(window()), &homework);
    w.app_event(
        &agent(),
        at("2026-12-07T08:00:00Z"),
        "app.school/due",
        serde_json::json!({ "subject": "maths" }),
    );
    w.app_event(
        &focus_app(),
        at("2026-12-07T08:00:00Z"),
        "app.school/due",
        serde_json::json!({ "subject": "art" }),
    );
    assert!(!w.blocked(t(), &youtube()));
    w.app_event(
        &focus_app(),
        at("2026-12-07T09:00:00Z"),
        "app.school/due",
        serde_json::json!({ "subject": "maths" }),
    );
    assert!(w.blocked(t(), &youtube()));
    // Not counted in contributions: every device sees the same events.
    assert!(w.eval(t()).contributions.is_empty());
}

#[test]
fn break_the_loop_counts_opens_in_a_rolling_window() {
    let mut w = World::new();
    let rule = templates::break_the_loop(
        Basics {
            id: rid("loop"),
            person: me(),
            time: RuleTime::default(),
            retire: RetireTerms::default(),
        },
        Target::Any(vec![Matcher::App("com.instagram.android".into())]),
        3,
        10 * MIN as u64,
        vec![Action::Wait { seconds: 60 }],
    );
    w.rule(&phone(), Some(t().minus(DAY)), &rule);
    let instagram = app("com.instagram.android");
    w.open(&phone(), t(), "com.instagram.android");
    w.open(&phone(), t().plus(3 * MIN), "com.instagram.android");
    // Opens on another device don't count: the window is local.
    w.open(&laptop(), t().plus(4 * MIN), "com.instagram.android");
    assert!(!w.blocked(t().plus(5 * MIN), &instagram));
    w.open(&phone(), t().plus(6 * MIN), "com.instagram.android");
    let evaluation = w.eval(t().plus(6 * MIN));
    assert_eq!(evaluation.blocks.len(), 1);
    // The first open drops out of the window just after 10:10.
    assert_eq!(evaluation.next_change, Some(t().plus(10 * MIN + 1)));
    assert!(w.blocked(t().plus(10 * MIN), &instagram));
    assert!(!w.blocked(t().plus(10 * MIN + 1), &instagram));
}

#[test]
fn items_scrolled_are_summed() {
    let mut w = World::new();
    let shorts = Target::Any(vec![Matcher::Section {
        service: "youtube".into(),
        section: "shorts".into(),
    }]);
    let rule = block(
        "reels",
        me(),
        shorts,
        Condition::Aggregate(Aggregate {
            source: Source::TargetItems,
            window: Window::Session,
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 15.0,
        }),
        0,
    );
    w.rule(&phone(), Some(window()), &rule);
    let scrolled = |w: &mut World, start: TimeMs, items: u32| {
        let usage = Usage {
            seconds: 60,
            app: Some("com.google.android.youtube".into()),
            service: Some("youtube".into()),
            section: Some("shorts".into()),
            items: Some(items),
            ..Usage::default()
        };
        let event = w.event(
            &phone(),
            &detail(&phone()),
            Some(start.plus(MIN)),
            start,
            CoreEvent::Usage(usage),
        );
        w.push(event);
    };
    let unlock = |w: &mut World, time: TimeMs| {
        let session = Session {
            kind: SessionKind::Unlock,
            app: None,
            service: None,
            category: None,
            cause: SessionCause::Unknown,
        };
        let event = w.event(
            &phone(),
            &detail(&phone()),
            Some(time),
            time,
            CoreEvent::Session(session),
        );
        w.push(event);
    };
    let shorts_now = mast_engine::Activity {
        section: Some("shorts".into()),
        ..youtube()
    };
    unlock(&mut w, t());
    scrolled(&mut w, t(), 10);
    assert!(!w.blocked(t().plus(2 * MIN), &shorts_now));
    scrolled(&mut w, t().plus(2 * MIN), 5);
    assert!(w.blocked(t().plus(4 * MIN), &shorts_now));
    assert!(
        !w.blocked(t().plus(4 * MIN), &youtube()),
        "only the section"
    );
    // A new session starts the count again.
    unlock(&mut w, t().plus(30 * MIN));
    assert!(!w.blocked(t().plus(31 * MIN), &shorts_now));
}

#[test]
fn a_weekly_limit_runs_monday_to_monday() {
    let mut w = World::new();
    let weekly = block(
        "weekly",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            window: Window::Week,
            scope: Scope::Shared,
            cmp: Cmp::Over,
            value: 2.0 * 3600.0,
        }),
        0,
    );
    w.rule(&phone(), Some(at("2026-11-01T00:00:00Z")), &weekly);
    // Sunday 6 December belongs to the week that started on Monday 30 November.
    w.usage(&phone(), at("2026-12-01T10:00:00Z"), 70, &youtube());
    w.usage(&phone(), at("2026-12-06T10:00:00Z"), 60, &youtube());
    assert!(w.blocked(at("2026-12-07T03:00:00Z"), &youtube()));
    assert!(!w.blocked(at("2026-12-07T04:00:00Z"), &youtube()));
}
