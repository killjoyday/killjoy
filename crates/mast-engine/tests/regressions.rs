//! Bugs the property tests in `properties.rs` found, each shrunk to a small
//! scenario. All of them were in `next_change`: the answers themselves were
//! right at any one time, but a change was coming that the engine didn't
//! announce, so a caller that sleeps until `next_change` would have kept
//! enforcing a stale answer.
//!
//! Each test is run against both the engine and the reference, because the
//! fixes were made in both.

mod common;

use common::*;
use mast_engine::reference::Engine as Reference;
use mast_engine::Activity;
use mast_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

/// The reference engine's answers over the same events.
struct Old<'a> {
    w: &'a World,
    engine: Reference,
}

impl<'a> Old<'a> {
    fn of(w: &'a World) -> Self {
        let mut engine = Reference::new();
        for event in &w.log {
            engine.apply(event);
        }
        Self { w, engine }
    }

    fn next_change(&mut self, time: TimeMs) -> Option<TimeMs> {
        self.engine
            .evaluate(&self.w.facts, &self.w.now(time))
            .next_change
    }

    fn blocked(&self, time: TimeMs, activity: &Activity) -> bool {
        !self
            .engine
            .decide(&self.w.facts, &self.w.now(time), activity)
            .is_allowed()
    }
}

/// Both engines say `activity` is blocked (or not) at `time`.
fn assert_blocked(w: &World, time: TimeMs, activity: &Activity, expected: bool) {
    assert_eq!(w.blocked(time, activity), expected, "engine at {time:?}");
    assert_eq!(
        Old::of(w).blocked(time, activity),
        expected,
        "reference at {time:?}"
    );
}

/// Both engines, evaluated at `time`, announce the next change at `expected`.
fn assert_next_change(w: &mut World, time: TimeMs, expected: TimeMs) {
    assert_eq!(w.eval(time).next_change, Some(expected), "engine");
    assert_eq!(Old::of(w).next_change(time), Some(expected), "reference");
}

/// A retirement that only an unsent cancel holds back takes effect at its
/// time after all (the cancel will arrive too late). That time was not
/// announced.
#[test]
fn a_retirement_held_by_an_unsent_cancel_is_announced() {
    let mut w = World::new();
    let b = block("b", me(), video(), Condition::Always, HOUR);
    w.rule(&phone(), Some(t()), &b);
    let retire = w.retire(&phone(), Some(t().plus(HOUR)), &b.id);
    w.cancel(&phone(), None, &retire);

    assert_blocked(&w, t().plus(90 * MIN), &youtube(), true);
    assert_next_change(&mut w, t().plus(90 * MIN), t().plus(2 * HOUR));
    assert_blocked(&w, t().plus(2 * HOUR), &youtube(), false);
}

/// Two events claim one rule id: this device's unsent block, and a rule the
/// relay stamped. The unsent one counts as received now, so it holds the id
/// only until the clock passes the other's stamp. That flip was not
/// announced.
#[test]
fn a_rule_id_changing_hands_is_announced() {
    let mut w = World::new();
    w.rule(
        &phone(),
        None,
        &block("same", me(), video(), Condition::Always, DAY),
    );
    // Stamped by the relay a little ahead of this device's clock.
    let stamp = t().plus(HOUR);
    w.rule(&laptop(), Some(stamp), &allow("same", me(), everything()));

    assert_blocked(&w, t(), &youtube(), true);
    let next = w.eval(t()).next_change.expect("a change is coming");
    assert_eq!(Old::of(&w).next_change(t()), Some(next));
    assert!(next <= stamp.plus(1), "announced too late: {next:?}");
    // From the stamp on the id belongs to the allow, and nothing is blocked.
    assert_blocked(&w, next.minus(1), &youtube(), true);
    assert_blocked(&w, stamp.plus(1), &youtube(), false);
    assert_blocked(&w, stamp.plus(DAY), &youtube(), false);
}

/// An allow with a condition stops winning when the condition ends. The end
/// was not announced, so a block could go unenforced.
#[test]
fn the_end_of_an_allows_condition_is_announced() {
    let mut w = World::new();
    let mut a = allow("a", me(), video());
    a.when = Condition::Between {
        from: t().minus(DAY),
        to: t().plus(HOUR),
    };
    w.rule(&phone(), Some(t().minus(DAY)), &a);
    w.rule(
        &laptop(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, DAY),
    );

    assert_blocked(&w, t(), &youtube(), false);
    assert_next_change(&mut w, t(), t().plus(HOUR));
    assert_blocked(&w, t().plus(HOUR), &youtube(), true);
}

/// The same for an allow on a schedule.
#[test]
fn the_end_of_an_allows_schedule_is_announced() {
    let mut w = World::new();
    let mut a = allow("a", me(), video());
    // Mondays 09:00 to 11:00; the 7th of December 2026 is a Monday.
    a.when = Condition::Schedule(Schedule {
        days: vec![1],
        start: 9 * 60,
        end: 11 * 60,
    });
    w.rule(&phone(), Some(t().minus(DAY)), &a);
    w.rule(
        &laptop(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, DAY),
    );

    assert_blocked(&w, t(), &youtube(), false);
    assert_next_change(&mut w, t(), t().plus(HOUR));
    assert_blocked(&w, t().plus(HOUR), &youtube(), true);
}

