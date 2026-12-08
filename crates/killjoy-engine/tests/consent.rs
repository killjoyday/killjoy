//! Decision G (`docs/security.md`): a rule whose subject isn't its owner
//! counts only once a device of the subject has accepted it, with a
//! `core/attestation` of kind `accept` in the `rules` stream naming the rule's
//! event (`docs/protocol.md`, "Accepting a rule about you").

mod common;

use common::*;
use killjoy_engine::{ClientFacts, RuleState, RulesFrom};
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

/// A block my partner owns, about me.
fn theirs(name: &str, target: Target, delay_ms: i64) -> Rule {
    let mut rule = block(name, partner(), target, Condition::Always, delay_ms);
    rule.subject = me();
    rule
}

fn state(w: &World, time: TimeMs, rule: &Rule) -> RuleState {
    let states = w.engine.rules(&w.facts, &w.now(time));
    states
        .into_iter()
        .find(|s| s.rule.id == rule.id)
        .expect("the rule is listed")
}

#[test]
fn a_rule_about_someone_else_counts_only_once_they_accept_it() {
    let mut w = World::new();
    let rule = theirs("theirs", video(), HOUR);
    let event = w.rule(&partner_phone(), Some(t()), &rule);
    assert!(!w.blocked(t().plus(MIN), &youtube()));
    assert!(w.active(t().plus(MIN)).is_empty());

    // It is listed as waiting for me, and counts nowhere.
    let waiting = state(&w, t().plus(MIN), &rule);
    assert!(waiting.awaiting_acceptance);
    assert!(waiting.applies_here);
    assert!(!waiting.in_force);
    assert_eq!(waiting.accepted, None);

    // My laptop accepts it an hour later: it binds me from then on.
    w.accept(&laptop(), Some(t().plus(HOUR)), &event);
    assert!(w.blocked(t().plus(HOUR), &youtube()));
    let accepted = state(&w, t().plus(HOUR), &rule);
    assert!(!accepted.awaiting_acceptance);
    assert!(accepted.in_force);
    assert_eq!(accepted.accepted, Some(t().plus(HOUR)));
    assert_eq!(accepted.received, t().plus(HOUR));
}

#[test]
fn only_a_device_of_the_subject_can_accept() {
    let mut w = World::new();
    let rule = theirs("theirs", video(), HOUR);
    let event = w.rule(&partner_phone(), Some(t()), &rule);

    // The owner's own device.
    w.accept(&partner_phone(), Some(t().plus(MIN)), &event);
    // My agent, which could add such a block, in the rules stream and in its own.
    w.accept(&agent(), Some(t().plus(MIN)), &event);
    w.send(
        &agent(),
        &ext(&agent()),
        Some(t().plus(MIN)),
        CoreEvent::Attestation(Attestation::accept(&event)),
    );
    // My focus app.
    w.accept(&focus_app(), Some(t().plus(MIN)), &event);
    // My laptop, but in the `state` stream, where approvals go.
    w.send(
        &laptop(),
        &state_stream(),
        Some(t().plus(MIN)),
        CoreEvent::Attestation(Attestation::accept(&event)),
    );
    // My laptop, naming the rule id rather than the event.
    w.send(
        &laptop(),
        &rules_stream(),
        Some(t().plus(MIN)),
        CoreEvent::Attestation(Attestation {
            kind: Attestation::ACCEPT.into(),
            subject: Some(rule.id.to_string()),
            value: None,
            detail: None,
            day: None,
        }),
    );
    assert!(!w.blocked(t().plus(2 * MIN), &youtube()));
    assert!(state(&w, t().plus(2 * MIN), &rule).awaiting_acceptance);
}

