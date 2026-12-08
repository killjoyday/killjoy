//! Findings of the security review (`docs/security.md`) that are the engine's
//! to fix. Each test fails until its fix is made.

mod common;

use common::*;
use killjoy_engine::{ClientFacts, RulesFrom, StreamFacts};
use killjoy_model::*;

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
        ClientFacts::new(ClientKind::App, partner(), None),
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
            day: None,
        }),
    );
    assert!(w.blocked(t().plus(2 * HOUR), &youtube()));
}

/// Finding 4: an event is judged by the grant its sender held when the relay
/// received it. Re-issuing the agent's grant without rule rights must not
/// take back the block it added before; a block it sends after that doesn't
/// count.
#[test]
fn a_narrower_grant_does_not_take_back_earlier_blocks() {
    let mut w = World::new();
    let b = block("b", me(), video(), Condition::Always, HOUR);
    w.rule(&agent(), Some(t()), &b);
    w.facts
        .clients
        .get_mut(&agent())
        .unwrap()
        .rules
        .push(RulesFrom {
            from: t().plus(HOUR),
            rules: None,
        });
    assert!(w.blocked(t().plus(2 * HOUR), &youtube()));

    let late = block(
        "late",
        me(),
        Target::Any(vec![Matcher::App("com.tiktok".into())]),
        Condition::Always,
        HOUR,
    );
    w.rule(&agent(), Some(t().plus(2 * HOUR)), &late);
    assert!(!w.blocked(t().plus(3 * HOUR), &app("com.tiktok")));
}

/// Finding 4, the other way round: an allow the agent had no right to send
/// doesn't start counting, with its old `received`, when the agent's grant
/// is later widened. It would otherwise have waited out the block's delay.
#[test]
fn a_wider_grant_does_not_make_an_old_allow_count() {
    let mut w = World::new();
    w.rule(
        &laptop(),
        Some(t()),
        &block("b", me(), video(), Condition::Always, DAY),
    );
    w.rule(&agent(), Some(t().plus(HOUR)), &allow("a", me(), video()));
    w.facts
        .clients
        .get_mut(&agent())
        .unwrap()
        .rules
        .push(RulesFrom {
            from: t().plus(2 * HOUR),
            rules: device_caps(),
        });
    assert!(w.blocked(t().plus(3 * DAY), &youtube()));

    // Under the wider grant, a new allow counts on the block's terms.
    w.rule(
        &agent(),
        Some(t().plus(3 * DAY)),
        &allow("a2", me(), video()),
    );
    assert!(w.blocked(t().plus(3 * DAY).plus(HOUR), &youtube()));
    assert!(!w.blocked(t().plus(4 * DAY), &youtube()));
}

/// From the TypeScript SDK lane: an `events` source counts events from any
/// stream. With no `from`, only clients of the rule's owner or subject
/// count, so another person's app, writing in its own `ext` stream, can't
/// open my rule's exit. My own app still can; naming `from` narrows it to
/// one client.
#[test]
fn another_persons_app_cannot_open_an_unnamed_exit() {
    let mut w = World::new();
    let partner_app = client("partnerapp");
    w.facts.clients.insert(
        partner_app.clone(),
        ClientFacts::new(ClientKind::App, partner(), None),
    );
    w.facts.streams.insert(
        ext(&partner_app),
        StreamFacts {
            class: StreamClass::Ext,
            owner: Some(partner_app.clone()),
        },
    );
    let mut b = block("b", me(), video(), Condition::Always, DAY);
    b.unless = Some(Exit {
        when: Condition::Aggregate(Aggregate {
            source: Source::Events {
                kind: "app.tag/scan".into(),
                from: None,
                from_person: None,
                field: None,
                matching: Default::default(),
            },
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 1.0,
            target: None,
        }),
        grants_ms: None,
        label: None,
        url: None,
    });
    w.rule(&phone(), Some(t()), &b);
    w.app_event(
        &partner_app,
        t().plus(MIN),
        "app.tag/scan",
        serde_json::json!({}),
    );
    assert!(w.blocked(t().plus(2 * MIN), &youtube()));
    w.app_event(
        &focus_app(),
        t().plus(3 * MIN),
        "app.tag/scan",
        serde_json::json!({}),
    );
    assert!(!w.blocked(t().plus(4 * MIN), &youtube()));
}

