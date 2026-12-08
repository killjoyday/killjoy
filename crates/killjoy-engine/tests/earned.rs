//! A claim of earned time counts only on the rule-day it was earned for
//! (`docs/engine.md`, "Aggregates"; the third security
//! review's design question C). The rules here reset at 04:00 UTC.

mod common;

use common::*;
use killjoy_model::*;

/// 2026-12-07 10:00 UTC, in the rule-day that began at 04:00.
fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

fn today() -> TimeMs {
    at("2026-12-07T04:00:00Z")
}

fn yesterday() -> TimeMs {
    at("2026-12-06T04:00:00Z")
}

fn apps() -> Vec<String> {
    vec!["org.example.notes".into()]
}

/// A block of video that opens for 20 minutes with earned time, as the
/// node builds it.
fn earned_rule() -> Rule {
    let mut rule = block("earned", me(), video(), Condition::Always, DAY);
    rule.unless = Some(earned_exit(&rule.id, &apps(), &[], 30, 20 * MIN as u64));
    rule
}

fn claim(rule: &Rule, day: Option<TimeMs>) -> CoreEvent {
    CoreEvent::Attestation(Attestation {
        kind: Attestation::EARNED.into(),
        subject: Some(rule.id.to_string()),
        value: None,
        detail: Some(earn_detail(&apps(), &[], 30)),
        day,
    })
}

fn world() -> (World, Rule) {
    let mut w = World::new();
    let rule = earned_rule();
    w.rule(&phone(), Some(at("2026-12-01T00:00:00Z")), &rule);
    assert!(w.blocked(t(), &youtube()));
    (w, rule)
}

#[test]
fn a_claim_received_on_its_day_opens_the_block() {
    let (mut w, rule) = world();
    w.send(
        &laptop(),
        &rules_stream(),
        Some(t()),
        claim(&rule, Some(today())),
    );
    assert_eq!(w.eval(t().plus(1_000)).exits_used, vec![rule.id.clone()]);
}

/// Any time within the day names it, not only the day's start.
#[test]
fn a_claim_naming_a_time_within_its_day_names_that_day() {
    let (mut w, rule) = world();
    let day = today().plus(3 * HOUR);
    w.send(
        &laptop(),
        &rules_stream(),
        Some(t()),
        claim(&rule, Some(day)),
    );
    assert_eq!(w.eval(t().plus(1_000)).exits_used, vec![rule.id.clone()]);
}

/// Earned yesterday, received a minute into today: it opens nothing, and
/// doesn't use up today's claim.
#[test]
fn a_claim_received_after_its_day_opens_nothing() {
    let (mut w, rule) = world();
    let late = today().plus(MIN);
    w.send(
        &laptop(),
        &rules_stream(),
        Some(late),
        claim(&rule, Some(yesterday())),
    );
    assert!(w.eval(late.plus(1_000)).exits_used.is_empty());
    assert!(w.blocked(late.plus(1_000), &youtube()));

    // Earned again today, the next claim opens the block: the late one
    // didn't count against the day's cap.
    w.send(
        &laptop(),
        &rules_stream(),
        Some(t()),
        claim(&rule, Some(today())),
    );
    assert_eq!(w.eval(t().plus(1_000)).exits_used, vec![rule.id.clone()]);
}

/// A claim received before the day it names starts counts nowhere either.
#[test]
fn a_claim_received_before_its_day_opens_nothing() {
    let (mut w, rule) = world();
    let tomorrow = today().plus(DAY);
    w.send(
        &laptop(),
        &rules_stream(),
        Some(t()),
        claim(&rule, Some(tomorrow)),
    );
    assert!(w.eval(t().plus(1_000)).exits_used.is_empty());
}

/// A day that isn't a time in milliseconds is no day at all.
#[test]
fn a_claim_whose_day_is_not_a_time_opens_nothing() {
    let (mut w, rule) = world();
    let mut body = claim(&rule, None).to_body(t());
    body.data["day"] = serde_json::json!("2026-12-07");
    let event = Decoded {
        id: EventId::new_unchecked("01JZZZZZZZZZZZZZZZZZZZZZZZ"),
        stream: rules_stream(),
        sender: laptop(),
        seq: Some(1_000),
        received: Some(t()),
        body,
    };
    assert!(w.push(event));
    assert!(w.eval(t().plus(1_000)).exits_used.is_empty());
}

/// A claim from a build that names no day counts whenever it arrives, as
/// before: earned yesterday, received today, it opens the block.
#[test]
fn a_claim_naming_no_day_counts_when_it_arrives() {
    let (mut w, rule) = world();
    let late = today().plus(MIN);
    w.send(&laptop(), &rules_stream(), Some(late), claim(&rule, None));
    assert_eq!(w.eval(late.plus(1_000)).exits_used, vec![rule.id.clone()]);
}

/// The test the third review found missing (question C): a claim made
/// offline yesterday that reaches the relay today opens nothing today.
/// While it waits to be sent it counts as now, so it holds only until its
/// day ends, and the engine wakes then to say so.
#[test]
fn a_claim_made_offline_yesterday_opens_nothing_today() {
    let (mut w, rule) = world();
    let made = today().minus(5 * MIN);
    // This device's claim, not yet sent.
    let unsent = w.event(
        &phone(),
        &rules_stream(),
        None,
        made,
        claim(&rule, Some(yesterday())),
    );
    let id = unsent.id.clone();
    assert!(w.push(unsent.clone()));
    let before = w.eval(made.plus(1_000));
    assert_eq!(before.exits_used, vec![rule.id.clone()]);
    assert!(before.next_change.is_some_and(|at| at <= today()));
    assert!(w.eval(today()).exits_used.is_empty());

    // The relay takes it ten minutes into today.
    let stamped = today().plus(10 * MIN);
    w.push(Decoded {
        id,
        received: Some(stamped),
        ..unsent
    });
    assert!(w.eval(stamped.plus(1_000)).exits_used.is_empty());
    assert!(w.blocked(stamped.plus(1_000), &youtube()));
}

/// The day is the rule's: in its zone, from its reset.
#[test]
fn the_day_follows_the_rules_zone_and_reset() {
    let mut w = World::new();
    let mut rule = earned_rule();
    rule.time = RuleTime {
        zone: Zone::Fixed("Australia/Sydney".into()),
        day_resets: 0,
    };
    w.rule(&phone(), Some(at("2026-12-01T00:00:00Z")), &rule);
    // Midnight in Sydney (UTC+11 in December) is 13:00 UTC.
    let sydney_day = at("2026-12-06T13:00:00Z");
    let in_it = at("2026-12-07T12:59:00Z");
    w.send(
        &laptop(),
        &rules_stream(),
        Some(in_it),
        claim(&rule, Some(sydney_day)),
    );
    assert_eq!(w.eval(in_it.plus(1_000)).exits_used, vec![rule.id.clone()]);

    let mut w = World::new();
    w.rule(&phone(), Some(at("2026-12-01T00:00:00Z")), &rule);
    let after = at("2026-12-07T13:01:00Z");
    w.send(
        &laptop(),
        &rules_stream(),
        Some(after),
        claim(&rule, Some(sydney_day)),
    );
    assert!(w.eval(after.plus(1_000)).exits_used.is_empty());
}
