//! `unless`: lifting a rule while a condition holds, or for a granted time
//! recorded as a receipt so every device agrees.

mod common;

use common::*;
use killjoy_engine::templates;
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

fn at_library() -> Condition {
    Condition::Context(ContextIs::new("location", "library"))
}

fn set_location(w: &mut World, device: &ClientId, time: TimeMs, value: &str) {
    let event = w.event(
        device,
        &detail(device),
        Some(time),
        time,
        CoreEvent::Context(Context {
            key: "location".into(),
            value: value.into(),
        }),
    );
    w.push(event);
}

#[test]
fn an_exit_without_a_grant_lifts_while_it_holds() {
    let mut w = World::new();
    let mut rule = block("b", me(), video(), Condition::Always, DAY);
    rule.unless = Some(Exit {
        when: at_library(),
        grants_ms: None,
        label: None,
        url: None,
    });
    w.rule(&phone(), Some(t()), &rule);
    assert!(w.blocked(t(), &youtube()));
    set_location(&mut w, &phone(), t().plus(MIN), "library");
    assert!(!w.blocked(t().plus(MIN), &youtube()));
    // Context is this device's own: the laptop being at home changes nothing.
    set_location(&mut w, &laptop(), t().plus(2 * MIN), "home");
    assert!(!w.blocked(t().plus(2 * MIN), &youtube()));
    set_location(&mut w, &phone(), t().plus(3 * MIN), "home");
    assert!(w.blocked(t().plus(3 * MIN), &youtube()));
    assert!(w.eval(t().plus(3 * MIN)).exits_used.is_empty());
}

#[test]
fn an_exit_lifts_only_its_own_rule() {
    let mut w = World::new();
    let mut lifted = block("lifted", me(), video(), Condition::Always, DAY);
    lifted.unless = Some(Exit {
        when: at_library(),
        grants_ms: None,
        label: None,
        url: None,
    });
    let other = block("other", me(), video(), Condition::Always, DAY);
    w.rule(&phone(), Some(t()), &lifted);
    w.rule(&phone(), Some(t()), &other);
    set_location(&mut w, &phone(), t(), "library");
    assert_eq!(w.restricted_by(t(), &youtube()), vec![other.id.clone()]);
}

/// A tag scan within the last ten minutes opens a 30-minute exit.
fn scan_rule() -> Rule {
    let mut rule = block("scan", me(), video(), Condition::Always, DAY);
    rule.unless = Some(Exit {
        when: Condition::Aggregate(Aggregate {
            source: Source::Events {
                kind: "app.tag/scan".into(),
                from: None,
                from_person: None,
                field: None,
                matching: Default::default(),
            },
            window: Window::RollingMs(10 * MIN as u64),
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 1.0,
            target: None,
        }),
        grants_ms: Some(30 * MIN as u64),
        label: None,
        url: None,
    });
    rule
}

fn scan(w: &mut World, time: TimeMs) {
    w.app_event(&focus_app(), time, "app.tag/scan", serde_json::json!({}));
}

#[test]
fn an_eligible_granted_exit_needs_a_stamped_receipt_to_lift() {
    let site = killjoy_engine::Activity {
        domain: Some("example.com".into()),
        ..Default::default()
    };
    for always in [false, true] {
        let mut w = World::new();
        let mut rule = templates::earn_it(
            templates::Basics {
                id: rid("earned"),
                person: me(),
                time: RuleTime::default(),
                retire: RetireTerms::default(),
            },
            Target::Any(vec![Matcher::Domain("example.com".into())]),
            0,
            Source::Events {
                kind: "app.test/ping".into(),
                from: Some(agent()),
                from_person: None,
                field: None,
                matching: Default::default(),
            },
            1.0,
            10 * MIN as u64,
        );
        if always {
            rule.when = Condition::Always;
        }
        w.rule(&phone(), Some(t()), &rule);
        w.app_event(
            &agent(),
            t().plus(MIN),
            "app.test/ping",
            serde_json::json!({}),
        );
        let opened_at = t().plus(2 * MIN);
        if !always {
            assert!(w.eval(opened_at).exits_used.is_empty());
            assert!(!w.blocked(opened_at, &site));
        }
        w.usage(&phone(), opened_at, 1, &site);
        let now = opened_at.plus(MIN + 1000);
        let evaluation = w.eval(now);
        assert_eq!(evaluation.exits_used, vec![rule.id.clone()]);
        assert_eq!(evaluation.blocks[0].rule, rule.id);
        assert!(w.blocked(now, &site));

        let receipt = w.exit_receipt(&phone(), None, &rule.id);
        assert!(w.eval(now).exits_used.is_empty());
        assert!(w.blocked(now, &site));
        let mut stamped = w
            .log
            .iter()
            .find(|event| event.id == receipt)
            .unwrap()
            .clone();
        stamped.received = Some(now);
        w.engine.revise(&stamped);
        assert!(!w.blocked(now, &site));
        assert!(w.blocked(now.plus(10 * MIN), &site));
    }
}

