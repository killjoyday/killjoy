//! The examples `docs/spec.md` uses to explain the model, played through.

mod common;

use common::*;
use killjoy_engine::templates::{self, Basics};
use killjoy_model::*;

fn focus_minutes_at_least(minutes: f64) -> Condition {
    Condition::Aggregate(Aggregate {
        source: Source::Events {
            kind: "app.focus/session".into(),
            from: Some(focus_app()),
            from_person: None,
            field: Some("minutes".into()),
            matching: Default::default(),
        },
        window: Window::Day,
        scope: Scope::Shared,
        cmp: Cmp::AtLeast,
        value: minutes,
        target: None,
    })
}

/// The rule in section 3: 45 minutes of video a day across devices, slowed
/// network first, lifted for 30 minutes once 30 minutes of focus are logged,
/// silent devices' time counted as use, retirable after a day.
fn video_budget() -> Rule {
    let mut rule = block(
        "videobudget",
        me(),
        video(),
        seconds_today_over(2700.0),
        DAY,
    );
    rule.unless = Some(Exit {
        when: focus_minutes_at_least(30.0),
        grants_ms: Some(30 * MIN as u64),
        label: None,
        url: None,
    });
    rule.action = vec![
        Action::SlowNetwork { kbps: 150 },
        Action::Block { close: false },
    ];
    rule.on_silence = Silence {
        policy: SilencePolicy::CountAsUsage,
        after_ms: 15 * MIN as u64,
    };
    rule
}

#[test]
fn the_video_budget() {
    let mut w = World::new();
    let rule = video_budget();
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &rule);
    let window = at("2026-12-07T04:00:00Z");

    // 20 minutes on the phone, 20 reported by the laptop: 40 of 45.
    w.usage(&phone(), at("2026-12-07T09:00:00Z"), 20, &youtube());
    w.heartbeat(&laptop(), at("2026-12-07T10:00:00Z"));
    w.contribution(
        &laptop(),
        at("2026-12-07T10:00:00Z"),
        &rule.id,
        window,
        1200.0,
    );
    let t = at("2026-12-07T10:00:00Z");
    assert!(!w.blocked(t, &youtube()));
    let evaluation = w.eval(t);
    assert!(evaluation.blocks.is_empty());
    assert_eq!(
        evaluation.contributions,
        vec![Contribution {
            rule: rule.id.clone(),
            aggregate: 0,
            window_start: window,
            value: 1200.0,
        }]
    );

    // Six more minutes on the phone tips it over.
    w.usage(&phone(), at("2026-12-07T10:00:00Z"), 6, &youtube());
    w.heartbeat(&laptop(), at("2026-12-07T10:05:00Z"));
    let t = at("2026-12-07T10:07:00Z");
    let decision = w.decide(t, &youtube());
    assert_eq!(decision.restrictions.len(), 1);
    assert_eq!(decision.restrictions[0].action, rule.action);
    assert!(!w.blocked(t, &dialer()));
    assert_eq!(w.active(t), vec![rule.id.clone()]);

    // The focus app logs 30 minutes: the exit opens and this device is asked
    // to record it.
    w.app_event(
        &focus_app(),
        at("2026-12-07T10:10:00Z"),
        "app.focus/session",
        serde_json::json!({ "minutes": 30 }),
    );
    let t = at("2026-12-07T10:11:00Z");
    assert_eq!(w.eval(t).exits_used, vec![rule.id.clone()]);
    assert!(
        w.blocked(t, &youtube()),
        "lifted only once the receipt is received"
    );

    // The receipt, unsent: nothing asked again, nothing lifted yet.
    let receipt = w.event(
        &phone(),
        &detail(&phone()),
        None,
        t,
        CoreEvent::Receipt(Receipt {
            kind: ReceiptKind::ExitUsed,
            rule: Some(rule.id.clone()),
            action: None,
            app: None,
            detail: None,
        }),
    );
    w.engine.apply(&receipt);
    assert!(w.eval(t).exits_used.is_empty());
    assert!(w.blocked(t, &youtube()));

    // Received at 10:12: lifted for 30 minutes.
    let sent = Decoded {
        received: Some(at("2026-12-07T10:12:00Z")),
        ..receipt
    };
    assert!(w.engine.apply(&sent));
    w.heartbeat(&laptop(), at("2026-12-07T10:30:00Z"));
    let t = at("2026-12-07T10:30:00Z");
    assert!(!w.blocked(t, &youtube()));
    assert_eq!(w.eval(t).next_change, Some(at("2026-12-07T10:42:00Z")));

    // Back in force at 10:42, and the exit isn't spent again while the
    // condition simply stays true.
    let t = at("2026-12-07T10:42:00Z");
    assert!(w.blocked(t, &youtube()));
    assert!(w.eval(t).exits_used.is_empty());

    // The next day starts at 04:00 with a clean slate.
    let t = at("2026-12-08T04:00:00Z");
    assert!(!w.blocked(t, &youtube()));
    assert!(w.eval(t).blocks.is_empty());
}

