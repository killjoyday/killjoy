//! Usage derived from foreground and presence intervals.

mod common;

use common::*;
use mast_engine::Activity;
use mast_model::*;

fn t(hhmm: &str) -> TimeMs {
    at(&format!("2026-12-07T{hhmm}:00Z"))
}

/// Blocks video once more than 30 minutes have been used today.
fn half_hour_of_video(w: &mut World) -> Rule {
    let rule = block("video", me(), video(), seconds_today_over(1800.0), DAY);
    w.rule(&phone(), Some(t("05:00")), &rule);
    rule
}

#[test]
fn idle_time_inside_a_foreground_interval_does_not_count() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    // 40 minutes in front, 20 of them idle: 20 minutes of use.
    w.foreground(&phone(), t("08:00"), 40, &youtube(), false);
    w.presence(&phone(), t("08:00"), 20, PresenceState::Active);
    w.presence(&phone(), t("08:20"), 20, PresenceState::Idle);
    assert!(!w.blocked(t("09:00"), &youtube()));
    // Ten more active minutes cross the limit.
    w.foreground(&phone(), t("08:40"), 11, &youtube(), false);
    assert!(w.blocked(t("09:00"), &youtube()));
}

#[test]
fn audible_idle_time_counts_and_locked_time_never_does() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    // A video playing for 40 minutes, the person idle throughout.
    w.foreground(&phone(), t("08:00"), 40, &youtube(), true);
    w.presence(&phone(), t("08:00"), 40, PresenceState::Idle);
    assert!(w.blocked(t("09:00"), &youtube()));

    let mut w = World::new();
    half_hour_of_video(&mut w);
    w.foreground(&phone(), t("08:00"), 40, &youtube(), true);
    w.presence(&phone(), t("08:00"), 40, PresenceState::Locked);
    assert!(!w.blocked(t("09:00"), &youtube()));
}

#[test]
fn a_muted_video_the_person_can_see_counts_idle_time_like_sound() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    // A muted video in view for 40 minutes, the person idle throughout.
    w.foreground_playing(&phone(), t("08:00"), 40, &youtube(), false, true);
    w.presence(&phone(), t("08:00"), 40, PresenceState::Idle);
    assert!(w.blocked(t("09:00"), &youtube()));

    // Locked still never counts.
    let mut w = World::new();
    half_hour_of_video(&mut w);
    w.foreground_playing(&phone(), t("08:00"), 40, &youtube(), false, true);
    w.presence(&phone(), t("08:00"), 40, PresenceState::Locked);
    assert!(!w.blocked(t("09:00"), &youtube()));
}

#[test]
fn without_presence_everything_in_front_counts() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    w.foreground(&phone(), t("08:00"), 31, &youtube(), false);
    assert!(w.blocked(t("09:00"), &youtube()));
}

#[test]
fn contradictory_presence_counts_the_time() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    w.foreground(&phone(), t("08:00"), 31, &youtube(), false);
    w.presence(&phone(), t("08:00"), 31, PresenceState::Idle);
    w.presence(&phone(), t("08:00"), 31, PresenceState::Active);
    assert!(w.blocked(t("09:00"), &youtube()));
}

#[test]
fn other_devices_intervals_count_only_through_contributions() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    w.foreground(&laptop(), t("08:00"), 40, &youtube(), false);
    assert!(!w.blocked(t("09:00"), &youtube()));
}

#[test]
fn an_open_interval_grows_through_revisions() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    let mut event = w.event(
        &phone(),
        &detail(&phone()),
        None,
        t("08:00"),
        CoreEvent::Foreground(Foreground {
            duration_ms: 10 * 60_000,
            service: Some("youtube".into()),
            category: Some("video".into()),
            app: youtube().app,
            ..Foreground::default()
        }),
    );
    assert!(w.engine.revise(&event));
    assert!(!w.blocked(t("08:10"), &youtube()));
    event.body.data["duration_ms"] = serde_json::json!(31 * 60_000);
    assert!(w.engine.revise(&event));
    assert!(w.blocked(t("08:31"), &youtube()));
    // The same version again changes nothing; a stamped copy can't be revised.
    assert!(!w.engine.revise(&event));
    let mut stamped = event.clone();
    stamped.received = Some(t("08:32"));
    assert!(w.engine.revise(&stamped));
    let mut later = event.clone();
    later.body.data["duration_ms"] = serde_json::json!(60_000);
    assert!(!w.engine.revise(&later));
    assert!(w.blocked(t("08:33"), &youtube()));
}

