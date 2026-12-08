//! What a silent device costs, and telling "that device is silent" apart
//! from "I'm offline myself".

mod common;

use common::*;
use killjoy_model::*;

fn t() -> TimeMs {
    at("2026-12-07T10:00:00Z")
}

/// 30 minutes of video a day; a device is silent after 15 minutes.
fn limit(w: &mut World, policy: SilencePolicy) -> Rule {
    let mut rule = block("limit", me(), video(), seconds_today_over(1800.0), DAY);
    rule.on_silence = Silence {
        policy,
        after_ms: 15 * MIN as u64,
    };
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &rule);
    rule
}

#[test]
fn ignore_costs_nothing() {
    let mut w = World::new();
    limit(&mut w, SilencePolicy::Ignore);
    w.heartbeat(&laptop(), at("2026-12-07T08:00:00Z"));
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn count_as_usage_counts_silent_time() {
    let mut w = World::new();
    limit(&mut w, SilencePolicy::CountAsUsage);
    w.heartbeat(&laptop(), at("2026-12-07T09:00:00Z"));
    assert!(w.blocked(t(), &youtube()));
    // A fresh heartbeat ends the silence.
    w.heartbeat(&laptop(), at("2026-12-07T09:55:00Z"));
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn count_as_usage_says_when_silent_time_crosses_the_limit() {
    let mut w = World::new();
    limit(&mut w, SilencePolicy::CountAsUsage);
    // Silent since 09:40: 20 minutes so far, 30 at 10:10.
    w.heartbeat(&laptop(), at("2026-12-07T09:40:00Z"));
    assert!(!w.blocked(t(), &youtube()));
    assert_eq!(
        w.eval(t()).next_change,
        Some(at("2026-12-07T10:10:00Z").plus(1))
    );
    assert!(!w.blocked(at("2026-12-07T10:10:00Z"), &youtube()));
    assert!(w.blocked(at("2026-12-07T10:10:00Z").plus(1), &youtube()));
}

#[test]
fn silence_counts_only_inside_the_window() {
    let mut w = World::new();
    let mut rule = block("limit", me(), video(), seconds_today_over(1800.0), DAY);
    rule.on_silence.policy = SilencePolicy::CountAsUsage;
    w.rule(&phone(), Some(at("2026-12-06T00:00:00Z")), &rule);
    // Silent since last night, but today started at 04:00.
    w.heartbeat(&laptop(), at("2026-12-06T20:00:00Z"));
    assert!(!w.blocked(at("2026-12-07T04:20:00Z"), &youtube()));
    assert!(w.blocked(at("2026-12-07T04:31:00Z"), &youtube()));
}

#[test]
fn a_device_that_never_sent_a_heartbeat_is_silent() {
    let mut w = World::new();
    limit(&mut w, SilencePolicy::CountAsUsage);
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn becoming_silent_is_reported_as_a_change() {
    let mut w = World::new();
    limit(&mut w, SilencePolicy::CountAsUsage);
    w.heartbeat(&laptop(), at("2026-12-07T09:55:00Z"));
    assert_eq!(
        w.eval(t()).next_change,
        Some(at("2026-12-07T10:10:00Z").plus(1))
    );
}

#[test]
fn enforce_puts_the_rule_in_force_while_a_device_is_silent() {
    let mut w = World::new();
    let mut rule = block(
        "whilesilent",
        me(),
        video(),
        Condition::Not(Box::new(Condition::Always)),
        DAY,
    );
    rule.on_silence = Silence {
        policy: SilencePolicy::Enforce,
        after_ms: 15 * MIN as u64,
    };
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &rule);
    w.heartbeat(&laptop(), at("2026-12-07T09:00:00Z"));
    assert!(w.blocked(t(), &youtube()));
    w.heartbeat(&laptop(), at("2026-12-07T09:59:00Z"));
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn when_this_device_is_offline_nobody_is_silent() {
    let mut w = World::new();
    limit(&mut w, SilencePolicy::CountAsUsage);
    w.heartbeat(&laptop(), at("2026-12-07T08:00:00Z"));
    w.last_heard = Some(at("2026-12-07T09:00:00Z"));
    assert!(!w.blocked(t(), &youtube()));
    // Hearing from the relay again brings the laptop's silence back.
    w.last_heard = Some(at("2026-12-07T09:50:00Z"));
    assert!(w.blocked(t(), &youtube()));
}

#[test]
fn going_offline_is_reported_as_a_change() {
    let mut w = World::new();
    let mut rule = block(
        "whilesilent",
        me(),
        video(),
        Condition::Not(Box::new(Condition::Always)),
        DAY,
    );
    rule.on_silence = Silence {
        policy: SilencePolicy::Enforce,
        after_ms: 15 * MIN as u64,
    };
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &rule);
    w.heartbeat(&laptop(), at("2026-12-07T09:00:00Z"));
    w.last_heard = Some(at("2026-12-07T09:50:00Z"));
    assert!(w.blocked(t(), &youtube()));
    assert_eq!(
        w.eval(t()).next_change,
        Some(at("2026-12-07T10:05:00Z").plus(1))
    );
    assert!(!w.blocked(at("2026-12-07T10:05:00Z").plus(1), &youtube()));
}

#[test]
fn the_threshold_is_the_rules_own() {
    let mut w = World::new();
    let mut rule = block("limit", me(), video(), seconds_today_over(1800.0), DAY);
    rule.on_silence = Silence {
        policy: SilencePolicy::CountAsUsage,
        after_ms: 2 * HOUR as u64,
    };
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &rule);
    w.heartbeat(&laptop(), at("2026-12-07T09:00:00Z"));
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn other_peoples_devices_never_count_as_silent() {
    let mut w = World::new();
    limit(&mut w, SilencePolicy::CountAsUsage);
    w.heartbeat(&laptop(), at("2026-12-07T09:59:00Z"));
    // The partner's phone has never sent a heartbeat.
    assert!(!w.blocked(t(), &youtube()));
}

#[test]
fn a_keeper_never_counts_as_silent() {
    let mut w = World::new();
    let keeper = client("keeper");
    let mut keeper_facts =
        killjoy_engine::ClientFacts::new(ClientKind::Device, me(), device_caps());
    keeper_facts.keeper = true;
    w.facts.clients.insert(keeper.clone(), keeper_facts);

    // CountAsUsage: laptop sends a fresh heartbeat, keeper sends none.
    limit(&mut w, SilencePolicy::CountAsUsage);
    w.heartbeat(&laptop(), at("2026-12-07T09:59:00Z"));
    assert!(!w.blocked(t(), &youtube()));

    // Enforce: keeper still never trips silence lock-out.
    let mut enforce_rule = block(
        "whilesilent",
        me(),
        video(),
        Condition::Not(Box::new(Condition::Always)),
        DAY,
    );
    enforce_rule.on_silence = Silence {
        policy: SilencePolicy::Enforce,
        after_ms: 15 * MIN as u64,
    };
    w.rule(&phone(), Some(at("2026-12-07T05:00:00Z")), &enforce_rule);
    assert!(!w.blocked(t(), &youtube()));

    // A revoked keeper stays invisible to silence too.
    w.facts.clients.get_mut(&keeper).unwrap().revoked = Some(at("2026-12-07T06:00:00Z"));
    assert!(!w.blocked(t(), &youtube()));

    // A real silent device still blocks once it goes past the threshold.
    assert!(w.blocked(at("2026-12-07T10:20:00Z"), &youtube()));
}
