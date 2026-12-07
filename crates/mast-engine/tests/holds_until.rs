mod common;

use common::*;
use mast_model::*;

fn eval_holds(w: &mut World, now: TimeMs, id: &str) -> Option<TimeMs> {
    let ev = w.eval(now);
    ev.blocks
        .into_iter()
        .find(|b| b.rule == rid(id))
        .expect("block should be in force")
        .holds_until
}

#[test]
fn between_and_retire_delay_take_the_earlier() {
    let mut w = World::new();
    let start = at("2026-12-06T10:00:00Z");
    let end = start.plus(2 * HOUR);
    let r = block(
        "focus",
        me(),
        video(),
        Condition::Between {
            from: start,
            to: end,
        },
        24 * HOUR,
    );
    w.rule(&phone(), Some(start), &r);
    assert_eq!(eval_holds(&mut w, start, "focus"), Some(end));

    // Shorter retirement delay wins over `to`.
    let r2 = block(
        "focus2",
        me(),
        video(),
        Condition::Between {
            from: start,
            to: end,
        },
        30 * MIN,
    );
    w.rule(&phone(), Some(start), &r2);
    assert_eq!(
        eval_holds(&mut w, start, "focus2"),
        Some(start.plus(30 * MIN))
    );

    // `not_before` extends a zero delay up to `to`.
    let mut r3 = block(
        "focus3",
        me(),
        video(),
        Condition::Between {
            from: start,
            to: end,
        },
        0,
    );
    r3.retire.not_before = Some(end);
    w.rule(&phone(), Some(start), &r3);
    assert_eq!(eval_holds(&mut w, start, "focus3"), Some(end));
}

#[test]
fn schedule_and_daily_aggregate_hold_until_window_end() {
    let mut w = World::new();
    let now = at("2026-12-06T22:30:00Z");
    let bed = block(
        "bed",
        me(),
        everything(),
        Condition::Schedule(Schedule {
            days: vec![],
            start: 22 * 60,
            end: 6 * 60,
        }),
        24 * HOUR,
    );
    w.rule(&phone(), Some(now.minus(HOUR)), &bed);
    assert_eq!(
        eval_holds(&mut w, now, "bed"),
        Some(at("2026-12-07T06:00:00Z"))
    );

    let limit = block("daily", me(), video(), seconds_today_over(60.0), 24 * HOUR);
    w.rule(&phone(), Some(now.minus(HOUR)), &limit);
    w.usage(&phone(), now.minus(5 * MIN), 2, &youtube());
    // Default day resets at 04:00 UTC.
    assert_eq!(
        eval_holds(&mut w, now, "daily"),
        Some(at("2026-12-07T04:00:00Z"))
    );
}

#[test]
fn rolling_session_context_under_and_exit_return_none() {
    let mut w = World::new();
    let now = at("2026-12-06T12:00:00Z");

    let rolling = block(
        "rolling",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            window: Window::RollingMs((10 * MIN) as u64),
            scope: Scope::Local,
            cmp: Cmp::Over,
            value: 30.0,
            target: None,
        }),
        24 * HOUR,
    );
    w.rule(&phone(), Some(now.minus(HOUR)), &rolling);

    let session = block(
        "session",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            window: Window::Session,
            scope: Scope::Local,
            cmp: Cmp::Over,
            value: 30.0,
            target: None,
        }),
        24 * HOUR,
    );
    w.rule(&phone(), Some(now.minus(HOUR)), &session);

    let ctx = block(
        "ctx",
        me(),
        video(),
        Condition::Context(ContextIs {
            key: "mode".into(),
            is: "work".into(),
        }),
        24 * HOUR,
    );
    w.rule(&phone(), Some(now.minus(HOUR)), &ctx);

    let under = block(
        "under",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetSeconds,
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::Under,
            value: 3600.0,
            target: None,
        }),
        24 * HOUR,
    );
    w.rule(&phone(), Some(now.minus(HOUR)), &under);

    let mut with_exit = block("exit", me(), video(), Condition::Always, 24 * HOUR);
    with_exit.unless = Some(Exit {
        when: Condition::Context(ContextIs {
            key: "paid".into(),
            is: "yes".into(),
        }),
        grants_ms: Some((30 * MIN) as u64),
        label: None,
        url: None,
    });
    w.rule(&phone(), Some(now.minus(HOUR)), &with_exit);

    w.usage(&phone(), now.minus(2 * MIN), 1, &youtube());
    w.send(
        &phone(),
        &detail(&phone()),
        Some(now.minus(MIN)),
        CoreEvent::Context(Context {
            key: "mode".into(),
            value: "work".into(),
        }),
    );

    for id in ["rolling", "session", "ctx", "under", "exit"] {
        assert_eq!(eval_holds(&mut w, now, id), None, "{id} should be None");
    }
}