#[test]
fn audible_is_context_this_device_can_name() {
    let mut w = World::new();
    // "Video that is playing sound."
    let playing = Condition::Context(ContextIs {
        key: "audible".into(),
        is: "true".into(),
    });
    let rule = block("playing", me(), video(), playing, 0);
    w.rule(&phone(), Some(t("05:00")), &rule);
    w.foreground(&phone(), t("08:00"), 5, &youtube(), false);
    assert!(!w.blocked(t("08:06"), &youtube()));
    w.foreground(&phone(), t("08:05"), 5, &youtube(), true);
    assert!(w.blocked(t("08:11"), &youtube()));
    // Presence is not context: it changes what counts, not what applies.
    w.presence(&phone(), t("08:05"), 5, PresenceState::Idle);
    assert!(w.blocked(t("08:11"), &youtube()));
    // The latest foreground interval is silent again.
    w.foreground(&phone(), t("08:10"), 5, &youtube(), false);
    assert!(!w.blocked(t("08:16"), &youtube()));
    // A muted video is not sound: `audible` stays "false".
    w.foreground_playing(&phone(), t("08:15"), 5, &youtube(), false, true);
    assert!(!w.blocked(t("08:21"), &youtube()));
}

#[test]
fn items_count_at_the_start_of_their_interval_even_when_idle() {
    let mut w = World::new();
    let rule = block(
        "items",
        me(),
        video(),
        Condition::Aggregate(Aggregate {
            source: Source::TargetItems,
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 5.0,
            target: None,
        }),
        0,
    );
    w.rule(&phone(), Some(t("05:00")), &rule);
    let event = w.event(
        &phone(),
        &detail(&phone()),
        Some(t("08:06")),
        t("08:00"),
        CoreEvent::Foreground(Foreground {
            duration_ms: 5 * 60_000,
            items: Some(5),
            ..Foreground {
                app: youtube().app,
                service: Some("youtube".into()),
                category: Some("video".into()),
                ..Foreground::default()
            }
        }),
    );
    w.push(event);
    w.presence(&phone(), t("08:00"), 5, PresenceState::Idle);
    assert!(w.blocked(t("08:10"), &Activity { ..youtube() }));
}

#[test]
fn explain_lists_the_pieces_a_limit_counted() {
    let mut w = World::new();
    let rule = half_hour_of_video(&mut w);
    let watched = w.foreground(&phone(), t("08:00"), 40, &youtube(), false);
    w.presence(&phone(), t("08:00"), 20, PresenceState::Active);
    w.presence(&phone(), t("08:20"), 10, PresenceState::Idle);
    w.foreground(&phone(), t("08:40"), 5, &app("org.example.notes"), false);
    let explained = w
        .engine
        .explain(&w.facts.clone(), &w.now(t("09:00")), &rule.id)
        .unwrap();
    let aggregate = &explained.aggregates[0];
    assert_eq!(aggregate.window_start, t("04:00"));
    assert_eq!(aggregate.own, 30.0 * 60.0);
    let pieces: Vec<_> = aggregate
        .counted
        .iter()
        .map(|c| (c.event.clone(), c.start, c.end))
        .collect();
    assert_eq!(
        pieces,
        vec![
            (watched.clone(), t("08:00"), t("08:20")),
            (watched, t("08:30"), t("08:40")),
        ]
    );
}

#[test]
fn time_in_a_mini_viewer_counts_toward_a_limit() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    // YouTube floats over the home screen for 20 minutes, then over maps
    // for 11: nothing else counts toward video, so the viewer's time does.
    w.floating(&phone(), t("08:00"), 20, &youtube(), None);
    w.presence(&phone(), t("08:00"), 31, PresenceState::Active);
    assert!(!w.blocked(t("09:00"), &youtube()));
    w.foreground(&phone(), t("08:20"), 11, &maps(), false);
    w.floating(&phone(), t("08:20"), 11, &youtube(), Some(&maps()));
    assert!(w.blocked(t("09:00"), &youtube()));
}

#[test]
fn a_mini_viewer_over_something_the_limit_also_counts_is_counted_once() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    // 20 minutes of video in front with another video floating over it is
    // 20 minutes of video, not 40.
    w.foreground(&phone(), t("08:00"), 20, &youtube(), false);
    w.floating(&phone(), t("08:00"), 20, &youtube(), Some(&youtube()));
    assert!(!w.blocked(t("09:00"), &youtube()));
    // A limit on everything counts each minute once, whatever floats.
    let mut w = World::new();
    let rule = block(
        "everything",
        me(),
        everything(),
        seconds_today_over(1800.0),
        DAY,
    );
    w.rule(&phone(), Some(t("05:00")), &rule);
    w.foreground(&phone(), t("08:00"), 20, &maps(), false);
    w.floating(&phone(), t("08:00"), 20, &youtube(), Some(&maps()));
    assert!(!w.blocked(t("09:00"), &maps()));
    // Over the home screen nothing else counts the time, so the viewer does.
    w.floating(&phone(), t("08:20"), 11, &youtube(), None);
    assert!(w.blocked(t("09:00"), &maps()));
}

#[test]
fn a_mini_viewer_counts_no_time_while_locked_or_idle() {
    let mut w = World::new();
    half_hour_of_video(&mut w);
    w.floating(&phone(), t("08:00"), 40, &youtube(), None);
    w.presence(&phone(), t("08:00"), 15, PresenceState::Active);
    w.presence(&phone(), t("08:15"), 10, PresenceState::Idle);
    w.presence(&phone(), t("08:25"), 15, PresenceState::Locked);
    assert!(!w.blocked(t("09:00"), &youtube()));
}