#[test]
fn a_granted_exit_is_recorded_and_used_once() {
    let mut w = World::new();
    let rule = scan_rule();
    w.rule(&phone(), Some(t()), &rule);
    scan(&mut w, t());
    assert_eq!(w.eval(t().plus(MIN)).exits_used, vec![rule.id.clone()]);
    w.exit_receipt(&phone(), Some(t().plus(MIN)), &rule.id);
    assert!(w.eval(t().plus(2 * MIN)).exits_used.is_empty());
    assert!(!w.blocked(t().plus(2 * MIN), &youtube()));

    // The exit closes while the rule is lifted; a second scan comes in.
    assert!(w.eval(t().plus(15 * MIN)).exits_used.is_empty());
    scan(&mut w, t().plus(25 * MIN));
    assert!(
        w.eval(t().plus(26 * MIN)).exits_used.is_empty(),
        "already lifted"
    );

    // When the first lift ends, the second scan opens a new one.
    let end = t().plus(31 * MIN);
    assert!(w.blocked(end, &youtube()));
    assert_eq!(w.eval(end).exits_used, vec![rule.id.clone()]);
}

#[test]
fn an_exit_that_never_closed_is_not_used_again() {
    let mut w = World::new();
    let rule = scan_rule();
    w.rule(&phone(), Some(t()), &rule);
    scan(&mut w, t());
    w.exit_receipt(&laptop(), Some(t()), &rule.id);
    scan(&mut w, t().plus(8 * MIN));
    scan(&mut w, t().plus(16 * MIN));
    scan(&mut w, t().plus(24 * MIN));
    // Evaluated only while scans kept the exit open: never armed again.
    for minutes in [5, 12, 20, 28, 31] {
        assert!(w.eval(t().plus(minutes * MIN)).exits_used.is_empty());
    }
    assert!(w.blocked(t().plus(31 * MIN), &youtube()));
}

#[test]
fn receipts_from_any_of_my_devices_count_but_not_others() {
    let mut w = World::new();
    let rule = scan_rule();
    w.rule(&phone(), Some(t()), &rule);
    w.exit_receipt(&partner_phone(), Some(t().plus(MIN)), &rule.id);
    assert!(w.blocked(t().plus(2 * MIN), &youtube()));
    w.exit_receipt(&laptop(), Some(t().plus(3 * MIN)), &rule.id);
    assert!(!w.blocked(t().plus(4 * MIN), &youtube()));
    assert!(w.blocked(t().plus(33 * MIN), &youtube()));
}

#[test]
fn no_exit_is_used_while_the_rule_is_not_in_force() {
    let mut w = World::new();
    let mut rule = scan_rule();
    rule.when = Condition::Between {
        from: t().plus(HOUR),
        to: t().plus(2 * HOUR),
    };
    w.rule(&phone(), Some(t()), &rule);
    scan(&mut w, t());
    assert!(w.eval(t().plus(MIN)).exits_used.is_empty());
}

#[test]
fn exits_used_can_be_counted() {
    // "Three emergency unlocks a week": a rule that blocks once three exits
    // of another rule have been used.
    let mut w = World::new();
    let rule = scan_rule();
    w.rule(&phone(), Some(t().minus(DAY)), &rule);
    let mut matching = std::collections::BTreeMap::new();
    matching.insert("kind".to_string(), "exit_used".to_string());
    matching.insert("rule".to_string(), rule.id.to_string());
    let rationed = block(
        "rationed",
        me(),
        everything(),
        Condition::Aggregate(Aggregate {
            source: Source::Events {
                kind: "core/receipt".into(),
                from: None,
                from_person: None,
                field: None,
                matching,
            },
            window: Window::Week,
            scope: Scope::Shared,
            cmp: Cmp::AtLeast,
            value: 3.0,
            target: None,
        }),
        DAY,
    );
    w.rule(&phone(), Some(t().minus(DAY)), &rationed);
    for hours in 0..2 {
        w.exit_receipt(&phone(), Some(t().plus(hours * HOUR)), &rule.id);
    }
    assert!(!w.blocked(t().plus(3 * HOUR), &dialer()));
    w.exit_receipt(&laptop(), Some(t().plus(3 * HOUR)), &rule.id);
    assert!(w.blocked(t().plus(3 * HOUR), &dialer()));
}