/// Decision D: a device that knows it is missing `rules` events from
/// another device (its heartbeat counts more than this device holds, or one
/// didn't decrypt) treats what it is missing as a rule it can't read at
/// all: a block on everything, which no allow, however old, and no mapping
/// can lift, until it catches up.
#[test]
fn missing_rules_from_a_device_block_everything_until_caught_up() {
    let mut w = World::new();
    w.rule(
        &phone(),
        Some(t()),
        &allow(
            "always",
            me(),
            Target::Any(vec![Matcher::App(dialer().app.unwrap())]),
        ),
    );
    assert!(!w.blocked(t().plus(HOUR), &youtube()));

    w.facts.rules_missing.insert(laptop());
    assert!(w.blocked(t().plus(HOUR), &youtube()));
    assert!(
        w.blocked(t().plus(HOUR), &dialer()),
        "not even an older allow wins"
    );
    let missing = killjoy_engine::missing_rule_id(&laptop());
    assert_eq!(w.active(t().plus(HOUR)), vec![missing.clone()]);
    let rules = w.engine.rules(&w.facts, &w.now(t().plus(HOUR)));
    let listed = rules.iter().find(|r| r.rule.id == missing).unwrap();
    assert!(listed.unreadable && listed.in_force && listed.retiring_at.is_none());

    // It applies whoever the missing rules were about: here, the partner's
    // phone is the one missing, and it still binds this device.
    w.facts.rules_missing.clear();
    w.facts.rules_missing.insert(partner_phone());
    assert!(w.blocked(t().plus(HOUR), &youtube()));

    w.facts.rules_missing.clear();
    assert!(!w.blocked(t().plus(HOUR), &youtube()));
}

/// A block with a way through of the kind `killjoy-ffi` builds
/// (`draft.rs`, `exit_from_draft`): it opens for 20 minutes once an
/// attestation of `kind` naming the rule has been received in the last
/// minute, at most once a day. `detail` is what an `earned` claim must say.
fn way_through(kind: &str, detail: Option<&str>) -> Rule {
    let mut matching = std::collections::BTreeMap::from([
        ("kind".to_owned(), kind.to_owned()),
        ("subject".to_owned(), rid("through").to_string()),
    ]);
    if let Some(detail) = detail {
        matching.insert("detail".into(), detail.into());
    }
    let uses = Source::Events {
        kind: "core/attestation".into(),
        from: None,
        from_person: None,
        field: None,
        matching,
    };
    let mut rule = block("through", me(), video(), Condition::Always, DAY);
    rule.unless = Some(Exit {
        when: Condition::All(vec![
            Condition::Aggregate(Aggregate {
                source: uses.clone(),
                window: Window::RollingMs(MIN as u64),
                scope: Scope::Local,
                cmp: Cmp::AtLeast,
                value: 1.0,
                target: None,
            }),
            Condition::Aggregate(Aggregate {
                source: uses,
                window: Window::Day,
                scope: Scope::Local,
                cmp: Cmp::Under,
                value: 2.0,
                target: None,
            }),
        ]),
        grants_ms: Some(20 * MIN as u64),
        label: None,
        url: None,
    });
    rule
}

/// Second review, finding 2 (`docs/security.md`, 2026-12-07): a use of a way
/// through is the person's own act, so it counts only from a device of the
/// rule's subject, in the `rules` stream (or in `state`, where uses went
/// before). An app or agent of the person, here one with no rule rights at
/// all writing in its own `ext` stream, can neither open the block nor spend
/// its passes; a device of someone else can't either.
#[test]
fn an_app_cannot_open_a_way_through() {
    let detail = r#"{"minutes":30,"apps":["org.example.notes"],"categories":[]}"#;
    let attest = |kind: &str, detail: Option<&str>, rule: &Rule| {
        CoreEvent::Attestation(Attestation {
            kind: kind.into(),
            subject: Some(rule.id.to_string()),
            value: None,
            detail: detail.map(str::to_owned),
            day: None,
        })
    };
    for (kind, detail) in [("earned", Some(detail)), ("pass", None)] {
        let mut w = World::new();
        let rule = way_through(kind, detail);
        w.rule(&phone(), Some(t()), &rule);
        assert!(w.blocked(t().plus(MIN), &youtube()));

        let claim = t().plus(2 * MIN);
        w.send(
            &focus_app(),
            &ext(&focus_app()),
            Some(claim),
            attest(kind, detail, &rule),
        );
        // A device of the partner, in the shared streams.
        w.send(
            &partner_phone(),
            &rules_stream(),
            Some(claim),
            attest(kind, detail, &rule),
        );
        // This person's device, in its own `detail` stream.
        w.send(
            &laptop(),
            &common::detail(&laptop()),
            Some(claim),
            attest(kind, detail, &rule),
        );
        let exits = w.eval(claim.plus(1_000)).exits_used;
        assert!(
            exits.is_empty(),
            "a {kind} attestation that isn't the person's own act opened the block"
        );

        // The same from a device of the person counts, in `rules` as uses
        // are recorded now and in `state` as they were before.
        for (n, stream) in [rules_stream(), state_stream()].into_iter().enumerate() {
            let mut w = World::new();
            w.rule(&phone(), Some(t()), &rule);
            w.send(&laptop(), &stream, Some(claim), attest(kind, detail, &rule));
            assert_eq!(
                w.eval(claim.plus(1_000)).exits_used,
                vec![rule.id.clone()],
                "a device's {kind} in stream {n} didn't count"
            );
        }
    }
}