#[test]
fn an_acceptance_from_a_device_revoked_before_it_was_received_counts_for_nothing() {
    let mut w = World::new();
    // The laptop is revoked an hour in.
    w.facts.clients.insert(
        laptop(),
        ClientFacts {
            kind: ClientKind::Device,
            person: me(),
            rules: vec![
                RulesFrom {
                    from: TimeMs(i64::MIN),
                    rules: device_caps(),
                },
                RulesFrom {
                    from: t().plus(HOUR),
                    rules: None,
                },
            ],
            revoked: Some(t().plus(HOUR)),
            root: false,
            keeper: false,
        },
    );
    let late = theirs("late", video(), 0);
    let late_event = w.rule(&partner_phone(), Some(t()), &late);
    w.accept(&laptop(), Some(t().plus(HOUR)), &late_event);
    assert!(!w.blocked(t().plus(2 * HOUR), &youtube()));

    // One it sent while it still held its grant stands.
    let early = theirs(
        "early",
        Target::Any(vec![Matcher::App("com.tiktok".into())]),
        0,
    );
    let early_event = w.rule(&partner_phone(), Some(t()), &early);
    w.accept(&laptop(), Some(t().plus(HOUR - 1)), &early_event);
    assert!(w.blocked(t().plus(2 * HOUR), &app("com.tiktok")));
}

#[test]
fn a_device_accepts_only_what_its_grant_would_let_it_add() {
    let mut w = World::new();
    let capped = client("cappedtab");
    w.facts.clients.insert(
        capped.clone(),
        ClientFacts::new(
            ClientKind::Device,
            me(),
            Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: Some(DAY as u64),
                }),
                add_allow: false,
                retire: false,
            }),
        ),
    );
    let week = theirs("week", video(), 7 * DAY);
    let week_event = w.rule(&partner_phone(), Some(t()), &week);
    w.accept(&capped, Some(t().plus(MIN)), &week_event);
    assert!(!w.blocked(t().plus(2 * MIN), &youtube()));

    let hour = theirs("hour", video(), HOUR);
    let hour_event = w.rule(&partner_phone(), Some(t()), &hour);
    w.accept(&capped, Some(t().plus(MIN)), &hour_event);
    assert!(w.blocked(t().plus(2 * MIN), &youtube()));
}

#[test]
fn an_acceptance_names_one_rule_event_and_no_other() {
    let mut w = World::new();
    // Two events claim one rule id. The one received first isn't accepted,
    // so it claims nothing; the accepted one counts, with its own target.
    let mut everything_rule = theirs("shared", everything(), 0);
    everything_rule.name = "everything".into();
    w.rule(&partner_phone(), Some(t().minus(MIN)), &everything_rule);
    let video_rule = theirs("shared", video(), 0);
    let video_event = w.rule(&partner_phone(), Some(t()), &video_rule);
    w.accept(&phone(), Some(t().plus(MIN)), &video_event);
    assert!(w.blocked(t().plus(2 * MIN), &youtube()));
    assert!(!w.blocked(t().plus(2 * MIN), &dialer()));
    assert_eq!(
        state(&w, t().plus(2 * MIN), &video_rule).rule.target,
        video()
    );
}

#[test]
fn a_daily_limit_accepted_in_the_afternoon_counts_the_morning() {
    let mut w = World::new();
    let morning = at("2026-12-07T08:00:00Z");
    let mut limit = theirs("limit", video(), DAY);
    limit.when = seconds_today_over(3600.0);
    let event = w.rule(&partner_phone(), Some(morning), &limit);
    w.usage(&phone(), at("2026-12-07T09:00:00Z"), 70, &youtube());
    assert!(!w.blocked(at("2026-12-07T11:00:00Z"), &youtube()));

    w.accept(&phone(), Some(at("2026-12-07T15:00:00Z")), &event);
    assert!(w.blocked(at("2026-12-07T15:00:00Z"), &youtube()));
}

