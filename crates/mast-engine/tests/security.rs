//! Findings of the security review (`docs/security.md`) that are the engine's
//! to fix. Each test fails until its fix is made.

mod common;

use common::*;
use mast_engine::{ClientFacts, StreamFacts};
use mast_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

/// A block applies from the moment a device holds it. The relay's `received`
/// stamp orders it against loosening changes, but must not be able to put
/// the block off: a relay that stamps a block a year ahead would otherwise
/// switch it off everywhere.
#[test]
fn a_block_stamped_in_the_future_still_applies() {
    let mut w = World::new();
    let b = block("b", me(), video(), Condition::Always, DAY);
    w.rule(&laptop(), Some(t().plus(365 * DAY)), &b);
    assert!(w.blocked(t(), &youtube()));
}

/// An approval is the approver's own act. A limited app or agent that
/// belongs to the approver, writing in its own `ext` stream, must not be able
/// to give it.
#[test]
fn only_a_device_of_the_approver_can_approve() {
    let mut w = World::new();
    let partner_app = client("partnerapp");
    w.facts.clients.insert(
        partner_app.clone(),
        ClientFacts {
            kind: ClientKind::App,
            person: partner(),
            rules: None,
        },
    );
    w.facts.streams.insert(
        ext(&partner_app),
        StreamFacts {
            class: StreamClass::Ext,
            owner: Some(partner_app.clone()),
        },
    );

    let mut b = block("b", me(), video(), Condition::Always, HOUR);
    b.retire.approver = Some(partner());
    w.rule(&phone(), Some(t()), &b);
    let retire = w.retire(&phone(), Some(t()), &b.id);
    w.send(
        &partner_app,
        &ext(&partner_app),
        Some(t().plus(MIN)),
        CoreEvent::Attestation(Attestation {
            kind: "approval".into(),
            subject: Some(retire.as_str().into()),
            value: None,
            detail: None,
        }),
    );
    assert!(w.blocked(t().plus(2 * HOUR), &youtube()));
}
