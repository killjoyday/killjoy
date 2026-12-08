//! The table in "How rules combine": adding a block is instant, removing it
//! is on its terms; allows work the other way round.

mod common;

use common::*;
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

#[test]
fn a_block_applies_as_soon_as_it_is_held() {
    let mut w = World::new();
    let b = block("b", me(), video(), Condition::Always, HOUR);
    w.rule(&laptop(), Some(t()), &b);
    assert!(w.blocked(t(), &youtube()));
    assert!(!w.blocked(t(), &dialer()));
    // Evaluated before its stamp (by a clock slightly behind the relay's),
    // it applies all the same: a stamp can't put a block off. See
    // `security.rs`.
    assert_eq!(w.active(t().minus(MIN)), vec![b.id.clone()]);
}

#[test]
fn an_older_allow_wins_at_once() {
    let mut w = World::new();
    w.rule(&phone(), Some(t()), &allow("a", me(), video()));
    w.rule(
        &laptop(),
        Some(t().plus(HOUR)),
        &block("b", me(), everything(), Condition::Always, 7 * DAY),
    );
    assert!(!w.blocked(t().plus(HOUR), &youtube()));
    assert!(w.blocked(t().plus(HOUR), &dialer()));
}

#[test]
fn an_allow_received_with_the_block_wins_at_once() {
    let mut w = World::new();
    w.rule(&phone(), Some(t()), &allow("a", me(), video()));
    w.rule(
        &laptop(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, 7 * DAY),
    );
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn a_new_allow_waits_out_the_block_delay() {
    let mut w = World::new();
    w.rule(
        &laptop(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, HOUR),
    );
    w.rule(
        &phone(),
        Some(t().plus(10 * MIN)),
        &allow("a", me(), video()),
    );
    assert!(w.blocked(t().plus(10 * MIN), &youtube()));
    assert_eq!(
        w.eval(t().plus(10 * MIN)).next_change,
        Some(t().plus(70 * MIN))
    );
    assert!(w.blocked(t().plus(70 * MIN - 1), &youtube()));
    assert!(!w.blocked(t().plus(70 * MIN), &youtube()));
}

#[test]
fn one_allow_against_two_blocks_with_different_delays() {
    let mut w = World::new();
    let short = block("short", me(), video(), Condition::Always, HOUR);
    let long = block("long", me(), video(), Condition::Always, 7 * DAY);
    w.rule(&laptop(), Some(t()), &short);
    w.rule(&laptop(), Some(t()), &long);
    w.rule(&phone(), Some(t().plus(MIN)), &allow("a", me(), video()));

    let restricted = |w: &World, at: TimeMs| w.restricted_by(at, &youtube());
    assert_eq!(
        restricted(&w, t().plus(2 * MIN)),
        vec![long.id.clone(), short.id.clone()]
    );
    assert_eq!(restricted(&w, t().plus(2 * HOUR)), vec![long.id.clone()]);
    assert!(restricted(&w, t().plus(7 * DAY + MIN)).is_empty());
}

#[test]
fn an_allow_with_an_end_date_block_waits_for_it() {
    let mut w = World::new();
    let mut b = block("b", me(), video(), Condition::Always, 0);
    b.retire.not_before = Some(t().plus(3 * DAY));
    w.rule(&laptop(), Some(t()), &b);
    w.rule(&phone(), Some(t().plus(MIN)), &allow("a", me(), video()));
    assert!(w.blocked(t().plus(2 * DAY), &youtube()));
    assert!(!w.blocked(t().plus(3 * DAY), &youtube()));
}

#[test]
fn unsent_blocks_apply_at_once_but_unsent_allows_wait_for_the_relay() {
    let mut w = World::new();
    w.rule(
        &laptop(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, 0),
    );
    let a = allow("a", me(), video());
    let unsent = w.event(
        &phone(),
        &rules_stream(),
        None,
        t(),
        CoreEvent::Rule(a.clone()),
    );
    w.engine.apply(&unsent);
    assert!(w.blocked(t().plus(MIN), &youtube()));
    // Once received, it waits out the block's (zero) delay and wins.
    let sent = Decoded {
        received: Some(t().plus(2 * MIN)),
        ..unsent.clone()
    };
    assert!(w.engine.apply(&sent));
    // Applying the unsent copy again changes nothing.
    assert!(!w.engine.apply(&unsent));
    assert!(!w.blocked(t().plus(2 * MIN), &youtube()));

    let mut w = World::new();
    w.rule(
        &phone(),
        None,
        &block("mine", me(), video(), Condition::Always, DAY),
    );
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn an_edit_is_an_add_and_a_retire_that_overlap() {
    let mut w = World::new();
    // The old rule blocks video outright; the edit allows 30 minutes a day.
    let old = block("old", me(), video(), Condition::Always, DAY);
    let new = block("new", me(), video(), seconds_today_over(1800.0), DAY);
    w.rule(&phone(), Some(t().minus(30 * DAY)), &old);
    w.rule(&phone(), Some(t()), &new);
    w.retire(&phone(), Some(t()), &old.id);

    // In between, both apply.
    let soon = at("2026-12-07T12:00:00Z");
    assert_eq!(w.restricted_by(soon, &youtube()), vec![old.id.clone()]);

    // After the day's delay, only the new limit.
    w.usage(&phone(), at("2026-12-08T08:00:00Z"), 10, &youtube());
    let later = at("2026-12-08T10:00:00Z");
    assert!(!w.blocked(later, &youtube()));
    w.usage(&phone(), at("2026-12-08T10:00:00Z"), 25, &youtube());
    assert_eq!(
        w.restricted_by(at("2026-12-08T10:30:00Z"), &youtube()),
        vec![new.id.clone()]
    );
}
