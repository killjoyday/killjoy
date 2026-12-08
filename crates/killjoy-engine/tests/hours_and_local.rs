//! Hour windows and selections only one device can read (`Matcher::Local`).

mod common;

use common::*;
use killjoy_engine::Activity;
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

/// Ten minutes of video in a clock hour.
fn hourly(zone: &str, scope: Scope) -> Rule {
    let mut rule = block(
        "hourly",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            window: Window::Hour,
            scope,
            cmp: Cmp::Over,
            value: 600.0,
            target: None,
        }),
        DAY,
    );
    rule.time.zone = Zone::Fixed(zone.into());
    rule
}

#[test]
fn an_hour_window_runs_from_the_top_of_the_hour() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t().minus(DAY)),
        &hourly("Etc/UTC", Scope::Local),
    );
    // 09:50 to 10:05: only the last five minutes fall in this hour.
    w.usage(&phone(), t().minus(10 * MIN), 15, &youtube());
    assert!(!w.blocked(t().plus(6 * MIN), &youtube()));
    // 10:10 to 10:17 makes twelve.
    w.usage(&phone(), t().plus(10 * MIN), 7, &youtube());
    assert!(w.blocked(t().plus(20 * MIN), &youtube()));
    assert_eq!(w.eval(t().plus(20 * MIN)).next_change, Some(t().plus(HOUR)));
    assert!(w.blocked(t().plus(HOUR - 1), &youtube()));
    assert!(!w.blocked(t().plus(HOUR), &youtube()));
}

#[test]
fn usage_running_past_the_hour_counts_in_the_next_one() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t().minus(DAY)),
        &hourly("Etc/UTC", Scope::Local),
    );
    // 10:45 to 11:12: fifteen minutes in the first hour, twelve in the next.
    w.usage(&phone(), t().plus(45 * MIN), 27, &youtube());
    assert!(w.blocked(t().plus(59 * MIN), &youtube()));
    assert!(w.blocked(t().plus(HOUR + 13 * MIN), &youtube()));
    assert!(!w.blocked(t().plus(2 * HOUR), &youtube()));
}

#[test]
fn the_hour_is_the_rules_zones_hour() {
    let mut w = World::new();
    // India is five and a half hours ahead: its hours start at half past.
    w.rule(
        &phone(),
        Some(t().minus(DAY)),
        &hourly("Asia/Kolkata", Scope::Local),
    );
    // 10:00 to 10:20 UTC, inside the hour from 09:30 to 10:30 UTC.
    w.usage(&phone(), t(), 20, &youtube());
    assert!(w.blocked(t().plus(25 * MIN), &youtube()));
    assert_eq!(
        w.eval(t().plus(25 * MIN)).next_change,
        Some(t().plus(30 * MIN))
    );
    assert!(!w.blocked(t().plus(30 * MIN), &youtube()));
}

#[test]
fn a_shared_hour_window_adds_contributions_for_that_hour() {
    let mut w = World::new();
    let rule = hourly("Etc/UTC", Scope::Shared);
    w.rule(&phone(), Some(t().minus(DAY)), &rule);
    w.heartbeat(&laptop(), t().plus(5 * MIN));
    // The laptop's eight minutes in the hour before don't count.
    w.contribution(&laptop(), t().minus(MIN), &rule.id, t().minus(HOUR), 480.0);
    w.usage(&phone(), t(), 3, &youtube());
    assert!(!w.blocked(t().plus(5 * MIN), &youtube()));
    // This device publishes its own three minutes for this hour.
    let evaluation = w.eval(t().plus(5 * MIN));
    assert_eq!(evaluation.contributions.len(), 1);
    assert_eq!(evaluation.contributions[0].window_start, t());
    assert_eq!(evaluation.contributions[0].value, 180.0);
    // Eight more from the laptop in this hour make eleven.
    w.contribution(&laptop(), t().plus(5 * MIN), &rule.id, t(), 480.0);
    assert!(w.blocked(t().plus(5 * MIN), &youtube()));
    assert!(!w.blocked(t().plus(HOUR), &youtube()));
}

fn picked(token: &str) -> Activity {
    Activity {
        local: Some(token.into()),
        ..Activity::default()
    }
}

fn local(device: ClientId, token: &str) -> Matcher {
    Matcher::Local {
        device,
        token: token.into(),
    }
}

#[test]
fn a_local_selection_matches_its_token_on_its_device() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t()),
        &block(
            "picked",
            me(),
            Target::Any(vec![local(phone(), "token-a")]),
            Condition::Always,
            DAY,
        ),
    );
    assert!(w.blocked(t(), &picked("token-a")));
    assert!(!w.blocked(t(), &picked("token-b")));
    // An activity the platform described without a token.
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn a_selection_made_on_another_device_matches_nothing_here() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t()),
        &block(
            "theirs",
            me(),
            Target::Any(vec![local(laptop(), "token-a")]),
            Condition::Always,
            DAY,
        ),
    );
    // The same token means something else on this device.
    assert!(!w.blocked(t(), &picked("token-a")));
    assert!(w.active(t()).contains(&rid("theirs")));
}

#[test]
fn a_local_selection_can_be_an_exception() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t()),
        &block(
            "all",
            me(),
            Target::AllExcept(vec![local(phone(), "token-a")]),
            Condition::Always,
            DAY,
        ),
    );
    assert!(!w.blocked(t(), &picked("token-a")));
    assert!(w.blocked(t(), &picked("token-b")));
    assert!(w.blocked(t(), &youtube()));
    // On another device's selection the exception lets nothing through.
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t()),
        &block(
            "all",
            me(),
            Target::AllExcept(vec![local(laptop(), "token-a")]),
            Condition::Always,
            DAY,
        ),
    );
    assert!(w.blocked(t(), &picked("token-a")));
}

#[test]
fn an_allow_can_name_a_local_selection() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t()),
        &allow("a", me(), Target::Any(vec![local(phone(), "token-a")])),
    );
    w.rule(
        &laptop(),
        Some(t().plus(MIN)),
        &block("b", me(), everything(), Condition::Always, DAY),
    );
    assert!(!w.blocked(t().plus(MIN), &picked("token-a")));
    assert!(w.blocked(t().plus(MIN), &picked("token-b")));
}

/// Usage events carry no token, so time spent in a local selection can't be
/// counted: a limit on one never fills up.
#[test]
fn usage_is_never_counted_towards_a_local_selection() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t().minus(DAY)),
        &block(
            "limit",
            me(),
            Target::Any(vec![local(phone(), "token-a")]),
            seconds_today_over(60.0),
            DAY,
        ),
    );
    w.usage(&phone(), t().minus(HOUR), 30, &youtube());
    assert!(!w.blocked(t(), &picked("token-a")));
    assert!(w.eval(t()).blocks.is_empty());
}