#[test]
fn an_unsent_acceptance_counts_at_once_for_a_block_but_not_for_an_allow() {
    let mut w = World::new();
    let rule = theirs("theirs", video(), HOUR);
    let event = w.rule(&partner_phone(), Some(t()), &rule);
    w.accept(&phone(), None, &event);
    assert!(w.blocked(t().plus(MIN), &youtube()));
    assert_eq!(
        state(&w, t().plus(MIN), &rule).accepted,
        Some(t().plus(MIN))
    );

    // My own block on video, and an allow my partner made for me.
    let mut w = World::new();
    let mine = block("mine", me(), video(), Condition::Always, HOUR);
    w.rule(&phone(), Some(t()), &mine);
    let mut gift = allow("gift", partner(), video());
    gift.subject = me();
    let gift_event = w.rule(&partner_phone(), Some(t().plus(MIN)), &gift);
    w.accept(&phone(), None, &gift_event);
    assert!(w.blocked(t().plus(3 * HOUR), &youtube()));
    assert!(state(&w, t().plus(3 * HOUR), &gift).awaiting_acceptance);
}

#[test]
fn an_allow_about_me_waits_out_my_blocks_from_its_acceptance() {
    let mut w = World::new();
    let mine = block("mine", me(), video(), Condition::Always, HOUR);
    w.rule(&phone(), Some(t()), &mine);
    let mut gift = allow("gift", partner(), video());
    gift.subject = me();
    let gift_event = w.rule(&partner_phone(), Some(t().plus(MIN)), &gift);
    // Accepted three hours later: it wins an hour after that, not an hour
    // after my partner made it.
    w.accept(&laptop(), Some(t().plus(3 * HOUR)), &gift_event);
    assert!(w.blocked(t().plus(3 * HOUR + 30 * MIN), &youtube()));
    assert!(!w.blocked(t().plus(4 * HOUR), &youtube()));
}

#[test]
fn rules_received_before_consent_was_asked_count_as_they_did() {
    let mut w = World::new();
    w.facts.consent_from = t().plus(HOUR);
    let old = theirs("old", video(), DAY);
    w.rule(&partner_phone(), Some(t()), &old);
    let new = theirs(
        "new",
        Target::Any(vec![Matcher::App("com.tiktok".into())]),
        DAY,
    );
    w.rule(&partner_phone(), Some(t().plus(HOUR)), &new);
    assert!(w.blocked(t().plus(2 * HOUR), &youtube()));
    assert!(!w.blocked(t().plus(2 * HOUR), &app("com.tiktok")));
    assert_eq!(state(&w, t().plus(2 * HOUR), &old).accepted, None);
    assert!(state(&w, t().plus(2 * HOUR), &new).awaiting_acceptance);
}

#[test]
fn only_the_owner_retires_an_accepted_rule() {
    let mut w = World::new();
    let rule = theirs("theirs", video(), HOUR);
    let event = w.rule(&partner_phone(), Some(t()), &rule);
    w.accept(&phone(), Some(t()), &event);

    // Accepting can't be taken back, and I can't retire it.
    w.retire(&phone(), Some(t().plus(MIN)), &rule.id);
    assert!(w.blocked(t().plus(DAY), &youtube()));

    // My partner can, on its terms.
    w.retire(&partner_phone(), Some(t().plus(DAY)), &rule.id);
    assert!(w.blocked(t().plus(DAY + 30 * MIN), &youtube()));
    assert!(!w.blocked(t().plus(DAY + HOUR), &youtube()));
}

#[test]
fn a_request_the_owner_retires_is_listed_as_retired() {
    let mut w = World::new();
    let rule = theirs("theirs", video(), 0);
    w.rule(&partner_phone(), Some(t()), &rule);
    w.retire(&partner_phone(), Some(t().plus(MIN)), &rule.id);
    let listed = state(&w, t().plus(2 * MIN), &rule);
    assert!(listed.awaiting_acceptance);
    assert!(listed.retired);
}

#[test]
fn my_partner_sees_their_rule_as_waiting_for_me() {
    let mut w = World::new();
    w.facts.this_device = partner_phone();
    let rule = theirs("theirs", video(), 0);
    w.rule(&partner_phone(), Some(t()), &rule);
    let listed = state(&w, t().plus(MIN), &rule);
    assert!(listed.awaiting_acceptance);
    assert!(!listed.applies_here);
}
