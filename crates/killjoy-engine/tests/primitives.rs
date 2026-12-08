//! Tests for disjunctive event buyouts (`RetireTerms::or_event`), cross-target
//! usage aggregates (`Aggregate::target`), exit display metadata, and bedtime
//! / lock_now fallback allowlists.

mod common;

use std::collections::BTreeMap;

use common::*;
use killjoy_engine::{templates, ClientFacts, Retention, StreamFacts};
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

#[test]
fn retire_or_event_buys_out_delay_not_before_and_approver_and_survives_prune() {
    let mut w = World::new();
    let mut rule = block("buyout", me(), video(), Condition::Always, 7 * DAY);
    rule.retire.not_before = Some(t().plus(30 * DAY));
    rule.retire.approver = Some(partner());
    rule.retire.or_event = Some(RetireEvent {
        kind: "app.pay/buyout".into(),
        from: focus_app(),
        matching: BTreeMap::from([("rule".into(), rule.id.to_string())]),
    });

    // A buyout received *before* the rule does not retire it.
    w.app_event(
        &focus_app(),
        t().minus(MIN),
        "app.pay/buyout",
        serde_json::json!({ "rule": rule.id.to_string() }),
    );
    w.rule(&phone(), Some(t()), &rule);

    // In force, and holds_until must be None because a buyout could arrive any moment.
    let eval = w.eval(t().plus(MIN));
    assert_eq!(eval.blocks.len(), 1);
    assert_eq!(eval.blocks[0].holds_until, None);
    assert!(w.blocked(t().plus(MIN), &youtube()));

    // Wrong sender is ignored.
    w.app_event(
        &phone(),
        t().plus(2 * MIN),
        "app.pay/buyout",
        serde_json::json!({ "rule": rule.id.to_string() }),
    );
    assert!(w.blocked(t().plus(3 * MIN), &youtube()));

    // Wrong matching field is ignored.
    w.app_event(
        &focus_app(),
        t().plus(4 * MIN),
        "app.pay/buyout",
        serde_json::json!({ "rule": rid("other").to_string() }),
    );
    assert!(w.blocked(t().plus(5 * MIN), &youtube()));

    // Matching stamped buyout retires the block immediately at its received time.
    let buyout_time = t().plus(10 * MIN);
    w.app_event(
        &focus_app(),
        buyout_time,
        "app.pay/buyout",
        serde_json::json!({ "rule": rule.id.to_string() }),
    );
    assert!(w.blocked(buyout_time.minus(1), &youtube()));
    assert!(!w.blocked(buyout_time, &youtube()));

    // Pruning well past retention keeps the buyout event so the rule stays retired.
    let far_future = t().plus(40 * DAY);
    let now = w.now(far_future);
    w.engine.prune(&w.facts, &now, &Retention::default());
    assert!(w.engine.decide(&w.facts, &now, &youtube()).is_allowed());
}

