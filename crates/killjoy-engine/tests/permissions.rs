//! Which rule events count: stream, owner and the sender's grant.

mod common;

use common::*;
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

#[test]
fn a_capped_agent_can_add_blocks_within_its_cap() {
    let mut w = World::new();
    let b = block("agentblock", me(), video(), Condition::Always, 12 * HOUR);
    w.rule(&agent(), Some(t()), &b);
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn a_capped_agent_cannot_exceed_its_cap() {
    let mut w = World::new();
    w.rule(
        &agent(),
        Some(t()),
        &block("toolong", me(), video(), Condition::Always, 2 * DAY),
    );

    let mut dated = block("dated", me(), video(), Condition::Always, HOUR);
    dated.retire.not_before = Some(t().plus(HOUR));
    w.rule(&agent(), Some(t()), &dated);

    let mut approved = block("approved", me(), video(), Condition::Always, HOUR);
    approved.retire.approver = Some(partner());
    w.rule(&agent(), Some(t()), &approved);

    assert!(!w.blocked(t(), &youtube()));
    assert!(w.active(t()).is_empty());
}

#[test]
fn an_agent_cannot_add_allows_or_retire() {
    let mut w = World::new();
    let b = block("b", me(), video(), Condition::Always, 0);
    w.rule(&phone(), Some(t()), &b);
    w.rule(
        &agent(),
        Some(t().minus(DAY)),
        &allow("agentallow", me(), video()),
    );
    w.retire(&agent(), Some(t()), &b.id);
    assert!(w.blocked(t().plus(DAY), &youtube()));
}

#[test]
fn rules_outside_the_rules_stream_are_ignored() {
    let mut w = World::new();
    let b = block("ext", me(), video(), Condition::Always, 0);
    w.send(
        &agent(),
        &ext(&agent()),
        Some(t()),
        CoreEvent::Rule(b.clone()),
    );
    w.send(&phone(), &state_stream(), Some(t()), CoreEvent::Rule(b));
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn a_rule_must_be_owned_by_its_senders_person() {
    let mut w = World::new();
    // My agent claims a rule owned by my partner.
    let mut b = block("forged", partner(), video(), Condition::Always, 0);
    b.subject = me();
    w.rule(&agent(), Some(t()), &b);
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn clients_without_rule_capabilities_and_unknown_clients_are_ignored() {
    let mut w = World::new();
    w.rule(
        &focus_app(),
        Some(t()),
        &block("app", me(), video(), Condition::Always, 0),
    );
    w.rule(
        &client("stranger"),
        Some(t()),
        &block("stranger", me(), video(), Condition::Always, 0),
    );
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn an_invalid_rule_is_ignored() {
    let mut w = World::new();
    let mut b = block("noaction", me(), video(), Condition::Always, 0);
    b.action.clear();
    w.rule(&phone(), Some(t()), &b);
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn the_first_rule_to_claim_an_id_wins() {
    let mut w = World::new();
    let first = block("same", me(), video(), Condition::Always, 0);
    let second = allow("same", me(), everything());
    w.rule(&phone(), Some(t().plus(MIN)), &second);
    w.rule(&laptop(), Some(t()), &first);
    assert!(w.blocked(t().plus(HOUR), &youtube()));
}

#[test]
fn ext_events_cannot_change_rules() {
    let mut w = World::new();
    let b = block("b", me(), video(), Condition::Always, 0);
    w.rule(&phone(), Some(t()), &b);
    w.send(
        &focus_app(),
        &ext(&focus_app()),
        Some(t()),
        CoreEvent::Retire(Retire { rule: b.id.clone() }),
    );
    w.send(
        &agent(),
        &ext(&agent()),
        Some(t()),
        CoreEvent::Mapping(Mapping {
            op: MappingOp::Remove,
            member: Matcher::Service("youtube".into()),
            label: Label::Category("video".into()),
        }),
    );
    assert!(w.blocked(t().plus(DAY), &youtube()));
}