#[test]
fn phone_and_maps_are_always_allowed() {
    let mut w = World::new();
    let standing = allow(
        "phonemaps",
        me(),
        Target::Any(vec![
            Matcher::Category("phone".into()),
            Matcher::App("com.google.android.apps.maps".into()),
        ]),
    );
    w.rule(&phone(), Some(at("2026-01-01T00:00:00Z")), &standing);

    // A week-long lockout of everything, added much later.
    let mut lockout = block("lockout", me(), everything(), Condition::Always, 7 * DAY);
    lockout.action = vec![Action::LockOut {
        allow: vec![],
        screen_off: true,
    }];
    let t = at("2026-12-07T10:00:00Z");
    w.rule(&laptop(), Some(t), &lockout);

    assert!(!w.blocked(t, &dialer()));
    assert!(!w.blocked(t, &maps()));
    assert!(w.blocked(t, &youtube()));
    // The block itself is in force; the allow works per activity.
    assert_eq!(w.active(t), vec![lockout.id.clone()]);
}

#[test]
fn lock_me_for_two_hours_now() {
    let mut w = World::new();
    let t = at("2026-12-07T20:00:00Z");
    let lock = templates::lock_now(
        Basics {
            id: rid("locknow"),
            person: me(),
            time: RuleTime::default(),
            retire: RetireTerms::default(),
        },
        t,
        2 * HOUR as u64,
        vec![Matcher::Category("phone".into())],
    );
    // Made on this device and not yet sent: it applies at once.
    w.rule(&phone(), None, &lock);
    let evaluation = w.eval(t);
    assert_eq!(evaluation.blocks.len(), 1);
    assert!(matches!(
        evaluation.blocks[0].action[0],
        Action::LockOut { .. }
    ));
    assert_eq!(evaluation.next_change, Some(t.plus(2 * HOUR)));
    assert!(w.blocked(t, &youtube()));

    // A retirement doesn't end it early.
    w.retire(&phone(), Some(t.plus(10 * MIN)), &lock.id);
    assert!(w.blocked(t.plus(HOUR), &youtube()));
    assert!(!w.blocked(t.plus(2 * HOUR), &youtube()));
}

#[test]
fn a_commitment_held_by_a_partner() {
    let mut w = World::new();
    let t = at("2026-12-07T10:00:00Z");
    let gambling = Target::Any(vec![Matcher::Category("gambling".into())]);
    let casino = labelled("com.casino", "casino", "gambling");

    // My partner owns a block on my gambling; only they can approve ending it.
    let mut held = block("held", partner(), gambling.clone(), Condition::Always, DAY);
    held.subject = me();
    held.retire.approver = Some(partner());
    let event = w.rule(&partner_phone(), Some(t), &held);
    // It binds me only once one of my devices has accepted it.
    assert!(!w.blocked(t, &casino));
    w.accept(&phone(), Some(t), &event);
    assert!(w.blocked(t, &casino));

    // I can't retire it: I'm not its owner.
    w.retire(&phone(), Some(t.plus(MIN)), &held.id);
    // An allow of mine waits out the day and still needs my partner's approval.
    let mine = allow("letmegamble", me(), gambling.clone());
    w.rule(&phone(), Some(t.plus(MIN)), &mine);
    assert!(w.blocked(t.plus(3 * DAY), &casino));

    // An approval from my own device doesn't count.
    w.approve(&laptop(), t.plus(3 * DAY), mine.id.as_str());
    assert!(w.blocked(t.plus(3 * DAY + MIN), &casino));

    w.approve(&partner_phone(), t.plus(4 * DAY), mine.id.as_str());
    assert!(!w.blocked(t.plus(4 * DAY), &casino));

    // My partner's own rules about themselves don't apply on my phone.
    let theirs = block("theirs", partner(), video(), Condition::Always, 0);
    w.rule(&partner_phone(), Some(t), &theirs);
    assert!(!w.blocked(t.plus(MIN), &youtube()));
}