#[test]
fn cross_target_aggregate_in_unless_supports_shared_earned_time_and_fails_closed() {
    let mut w = World::new();
    let mut rule = block("earncross", me(), video(), seconds_today_over(600.0), HOUR);
    rule.min_version = 2;
    rule.on_silence = Silence {
        policy: SilencePolicy::CountAsUsage,
        after_ms: (15 * MIN) as u64,
    };
    rule.unless = Some(Exit {
        when: Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            target: Some(Target::Any(vec![Matcher::Category("reading".into())])),
            window: Window::Day,
            scope: Scope::Shared,
            cmp: Cmp::AtLeast,
            value: 1800.0,
        }),
        grants_ms: None,
        label: Some("Read 30 minutes today".into()),
        url: Some("https://read.example/".into()),
    });

    let reading_act = labelled("org.koreader", "koreader", "reading");
    w.rule(&phone(), Some(t()), &rule);
    w.usage(&phone(), t().plus(MIN), 12, &youtube());

    // Video is blocked; laptop silence must NOT count as reading time in `unless`.
    w.last_heard = Some(t().plus(2 * HOUR));
    assert!(w.blocked(t().plus(2 * HOUR), &youtube()));

    // Mapping YouTube into `reading` AFTER the block must wait out the block's delay
    // (View::allow), so it cannot immediately satisfy `unless`.
    w.mapping(
        &phone(),
        Some(t().plus(2 * HOUR)),
        MappingOp::Add,
        Matcher::Service("youtube".into()),
        Label::Category("reading".into()),
    );
    w.last_heard = Some(t().plus(2 * HOUR + 30 * MIN));
    assert!(w.blocked(t().plus(2 * HOUR + 30 * MIN), &youtube()));

    // Real reading time (16m = 960s on phone + 900s contribution from laptop = 1860s >= 1800s)
    // lifts the block across devices.
    w.usage(&phone(), t().plus(20 * MIN), 16, &reading_act);
    let check_time = t().plus(2 * HOUR + 30 * MIN);
    let day_start = killjoy_engine::day_start(&rule.time, "Etc/UTC", check_time).unwrap();
    w.send(
        &laptop(),
        &state_stream(),
        Some(t().plus(2 * HOUR + 25 * MIN)),
        CoreEvent::Contribution(Contribution {
            rule: rule.id.clone(),
            aggregate: 1,
            window_start: day_start,
            value: 900.0,
        }),
    );

    let eval = w.eval(check_time);
    assert!(
        eval.blocks.is_empty(),
        "earned reading time should lift video block"
    );
    // Phone published contributions for both aggregate 0 (video) and aggregate 1 (reading).
    assert_eq!(eval.contributions.len(), 2);
    assert_eq!(eval.contributions[0].aggregate, 0);
    assert!((eval.contributions[0].value - 720.0).abs() < 1e-6);
    assert_eq!(eval.contributions[1].aggregate, 1);
    assert!((eval.contributions[1].value - 960.0).abs() < 1e-6);
    assert!(!w.blocked(check_time, &youtube()));

    // Explain reports both aggregates accurately.
    let explained = w
        .engine
        .explain(&w.facts, &w.now(check_time), &rule.id)
        .unwrap();
    assert_eq!(explained.aggregates.len(), 2);
    assert_eq!(explained.aggregates[0].index, 0);
    assert!((explained.aggregates[0].own - 720.0).abs() < 1e-6);
    assert_eq!(explained.aggregates[1].index, 1);
    assert!((explained.aggregates[1].own - 960.0).abs() < 1e-6);
    assert_eq!(explained.aggregates[1].contributions.len(), 1);
}

#[test]
fn bedtime_and_lock_now_allowlists_apply_to_rule_target_too() {
    let mut w = World::new();
    let basics = templates::Basics {
        id: rid("bedtime"),
        person: me(),
        time: RuleTime::default(),
        retire: RetireTerms::default(),
    };
    let rule = templates::bedtime(
        basics,
        vec![],
        0,
        23 * 60 + 59,
        vec![Matcher::App("com.android.dialer".into())],
    );
    assert_eq!(
        rule.target,
        Target::AllExcept(vec![Matcher::App("com.android.dialer".into())])
    );
    w.rule(&phone(), Some(t()), &rule);
    // Dialer is allowed even by `decide` (so Block fallback respects allowlist).
    assert!(!w.blocked(t().plus(HOUR), &dialer()));
    assert!(w.blocked(t().plus(HOUR), &youtube()));
    assert!(matches!(
        rule.action.last(),
        Some(Action::Block { close: true })
    ));
}

