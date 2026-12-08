//! Retiring rules on their own terms: delay, end date, approval, cancellation.

mod common;

use common::*;
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

fn hour_block(w: &mut World) -> Rule {
    let b = block("b", me(), video(), Condition::Always, HOUR);
    w.rule(&phone(), Some(t()), &b);
    b
}

#[test]
fn a_block_retires_after_its_delay() {
    let mut w = World::new();
    let b = hour_block(&mut w);
    w.retire(&laptop(), Some(t().plus(HOUR)), &b.id);
    assert_eq!(w.eval(t().plus(HOUR)).next_change, Some(t().plus(2 * HOUR)));
    assert!(w.blocked(t().plus(2 * HOUR - 1), &youtube()));
    assert!(!w.blocked(t().plus(2 * HOUR), &youtube()));
    assert!(w.active(t().plus(2 * HOUR)).is_empty());
}

#[test]
fn an_unsent_retirement_does_nothing_yet() {
    let mut w = World::new();
    let b = block("b", me(), video(), Condition::Always, 0);
    w.rule(&phone(), Some(t()), &b);
    w.retire(&phone(), None, &b.id);
    assert!(w.blocked(t().plus(DAY), &youtube()));
}

#[test]
fn a_cancel_before_the_retirement_takes_effect_keeps_the_block() {
    let mut w = World::new();
    let b = hour_block(&mut w);
    let retire = w.retire(&phone(), Some(t().plus(HOUR)), &b.id);
    w.cancel(&laptop(), Some(t().plus(90 * MIN)), &retire);
    assert!(w.blocked(t().plus(3 * HOUR), &youtube()));
}

#[test]
fn a_cancel_after_the_retirement_took_effect_is_too_late() {
    let mut w = World::new();
    let b = hour_block(&mut w);
    let retire = w.retire(&phone(), Some(t().plus(HOUR)), &b.id);
    w.cancel(&laptop(), Some(t().plus(2 * HOUR)), &retire);
    assert!(!w.blocked(t().plus(3 * HOUR), &youtube()));
}

#[test]
fn an_unsent_cancel_holds_the_block_until_the_retirement_time() {
    let mut w = World::new();
    let b = hour_block(&mut w);
    let retire = w.retire(&phone(), Some(t().plus(HOUR)), &b.id);
    w.cancel(&phone(), None, &retire);
    assert!(w.blocked(t().plus(2 * HOUR - 1), &youtube()));
    // Still unsent when the retirement falls due: it will arrive too late.
    assert!(!w.blocked(t().plus(2 * HOUR), &youtube()));
}

#[test]
fn a_cancel_from_someone_else_does_nothing() {
    let mut w = World::new();
    let b = hour_block(&mut w);
    let retire = w.retire(&phone(), Some(t().plus(HOUR)), &b.id);
    w.cancel(&partner_phone(), Some(t().plus(90 * MIN)), &retire);
    assert!(!w.blocked(t().plus(3 * HOUR), &youtube()));
}

#[test]
fn not_before_holds_a_block_past_its_delay() {
    let mut w = World::new();
    let mut b = block("b", me(), video(), Condition::Always, 0);
    b.retire.not_before = Some(t().plus(5 * DAY));
    w.rule(&phone(), Some(t()), &b);
    w.retire(&phone(), Some(t().plus(HOUR)), &b.id);
    assert!(w.blocked(t().plus(5 * DAY - 1), &youtube()));
    assert!(!w.blocked(t().plus(5 * DAY), &youtube()));
}

#[test]
fn an_approver_must_approve_the_retirement() {
    let mut w = World::new();
    let mut b = block("b", me(), video(), Condition::Always, HOUR);
    b.retire.approver = Some(partner());
    w.rule(&phone(), Some(t()), &b);
    let retire = w.retire(&phone(), Some(t()), &b.id);
    assert!(w.blocked(t().plus(2 * HOUR), &youtube()));

    // Approving something else, or approving it myself, doesn't count.
    w.approve(&partner_phone(), t().plus(2 * HOUR), b.id.as_str());
    w.approve(&laptop(), t().plus(2 * HOUR), retire.as_str());
    assert!(w.blocked(t().plus(3 * HOUR), &youtube()));

    w.approve(&partner_phone(), t().plus(3 * HOUR), retire.as_str());
    assert!(w.blocked(t().plus(3 * HOUR - 1), &youtube()));
    assert!(!w.blocked(t().plus(3 * HOUR), &youtube()));
}

#[test]
fn an_early_approval_still_waits_for_the_delay() {
    let mut w = World::new();
    let mut b = block("b", me(), video(), Condition::Always, 5 * HOUR);
    b.retire.approver = Some(partner());
    w.rule(&phone(), Some(t()), &b);
    let retire = w.retire(&phone(), Some(t()), &b.id);
    w.approve(&partner_phone(), t().plus(MIN), retire.as_str());
    assert!(w.blocked(t().plus(4 * HOUR), &youtube()));
    assert!(!w.blocked(t().plus(5 * HOUR), &youtube()));
}

#[test]
fn only_the_owner_with_the_retire_capability_can_retire() {
    let mut w = World::new();
    let b = block("b", me(), video(), Condition::Always, 0);
    w.rule(&phone(), Some(t()), &b);
    // My partner isn't the owner; the agent is mine but may not retire.
    w.retire(&partner_phone(), Some(t()), &b.id);
    w.retire(&agent(), Some(t()), &b.id);
    assert!(w.blocked(t().plus(DAY), &youtube()));
}

#[test]
fn retiring_an_allow_is_instant() {
    let mut w = World::new();
    w.rule(
        &laptop(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, 7 * DAY),
    );
    let a = allow("a", me(), video());
    w.rule(&phone(), Some(t().minus(DAY)), &a);
    assert!(!w.blocked(t(), &youtube()));
    w.retire(&phone(), Some(t().plus(MIN)), &a.id);
    assert!(!w.blocked(t().plus(MIN - 1), &youtube()));
    assert!(w.blocked(t().plus(MIN), &youtube()));
}

#[test]
fn rule_states_report_retirement_and_allow_maturity() {
    let mut w = World::new();
    let b = hour_block(&mut w);
    let a = allow("a", me(), video());
    w.rule(&laptop(), Some(t().plus(MIN)), &a);
    w.retire(&phone(), Some(t().plus(2 * MIN)), &b.id);
    let now = w.now(t().plus(30 * MIN));
    let states = w.engine.rules(&w.facts, &now);
    let block_state = states.iter().find(|s| s.rule.id == b.id).unwrap();
    assert!(block_state.in_force);
    assert!(!block_state.retired);
    assert_eq!(block_state.retiring_at, Some(t().plus(HOUR + 2 * MIN)));
    let allow_state = states.iter().find(|s| s.rule.id == a.id).unwrap();
    assert!(allow_state.in_force);
    assert!(allow_state.wins_against.is_empty());

    let later = w.now(t().plus(HOUR + MIN));
    let states = w.engine.rules(&w.facts, &later);
    let allow_state = states.iter().find(|s| s.rule.id == a.id).unwrap();
    assert_eq!(allow_state.wins_against, vec![b.id.clone()]);

    let after = w.now(t().plus(2 * HOUR));
    let states = w.engine.rules(&w.facts, &after);
    let block_state = states.iter().find(|s| s.rule.id == b.id).unwrap();
    assert!(block_state.retired);
    assert!(!block_state.in_force);
    assert_eq!(block_state.retiring_at, None);
}