#[test]
fn silence_and_missing_rules_return_none_when_they_drive_the_block() {
    let mut w = World::new();
    let now = at("2026-12-06T12:00:00Z");

    // Enforced only because laptop is silent.
    let mut silent_enf = block(
        "silenf",
        me(),
        video(),
        seconds_today_over(3600.0),
        24 * HOUR,
    );
    silent_enf.on_silence = Silence {
        policy: SilencePolicy::Enforce,
        after_ms: (5 * MIN) as u64,
    };
    w.rule(&phone(), Some(now.minus(HOUR)), &silent_enf);

    // Over threshold only because laptop's silence counted as usage.
    let mut silent_cnt = block("silcnt", me(), video(), seconds_today_over(60.0), 24 * HOUR);
    silent_cnt.on_silence = Silence {
        policy: SilencePolicy::CountAsUsage,
        after_ms: (5 * MIN) as u64,
    };
    w.rule(&phone(), Some(now.minus(HOUR)), &silent_cnt);
    w.heartbeat(&laptop(), now.minus(10 * MIN));

    assert_eq!(eval_holds(&mut w, now, "silenf"), None);
    assert_eq!(eval_holds(&mut w, now, "silcnt"), None);

    // Once real usage crosses the threshold, both hold until day reset.
    w.usage(&phone(), now.minus(70 * MIN), 62, &youtube());
    assert_eq!(
        eval_holds(&mut w, now, "silenf"),
        Some(at("2026-12-07T04:00:00Z"))
    );
    assert_eq!(
        eval_holds(&mut w, now, "silcnt"),
        Some(at("2026-12-07T04:00:00Z"))
    );

    // Catch-up block for missing rules always has holds_until = None.
    w.facts.rules_missing.insert(laptop());
    let ev = w.eval(now);
    let missing = ev
        .blocks
        .iter()
        .find(|b| b.unreadable)
        .expect("missing-rules block");
    assert_eq!(missing.holds_until, None);
}

#[test]
fn pending_retirement_approver_and_unsent_cancel_bound_holds_until() {
    let mut w = World::new();
    let t0 = at("2026-12-06T10:00:00Z");

    let mut r = block("b", me(), video(), Condition::Always, 24 * HOUR);
    r.retire.approver = Some(partner());
    w.rule(&phone(), Some(t0), &r);

    // Before retirement: approver doesn't make holds_until later than now + 24h.
    assert_eq!(eval_holds(&mut w, t0, "b"), Some(t0.plus(24 * HOUR)));

    // Pending retirement submitted at t0 + 1h, unapproved: holds until t0 + 25h.
    let _ret = w.retire(&phone(), Some(t0.plus(HOUR)), &rid("b"));
    assert_eq!(
        eval_holds(&mut w, t0.plus(2 * HOUR), "b"),
        Some(t0.plus(25 * HOUR))
    );

    // At t0 + 26h, delay has passed and only approval is missing -> None.
    assert_eq!(eval_holds(&mut w, t0.plus(26 * HOUR), "b"), None);

    // An unsent cancel does not extend holds_until past a retirement's effective time.
    let r2 = block("b2", me(), video(), Condition::Always, 24 * HOUR);
    w.rule(&phone(), Some(t0), &r2);
    let ret2 = w.retire(&phone(), Some(t0.plus(HOUR)), &rid("b2"));
    w.cancel(&phone(), None, &ret2);
    assert_eq!(
        eval_holds(&mut w, t0.plus(2 * HOUR), "b2"),
        Some(t0.plus(25 * HOUR))
    );

    // A stamped cancel before effect restores the full now + 24h hold.
    w.cancel(&phone(), Some(t0.plus(2 * HOUR)), &ret2);
    assert_eq!(
        eval_holds(&mut w, t0.plus(2 * HOUR), "b2"),
        Some(t0.plus(26 * HOUR))
    );
}

#[test]
fn pending_allow_and_mapping_bound_holds_until_and_cache_tracks_now() {
    let mut w = World::new();
    let t0 = at("2026-12-06T10:00:00Z");

    let r = block("b", me(), video(), Condition::Always, 24 * HOUR);
    w.rule(&phone(), Some(t0), &r);

    // Cached Frame stays good across clock advances, but holds_until moves with `now`!
    assert_eq!(eval_holds(&mut w, t0, "b"), Some(t0.plus(24 * HOUR)));
    assert_eq!(
        eval_holds(&mut w, t0.plus(HOUR), "b"),
        Some(t0.plus(25 * HOUR))
    );

    // An allow received at t0 + 2h matures at t0 + 26h.
    let a = allow("a", me(), video());
    w.rule(&phone(), Some(t0.plus(2 * HOUR)), &a);
    assert_eq!(
        eval_holds(&mut w, t0.plus(5 * HOUR), "b"),
        Some(t0.plus(26 * HOUR))
    );

    // Once the allow has matured (t0 + 27h), it no longer caps holds_until.
    assert_eq!(
        eval_holds(&mut w, t0.plus(27 * HOUR), "b"),
        Some(t0.plus(51 * HOUR))
    );

    // A loosening mapping received at t0 + 28h matures at t0 + 52h.
    w.mapping(
        &phone(),
        Some(t0.plus(28 * HOUR)),
        MappingOp::Remove,
        Matcher::Service("youtube".into()),
        Label::Category("video".into()),
    );
    assert_eq!(
        eval_holds(&mut w, t0.plus(30 * HOUR), "b"),
        Some(t0.plus(52 * HOUR))
    );
}