/// A mapping the relay stamped ahead of this device's clock starts to count
/// when the clock reaches the stamp. That was not announced.
#[test]
fn a_mapping_stamped_ahead_of_the_clock_is_announced() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t().minus(DAY)),
        &block("b", me(), video(), Condition::Always, DAY),
    );
    let tiktok = labelled("com.zhiliaoapp.musically", "tiktok", "social");
    w.mapping(
        &laptop(),
        Some(t().plus(HOUR)),
        MappingOp::Add,
        Matcher::App("com.zhiliaoapp.musically".into()),
        Label::Category("video".into()),
    );

    assert_blocked(&w, t(), &tiktok, false);
    assert_next_change(&mut w, t(), t().plus(HOUR));
    assert_blocked(&w, t().plus(HOUR), &tiktok, true);
}

/// 30 minutes of video a day, with a silent device's time counted as usage
/// and the limit written with `cmp`.
fn silent_limit(w: &mut World, cmp: Cmp) {
    let mut rule = block(
        "limit",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            window: Window::Day,
            scope: Scope::Shared,
            cmp,
            value: 1800.0,
        }),
        DAY,
    );
    rule.on_silence = Silence {
        policy: SilencePolicy::CountAsUsage,
        after_ms: 15 * MIN as u64,
    };
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &rule);
    // Silent since 09:40: 20 minutes at 10:00, 30 at 10:10.
    w.heartbeat(&laptop(), at("2026-12-07T09:40:00Z"));
}

/// Silent time reaches an `at_least` limit at the instant it equals it. The
/// change was announced a millisecond late.
#[test]
fn silence_reaching_an_at_least_limit_is_announced_on_time() {
    let mut w = World::new();
    silent_limit(&mut w, Cmp::AtLeast);
    let reached = at("2026-12-07T10:10:00Z");

    assert_blocked(&w, t(), &youtube(), false);
    assert_next_change(&mut w, t(), reached);
    assert_blocked(&w, reached.minus(1), &youtube(), false);
    assert_blocked(&w, reached, &youtube(), true);
}

/// The same for `under`, which stops holding at that instant.
#[test]
fn silence_leaving_an_under_limit_is_announced_on_time() {
    let mut w = World::new();
    silent_limit(&mut w, Cmp::Under);
    let reached = at("2026-12-07T10:10:00Z");

    assert_blocked(&w, t(), &youtube(), true);
    assert_next_change(&mut w, t(), reached);
    assert_blocked(&w, reached.minus(1), &youtube(), true);
    assert_blocked(&w, reached, &youtube(), false);
}

fn unlock(w: &mut World, time: TimeMs, received: TimeMs) {
    let event = w.event(
        &phone(),
        &detail(&phone()),
        Some(received),
        time,
        CoreEvent::Session(Session {
            kind: SessionKind::Unlock,
            app: None,
            service: None,
            category: None,
            cause: SessionCause::Unknown,
        }),
    );
    w.push(event);
}

/// An unlock dated ahead of the clock (the clock was set back since) starts
/// a new session when the clock reaches it, which empties a session window.
/// That was not announced.
#[test]
fn an_unlock_dated_ahead_of_the_clock_is_announced() {
    let mut w = World::new();
    let mut rule = block("sitting", me(), video(), Condition::Always, DAY);
    rule.when = Condition::Aggregate(Aggregate {
        source: Source::TargetSeconds,
        window: Window::Session,
        scope: Scope::Local,
        cmp: Cmp::Over,
        value: 300.0,
    });
    w.rule(&phone(), Some(t().minus(DAY)), &rule);
    unlock(&mut w, t().minus(HOUR), t().minus(HOUR));
    w.usage(&phone(), t().minus(30 * MIN), 10, &youtube());
    unlock(&mut w, t().plus(10 * MIN), t());

    assert_blocked(&w, t(), &youtube(), true);
    assert_next_change(&mut w, t(), t().plus(10 * MIN));
    assert_blocked(&w, t().plus(10 * MIN), &youtube(), false);
}

/// Not a bug of the old engine but of the new one's cache, caught by the same
/// tests: a count of other events over the session window also depends on
/// this device's unlocks, and a new unlock didn't recompute it.
#[test]
fn an_unlock_resets_a_session_count_of_other_events() {
    let mut w = World::new();
    let mut rule = block("after-focus", me(), video(), Condition::Always, DAY);
    rule.when = Condition::Aggregate(Aggregate {
        source: Source::Events {
            kind: "app.focus/session".into(),
            from: None,
            field: None,
            matching: Default::default(),
        },
        window: Window::Session,
        scope: Scope::Shared,
        cmp: Cmp::AtLeast,
        value: 1.0,
    });
    w.rule(&phone(), Some(t().minus(DAY)), &rule);
    unlock(&mut w, t().minus(HOUR), t().minus(HOUR));
    w.app_event(
        &focus_app(),
        t().minus(30 * MIN),
        "app.focus/session",
        serde_json::json!({ "minutes": 25 }),
    );
    assert_eq!(w.active(t()), vec![rule.id.clone()]);
    assert_blocked(&w, t(), &youtube(), true);

    unlock(&mut w, t().plus(MIN), t().plus(MIN));
    assert!(w.active(t().plus(MIN)).is_empty());
    assert_blocked(&w, t().plus(MIN), &youtube(), false);
}