#[test]
fn unlock_grant_from_named_client_enforces_sender_expiry_dedupe_and_cap() {
    let mut w = World::new();
    let approver = agent();
    let other_agent = focus_app();
    w.facts.streams.insert(
        ext(&phone()),
        StreamFacts {
            class: StreamClass::Ext,
            owner: Some(phone()),
        },
    );

    let mut rule = block("thesisgate", me(), video(), Condition::Always, DAY);
    rule.min_version = 3;
    let source = Source::Events {
        kind: UNLOCK_ANSWER.into(),
        from: Some(approver.clone()),
        from_person: None,
        field: None,
        matching: [
            ("rule".into(), rule.id.to_string()),
            ("decision".into(), "grant".into()),
        ]
        .into(),
    };
    rule.unless = Some(Exit {
        when: Condition::All(vec![
            Condition::Aggregate(Aggregate {
                source: source.clone(),
                target: None,
                window: Window::RollingMs(30 * MIN as u64),
                scope: Scope::Local,
                cmp: Cmp::AtLeast,
                value: 1.0,
            }),
            // Cap of 1 grant per day (`under 2.0`).
            Condition::Aggregate(Aggregate {
                source,
                target: None,
                window: Window::Day,
                scope: Scope::Local,
                cmp: Cmp::Under,
                value: 2.0,
            }),
        ]),
        grants_ms: None,
        label: Some("500 new words in the thesis doc".into()),
        url: None,
    });
    w.rule(&phone(), Some(t()), &rule);
    assert!(w.blocked(t().plus(MIN), &youtube()));

    // Request 1: another agent cannot answer it; neither can the bound person's own phone.
    let req1 = w.send(
        &phone(),
        &rules_stream(),
        Some(t().plus(MIN)),
        CoreEvent::UnlockRequest(UnlockRequest {
            rule: rule.id.clone(),
            note: Some("Done!".into()),
            expires_at: t().plus(10 * MIN),
        }),
    );
    w.send(
        &other_agent,
        &ext(&other_agent),
        Some(t().plus(2 * MIN)),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req1.clone()),
            decision: UnlockDecision::Grant,
            note: None,
        }),
    );
    w.send(
        &phone(),
        &ext(&phone()),
        Some(t().plus(2 * MIN)),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req1.clone()),
            decision: UnlockDecision::Grant,
            note: None,
        }),
    );
    assert!(w.blocked(t().plus(3 * MIN), &youtube()));

    // Late answer after expires_at counts for nothing and does not burn the cap.
    w.send(
        &approver,
        &ext(&approver),
        Some(t().plus(11 * MIN)),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req1),
            decision: UnlockDecision::Grant,
            note: Some("Too late".into()),
        }),
    );
    assert!(w.blocked(t().plus(12 * MIN), &youtube()));

    // Request 2: declined first, then a later grant on the SAME request is ignored.
    let req2 = w.send(
        &phone(),
        &rules_stream(),
        Some(t().plus(15 * MIN)),
        CoreEvent::UnlockRequest(UnlockRequest {
            rule: rule.id.clone(),
            note: Some("200 words".into()),
            expires_at: t().plus(30 * MIN),
        }),
    );
    w.send(
        &approver,
        &ext(&approver),
        Some(t().plus(16 * MIN)),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req2.clone()),
            decision: UnlockDecision::Decline,
            note: Some("Need 300 more".into()),
        }),
    );
    w.send(
        &approver,
        &ext(&approver),
        Some(t().plus(17 * MIN)),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req2),
            decision: UnlockDecision::Grant,
            note: Some("Wait actually ok".into()),
        }),
    );
    assert!(w.blocked(t().plus(18 * MIN), &youtube()));

    // Request 3: valid grant opens for exactly 30 min, and a duplicate grant on the
    // same request neither burns a second cap slot nor extends lifted_until.
    let req3 = w.send(
        &phone(),
        &rules_stream(),
        Some(t().plus(20 * MIN)),
        CoreEvent::UnlockRequest(UnlockRequest {
            rule: rule.id.clone(),
            note: Some("550 words now".into()),
            expires_at: t().plus(40 * MIN),
        }),
    );
    let granted_at = t().plus(21 * MIN);
    w.send(
        &approver,
        &ext(&approver),
        Some(granted_at),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req3.clone()),
            decision: UnlockDecision::Grant,
            note: Some("Verified!".into()),
        }),
    );
    // Duplicate grant 5 min later on req3 must be ignored (otherwise day count=2 would close it!).
    w.send(
        &approver,
        &ext(&approver),
        Some(granted_at.plus(5 * MIN)),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req3),
            decision: UnlockDecision::Grant,
            note: None,
        }),
    );
    assert!(!w.blocked(granted_at.plus(10 * MIN), &youtube()));
    let state = w.engine.rules(&w.facts, &w.now(granted_at.plus(10 * MIN)));
    assert!(state[0].lifted);
    assert_eq!(
        state[0].lifted_until,
        Some(granted_at.plus(30 * MIN).plus(1))
    );
    // Still open at exact end of rolling window, closed 1ms later.
    assert!(!w.blocked(granted_at.plus(30 * MIN), &youtube()));
    assert!(w.blocked(granted_at.plus(30 * MIN).plus(1), &youtube()));

    // Request 4 on the same day: even a valid grant exceeds the 1/day cap -> stays blocked.
    let req4 = w.send(
        &phone(),
        &rules_stream(),
        Some(granted_at.plus(35 * MIN)),
        CoreEvent::UnlockRequest(UnlockRequest {
            rule: rule.id.clone(),
            note: None,
            expires_at: granted_at.plus(50 * MIN),
        }),
    );
    w.send(
        &approver,
        &ext(&approver),
        Some(granted_at.plus(36 * MIN)),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req4),
            decision: UnlockDecision::Grant,
            note: None,
        }),
    );
    assert!(w.blocked(granted_at.plus(37 * MIN), &youtube()));
}

