//! Days, weeks and schedules in the rule's zone or the device's.

mod common;

use common::*;
use killjoy_engine::templates::{self, Basics};
use killjoy_model::*;

fn limit_in(zone: Zone, minutes: f64) -> Rule {
    let mut rule = block(
        "limit",
        me(),
        video(),
        seconds_today_over(minutes * 60.0),
        DAY,
    );
    rule.time = RuleTime {
        zone,
        day_resets: 4 * 60,
    };
    rule
}

#[test]
fn the_day_follows_the_rules_zone_across_a_clock_change() {
    let mut w = World::new();
    // London moves to BST at 01:00 UTC on 29 March 2026, so the 04:00 reset
    // that day is at 03:00 UTC.
    w.rule(
        &phone(),
        Some(at("2026-03-01T00:00:00Z")),
        &limit_in(Zone::Fixed("Europe/London".into()), 30.0),
    );
    w.usage(&phone(), at("2026-03-29T02:00:00Z"), 50, &youtube());
    w.usage(&phone(), at("2026-03-29T03:10:00Z"), 40, &youtube());
    assert!(w.blocked(at("2026-03-29T03:55:00Z"), &youtube()));
    // The 02:00 interval belonged to the day before.
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(at("2026-03-01T00:00:00Z")),
        &limit_in(Zone::Fixed("Europe/London".into()), 30.0),
    );
    w.usage(&phone(), at("2026-03-29T02:00:00Z"), 50, &youtube());
    assert!(!w.blocked(at("2026-03-29T03:00:00Z"), &youtube()));
    assert!(w.blocked(at("2026-03-29T02:59:00Z"), &youtube()));
}

#[test]
fn a_rule_in_the_device_zone_follows_the_device() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(at("2026-12-01T00:00:00Z")),
        &limit_in(Zone::Device, 30.0),
    );
    // 02:00 UTC is 11:00 in Tokyo, well into the day there, but before the
    // 04:00 reset in UTC.
    w.usage(&phone(), at("2026-12-07T02:00:00Z"), 40, &youtube());
    let t = at("2026-12-07T05:00:00Z");
    w.zone = "Asia/Tokyo".into();
    assert!(w.blocked(t, &youtube()));
    w.zone = "Etc/UTC".into();
    assert!(!w.blocked(t, &youtube()));
}

#[test]
fn bedtime_crosses_midnight_and_belongs_to_its_start_day() {
    let mut w = World::new();
    let bedtime = templates::bedtime(
        Basics {
            id: rid("bedtime"),
            person: me(),
            time: RuleTime {
                zone: Zone::Fixed("Europe/Lisbon".into()),
                day_resets: 4 * 60,
            },
            retire: RetireTerms {
                delay_ms: DAY as u64,
                ..RetireTerms::default()
            },
        },
        vec![1, 2, 3, 4, 5],
        22 * 60,
        6 * 60,
        vec![Matcher::Category("phone".into())],
    );
    w.rule(&phone(), Some(at("2026-12-01T00:00:00Z")), &bedtime);
    // Lisbon is on UTC in December. 11 December 2026 is a Friday.
    let friday_noon = at("2026-12-11T12:00:00Z");
    assert!(!w.blocked(friday_noon, &youtube()));
    assert_eq!(
        w.eval(friday_noon).next_change,
        Some(at("2026-12-11T22:00:00Z"))
    );
    assert!(w.blocked(at("2026-12-11T23:00:00Z"), &youtube()));
    assert!(w.blocked(at("2026-12-12T05:59:00Z"), &youtube()));
    assert!(!w.blocked(at("2026-12-12T06:00:00Z"), &youtube()));
    assert!(
        !w.blocked(at("2026-12-12T23:00:00Z"), &youtube()),
        "Saturday night is free"
    );
    assert!(
        !w.blocked(at("2026-12-14T05:00:00Z"), &youtube()),
        "Sunday night is free"
    );
    assert!(w.blocked(at("2026-12-14T23:00:00Z"), &youtube()));

    // An allowed app isn't restricted even on a fallback `block`; a blocked
    // activity still receives the lock-out action with its allowlist.
    assert!(!w.blocked(at("2026-12-11T23:00:00Z"), &dialer()));
    let decision = w.decide(at("2026-12-11T23:00:00Z"), &youtube());
    assert_eq!(
        decision.restrictions[0].action[0],
        Action::LockOut {
            allow: vec![Matcher::Category("phone".into())],
            screen_off: false,
        }
    );
}

#[test]
fn a_schedule_on_a_clock_change_day() {
    let mut w = World::new();
    let mut rule = block(
        "night",
        me(),
        video(),
        Condition::Schedule(Schedule {
            days: vec![],
            start: 90,
            end: 150,
        }),
        0,
    );
    rule.time.zone = Zone::Fixed("Europe/London".into());
    w.rule(&phone(), Some(at("2026-03-01T00:00:00Z")), &rule);
    // 01:30 doesn't exist on 29 March: the window opens when the clocks jump
    // (01:00 UTC) and closes at 02:30 BST (01:30 UTC).
    assert!(!w.blocked(at("2026-03-29T00:59:00Z"), &youtube()));
    assert!(w.blocked(at("2026-03-29T01:00:00Z"), &youtube()));
    assert!(!w.blocked(at("2026-03-29T01:30:00Z"), &youtube()));
    // The day before, it was 01:30 to 02:30 GMT.
    assert!(w.blocked(at("2026-03-28T01:30:00Z"), &youtube()));
}