#[test]
fn unlock_grant_from_person_matches_partner_devices_and_survives_pruning() {
    let mut w = World::new();
    let partner_person = partner();
    let p_phone = partner_phone();
    let partner_agent = client("partneragent");
    w.facts.clients.insert(
        partner_agent.clone(),
        ClientFacts::new(ClientKind::App, partner_person.clone(), None),
    );
    for c in [&p_phone, &partner_agent] {
        w.facts.streams.insert(
            ext(c),
            StreamFacts {
                class: StreamClass::Ext,
                owner: Some(c.clone()),
            },
        );
    }

    let mut rule = block("partnergate", me(), video(), Condition::Always, DAY);
    rule.min_version = 3;
    rule.unless = Some(Exit {
        when: Condition::Aggregate(Aggregate {
            source: Source::Events {
                kind: UNLOCK_ANSWER.into(),
                from: None,
                from_person: Some(partner_person),
                field: None,
                matching: [
                    ("rule".into(), rule.id.to_string()),
                    ("decision".into(), "grant".into()),
                ]
                .into(),
            },
            target: None,
            window: Window::RollingMs(30 * MIN as u64),
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 1.0,
        }),
        grants_ms: None,
        label: Some("Ask Alex before opening video".into()),
        url: None,
    });
    w.rule(&phone(), Some(t()), &rule);

    // Partner's agent (not a device) cannot answer a `from_person` rule.
    let req = w.send(
        &phone(),
        &rules_stream(),
        Some(t().plus(MIN)),
        CoreEvent::UnlockRequest(UnlockRequest {
            rule: rule.id.clone(),
            note: None,
            expires_at: t().plus(20 * MIN),
        }),
    );
    w.send(
        &partner_agent,
        &ext(&partner_agent),
        Some(t().plus(2 * MIN)),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req.clone()),
            decision: UnlockDecision::Grant,
            note: None,
        }),
    );
    assert!(w.blocked(t().plus(3 * MIN), &youtube()));

    // Partner's device grants it cleanly.
    w.send(
        &p_phone,
        &ext(&p_phone),
        Some(t().plus(4 * MIN)),
        CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: rule.id.clone(),
            request: Some(req),
            decision: UnlockDecision::Grant,
            note: Some("Go ahead".into()),
        }),
    );
    assert!(!w.blocked(t().plus(5 * MIN), &youtube()));

    // Pruning while the grant is active keeps the referenced request too.
    w.engine.prune(
        &w.facts,
        &w.now(t().plus(25 * MIN)),
        &Retention {
            keep_ms: MIN as u64,
        },
    );
    assert!(!w.blocked(t().plus(26 * MIN), &youtube()));
}
