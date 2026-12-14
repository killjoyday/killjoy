//! Standalone tests of [`Node`] with a fake platform and a fake clock. They
//! drive the node by hand (`observe`, `tick`, `flush_outbox`) instead of
//! through `run`, so every step is deterministic.

use std::sync::Arc;

use killjoy_api::{DailyLimit, LockNow, Terms};
use killjoy_model::observe::Basis;
use killjoy_model::{Action, Attestation, Mapping, MappingOp, Matcher, Target, TimeMs};
use killjoy_platform::{DeviceState, DirectiveKind};

use super::*;
use crate::clock::FakeClock;
use crate::testing::FakePlatform;

const YOUTUBE: &str = "com.google.android.youtube";
/// 2026-12-01T10:00:00Z.
const START: TimeMs = TimeMs(1_796_119_200_000);
const MINUTE: i64 = 60_000;

struct Fixture {
    dir: tempfile::TempDir,
    clock: FakeClock,
    platform: Arc<FakePlatform>,
    node: Node,
}

fn open_in(dir: &std::path::Path, clock: &FakeClock, platform: &Arc<FakePlatform>) -> Node {
    let config = NodeConfig::new(dir, "test device", "Etc/UTC", platform.clone())
        .with_clock(Arc::new(clock.clone()));
    Node::open(config).expect("open the node")
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("temp dir");
    let clock = FakeClock::new(START);
    let platform = FakePlatform::new(&["block", "lock_out", "inform"]);
    let node = open_in(dir.path(), &clock, &platform);
    Fixture {
        dir,
        clock,
        platform,
        node,
    }
}

impl Fixture {
    /// Lets `ms` pass, ticking every 15 seconds as `Node::run` does, so
    /// the tracker's intervals join up.
    async fn pass(&self, ms: i64) {
        let mut left = ms;
        while left > 0 {
            let step = left.min(15_000);
            self.clock.advance(step);
            self.node.tick().await.expect("tick");
            left -= step;
        }
        self.node.flush_outbox().await.expect("flush");
    }

    async fn signal(&self, kind: ObservationKind) {
        let at = self.node.status().await.expect("status").now;
        self.node
            .observe(Observation::new(at, kind))
            .await
            .expect("observe");
    }

    async fn front(&self, app: &str) {
        let at = self.node.status().await.expect("status").now;
        self.node
            .observe(FakePlatform::foreground(at, app))
            .await
            .expect("observe");
    }

    async fn youtube_limit(&self, seconds: u32) -> RuleAdded {
        let rule = self
            .node
            .add_rule_from_template(Template::DailyLimit(DailyLimit {
                target: Target::Any(vec![Matcher::Service("youtube".into())]),
                limit_seconds: seconds,
                action: vec![Action::Block { close: true }],
                terms: Terms::default(),
            }))
            .await
            .expect("add the rule");
        self.node.flush_outbox().await.expect("flush");
        rule
    }

    fn blocked_apps(&self) -> Vec<String> {
        self.platform
            .directives()
            .into_iter()
            .filter_map(|d| match d.kind {
                DirectiveKind::App {
                    app,
                    action: Action::Block { .. },
                    ..
                } => Some(app),
                _ => None,
            })
            .collect()
    }

    fn lock_outs(&self) -> Vec<bool> {
        self.platform
            .directives()
            .into_iter()
            .filter_map(|d| match d.kind {
                DirectiveKind::Device(DeviceState::LockOut { active, .. }) => Some(active),
                _ => None,
            })
            .collect()
    }
}

#[tokio::test]
async fn a_held_earned_exit_does_not_send_a_block_directive() {
    let f = fixture();
    let domain = "example.com";
    let browser = "com.android.chrome";
    let added = f
        .node
        .add_rule_from_template(Template::EarnIt(EarnIt {
            target: Target::Any(vec![Matcher::Domain(domain.into())]),
            limit_seconds: 0,
            earned: killjoy_model::Source::Events {
                kind: "app.test/ping".into(),
                from: None,
                from_person: None,
                field: None,
                matching: Default::default(),
            },
            at_least: 1.0,
            grants_ms: 10 * MINUTE as u64,
            terms: Terms::default(),
        }))
        .await
        .unwrap();
    f.node
        .add_event(NewEvent {
            kind: "app.test/ping".into(),
            time: None,
            data: serde_json::json!({}),
        })
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();
    f.clock.advance(50_000);
    f.signal(ObservationKind::Foreground(Some(
        killjoy_platform::Foreground {
            app: browser.into(),
            domain: Some(domain.into()),
            ..Default::default()
        },
    )))
    .await;
    // The site only crosses its zero-second allowance after time in front.
    f.clock.advance(1_000);
    f.node.tick().await.unwrap();

    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    let rule_receipts: Vec<_> = receipts
        .iter()
        .filter(|e| e.body.data["rule"] == added.rule.id.as_str())
        .map(|e| e.body.data["kind"].as_str().unwrap())
        .collect();
    assert_eq!(rule_receipts, ["exit_used"]);
    assert!(f.blocked_apps().is_empty());
    assert!(f.node.rules().await.unwrap().rules[0].lifted);

    f.pass(10 * MINUTE).await;
    assert_eq!(f.blocked_apps(), [browser]);
}

/// A video in a floating mini viewer is use of the video app, beside
/// whatever is in front. It uses up a limit on the app, and the summaries
/// count each minute of the device once.
#[tokio::test]
async fn time_in_a_mini_viewer_counts_beside_what_is_in_front() {
    let f = fixture();
    f.youtube_limit(240).await;
    let viewer = |app: Option<&str>| {
        ObservationKind::Floating(app.map(|app| killjoy_platform::Foreground {
            app: app.into(),
            ..Default::default()
        }))
    };
    // Two minutes over the home screen, then three with notes in front.
    f.signal(viewer(Some(YOUTUBE))).await;
    f.pass(2 * MINUTE).await;
    assert!(f.blocked_apps().is_empty());
    f.front("org.example.notes").await;
    f.pass(3 * MINUTE).await;
    f.signal(viewer(None)).await;
    f.pass(MINUTE).await;

    let now = f.node.status().await.unwrap().now;
    let summary = |group_by| {
        f.node.usage_summary(UsageSummaryQuery {
            from: START,
            to: now,
            group_by,
            active: false,
        })
    };
    let seconds = |summary: &UsageSummary, key: &str| {
        summary
            .groups
            .iter()
            .find(|g| g.key.as_deref() == Some(key))
            .map_or(0, |g| g.seconds)
    };
    // Six minutes went by: two with only the viewer, four with notes.
    let by_app = summary(GroupBy::App).await.unwrap();
    assert_eq!(by_app.total_seconds, 360);
    assert_eq!(seconds(&by_app, YOUTUBE), 300);
    assert_eq!(seconds(&by_app, "org.example.notes"), 240);
    let by_device = summary(GroupBy::Device).await.unwrap();
    assert_eq!(by_device.total_seconds, 360);
    assert_eq!(by_device.groups.len(), 1);
    assert_eq!(by_device.groups[0].seconds, 360);

    // The limit of four minutes was passed in the viewer. Nothing is sent
    // for an app that isn't in front; opening it is blocked.
    let rules = f.node.rules().await.unwrap().rules;
    assert!(rules[0].in_force);
    assert!(f.blocked_apps().is_empty());
    f.front(YOUTUBE).await;
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_owned()]);
}

#[tokio::test]
async fn usage_is_recorded() {
    let f = fixture();
    f.front(YOUTUBE).await;
    f.pass(3 * MINUTE).await;
    f.front("org.example.notes").await;
    f.pass(MINUTE).await;

    let now = f.node.status().await.unwrap().now;
    let summary = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START,
            to: now,
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    assert_eq!(summary.total_seconds, 240);
    let youtube = summary
        .groups
        .iter()
        .find(|g| g.key.as_deref() == Some("youtube"))
        .expect("youtube use");
    assert_eq!(youtube.seconds, 180);

    let detail = f
        .node
        .usage_detail(UsageDetailQuery {
            from: START,
            to: now,
            app: Some(YOUTUBE.into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .intervals;
    assert_eq!(detail.iter().map(|d| d.usage.seconds).sum::<u32>(), 180);
    assert!(detail
        .iter()
        .all(|d| d.usage.category.as_deref() == Some("video")));

    // A window that cuts an interval counts only the part inside it.
    let clipped = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START.plus(MINUTE),
            to: START.plus(2 * MINUTE),
            group_by: GroupBy::Device,
            active: false,
        })
        .await
        .unwrap();
    assert_eq!(clipped.total_seconds, 60);
    assert_eq!(clipped.groups[0].name.as_deref(), Some("test device"));
    assert_eq!(f.node.status().await.unwrap().outbox, 0);
}

/// A mapping that takes an app out of a label loosens things, so it counts
/// against a block only after that block's delay. The labels the node puts
/// on activities are the catalogue's alone, so it can't take effect sooner
/// by changing the activity's own label; the summaries show it at once.
#[tokio::test]
async fn a_removal_mapping_waits_even_though_summaries_show_it() {
    let f = fixture();
    f.youtube_limit(60).await;
    f.front(YOUTUBE).await;
    f.pass(2 * MINUTE).await;
    let youtube_allowed = || async {
        f.node
            .decide(DecideQuery {
                app: Some(YOUTUBE.into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    };
    assert!(!youtube_allowed().await);
    f.node
        .change_mapping(Mapping {
            op: MappingOp::Remove,
            member: Matcher::App(YOUTUBE.into()),
            label: killjoy_model::Label::Service("youtube".into()),
        })
        .await
        .unwrap();
    f.pass(MINUTE).await;
    assert!(
        !youtube_allowed().await,
        "still blocked for the rule's delay"
    );

    let now = f.node.status().await.unwrap().now;
    let summary = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START,
            to: now,
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    assert!(
        summary
            .groups
            .iter()
            .all(|g| g.key.as_deref() != Some("youtube")),
        "people see the mapping at once"
    );
}

#[tokio::test]
async fn idle_time_counts_while_the_tab_plays_sound() {
    let f = fixture();
    idle_time_counts_while_playing(&f, true, false, Basis::Audible).await;
    active_time_is_the_two_active_minutes(&f).await;
}

/// A muted video the person can see counts idle time the same way, with the
/// same hold when it stops, and says so: basis `video`.
#[tokio::test]
async fn idle_time_counts_while_a_visible_video_plays_muted() {
    let f = fixture();
    idle_time_counts_while_playing(&f, false, true, Basis::Video).await;
}

/// A minute active watching, five idle while the tab plays (`audible`,
/// `video`), three idle after it stops, a minute active, then another app.
async fn idle_time_counts_while_playing(f: &Fixture, audible: bool, video: bool, basis: Basis) {
    // The extension sends a heartbeat every minute; without them the node
    // stops trusting the site it reported.
    let browse = |minutes: i64| {
        let f = &f;
        async move {
            for minute in 0..=minutes {
                let at = f.node.status().await.unwrap().now;
                f.node
                    .browser_heartbeat(BrowserHeartbeat {
                        browser: "firefox".into(),
                        enabled: true,
                        incognito_allowed: true,
                        extension_version: Some("0.1.0".into()),
                        at,
                    })
                    .await
                    .unwrap();
                if minute < minutes {
                    f.pass(MINUTE).await;
                }
            }
        }
    };
    browse(0).await;
    let now = f.node.status().await.unwrap().now;
    f.front("org.mozilla.firefox").await;
    let watch = |playing: bool, at: TimeMs| BrowserObservation {
        browser: "firefox".into(),
        domain: Some("youtube.com".into()),
        section: Some("watch".into()),
        title: Some("A long video".into()),
        at,
        incognito: false,
        audible: playing && audible,
        video: playing && video,
    };
    f.node.browser_observation(watch(true, now)).await.unwrap();
    browse(1).await;
    // Passive watching: idle, but the video plays.
    f.signal(ObservationKind::Idle).await;
    browse(5).await;
    // The video ends; still idle, now silent.
    let now = f.node.status().await.unwrap().now;
    f.node.browser_observation(watch(false, now)).await.unwrap();
    browse(3).await;
    f.signal(ObservationKind::Active).await;
    browse(1).await;
    f.front("org.example.notes").await;
    f.pass(MINUTE).await;

    let now = f.node.status().await.unwrap().now;
    let summary = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START,
            to: now,
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    let youtube = summary
        .groups
        .iter()
        .find(|g| g.key.as_deref() == Some("youtube"))
        .expect("youtube use");
    assert_eq!(
        youtube.seconds,
        7 * 60 + 30,
        "a minute active, five idle with sound and the half minute it is held \
         after it stops (`tracker::SOUND_HOLD_MS`), none idle and silent, a minute active"
    );

    let detail = f
        .node
        .usage_detail(UsageDetailQuery {
            from: START,
            to: now,
            service: Some("youtube".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .intervals;
    let playing: i64 = detail
        .iter()
        .filter(|d| d.basis == Some(basis))
        .map(|d| d.end.since(d.start))
        .sum();
    assert_eq!(
        playing,
        5 * MINUTE + tracker::SOUND_HOLD_MS,
        "the record says why the idle time counts"
    );
}

async fn active_time_is_the_two_active_minutes(f: &Fixture) {
    let now = f.node.status().await.unwrap().now;
    // Only active time: the summary intersected with active periods.
    let active = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START,
            to: now,
            group_by: GroupBy::Section,
            active: true,
        })
        .await
        .unwrap();
    assert_eq!(active.groups.len(), 2, "{active:?}");
    assert_eq!(active.groups[0].key.as_deref(), Some("youtube/watch"));
    assert_eq!(active.groups[0].seconds, 2 * 60, "the two active minutes");
    assert_eq!(active.groups[1].key, None, "the notes app has no section");
}

impl Fixture {
    /// The platform reports `app` in front, playing sound or not.
    async fn front_with_sound(&self, app: &str, audible: bool) {
        let at = self.node.status().await.expect("status").now;
        self.node
            .observe(FakePlatform::foreground_with_sound(at, app, audible))
            .await
            .expect("observe");
    }

    /// Seconds of use of `app` since `START`.
    async fn seconds_of(&self, app: &str) -> u64 {
        let now = self.node.status().await.unwrap().now;
        let summary = self
            .node
            .usage_summary(UsageSummaryQuery {
                from: START,
                to: now,
                group_by: GroupBy::App,
                active: false,
            })
            .await
            .unwrap();
        summary
            .groups
            .iter()
            .find(|g| g.key.as_deref() == Some(app))
            .map_or(0, |g| g.seconds)
    }
}

const PLAYER: &str = "mpv";

#[tokio::test]
async fn idle_time_counts_while_the_native_app_in_front_plays_sound() {
    let f = fixture();
    f.front_with_sound(PLAYER, true).await;
    f.pass(MINUTE).await;
    // A film: nobody touches anything for twenty minutes.
    f.signal(ObservationKind::Idle).await;
    f.pass(20 * MINUTE).await;
    f.signal(ObservationKind::Active).await;
    f.pass(MINUTE).await;
    f.front("org.example.notes").await;
    f.pass(MINUTE).await;
    assert_eq!(f.seconds_of(PLAYER).await, 22 * 60);
}

#[tokio::test]
async fn idle_time_does_not_count_for_sound_from_an_app_not_in_front() {
    // Music plays in the background; the platform matches its stream to the
    // player, not to the editor in front, so the editor is reported silent.
    let f = fixture();
    f.front_with_sound("org.example.notes", false).await;
    f.pass(MINUTE).await;
    f.signal(ObservationKind::Idle).await;
    f.pass(10 * MINUTE).await;
    f.signal(ObservationKind::Active).await;
    f.pass(MINUTE).await;
    assert_eq!(f.seconds_of("org.example.notes").await, 2 * 60);
}

#[tokio::test]
async fn sound_that_stops_while_idle_counts_until_the_hold_runs_out() {
    let f = fixture();
    f.front_with_sound(PLAYER, true).await;
    f.pass(MINUTE).await;
    f.signal(ObservationKind::Idle).await;
    f.pass(5 * MINUTE).await;
    // Pauses of a few seconds between tracks change nothing.
    for _ in 0..3 {
        f.front_with_sound(PLAYER, false).await;
        f.pass(5_000).await;
        f.front_with_sound(PLAYER, true).await;
        f.pass(2 * MINUTE).await;
    }
    // The playlist ends; the person is still away for ten minutes.
    f.front_with_sound(PLAYER, false).await;
    f.pass(10 * MINUTE).await;
    f.signal(ObservationKind::Active).await;
    f.pass(MINUTE).await;
    f.front("org.example.notes").await;
    f.pass(MINUTE).await;

    let played = MINUTE + 5 * MINUTE + 3 * (5_000 + 2 * MINUTE);
    let expected = played + tracker::SOUND_HOLD_MS + MINUTE;
    assert_eq!(f.seconds_of(PLAYER).await * 1000, expected as u64);

    // The pauses didn't split anything: the audible stretch is one interval.
    let now = f.node.status().await.unwrap().now;
    let detail = f
        .node
        .usage_detail(UsageDetailQuery {
            from: START,
            to: now,
            app: Some(PLAYER.into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .intervals;
    let heard: Vec<i64> = detail
        .iter()
        .filter(|d| d.basis == Some(killjoy_model::observe::Basis::Audible))
        .map(|d| d.end.since(d.start))
        .collect();
    assert_eq!(
        heard,
        vec![played - MINUTE + tracker::SOUND_HOLD_MS],
        "{detail:?}"
    );
}

#[tokio::test]
async fn a_browser_s_sound_counts_only_as_its_extension_reports_the_tab() {
    let f = fixture();
    let heartbeat = |at| BrowserHeartbeat {
        browser: "firefox".into(),
        enabled: true,
        incognito_allowed: true,
        extension_version: Some("0.1.0".into()),
        at,
    };
    let now = f.node.status().await.unwrap().now;
    f.node.browser_heartbeat(heartbeat(now)).await.unwrap();
    // The browser has a stream (music in a background tab), but the
    // extension says the tab in front is silent.
    f.front_with_sound("org.mozilla.firefox", true).await;
    f.node
        .browser_observation(BrowserObservation {
            browser: "firefox".into(),
            domain: Some("example.org".into()),
            section: None,
            title: None,
            at: now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    f.signal(ObservationKind::Idle).await;
    for _ in 0..5 {
        f.pass(MINUTE).await;
        let at = f.node.status().await.unwrap().now;
        f.node.browser_heartbeat(heartbeat(at)).await.unwrap();
        // The platform's report comes again (its sound changed): the
        // extension's still decides.
        f.front_with_sound("org.mozilla.firefox", true).await;
    }
    f.signal(ObservationKind::Active).await;
    f.front("org.example.notes").await;
    f.pass(MINUTE).await;
    assert_eq!(f.seconds_of("org.mozilla.firefox").await, 0);
}

#[tokio::test]
async fn flooding_joins_an_interval_split_at_the_hour() {
    let f = fixture();
    f.front(YOUTUBE).await;
    f.pass(90 * MINUTE).await;
    f.front("org.example.notes").await;
    let now = f.node.status().await.unwrap().now;
    let detail = |flood: bool| UsageDetailQuery {
        from: START,
        to: now,
        app: Some(YOUTUBE.into()),
        flood,
        ..Default::default()
    };
    let apart = f.node.usage_detail(detail(false)).await.unwrap().intervals;
    assert_eq!(apart.len(), 2, "recorded intervals stop at an hour");
    let joined = f.node.usage_detail(detail(true)).await.unwrap().intervals;
    assert_eq!(joined.len(), 1);
    assert_eq!(joined[0].start, apart[0].start);
    assert_eq!(joined[0].end, apart[1].end);
    assert_eq!(joined[0].event, apart[0].event, "named by its first event");
    assert_eq!(joined[0].usage.seconds, 90 * 60);
}

#[tokio::test]
async fn idle_time_is_not_use_and_the_record_says_why() {
    let f = fixture();
    f.front(YOUTUBE).await;
    f.pass(2 * MINUTE).await;
    f.signal(ObservationKind::Idle).await;
    f.pass(5 * MINUTE).await;
    f.signal(ObservationKind::Active).await;
    f.pass(MINUTE).await;
    f.front("org.example.notes").await;
    f.pass(MINUTE).await;

    let now = f.node.status().await.unwrap().now;
    let summary = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START,
            to: now,
            group_by: GroupBy::App,
            active: false,
        })
        .await
        .unwrap();
    let youtube = summary
        .groups
        .iter()
        .find(|g| g.key.as_deref() == Some(YOUTUBE))
        .expect("youtube use");
    assert_eq!(youtube.seconds, 180, "the five idle minutes don't count");
    assert_eq!(summary.total_seconds, 240);

    let detail = f
        .node
        .usage_detail(UsageDetailQuery {
            from: START,
            to: now,
            app: Some(YOUTUBE.into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .intervals;
    assert_eq!(detail.len(), 2, "the use before and after the idle stretch");
    assert!(detail
        .iter()
        .all(|d| d.basis == Some(killjoy_model::observe::Basis::Active)));
    assert_eq!(
        detail[0].event, detail[1].event,
        "one interval, cut by idle"
    );

    // The record: one foreground interval of eight minutes, and presence
    // active, idle, active.
    let stored = |kind: &str| {
        let node = &f.node;
        let kind = kind.to_owned();
        async move {
            node.query_events(EventsQuery {
                kind: Some(kind),
                order: Some(Order::Asc),
                ..Default::default()
            })
            .await
            .unwrap()
            .events
        }
    };
    let foreground = stored("core/foreground").await;
    assert_eq!(foreground.len(), 1);
    assert_eq!(foreground[0].body.data["duration_ms"], 8 * MINUTE);
    let presence: Vec<(String, i64)> = stored("core/presence")
        .await
        .iter()
        .map(|e| {
            (
                e.body.data["state"].as_str().unwrap().to_owned(),
                e.body.data["duration_ms"].as_i64().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        presence,
        vec![("active".into(), 2 * MINUTE), ("idle".into(), 5 * MINUTE)]
    );
}

#[tokio::test]
async fn intervals_open_at_an_unclean_stop_are_recorded_on_reopening() {
    let f = fixture();
    f.front(YOUTUBE).await;
    f.pass(3 * MINUTE).await;
    drop(f.node);

    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    let foreground = node
        .query_events(EventsQuery {
            kind: Some("core/foreground".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(foreground.len(), 1);
    assert_eq!(foreground[0].body.time, START);
    assert_eq!(foreground[0].body.data["duration_ms"], 3 * MINUTE);
    let summary = node
        .usage_summary(UsageSummaryQuery {
            from: START,
            to: START.plus(TimeMs::HOUR),
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    assert_eq!(summary.total_seconds, 180);
}

#[tokio::test]
async fn a_limit_is_explained_by_the_intervals_it_counts() {
    let f = fixture();
    let rule = f.youtube_limit(600).await;
    f.front(YOUTUBE).await;
    f.pass(2 * MINUTE).await;
    f.signal(ObservationKind::Idle).await;
    f.pass(3 * MINUTE).await;
    f.signal(ObservationKind::Active).await;
    f.pass(MINUTE).await;

    let explained = f.node.explain_rule(rule.rule.id.clone()).await.unwrap();
    let aggregate = &explained.aggregates[0];
    assert_eq!(aggregate.own, 180.0);
    assert_eq!(aggregate.value, 180.0);
    assert_eq!(aggregate.limit, 600.0);
    let seconds: i64 = aggregate
        .counted
        .iter()
        .map(|c| c.end.since(c.start))
        .sum::<i64>()
        / 1000;
    assert_eq!(seconds, 180, "the pieces add up to the count");
    assert!(aggregate.counted.iter().all(|c| {
        c.basis == Some(killjoy_model::observe::Basis::Active)
            && c.service.as_deref() == Some("youtube")
    }));

    // Progress on the rules list is the same count.
    let rules = f.node.rules().await.unwrap().rules;
    let progress = rules[0].progress.as_ref().expect("progress");
    assert_eq!(progress.value, 180.0);
}

#[tokio::test]
async fn a_daily_limit_blocks_once_crossed() {
    let f = fixture();
    f.youtube_limit(120).await;
    f.front(YOUTUBE).await;
    f.pass(MINUTE).await;
    assert!(f.blocked_apps().is_empty());
    let decision = f
        .node
        .decide(DecideQuery {
            app: Some(YOUTUBE.into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(decision.allowed);

    f.pass(2 * MINUTE).await;
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_string()]);
    let decision = f
        .node
        .decide(DecideQuery {
            app: Some(YOUTUBE.into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(!decision.allowed);
    assert_eq!(decision.activity.service.as_deref(), Some("youtube"));
    assert_eq!(
        decision.restrictions[0].action,
        vec![Action::Block { close: true }]
    );
    // The directive says when the limit lifts: at the next day reset, 04:00 UTC.
    let until = f.platform.directives()[0].until;
    assert_eq!(until, Some(TimeMs(1_796_184_000_000)));

    // Other apps stay usable, and the enforcement was receipted.
    let other = f
        .node
        .decide(DecideQuery {
            app: Some("org.example.notes".into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(other.allowed);
    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert!(receipts
        .iter()
        .any(|r| r.body.data["kind"] == "enforced" && r.body.data["app"] == YOUTUBE));
}

#[tokio::test]
async fn lock_now_enforces_at_once_and_lifts_when_over() {
    let f = fixture();
    f.front("org.example.notes").await;
    f.node
        .add_rule_from_template(Template::LockNow(LockNow {
            duration_ms: 10 * MINUTE as u64,
            allow: vec![Matcher::App("org.example.dialer".into())],
            terms: Terms::default(),
        }))
        .await
        .unwrap();
    assert_eq!(f.lock_outs(), vec![true]);
    assert_eq!(
        f.platform.directives()[0].until,
        Some(START.plus(10 * MINUTE))
    );

    f.pass(5 * MINUTE).await;
    assert_eq!(f.lock_outs(), vec![true], "held, not sent again");
    f.pass(6 * MINUTE).await;
    assert_eq!(f.lock_outs(), vec![true, false]);
}

#[tokio::test]
async fn retirement_waits_for_its_delay() {
    let f = fixture();
    let rule = f.youtube_limit(60).await;
    let retirement = f.node.retire_rule(rule.rule.id.clone()).await.unwrap();
    let now = f.node.status().await.unwrap().now;
    assert_eq!(retirement.at, Some(now.plus(TimeMs::DAY)));
    assert!(!retirement.needs_approval);

    let state = |rules: Rules| {
        rules
            .rules
            .into_iter()
            .find(|r| r.rule.id == rule.rule.id)
            .unwrap()
    };
    let pending = state(f.node.rules().await.unwrap());
    assert!(pending.retired.is_none());
    assert_eq!(pending.retiring.len(), 1);
    assert_eq!(pending.retiring[0].event, retirement.event);
    assert_eq!(pending.retiring[0].at, Some(now.plus(TimeMs::DAY)));

    // A daily limit can't be moved onto an account while it is still live.
    let refused = f
        .node
        .create_account(CreateAccount {
            relay: "http://127.0.0.1:9".into(),
            signup_token: String::new(),
            device_name: String::new(),
        })
        .await;
    assert!(matches!(refused, Err(NodeError::Conflict(_))));

    f.pass(23 * 60 * MINUTE).await;
    assert!(state(f.node.rules().await.unwrap()).retired.is_none());
    f.pass(2 * 60 * MINUTE).await;
    let retired = state(f.node.rules().await.unwrap());
    assert_eq!(retired.retired, Some(now.plus(TimeMs::DAY)));
    assert!(!retired.in_force && retired.retiring.is_empty());
    let again = f.node.retire_rule(rule.rule.id.clone()).await;
    assert!(matches!(again, Err(NodeError::Conflict(_))));
}

/// Finding 1 and decision A of `docs/security.md`: setting the clock ahead,
/// even across a restart, doesn't shorten a retirement's delay. After a
/// restart the node resumes from the time it saved and counts only time it
/// is running.
#[tokio::test]
async fn setting_the_clock_ahead_and_restarting_does_not_end_a_delay() {
    let f = fixture();
    let rule = f.youtube_limit(60).await;
    f.node.retire_rule(rule.rule.id.clone()).await.unwrap();
    let retired = |rules: Rules| {
        rules
            .rules
            .into_iter()
            .find(|r| r.rule.id == rule.rule.id)
            .is_some_and(|r| r.retired.is_some())
    };
    f.pass(MINUTE).await;
    let before = f.node.status().await.unwrap().now;

    f.clock.set_wall(START.plus(2 * TimeMs::DAY));
    f.pass(MINUTE).await;
    assert!(!retired(f.node.rules().await.unwrap()));
    drop(f.node);

    f.clock.reboot();
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    let now = node.status().await.unwrap().now;
    assert!(now.since(before) < 2 * MINUTE, "{before:?} -> {now:?}");
    assert!(!retired(node.rules().await.unwrap()));

    // Running a day does it.
    f.clock.advance(TimeMs::DAY);
    node.tick().await.unwrap();
    assert!(retired(node.rules().await.unwrap()));
}

#[tokio::test]
async fn a_cancelled_retirement_keeps_the_rule() {
    let f = fixture();
    let rule = f.youtube_limit(60).await;
    let retirement = f.node.retire_rule(rule.rule.id.clone()).await.unwrap();
    f.node.cancel_retirement(retirement.event).await.unwrap();
    f.node.flush_outbox().await.unwrap();
    f.pass(25 * 60 * MINUTE).await;
    let rules = f.node.rules().await.unwrap().rules;
    let state = rules.iter().find(|r| r.rule.id == rule.rule.id).unwrap();
    assert!(state.retired.is_none());
    assert!(state.retiring.is_empty());
}

#[tokio::test]
async fn state_survives_reopening() {
    let f = fixture();
    let device = f.node.device().unwrap();
    let rule = f.youtube_limit(120).await;
    f.front(YOUTUBE).await;
    f.pass(3 * MINUTE).await;
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_string()]);
    let before = f.node.status().await.unwrap();
    drop(f.node);

    let platform = FakePlatform::new(&["block"]);
    let node = open_in(f.dir.path(), &f.clock, &platform);
    assert_eq!(node.device().unwrap(), device);
    let rules = node.rules().await.unwrap().rules;
    assert!(rules
        .iter()
        .any(|r| r.rule.id == rule.rule.id && r.in_force));
    let decision = node
        .decide(DecideQuery {
            app: Some(YOUTUBE.into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(
        !decision.allowed,
        "the limit is still crossed after reopening"
    );
    let after = node.status().await.unwrap();
    assert!(after.now >= before.now);
    assert!(after.account.is_none(), "still standalone");
}

#[tokio::test]
async fn app_events_and_attestations_are_stored() {
    let f = fixture();
    f.node
        .add_event(NewEvent {
            kind: "app.journal/entry".into(),
            time: None,
            data: serde_json::json!({ "words": 120 }),
        })
        .await
        .unwrap();
    assert!(matches!(
        f.node
            .add_event(NewEvent {
                kind: "core/rule".into(),
                time: None,
                data: serde_json::json!({}),
            })
            .await,
        Err(NodeError::BadRequest(_))
    ));
    // An agent's proposal goes to the ext stream too, and changes nothing.
    f.node
        .add_event(NewEvent {
            kind: "core/proposal".into(),
            time: None,
            data: serde_json::json!({
                "retire": "r_aaaaaaaaaaaaaaaaaaaaaaaaaa", "reason": "done for today"
            }),
        })
        .await
        .unwrap();
    f.node
        .add_attestation(Attestation {
            kind: "task".into(),
            subject: Some("desk".into()),
            value: None,
            detail: None,
            day: None,
        })
        .await
        .unwrap();
    // The kinds a way through counts go only through its checked calls.
    for kind in ["pass", "scan", "earned"] {
        let refused = f
            .node
            .add_attestation(Attestation {
                kind: kind.into(),
                subject: Some("desk".into()),
                value: None,
                detail: None,
                day: None,
            })
            .await;
        assert!(matches!(refused, Err(NodeError::BadRequest(_))), "{kind}");
    }
    f.node.flush_outbox().await.unwrap();
    let stored = f
        .node
        .query_events(EventsQuery {
            kind: Some("app.journal/*".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].stream_class, killjoy_model::StreamClass::Ext);
    assert!(!stored[0].trusted);
    assert!(stored[0].seq.is_some(), "the loopback stamped it");
    let ext = f
        .node
        .query_events(EventsQuery {
            stream_class: Some(killjoy_model::StreamClass::Ext),
            kind: Some("core/proposal".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    // Proposals go to the ext stream too.
    assert_eq!(ext.len(), 1);
    let state = f
        .node
        .query_events(EventsQuery {
            stream_class: Some(killjoy_model::StreamClass::State),
            kind: Some("core/attestation".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(state.len(), 1);
}

#[tokio::test]
async fn a_clock_moved_back_is_a_tamper_receipt() {
    let f = fixture();
    f.pass(MINUTE).await;
    f.clock.set_wall(START.minus(60 * MINUTE));
    f.pass(MINUTE).await;
    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert!(receipts.iter().any(|r| r.body.data["kind"] == "tamper"));
    // Standalone time keeps going forward regardless.
    assert!(f.node.status().await.unwrap().now > START);
}

#[tokio::test]
async fn watch_sees_stored_events() {
    let f = fixture();
    let mut watch = f.node.watch();
    f.youtube_limit(60).await;
    let mut saw_rule = false;
    while let Ok(event) = watch.try_recv() {
        if let WatchMessage::Event { event } = event {
            saw_rule |= event.body.kind == "core/rule";
        }
    }
    assert!(saw_rule);
}

#[tokio::test]
async fn an_allow_waits_for_the_block_retirement_delay() {
    let f = fixture();
    let twitch = "tv.twitch.android.app";
    let target = serde_json::json!({ "any": [{ "app": twitch }] });
    f.node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "target": target,
            "action": [{ "do": "block", "close": true }],
            "retire": { "delay_ms": 60_000 },
        })))
        .await
        .unwrap();
    // An allow received no later than the block wins at once.
    f.pass(1_000).await;
    let allow = f
        .node
        .add_rule(rule(
            serde_json::json!({ "kind": "allow", "target": target }),
        ))
        .await
        .unwrap();
    let received = |rules: &Rules| {
        rules
            .rules
            .iter()
            .find(|r| r.rule.id == allow.rule.id)
            .and_then(|r| r.received)
    };
    assert!(
        received(&f.node.rules().await.unwrap()).is_some(),
        "the loopback received it at once"
    );
    let allowed = || async {
        f.node
            .decide(DecideQuery {
                app: Some(twitch.into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    };
    assert!(!allowed().await);
    f.pass(30_000).await;
    assert!(!allowed().await);
    f.pass(31_000).await;
    assert!(allowed().await);
    let rules = f.node.rules().await.unwrap().rules;
    let allow = rules.iter().find(|r| r.rule.id == allow.rule.id).unwrap();
    assert_eq!(allow.wins_against.len(), 1);
}

fn rule(value: serde_json::Value) -> NewRule {
    NewRule::from_value(value).unwrap()
}

#[tokio::test]
async fn setup_errors_say_what_is_missing() {
    let f = fixture();
    assert!(matches!(
        f.node.pairing_state().await,
        Err(NodeError::NotFound(_))
    ));
    let other = killjoy_model::ClientId::new_unchecked("c_bbbbbbbbbbbbbbbbbbbbbbbbbb");
    let error = f.node.revoke_device(other, None).await.unwrap_err();
    assert_eq!(error.code(), killjoy_api::ErrorCode::Unavailable);
    let error = f
        .node
        .accept_pairing(AcceptPairing {
            code: "WXYZ-2345".into(),
            kind: None,
            grant: None,
        })
        .await
        .unwrap_err();
    assert_eq!(error.code(), killjoy_api::ErrorCode::Unavailable);
    let missing = f
        .node
        .retire_rule(killjoy_model::RuleId::new_unchecked(
            "r_aaaaaaaaaaaaaaaaaaaaaaaaaa",
        ))
        .await
        .unwrap_err();
    assert_eq!(
        killjoy_api::ApiError::from(missing).code,
        killjoy_api::ErrorCode::NotFound
    );
}

#[tokio::test]
async fn the_node_serves_the_api_through_its_backend() {
    use futures_util::{FutureExt, StreamExt};
    let f = fixture();
    let backend: Arc<dyn Backend> = Arc::new(f.node.clone());
    let mut watch = backend.watch().await.unwrap();
    let added = backend
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "target": { "any": [{ "app": "org.example.game" }] },
            "action": [{ "do": "block" }],
        })))
        .await
        .unwrap();
    let mut saw = false;
    while let Some(Some(message)) = watch.next().now_or_never() {
        saw |=
            matches!(message, WatchMessage::Event { ref event } if event.body.kind == "core/rule");
    }
    assert!(saw);
    let rules = backend.rules().await.unwrap().rules;
    assert!(rules
        .iter()
        .any(|r| r.rule.id == added.rule.id && r.in_force));
    let error = backend.decide(DecideQuery::default()).await.unwrap_err();
    assert_eq!(error.code, killjoy_api::ErrorCode::BadRequest);
}

#[tokio::test]
async fn browser_observation_enriches_focused_browser_and_ignores_background_browser() {
    let f = fixture();
    let now = f.node.status().await.unwrap().now;

    // Healthy heartbeat from firefox extension.
    let ack = f
        .node
        .browser_heartbeat(BrowserHeartbeat {
            browser: "firefox".into(),
            enabled: true,
            incognito_allowed: true,
            extension_version: Some("0.1.0".into()),
            at: now,
        })
        .await
        .unwrap();
    assert_eq!(ack.now, now);

    // Compositor reports Firefox with `.desktop` suffix.
    f.front("org.mozilla.firefox.desktop").await;
    let dec = f
        .node
        .browser_observation(BrowserObservation {
            browser: "firefox".into(),
            domain: Some("youtube.com".into()),
            section: Some("shorts".into()),
            title: Some("Fun Short".into()),
            at: now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert!(dec.allowed);
    assert_eq!(dec.activity.service.as_deref(), Some("youtube"));
    assert_eq!(dec.activity.category.as_deref(), Some("video"));
    assert_eq!(dec.activity.section.as_deref(), Some("shorts"));

    f.pass(MINUTE).await;
    // Checking a blocked page in another tab must leave YouTube in front.
    let check = f
        .node
        .browser_decide(&BrowserObservation {
            browser: "firefox".into(),
            domain: Some("reddit.com".into()),
            section: None,
            title: None,
            at: now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert_eq!(check.activity.service.as_deref(), Some("reddit"));
    f.pass(MINUTE).await;

    // Switch desktop away from browser to notes; background browser navigation must NOT replace notes.
    f.front("org.example.notes").await;
    let bg_dec = f
        .node
        .browser_observation(BrowserObservation {
            browser: "firefox".into(),
            domain: Some("reddit.com".into()),
            section: None,
            title: Some("Reddit".into()),
            at: f.node.status().await.unwrap().now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert!(bg_dec.allowed);
    assert_eq!(bg_dec.activity.service.as_deref(), Some("reddit"));

    f.pass(MINUTE).await;
    // Switch back to Firefox: cached reddit.com observation resumes immediately.
    f.front("Firefox").await;
    f.pass(MINUTE).await;
    f.front("org.example.notes").await;

    let end = f.node.status().await.unwrap().now;
    let summary = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START,
            to: end,
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    let youtube_secs = summary
        .groups
        .iter()
        .find(|g| g.key.as_deref() == Some("youtube"))
        .map(|g| g.seconds)
        .unwrap_or(0);
    let reddit_secs = summary
        .groups
        .iter()
        .find(|g| g.key.as_deref() == Some("reddit"))
        .map(|g| g.seconds)
        .unwrap_or(0);
    assert_eq!(youtube_secs, 120);
    assert_eq!(reddit_secs, 60);

    let detail = f
        .node
        .usage_detail(UsageDetailQuery {
            from: START,
            to: end,
            service: Some("youtube".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(detail
        .intervals
        .iter()
        .all(|i| i.usage.section.as_deref() == Some("shorts")));
}

/// "Open Reddit at most three times a day": each time Reddit comes to the
/// front from something else is an open, a moment with no site between two
/// pages isn't, and a real blank tab is once the hold runs out.
#[tokio::test]
async fn a_limit_on_opens_of_a_site_counts_each_time_it_comes_to_the_front() {
    let f = fixture();
    let heartbeat = |at: TimeMs| BrowserHeartbeat {
        browser: "firefox".into(),
        enabled: true,
        incognito_allowed: true,
        extension_version: Some("0.1.0".into()),
        at,
    };
    let now = f.node.status().await.unwrap().now;
    f.node.browser_heartbeat(heartbeat(now)).await.unwrap();
    let limit = f
        .node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "Reddit three times a day",
            "target": { "any": [{ "domain": "reddit.com" }] },
            "when": { "aggregate": { "source": "target_opens", "window": "day",
                                     "scope": "local", "cmp": "at_least", "value": 3.0 } },
            "action": [{ "do": "block", "close": false }],
        })))
        .await
        .unwrap();
    f.front("Firefox").await;
    let visit = |domain: Option<&str>| {
        let node = &f.node;
        let domain = domain.map(str::to_owned);
        async move {
            let at = node.status().await.unwrap().now;
            node.browser_heartbeat(heartbeat(at)).await.unwrap();
            node.browser_observation(BrowserObservation {
                browser: "firefox".into(),
                domain,
                section: None,
                title: None,
                at,
                incognito: false,
                audible: false,
                video: false,
            })
            .await
            .unwrap()
        }
    };
    let opens = || async {
        f.node
            .explain_rule(limit.rule.id.clone())
            .await
            .unwrap()
            .aggregates[0]
            .own
    };

    assert!(visit(Some("reddit.com")).await.allowed);
    f.pass(20_000).await;
    // The next page: a moment with no site, then Reddit again.
    visit(None).await;
    f.clock.advance(400);
    assert!(visit(Some("reddit.com")).await.allowed);
    f.pass(20_000).await;
    assert_eq!(opens().await, 1.0);

    // Away to another site and back.
    visit(Some("example.org")).await;
    f.pass(20_000).await;
    assert!(visit(Some("reddit.com")).await.allowed);
    f.pass(20_000).await;
    assert_eq!(opens().await, 2.0);

    // A blank tab for long enough is something else in front.
    visit(None).await;
    f.pass(15_000).await;
    let dec = visit(Some("reddit.com")).await;
    assert_eq!(opens().await, 3.0);
    assert!(!dec.allowed, "the third open reaches the limit");
    assert_eq!(dec.restrictions[0].rule, limit.rule.id);
}

#[tokio::test]
async fn browser_decision_returns_name_ends_at_hidden_sections_and_delegates_enforcement() {
    let f = fixture();
    let now = f.node.status().await.unwrap().now;

    // Heartbeat so the extension is healthy.
    f.node
        .browser_heartbeat(BrowserHeartbeat {
            browser: "chromium".into(),
            enabled: true,
            incognito_allowed: true,
            extension_version: Some("0.1.0".into()),
            at: now,
        })
        .await
        .unwrap();

    // Add a focus session blocking reddit.com (with name and end time).
    let reddit_block = f
        .node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "No Reddit",
            "target": { "any": [{ "domain": "reddit.com" }] },
            "when": { "between": { "from": now.0, "to": now.plus(30 * MINUTE).0 } },
            "action": [{ "do": "block", "close": false }],
        })))
        .await
        .unwrap();

    // Add a hide_section rule for YouTube Shorts.
    let shorts_hide = f
        .node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "Hide Shorts",
            "target": { "any": [{ "section": { "service": "youtube", "section": "shorts" } }] },
            "action": [{ "do": "hide_section" }],
            "retire": { "delay_ms": 0 },
        })))
        .await
        .unwrap();

    // Focus Chromium on reddit.com.
    f.front("Chromium").await;
    let dec = f
        .node
        .browser_observation(BrowserObservation {
            browser: "chromium".into(),
            domain: Some("reddit.com".into()),
            section: None,
            title: Some("Reddit".into()),
            at: now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert!(!dec.allowed);
    assert_eq!(dec.restrictions.len(), 1);
    assert_eq!(dec.restrictions[0].rule, reddit_block.rule.id);
    assert_eq!(dec.restrictions[0].name, "No Reddit");
    assert_eq!(dec.restrictions[0].ends_at, Some(now.plus(30 * MINUTE)));
    assert_eq!(
        dec.restrictions[0].action,
        vec![Action::Block { close: false }]
    );

    // Crucial: the healthy extension handles domain blocking in-page, so the
    // desktop platform must NOT receive a directive to close Chromium!
    assert!(
        f.blocked_apps().is_empty(),
        "healthy browser extension should enforce domain block without closing the browser window"
    );

    // On youtube.com/ (feed), the page is allowed AND hidden_sections lists ["shorts"].
    let yt_feed = f
        .node
        .browser_observation(BrowserObservation {
            browser: "chromium".into(),
            domain: Some("youtube.com".into()),
            section: Some("feed".into()),
            title: Some("YouTube".into()),
            at: now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert!(yt_feed.allowed);
    assert_eq!(yt_feed.hidden_sections, vec!["shorts".to_string()]);

    // On youtube.com/shorts, it is restricted by shorts_hide AND hidden_sections includes "shorts".
    let yt_shorts = f
        .node
        .browser_observation(BrowserObservation {
            browser: "chromium".into(),
            domain: Some("youtube.com".into()),
            section: Some("shorts".into()),
            title: Some("Shorts".into()),
            at: now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert!(!yt_shorts.allowed);
    assert_eq!(yt_shorts.restrictions[0].rule, shorts_hide.rule.id);
    assert_eq!(yt_shorts.hidden_sections, vec!["shorts".to_string()]);
    assert!(f.blocked_apps().is_empty());

    // Retire the zero-delay shorts rule: watch emits Rules and hidden_sections clears.
    let mut watch = f.node.watch();
    f.node
        .retire_rule(shorts_hide.rule.id.clone())
        .await
        .unwrap();
    let mut saw_rules = false;
    while let Ok(msg) = watch.try_recv() {
        if matches!(msg, WatchMessage::Rules) {
            saw_rules = true;
        }
    }
    assert!(saw_rules, "retiring a rule must emit WatchMessage::Rules");
    let yt_after = f
        .node
        .browser_observation(BrowserObservation {
            browser: "chromium".into(),
            domain: Some("youtube.com".into()),
            section: Some("shorts".into()),
            title: Some("Shorts".into()),
            at: f.node.status().await.unwrap().now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert!(yt_after.allowed);
    assert!(yt_after.hidden_sections.is_empty());

    // Timer transition: advancing past the 30m focus session emits WatchMessage::Rules.
    let mut watch = f.node.watch();
    f.pass(31 * MINUTE).await;
    let mut saw_timer_rules = false;
    while let Ok(msg) = watch.try_recv() {
        if matches!(msg, WatchMessage::Rules) {
            saw_timer_rules = true;
        }
    }
    assert!(
        saw_timer_rules,
        "focus session expiry must emit WatchMessage::Rules"
    );
}

#[tokio::test]
async fn browser_silence_enforces_fallback_and_counts_as_usage() {
    let f = fixture();
    let now = f.node.status().await.unwrap().now;

    // 1. Rule with on_silence = enforce (no heartbeat -> falls back to blocking browser).
    f.node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "Strict Reddit",
            "target": { "any": [{ "domain": "reddit.com" }] },
            "action": [{ "do": "block", "close": true }],
            "on_silence": { "policy": "enforce", "after_ms": 120_000 },
        })))
        .await
        .unwrap();

    // Focus firefox without any heartbeat: platform must receive a block directive on firefox.
    f.front("firefox").await;
    assert_eq!(f.blocked_apps(), vec!["firefox".to_string()]);
    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert!(
        receipts.iter().any(|e| e.body.data["detail"]
            .as_str()
            .is_some_and(|d| d.contains("browser extension silent"))),
        "expected silence detail in receipt: {receipts:?}"
    );

    // Send a healthy heartbeat + observation: switching back to firefox is no longer closed by platform.
    f.platform.clear();
    f.node
        .browser_heartbeat(BrowserHeartbeat {
            browser: "firefox".into(),
            enabled: true,
            incognito_allowed: true,
            extension_version: Some("0.1.0".into()),
            at: now,
        })
        .await
        .unwrap();
    f.node
        .browser_observation(BrowserObservation {
            browser: "firefox".into(),
            domain: Some("example.com".into()),
            section: None,
            title: Some("Example".into()),
            at: now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    f.front("org.example.notes").await;
    f.front("firefox").await;
    assert!(f.blocked_apps().is_empty());

    // 2. Disabled extension -> triggers enforce fallback on browser immediately.
    f.node
        .browser_heartbeat(BrowserHeartbeat {
            browser: "firefox".into(),
            enabled: false,
            incognito_allowed: true,
            extension_version: Some("0.1.0".into()),
            at: now,
        })
        .await
        .unwrap();
    assert_eq!(f.blocked_apps(), vec!["firefox".to_string()]);

    // 3. Enabled but incognito_allowed=false + cleared observation (private window) -> triggers enforce fallback.
    f.platform.clear();
    f.node
        .browser_heartbeat(BrowserHeartbeat {
            browser: "firefox".into(),
            enabled: true,
            incognito_allowed: false,
            extension_version: Some("0.1.0".into()),
            at: now,
        })
        .await
        .unwrap();
    f.node
        .browser_observation(BrowserObservation {
            browser: "firefox".into(),
            domain: None,
            section: None,
            title: None,
            at: now,
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();
    assert_eq!(f.blocked_apps(), vec!["firefox".to_string()]);
}

#[tokio::test]
async fn a_platform_that_names_the_site_is_not_a_silent_browser() {
    let f = fixture();
    f.node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "Strict Reddit",
            "target": { "any": [{ "domain": "reddit.com" }] },
            "action": [{ "do": "block", "close": true }],
            "on_silence": { "policy": "enforce", "after_ms": 120_000 },
        })))
        .await
        .unwrap();
    // A phone reads the address bar, so it says which site the browser
    // shows and no extension reports.
    let showing = |at: TimeMs, site: &str| {
        Observation::new(
            at,
            ObservationKind::Foreground(Some(killjoy_platform::Foreground {
                app: "com.android.chrome".into(),
                domain: Some(site.into()),
                ..Default::default()
            })),
        )
    };
    let now = f.node.status().await.unwrap().now;
    f.node.observe(showing(now, "example.com")).await.unwrap();
    assert!(f.blocked_apps().is_empty());

    // The rule still holds on its own site.
    f.node.observe(showing(now, "reddit.com")).await.unwrap();
    assert_eq!(f.blocked_apps(), vec!["com.android.chrome".to_string()]);
}

#[tokio::test]
async fn browser_silence_count_as_usage_drains_daily_limit() {
    let f = fixture();
    // Daily limit of 2 minutes on youtube.com with on_silence = count_as_usage.
    f.node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "YouTube budget",
            "target": { "any": [{ "domain": "youtube.com" }] },
            "when": { "aggregate": { "source": "target_seconds", "window": "day", "scope": "shared", "cmp": "over", "value": 120.0 } },
            "action": [{ "do": "block", "close": false }],
            "on_silence": { "policy": "count_as_usage", "after_ms": 150_000 },
        })))
        .await
        .unwrap();

    // Open chromium with NO extension heartbeat for 3 minutes.
    f.front("chromium").await;
    f.pass(3 * MINUTE).await;
    f.front("org.example.notes").await;

    // The budget for youtube.com must now be exhausted.
    let decision = f
        .node
        .decide(DecideQuery {
            app: Some("chromium".into()),
            domain: Some("youtube.com".into()),
        })
        .await
        .unwrap();
    assert!(
        !decision.allowed,
        "silent browser time must count toward count_as_usage daily limit"
    );
    // And real usage_summary should still not fabricate youtube.com intervals.
    let summary = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: START,
            to: f.node.status().await.unwrap().now,
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    assert!(summary
        .groups
        .iter()
        .all(|g| g.key.as_deref() != Some("youtube")));
}

#[tokio::test]
async fn proposals_inbox_lists_accepts_with_normal_timing_and_declines() {
    let f = fixture();
    // Add a block with a 1-hour retirement delay.
    let block = f
        .node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "No games",
            "target": { "any": [{ "category": "games" }] },
            "action": [{ "do": "block" }],
            "retire": { "delay_ms": 3_600_000 },
        })))
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();

    // File two proposals: one to retire the block, one to add an allow.
    let person = f.node.status().await.unwrap().person;
    let p_retire = f
        .node
        .add_event(NewEvent {
            kind: "core/proposal".into(),
            time: None,
            data: serde_json::json!({
                "retire": block.rule.id,
                "reason": "Weekend break from games block",
            }),
        })
        .await
        .unwrap();
    // Event ids made in one millisecond have no set order.
    f.clock.advance(1);
    let p_allow = f
        .node
        .add_event(NewEvent {
            kind: "core/proposal".into(),
            time: None,
            data: serde_json::json!({
                "add": {
                    "id": "r_44444444444444444444444444",
                    "kind": "allow",
                    "owner": person,
                    "subject": person,
                    "name": "Allow Steam",
                    "target": { "any": [{ "service": "steam" }] },
                },
                "reason": "Allow Steam tonight",
            }),
        })
        .await
        .unwrap();

    let open = f.node.proposals().await.unwrap().proposals;
    assert_eq!(open.len(), 2);
    assert_eq!(open[0].event, p_retire.event);
    assert_eq!(open[0].proposal.reason, "Weekend break from games block");
    assert_eq!(open[1].event, p_allow.event);

    // An attestation in `ext` cannot forge accepting a proposal.
    f.node
        .add_event(NewEvent {
            kind: "app.evil/fake".into(),
            time: None,
            data: serde_json::json!({ "subject": p_retire.event }),
        })
        .await
        .unwrap();
    assert_eq!(f.node.proposals().await.unwrap().proposals.len(), 2);

    // Decline the allow proposal.
    f.node
        .decline_proposal(
            p_allow.event.clone(),
            DeclineProposal {
                reason: Some("keeping the commitment".into()),
            },
        )
        .await
        .unwrap();
    let open = f.node.proposals().await.unwrap().proposals;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].event, p_retire.event);
    // Declining again is conflict.
    assert!(matches!(
        f.node
            .decline_proposal(p_allow.event.clone(), DeclineProposal::default())
            .await,
        Err(NodeError::Conflict(_))
    ));

    // Accept the retire proposal: starts the retirement with the normal 1-hour delay!
    let accepted = f
        .node
        .accept_proposal(p_retire.event.clone())
        .await
        .unwrap();
    assert_eq!(accepted.proposal, p_retire.event);
    let retired = accepted.retired.expect("retirement started");
    let now = f.node.status().await.unwrap().now;
    assert_eq!(retired.at, Some(now.plus(TimeMs::HOUR)));
    assert!(f.node.proposals().await.unwrap().proposals.is_empty());

    // Immediately after accepting, the block is STILL in force (normal delay applies).
    assert!(
        !f.node
            .decide(DecideQuery {
                app: Some("steam".into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    );
    // After 1 hour passes, the retirement takes effect.
    f.pass(61 * MINUTE).await;
    assert!(
        f.node
            .decide(DecideQuery {
                app: Some("steam".into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    );
}

#[tokio::test]
async fn remote_agent_caps_are_enforced_and_violations_dropped_and_counted() {
    use killjoy_crypto::{new_event_id, new_ext_stream_id, seal_event, sign_payload, Identity};
    use killjoy_model::{AddBlockCap, GrantPayload, RuleCaps, StreamOp};

    let f = fixture();
    let now = f.node.status().await.unwrap().now;
    let agent = Identity::generate();
    let agent_ext = new_ext_stream_id();

    // Register a capped agent grant (add_block <= 24h, no add_allow, no retire)
    // and announce its ext stream key locally, simulating a synced account.
    let (rules_stream, rules_epoch, rules_pub, ext_epoch, ext_pub, person) = {
        let mut st = f.node.state().unwrap();
        let rules_stream = st.account.stream(StreamClass::Rules, None);
        let summary_stream = st.account.stream(StreamClass::Summary, None);
        let mut streams = BTreeMap::new();
        streams.insert(summary_stream.to_string(), vec![StreamOp::Read]);
        streams.insert(
            rules_stream.to_string(),
            vec![StreamOp::Read, StreamOp::Append],
        );
        streams.insert(agent_ext.to_string(), vec![StreamOp::Append]);
        let payload = GrantPayload {
            v: killjoy_model::GRANT_VERSION,
            account: st.account.id.clone(),
            client: agent.client_id().clone(),
            sign_key: agent.sign_key().to_b64(),
            enc_key: agent.enc_key().to_b64(),
            kind: ClientKind::Agent,
            person: st.account.person.clone(),
            person_key: st.account.person_key().unwrap(),
            streams,
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: Some(24 * 3_600_000),
                }),
                add_allow: false,
                retire: false,
            }),
            issue: false,
            issued_at: now,
            expires_at: Some(now.plus(30 * TimeMs::DAY)),
            issuer: st.me().clone(),
        };
        let grant = sign_payload(&st.account.identity, &payload);
        let stored = killjoy_store::StoredGrant {
            grant,
            registered_at: now,
        };
        st.store
            .put_grants_and_revocations(std::slice::from_ref(&stored), &[])
            .unwrap();
        st.account.add_grants(&[stored]).unwrap();
        // The issuing device names the agent in its directory.
        let me = st.me().clone();
        st.account.note_directory(
            &me,
            &killjoy_model::Directory {
                streams: vec![killjoy_model::DirectoryEntry {
                    stream: agent_ext.clone(),
                    class: StreamClass::Ext,
                    owner: Some(agent.client_id().clone()),
                    name: "coach".into(),
                }],
                keepers: Vec::new(),
            },
        );
        let ext_key = st.account.new_key(agent_ext.clone(), 1, now);
        Account::save_key(&st.store, &ext_key).unwrap();
        st.refresh_facts();
        let (re, rp) = st.account.public[&rules_stream].clone();
        (
            rules_stream,
            re,
            rp,
            ext_key.epoch,
            ext_key.pair.public_key().clone(),
            st.account.person.clone(),
        )
    };

    // Helper to seal an envelope from the agent with a relay `received` timestamp.
    let mut seq = 100u64;
    let mut make_env = |stream: &killjoy_model::StreamId,
                        epoch: u32,
                        pub_key: &killjoy_crypto::EncPublicKey,
                        body: Body| {
        seq += 1;
        let mut env = seal_event(
            &agent,
            stream,
            epoch,
            pub_key,
            new_event_id(now.plus(seq as i64)),
            None,
            &body,
        )
        .unwrap();
        env.seq = Some(seq);
        env.received = Some(now.plus(seq as i64));
        env
    };

    // 1. Block within cap (12h <= 24h) -> takes effect!
    let ok_block = make_env(
        &rules_stream,
        rules_epoch,
        &rules_pub,
        Body {
            kind: "core/rule".into(),
            time: now,
            data: serde_json::json!({
                "id": "r_55555555555555555555555555",
                "kind": "block",
                "owner": person,
                "subject": person,
                "name": "Agent block ok",
                "target": { "any": [{ "domain": "reddit.com" }] },
                "action": [{ "do": "block" }],
                "retire": { "delay_ms": 12 * 3_600_000 },
            }),
        },
    );

    // 2. Block over cap (48h > 24h) -> dropped and counted!
    let over_cap = make_env(
        &rules_stream,
        rules_epoch,
        &rules_pub,
        Body {
            kind: "core/rule".into(),
            time: now,
            data: serde_json::json!({
                "id": "r_66666666666666666666666666",
                "kind": "block",
                "owner": person,
                "subject": person,
                "name": "Agent block over cap",
                "target": { "any": [{ "domain": "youtube.com" }] },
                "action": [{ "do": "block" }],
                "retire": { "delay_ms": 48 * 3_600_000 },
            }),
        },
    );

    // 3. Allow from agent -> dropped and counted!
    let allow_ev = make_env(
        &rules_stream,
        rules_epoch,
        &rules_pub,
        Body {
            kind: "core/rule".into(),
            time: now,
            data: serde_json::json!({
                "id": "r_77777777777777777777777777",
                "kind": "allow",
                "owner": person,
                "subject": person,
                "name": "Agent allow",
                "target": { "any": [{ "domain": "reddit.com" }] },
            }),
        },
    );

    // 4. Retirement from agent -> dropped and counted!
    let retire_ev = make_env(
        &rules_stream,
        rules_epoch,
        &rules_pub,
        CoreEvent::Retire(Retire {
            rule: RuleId::new_unchecked("r_55555555555555555555555555"),
        })
        .to_body(now),
    );

    // 5. Mapping change from agent -> dropped and counted!
    let mapping_ev = make_env(
        &rules_stream,
        rules_epoch,
        &rules_pub,
        CoreEvent::Mapping(Mapping {
            op: killjoy_model::MappingOp::Remove,
            member: Matcher::Domain("reddit.com".into()),
            label: killjoy_model::Label::Category("social".into()),
        })
        .to_body(now),
    );

    // 6. Agent `ext` event (`app.coach/note`) -> arrives marked untrusted!
    let ext_ev = make_env(
        &agent_ext,
        ext_epoch,
        &ext_pub,
        Body {
            kind: "app.coach/note".into(),
            time: now,
            data: serde_json::json!({ "tip": "take a break" }),
        },
    );

    // 7. Agent `core/proposal` in `ext` -> visible in proposals inbox!
    let prop_ev = make_env(
        &agent_ext,
        ext_epoch,
        &ext_pub,
        Body {
            kind: "core/proposal".into(),
            time: now,
            data: serde_json::json!({
                "retire": "r_55555555555555555555555555",
                "reason": "Relax Reddit block",
            }),
        },
    );

    f.node
        .receive(vec![
            ok_block, over_cap, allow_ev, retire_ev, mapping_ev, ext_ev, prop_ev,
        ])
        .await
        .unwrap();
    f.clock.advance(1_000);

    // Block within cap took effect.
    assert!(
        !f.node
            .decide(DecideQuery {
                app: None,
                domain: Some("reddit.com".into()),
            })
            .await
            .unwrap()
            .allowed
    );
    // Block over cap did NOT take effect.
    assert!(
        f.node
            .decide(DecideQuery {
                app: None,
                domain: Some("youtube.com".into()),
            })
            .await
            .unwrap()
            .allowed
    );
    // All 4 unauthorized rules-stream events were dropped and counted!
    assert_eq!(f.node.status().await.unwrap().dropped, 4);
    // Only the 1 valid rule exists, with no pending retirement from the agent.
    let rules = f.node.rules().await.unwrap().rules;
    assert_eq!(rules.len(), 1);
    assert!(rules[0].retiring.is_empty());

    // `ext` event arrived marked untrusted.
    let ext_events = f
        .node
        .query_events(EventsQuery {
            kind: Some("app.coach/note".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(ext_events.len(), 1);
    assert!(!ext_events[0].trusted);

    // `core/proposal` from agent is visible in proposals inbox with agent metadata.
    let proposals = f.node.proposals().await.unwrap().proposals;
    assert_eq!(proposals.len(), 1);
    assert_eq!(proposals[0].sender, *agent.client_id());
    assert_eq!(proposals[0].sender_name.as_deref(), Some("coach"));
    assert_eq!(proposals[0].sender_kind, Some(ClientKind::Agent));
    assert_eq!(proposals[0].proposal.reason, "Relax Reddit block");
}

#[tokio::test]
async fn revoked_device_stops_sync_keeps_enforcing_and_persists_state() {
    let f = fixture();
    // Put a live block in place.
    f.node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "No youtube",
            "target": { "any": [{ "app": YOUTUBE }] },
            "action": [{ "do": "block", "close": true }],
        })))
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();

    // Simulate having a relay account and being revoked.
    {
        let mut st = f.node.state().unwrap();
        st.account.settings.relay = Some("http://127.0.0.1:9".into());
        st.account.save(&st.store).unwrap();
        st.mark_revoked().unwrap();
    }

    // Status clearly reports revoked and tamper-free message.
    let status = f.node.status().await.unwrap();
    let acct = status.account.expect("account status");
    assert!(acct.revoked);
    assert!(!acct.connected);
    assert_eq!(
        status.relay_error.as_deref(),
        Some("this device was removed from the account")
    );

    // flush_outbox refuses immediately without contacting the unreachable relay.
    let err = f.node.flush_outbox().await.unwrap_err();
    assert!(matches!(err, NodeError::Forbidden(_)));

    // Existing rules STILL enforce (failing closed).
    f.front(YOUTUBE).await;
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_string()]);
    assert!(
        !f.node
            .decide(DecideQuery {
                app: Some(YOUTUBE.into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    );

    // Creating a brand-new account while revoked with unretired blocks is refused.
    let create_err = f
        .node
        .create_account(CreateAccount {
            relay: "http://127.0.0.1:9".into(),
            signup_token: "t".into(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap_err();
    assert!(matches!(create_err, NodeError::Conflict(_)));

    // Revoked state survives restart, and rules stay enforced.
    let reopened = open_in(f.dir.path(), &f.clock, &f.platform);
    let status2 = reopened.status().await.unwrap();
    assert!(status2.account.unwrap().revoked);
    assert_eq!(
        status2.relay_error.as_deref(),
        Some("this device was removed from the account")
    );
    assert!(
        !reopened
            .decide(DecideQuery {
                app: Some(YOUTUBE.into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    );
}

/// Decision D of `docs/security.md`: a device whose heartbeat counts `rules`
/// events this device doesn't hold makes its rules unreadable here, which
/// blocks everything, until this device holds them. A copy with another
/// `received` time (a relay backdating an event it held back) doesn't count.
#[tokio::test]
async fn a_heartbeat_counting_rules_events_this_device_lacks_blocks_everything() {
    use killjoy_crypto::{rules_log, sign_payload, Identity};
    use killjoy_model::{Decoded, GrantPayload, Heartbeat, Retire};

    let f = fixture();
    let other = Identity::generate();
    let youtube_allowed = || async {
        f.node
            .decide(DecideQuery {
                app: Some(YOUTUBE.into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    };
    let (state, rules, retire) = {
        let mut st = f.node.state().unwrap();
        let grant = sign_payload(
            &st.account.identity,
            &GrantPayload {
                v: killjoy_model::GRANT_VERSION,
                account: st.account.id.clone(),
                client: other.client_id().clone(),
                sign_key: other.sign_key().to_b64(),
                enc_key: other.enc_key().to_b64(),
                kind: ClientKind::Device,
                person: st.account.person.clone(),
                person_key: st.account.person_key().unwrap(),
                streams: device_streams(),
                rules: Some(device_rule_caps()),
                issue: true,
                issued_at: START,
                expires_at: None,
                issuer: st.me().clone(),
            },
        );
        st.account
            .add_grants(&[killjoy_store::StoredGrant {
                grant,
                registered_at: START,
            }])
            .unwrap();
        st.refresh_facts();
        let state = st.account.stream(StreamClass::State, None);
        let rules = st.account.stream(StreamClass::Rules, None);
        let retire = Decoded {
            id: EventId::new_unchecked("01JRERE0000000000000000000"),
            stream: rules.clone(),
            sender: other.client_id().clone(),
            seq: Some(900),
            received: Some(START.plus(MINUTE)),
            body: CoreEvent::Retire(Retire {
                rule: RuleId::new_unchecked("r_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            })
            .to_body(START),
        };
        (state, rules, retire)
    };
    assert!(youtube_allowed().await);

    // The other device's heartbeat counts one retirement this one hasn't got.
    let log = rules_log(&[(retire.id.clone(), retire.received.unwrap())]);
    {
        let mut st = f.node.state().unwrap();
        let beat = Decoded {
            id: EventId::new_unchecked("01JBEAT0000000000000000000"),
            stream: state,
            sender: other.client_id().clone(),
            seq: Some(901),
            received: Some(START.plus(2 * MINUTE)),
            body: CoreEvent::Heartbeat(Heartbeat {
                wants_keys: Vec::new(),
                version: MODEL_VERSION,
                clock: START,
                platform: "test".into(),
                rules: Some(log),
            })
            .to_body(START),
        };
        st.store.put_event(&beat, None).unwrap();
        st.after_store(&beat, false);
        assert!(st.facts.rules_missing.contains(other.client_id()));
    }
    assert!(!youtube_allowed().await);

    // A backdated copy doesn't satisfy it.
    {
        let mut st = f.node.state().unwrap();
        let mut backdated = retire.clone();
        backdated.received = Some(START.minus(TimeMs::DAY));
        st.store.put_event(&backdated, None).unwrap();
        st.after_store(&backdated, false);
        assert!(st.facts.rules_missing.contains(other.client_id()));
        st.store.delete_events(&[backdated.id.clone()]).unwrap();
    }
    assert!(!youtube_allowed().await);

    // The real one does.
    {
        let mut st = f.node.state().unwrap();
        assert_eq!(retire.stream, rules);
        st.store.put_event(&retire, None).unwrap();
        st.after_store(&retire, false);
        assert!(st.facts.rules_missing.is_empty());
    }
    assert!(youtube_allowed().await);
}

#[tokio::test]
async fn daily_pruning_keeps_90d_history_bounds_store_and_restarts_with_same_answers() {
    let f = fixture();
    {
        let mut st = f.node.state().unwrap();
        st.publish_capabilities().unwrap();
    }
    let added = f.youtube_limit(10 * 60).await;

    // Simulate 120 days (4 months) of usage: 5 minutes of YouTube each day
    // (under the 10-minute limit), advancing day by day so automatic daily
    // pruning runs along the way.
    const DAYS: i64 = 120;
    for day in 0..DAYS {
        let day_start = START.plus(day * TimeMs::DAY);
        let jump = day_start.since(f.clock.now());
        if jump > 0 {
            f.clock.advance(jump);
        }
        f.front(YOUTUBE).await;
        for _ in 0..5 {
            f.pass(MINUTE).await;
        }
        f.front("org.example.notes").await;
        f.pass(MINUTE).await;
    }

    // On the final day, push YouTube over the 10-minute limit (6 more minutes
    // -> 11 minutes total today) so the block is in force.
    f.front(YOUTUBE).await;
    for _ in 0..6 {
        f.pass(MINUTE).await;
    }
    f.front("org.example.notes").await;
    f.pass(MINUTE).await;
    let report = f.node.prune().await.unwrap();
    assert!(
        report.kept_in_engine < 400,
        "engine should keep only recent window + rules, kept {}",
        report.kept_in_engine
    );

    let decision_before = f
        .node
        .decide(DecideQuery {
            app: Some(YOUTUBE.into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(!decision_before.allowed);
    assert_eq!(decision_before.restrictions.len(), 1);
    assert_eq!(decision_before.restrictions[0].rule, added.rule.id);

    let rules_before = f.node.rules().await.unwrap();
    assert_eq!(rules_before.rules.len(), 1);
    assert!(rules_before.rules[0].in_force);

    // 1. Recent history (10 days ago, pruned from engine) and 60 days ago
    //    (within 90-day history window) are preserved for local queries.
    let day_110 = START.plus(110 * TimeMs::DAY);
    let summary_10d = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: day_110.minus(TimeMs::HOUR),
            to: day_110.plus(TimeMs::HOUR),
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    assert_eq!(summary_10d.total_seconds, 360); // 5m youtube + 1m notes

    let day_60 = START.plus(60 * TimeMs::DAY);
    let summary_60d = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: day_60.minus(TimeMs::HOUR),
            to: day_60.plus(TimeMs::HOUR),
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    assert_eq!(summary_60d.total_seconds, 360);

    // 2. Events older than 90 days (e.g. day 5, 115 days ago) were deleted
    //    from SQLite so the database stops growing.
    let day_5 = START.plus(5 * TimeMs::DAY);
    let summary_115d = f
        .node
        .usage_summary(UsageSummaryQuery {
            from: day_5.minus(TimeMs::HOUR),
            to: day_5.plus(TimeMs::HOUR),
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    assert_eq!(summary_115d.total_seconds, 0);

    // 3. Startup replay skips engine-pruned events, keeping restart fast.
    let replayed_count = {
        let st = f.node.state().unwrap();
        let mut count = 0usize;
        st.store.replay_events(None, 500, |_| count += 1).unwrap();
        count
    };
    assert!(
        replayed_count < 400,
        "startup replay should be bounded to recent window, got {replayed_count}"
    );

    // 4. Restarting produces identical rule and decision answers and keeps
    //    device capabilities and 90-day history intact.
    let restart_start = std::time::Instant::now();
    let reopened = open_in(f.dir.path(), &f.clock, &f.platform);
    let restart_elapsed = restart_start.elapsed();
    assert!(
        restart_elapsed < std::time::Duration::from_secs(5),
        "restart took unexpectedly long: {restart_elapsed:?}"
    );

    let decision_after = reopened
        .decide(DecideQuery {
            app: Some(YOUTUBE.into()),
            domain: None,
        })
        .await
        .unwrap();
    assert_eq!(decision_after, decision_before);

    let rules_after = reopened.rules().await.unwrap();
    assert_eq!(rules_after, rules_before);

    let summary_60d_after = reopened
        .usage_summary(UsageSummaryQuery {
            from: day_60.minus(TimeMs::HOUR),
            to: day_60.plus(TimeMs::HOUR),
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap();
    assert_eq!(summary_60d_after, summary_60d);

    let devices = reopened.devices().await.unwrap();
    assert!(devices.devices[0].capabilities.is_some());
}

#[tokio::test]
async fn pruning_runs_shortly_after_start_and_engine_time_never_regresses() {
    let f = fixture();
    assert_eq!(f.node.state().unwrap().pruned_at, None);

    // 15 seconds is before the initial prune delay.
    f.pass(15_000).await;
    assert_eq!(f.node.state().unwrap().pruned_at, None);

    // Once 30 seconds have passed since open, the initial prune runs.
    f.pass(15_000).await;
    let first_pruned = f.node.state().unwrap().pruned_at;
    assert_eq!(first_pruned, Some(START.plus(30_000)));

    // Simulate a restart after which a relay measurement pulls `now()` back
    // before `pruned_at` (a relay may always move the estimate back):
    // `engine_now()` stays >= `pruned_at`.
    let earlier_clock = FakeClock::new(START);
    let reopened = open_in(f.dir.path(), &earlier_clock, &f.platform);
    {
        let mut st = reopened.state().unwrap();
        st.time.use_relay();
        st.time.measure(&earlier_clock, START.minus(TimeMs::HOUR));
        assert!(st.now() < first_pruned.unwrap());
        assert_eq!(st.engine_now().time, first_pruned.unwrap());
    }
}

struct MemorySecrets {
    map: std::sync::Mutex<std::collections::HashMap<String, Vec<u8>>>,
}

impl MemorySecrets {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            map: std::sync::Mutex::new(std::collections::HashMap::new()),
        })
    }
}

impl killjoy_store::SecretStore for MemorySecrets {
    fn get(&self, key: &str) -> std::result::Result<Option<Vec<u8>>, killjoy_store::StoreError> {
        Ok(self.map.lock().unwrap().get(key).cloned())
    }

    fn set(&self, key: &str, value: &[u8]) -> std::result::Result<(), killjoy_store::StoreError> {
        self.map
            .lock()
            .unwrap()
            .insert(key.to_owned(), value.to_vec());
        Ok(())
    }

    fn delete(&self, key: &str) -> std::result::Result<(), killjoy_store::StoreError> {
        self.map.lock().unwrap().remove(key);
        Ok(())
    }
}

#[tokio::test]
async fn injectable_secret_store_migrates_existing_sqlite_secrets_and_reopens() {
    let f = fixture();
    let original_device = f.node.device().unwrap();
    let rule = f.youtube_limit(60).await;
    drop(f.node);

    // Upgrade the same data directory to an injected SecretStore.
    let secrets = MemorySecrets::new();
    let config = NodeConfig::new(f.dir.path(), "test device", "Etc/UTC", f.platform.clone())
        .with_clock(Arc::new(f.clock.clone()))
        .with_secrets(secrets.clone());
    let upgraded = Node::open(config).unwrap();

    assert_eq!(upgraded.device().unwrap(), original_device);
    let rules = upgraded.rules().await.unwrap().rules;
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].rule.id, rule.rule.id);

    // Secrets moved out of SQLite into the injected store.
    let stored_keys: Vec<String> = secrets.map.lock().unwrap().keys().cloned().collect();
    assert!(stored_keys.iter().any(|k| k == "identity_key"));
    assert!(stored_keys.iter().any(|k| k == "account_secret"));
    assert!(
        stored_keys
            .iter()
            .any(|k| k.starts_with("stream_private_key/")),
        "expected stream private keys, got {stored_keys:?}"
    );
    drop(upgraded);

    // SQLite's secrets table is empty now.
    let sqlite = Store::open(f.dir.path().join("node.db")).unwrap();
    assert!(sqlite.get_identity_key().unwrap().is_none());
    assert!(sqlite.get_account_secret().unwrap().is_none());
    drop(sqlite);

    // Reopening again with the same injected SecretStore keeps working.
    let reopened = Node::open(
        NodeConfig::new(f.dir.path(), "test device", "Etc/UTC", f.platform.clone())
            .with_clock(Arc::new(f.clock.clone()))
            .with_secrets(secrets),
    )
    .unwrap();
    assert_eq!(reopened.device().unwrap(), original_device);
    assert_eq!(reopened.rules().await.unwrap().rules.len(), 1);
}

#[tokio::test]
async fn expired_one_off_block_does_not_prevent_account_setup() {
    let f = fixture();
    f.node
        .add_rule_from_template(Template::LockNow(LockNow {
            duration_ms: 5 * MINUTE as u64,
            allow: Vec::new(),
            terms: Terms::default(),
        }))
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();

    // While active, has_unretired_blocks is true and create_account refuses with Conflict.
    assert!(f.node.state().unwrap().has_unretired_blocks());
    let active_err = f
        .node
        .create_account(CreateAccount {
            relay: "http://127.0.0.1:1".into(),
            signup_token: "t".into(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap_err();
    assert!(matches!(active_err, NodeError::Conflict(_)));

    // Once the one-off window has ended, has_unretired_blocks is false and setup proceeds past the check.
    f.pass(6 * MINUTE).await;
    assert!(!f.node.state().unwrap().has_unretired_blocks());
    let expired_err = f
        .node
        .create_account(CreateAccount {
            relay: "http://127.0.0.1:1".into(),
            signup_token: "t".into(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap_err();
    assert!(
        !matches!(expired_err, NodeError::Conflict(_)),
        "expired one-off should not return Conflict, got {expired_err:?}"
    );
}

#[tokio::test]
async fn set_zone_updates_schedule_evaluation_without_restart() {
    let f = fixture();
    // START is 10:00 UTC. Add a bedtime 20:00..22:00 in the device's zone.
    f.node
        .add_rule_from_template(Template::Bedtime(Bedtime {
            start: 20 * 60,
            end: 22 * 60,
            days: Vec::new(),
            allow: Vec::new(),
            terms: Terms::default(),
        }))
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();

    // At 10:00 UTC in Etc/UTC, bedtime is not in force and starts in 10 hours.
    let before = &f.node.rules().await.unwrap().rules[0];
    assert!(!before.in_force);
    assert_eq!(before.next_start, Some(START.plus(10 * TimeMs::HOUR)));
    assert_eq!(before.in_force_until, None);

    // Move the device to Australia/Melbourne (UTC+11 in December -> 21:00 local).
    f.node.set_zone("Australia/Melbourne").await.unwrap();
    assert_eq!(
        f.node.status().await.unwrap().zone.as_deref(),
        Some("Australia/Melbourne")
    );
    let after = &f.node.rules().await.unwrap().rules[0];
    assert!(after.in_force);
    assert_eq!(after.in_force_until, Some(START.plus(TimeMs::HOUR)));
    assert_eq!(after.next_start, None);
}

#[tokio::test]
async fn run_and_shutdown_can_be_reused_on_the_same_node() {
    let f = fixture();
    for _ in 0..2 {
        let node = f.node.clone();
        let handle = tokio::spawn(async move { node.run().await });
        tokio::time::sleep(Duration::from_millis(30)).await;
        f.node.shutdown();
        let res = tokio::time::timeout(Duration::from_secs(5), handle)
            .await
            .expect("run stopped promptly")
            .expect("run task joined");
        res.expect("run succeeded");
    }
}

#[tokio::test]
async fn refresh_capabilities_updates_status_and_advertises_change() {
    let f = fixture();
    assert!(f
        .node
        .status()
        .await
        .unwrap()
        .capabilities
        .enforce
        .contains(&"block".to_owned()));
    assert!(!f.node.refresh_capabilities().await.unwrap());

    f.platform.set_capabilities(killjoy_model::Capabilities {
        platform: "fake".into(),
        observe: vec!["session".into()],
        enforce: Vec::new(),
    });
    assert!(f.node.refresh_capabilities().await.unwrap());
    let status = f.node.status().await.unwrap();
    assert!(status.capabilities.enforce.is_empty());
    let devices = f.node.devices().await.unwrap();
    assert!(devices.devices[0]
        .capabilities
        .as_ref()
        .unwrap()
        .enforce
        .is_empty());
}

#[tokio::test]
async fn record_receipt_report_import_and_enriched_rule_state() {
    let f = fixture();
    let me = f.node.device().unwrap();
    let added = f.youtube_limit(120).await;

    // Import 60s of pre-install YouTube usage.
    let imported = f
        .node
        .import_observations(
            vec![
                FakePlatform::foreground(START.minus(10 * MINUTE), YOUTUBE),
                Observation::new(START.minus(9 * MINUTE), ObservationKind::Foreground(None)),
            ],
            START,
        )
        .await
        .unwrap();
    assert!(imported >= 1);

    // RuleState reports sender, shared progress (60 / 120s), and per-device contribution.
    let rule = &f.node.rules().await.unwrap().rules[0];
    assert_eq!(rule.rule.id, added.rule.id);
    assert_eq!(rule.sender, Some(me.clone()));
    assert!(!rule.in_force);
    let progress = rule.progress.as_ref().expect("progress populated");
    assert_eq!(progress.value, 60.0);
    assert_eq!(progress.limit, 120.0);
    assert!(progress.shared);
    assert_eq!(progress.by_device.len(), 1);
    assert_eq!(progress.by_device[0].device, me);
    assert!(progress.by_device[0].this_device);
    assert_eq!(progress.by_device[0].value, 60.0);

    // Platform receipt and report record proper core events in detail stream.
    f.node
        .record_receipt(
            Receipt {
                kind: ReceiptKind::Tamper,
                rule: None,
                action: None,
                app: None,
                detail: Some("accessibility disabled".into()),
            },
            None,
        )
        .await
        .unwrap();
    f.node
        .record_report(
            Report {
                kind: "intent".into(),
                text: Some("watching a lecture".into()),
                value: None,
                app: Some(YOUTUBE.into()),
            },
            None,
        )
        .await
        .unwrap();

    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..EventsQuery::default()
        })
        .await
        .unwrap()
        .events;
    assert!(receipts
        .iter()
        .any(|e| e.body.data["kind"] == "tamper"
            && e.body.data["detail"] == "accessibility disabled"));

    let reports = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/report".into()),
            ..EventsQuery::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(reports.len(), 1);
    assert_eq!(reports[0].body.data["kind"], "intent");
    assert_eq!(reports[0].body.data["text"], "watching a lecture");
}

#[tokio::test]
async fn hold_sends_standing_filters_allows_and_records_outcomes_and_tamper_once_per_spell() {
    let f = fixture();
    f.platform
        .set_hold_outcome(Some(killjoy_platform::Outcome::enforced_with("network")));

    // Add a standing allow for youtu.be BEFORE the block so it wins immediately.
    let person = f.node.state().unwrap().account.person.clone();
    let allow_rule = Rule {
        id: RuleId::new_unchecked("r_allowyoutubedotbeaaaaaaaaa"),
        kind: RuleKind::Allow,
        owner: person.clone(),
        subject: person,
        name: "allow short links".into(),
        target: Target::Any(vec![Matcher::Domain("youtu.be".into())]),
        when: killjoy_model::Condition::Always,
        unless: None,
        action: Vec::new(),
        time: killjoy_model::RuleTime::default(),
        on_silence: killjoy_model::Silence::default(),
        min_version: MODEL_VERSION,
        retire: killjoy_model::RetireTerms::default(),
    };
    let allow_map = serde_json::to_value(&allow_rule)
        .unwrap()
        .as_object()
        .unwrap()
        .clone();
    f.node.add_rule(NewRule(allow_map)).await.unwrap();
    f.node.flush_outbox().await.unwrap();

    // Map an extra domain into the `youtube` service via an account mapping.
    f.node
        .change_mapping(Mapping {
            op: killjoy_model::MappingOp::Add,
            member: Matcher::Domain("invidious.example.org".into()),
            label: killjoy_model::Label::Service("youtube".into()),
        })
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();

    // Add a 2-hour focus block on service:youtube.
    let added = f
        .node
        .add_rule_from_template(Template::FocusSession(FocusSession {
            target: Target::Any(vec![Matcher::Service("youtube".into())]),
            duration_ms: 2 * TimeMs::HOUR as u64,
            from: None,
            terms: Terms::default(),
        }))
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();

    f.platform.clear();
    f.pass(15_000).await;
    f.pass(15_000).await;

    let holds = f.platform.holds();
    assert!(holds.len() >= 2);
    let (_, last_standing) = holds.last().unwrap();
    assert_eq!(last_standing.len(), 1);
    assert_eq!(last_standing[0].rule, added.rule.id);
    assert_eq!(
        last_standing[0].holds_until,
        Some(START.plus(2 * TimeMs::HOUR))
    );
    match &last_standing[0].state {
        DeviceState::BlockDomains { matchers } => {
            assert!(matchers.contains(&Matcher::Domain("youtube.com".into())));
            assert!(matchers.contains(&Matcher::Domain("invidious.example.org".into())));
            // Allow won for youtu.be, so it must be omitted from BlockDomains.
            assert!(!matchers.contains(&Matcher::Domain("youtu.be".into())));
        }
        other => panic!("expected BlockDomains, got {other:?}"),
    }

    // Outcome was recorded once for the whole spell, not once per tick.
    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..EventsQuery::default()
        })
        .await
        .unwrap()
        .events;
    let enforced_network: Vec<_> = receipts
        .iter()
        .filter(|e| {
            e.body.data["kind"] == "enforced"
                && e.body.data["rule"] == added.rule.id.as_str()
                && e.body.data["detail"] == "network"
        })
        .collect();
    assert_eq!(enforced_network.len(), 1);

    // Queue tamper events (id 4 and id 7) and a synthetic unreachable (id 0).
    f.platform.push_hold_tamper(
        4,
        START.plus(60_000),
        "guard: ruleset_changed table altered",
    );
    f.platform
        .push_hold_tamper(7, START.plus(70_000), "guard: service_silent");
    f.pass(15_000).await;
    assert_eq!(f.platform.tamper_acked(), vec![7]);

    // Synthetic id 0 tamper does not invoke tamper_recorded.
    f.platform.clear();
    f.platform
        .push_hold_tamper(0, START.plus(90_000), "guard unreachable");
    f.platform
        .set_hold_outcome(Some(killjoy_platform::Outcome::failed("guard unreachable")));
    f.pass(15_000).await;
    assert!(f.platform.tamper_acked().is_empty());

    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..EventsQuery::default()
        })
        .await
        .unwrap()
        .events;
    assert!(receipts.iter().any(|e| e.body.data["kind"] == "tamper"
        && e.body.data["detail"] == "guard: ruleset_changed table altered"));
    assert!(receipts.iter().any(
        |e| e.body.data["kind"] == "tamper" && e.body.data["detail"] == "guard: service_silent"
    ));
    assert!(receipts
        .iter()
        .any(|e| e.body.data["kind"] == "tamper" && e.body.data["detail"] == "guard unreachable"));
    assert!(receipts.iter().any(|e| e.body.data["kind"] == "unenforced"
        && e.body.data["rule"] == added.rule.id.as_str()
        && e.body.data["detail"] == "failed: guard unreachable"));
}

/// Starts a one-shot HTTP responder that answers every request with the given
/// status, headers and JSON body.
async fn start_fixed_http_responder(
    status: u16,
    extra_headers: &'static str,
    body: &'static str,
) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf).await;
                let resp = format!(
                    "HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}Connection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn rate_limit_and_quota_refusals_never_revoke_or_drop_outbox_events() {
    let rate_limited_url = start_fixed_http_responder(
        429,
        "Retry-After: 5\r\n",
        r#"{"error":{"code":"rate_limited","message":"slow down"}}"#,
    )
    .await;
    let quota_url = start_fixed_http_responder(
        507,
        "",
        r#"{"error":{"code":"quota_exceeded","message":"client storage quota exceeded"}}"#,
    )
    .await;

    let f = fixture();
    // Point the stored account at the 429 relay and reopen so Node initializes its RelayClient.
    {
        let mut st = f.node.state().unwrap();
        st.account.settings.relay = Some(rate_limited_url);
        st.account.save(&st.store).unwrap();
    }
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    node.add_rule(rule(serde_json::json!({
        "kind": "block",
        "name": "No youtube",
        "target": { "any": [{ "app": YOUTUBE }] },
        "action": [{ "do": "block", "close": true }],
    })))
    .await
    .unwrap();

    let before_outbox = node
        .state()
        .unwrap()
        .store
        .take_outbox_batch(100)
        .unwrap()
        .len();
    assert!(before_outbox >= 1);

    let err = node.flush_outbox().await.unwrap_err();
    match &err {
        NodeError::Sync(sync_err) => {
            assert_eq!(
                sync_err.relay_code(),
                Some(killjoy_sync::RelayErrorCode::RateLimited)
            );
            assert_eq!(sync_err.retry_after(), Some(Duration::from_secs(5)));
            assert!(sync_err.is_retryable());
        }
        other => panic!("expected Sync(RateLimited), got {other:?}"),
    }
    // Never treated as revocation, and no outbox event was dropped.
    assert!(!node.state().unwrap().revoked);
    assert_eq!(
        node.state()
            .unwrap()
            .store
            .take_outbox_batch(100)
            .unwrap()
            .len(),
        before_outbox
    );

    // Now point the node at the 507 quota_exceeded relay and reopen.
    {
        let mut st = node.state().unwrap();
        st.account.settings.relay = Some(quota_url);
        st.account.save(&st.store).unwrap();
    }
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    let err = node.flush_outbox().await.unwrap_err();
    match &err {
        NodeError::Sync(sync_err) => {
            assert_eq!(
                sync_err.relay_code(),
                Some(killjoy_sync::RelayErrorCode::QuotaExceeded)
            );
        }
        other => panic!("expected Sync(QuotaExceeded), got {other:?}"),
    }
    assert!(!node.state().unwrap().revoked);
    assert_eq!(
        node.state()
            .unwrap()
            .store
            .take_outbox_batch(100)
            .unwrap()
            .len(),
        before_outbox
    );
}

// ---- Contributions to shared limits ----

/// Another device of this device's person, as if the account had synced it,
/// that can send contributions.
struct OtherDevice {
    identity: killjoy_crypto::Identity,
    state: killjoy_model::StreamId,
    epoch: u32,
    key: killjoy_crypto::EncPublicKey,
    seq: u64,
}

impl OtherDevice {
    fn add(f: &Fixture) -> Self {
        use killjoy_crypto::{sign_payload, Identity};
        use killjoy_model::GrantPayload;

        let identity = Identity::generate();
        let mut st = f.node.state().unwrap();
        let now = st.now();
        let payload = GrantPayload {
            v: killjoy_model::GRANT_VERSION,
            account: st.account.id.clone(),
            client: identity.client_id().clone(),
            sign_key: identity.sign_key().to_b64(),
            enc_key: identity.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: st.account.person.clone(),
            person_key: st.account.person_key().unwrap(),
            streams: crate::account::device_streams(),
            rules: Some(crate::account::device_rule_caps()),
            issue: false,
            issued_at: now,
            expires_at: None,
            issuer: st.me().clone(),
        };
        let stored = killjoy_store::StoredGrant {
            grant: sign_payload(&st.account.identity, &payload),
            registered_at: now,
        };
        st.store
            .put_grants_and_revocations(std::slice::from_ref(&stored), &[])
            .unwrap();
        st.account.add_grants(&[stored]).unwrap();
        st.refresh_facts();
        let state = st.account.stream(StreamClass::State, None);
        let (epoch, key) = st.account.public[&state].clone();
        Self {
            identity,
            state,
            epoch,
            key,
            seq: 1_000,
        }
    }

    /// Delivers this device's contribution, received a millisecond from now
    /// (so each is received after the one before).
    async fn contribute(&mut self, f: &Fixture, rule: &RuleId, window_start: TimeMs, value: f64) {
        f.clock.advance(1);
        let now = f.node.status().await.unwrap().now;
        self.seq = f.node.state().unwrap().take_loopback_seq();
        let body = CoreEvent::Contribution(killjoy_model::Contribution {
            rule: rule.clone(),
            aggregate: 0,
            window_start,
            value,
        })
        .to_body(now);
        let mut envelope = killjoy_crypto::seal_event(
            &self.identity,
            &self.state,
            self.epoch,
            &self.key,
            killjoy_crypto::new_event_id(now),
            Some("contribution"),
            &body,
        )
        .unwrap();
        envelope.seq = Some(self.seq);
        envelope.received = Some(now);
        f.node.receive(vec![envelope]).await.unwrap();
    }
}

/// The contributions this device recorded (those not yet stamped by the
/// relay; the watch sees each as it is recorded), in order, as
/// `(time, value)`.
fn sent_contributions(rx: &mut broadcast::Receiver<WatchMessage>) -> Vec<(TimeMs, f64)> {
    let mut out = Vec::new();
    while let Ok(message) = rx.try_recv() {
        if let WatchMessage::Event { event } = message {
            if event.body.kind == "core/contribution" && event.received.is_none() {
                out.push((
                    event.body.time,
                    event.body.data["value"].as_f64().unwrap_or(f64::NAN),
                ));
            }
        }
    }
    out
}

impl Fixture {
    fn next_change(&self) -> Option<TimeMs> {
        *self.node.inner.next_change.borrow()
    }

    /// Moves the clock to the run loop's next wake-up and ticks, as `run`
    /// does when it sleeps until then.
    async fn wake(&self) -> TimeMs {
        let now = self.clock.now();
        let next = self.next_change().expect("a wake-up is planned");
        assert!(
            next.since(now) <= 15_000,
            "the wake-up {next:?} is within a tick of {now:?}"
        );
        self.clock.advance(next.since(now).max(0));
        self.node.tick().await.expect("tick");
        self.node.flush_outbox().await.expect("flush");
        next
    }

    /// The window start of this device's first contribution to `rule`.
    async fn window_start(&self) -> TimeMs {
        let events = self
            .node
            .query_events(EventsQuery {
                kind: Some("core/contribution".into()),
                ..Default::default()
            })
            .await
            .unwrap()
            .events;
        TimeMs(events[0].body.data["window_start"].as_i64().unwrap())
    }
}

#[tokio::test]
async fn a_growing_count_goes_out_once_a_minute_and_promptly_when_counting_stops() {
    let f = fixture();
    let mut rx = f.node.watch();
    f.youtube_limit(3600).await;
    f.front(YOUTUBE).await;
    f.pass(10 * MINUTE).await;
    let sent = sent_contributions(&mut rx);
    // The first goes out at once, then one a minute while counting.
    assert_eq!(sent.len(), 11, "{sent:?}");
    assert!(sent.windows(2).all(|w| w[1].0.since(w[0].0) == MINUTE));

    // Counting stops a few seconds after the last send: the count goes out
    // five seconds after that send, not a minute.
    f.pass(3_000).await;
    f.front("org.example.notes").await;
    assert!(sent_contributions(&mut rx).is_empty());
    let last = sent.last().unwrap().0;
    assert_eq!(f.next_change(), Some(last.plus(5_000)));
    f.wake().await;
    let sent = sent_contributions(&mut rx);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1, 603.0);

    // Nothing more while nothing is counted.
    f.pass(5 * MINUTE).await;
    assert!(sent_contributions(&mut rx).is_empty());
}

/// Sound that stops while the person is idle keeps counting for the hold,
/// then stops. The node wakes when the hold runs out, so counting stops
/// then and the count goes out as it does when counting stops, not at the
/// next tick or the minute.
#[tokio::test]
async fn counting_stops_and_goes_out_when_a_sound_hold_runs_out() {
    let f = fixture();
    let mut rx = f.node.watch();
    f.youtube_limit(3600).await;
    f.front_with_sound(YOUTUBE, true).await;
    f.signal(ObservationKind::Idle).await;
    f.pass(20_000).await;
    let sent = sent_contributions(&mut rx);
    assert_eq!(sent.len(), 1, "the first count goes out at once: {sent:?}");
    let first = sent[0].0;

    // The sound stops 20 s in; the hold runs out at 50 s, before the
    // minute (60 s) and between two ticks (45 s and 60 s).
    f.front_with_sound(YOUTUBE, false).await;
    let stopped = f.clock.now();
    assert_eq!(f.next_change(), Some(stopped.plus(30_000)));
    f.pass(15_000).await;
    assert_eq!(f.next_change(), Some(stopped.plus(30_000)));
    let woke = f.wake().await;
    assert_eq!(woke, stopped.plus(30_000));
    assert_eq!(sent_contributions(&mut rx), vec![(woke, 50.0)]);
    assert_eq!(woke.since(first), 50_000);

    // Nothing more while nothing is counted.
    f.pass(5 * MINUTE).await;
    assert!(sent_contributions(&mut rx).is_empty());
}

/// Going idle with no sound, and locking, stop counting too, and the count
/// goes out at once when the last send was 5 s or more before.
#[tokio::test]
async fn going_idle_without_sound_or_locking_sends_the_count() {
    for stop in [ObservationKind::Idle, ObservationKind::Locked] {
        let f = fixture();
        let mut rx = f.node.watch();
        f.youtube_limit(3600).await;
        f.front_with_sound(YOUTUBE, false).await;
        f.pass(20_000).await;
        assert_eq!(sent_contributions(&mut rx).len(), 1);
        f.signal(stop.clone()).await;
        let now = f.clock.now();
        assert_eq!(sent_contributions(&mut rx), vec![(now, 20.0)], "{stop:?}");
    }
}

#[tokio::test]
async fn a_device_wakes_when_its_own_count_reaches_a_limit() {
    let f = fixture();
    let start = f.clock.now();
    f.youtube_limit(100).await;
    f.front(YOUTUBE).await;
    f.pass(90_000).await;
    assert!(f.blocked_apps().is_empty());
    // A tick would come at 105 s; the limit is passed at 100 s.
    assert_eq!(f.next_change(), Some(start.plus(100_001)));
    let mut rx = f.node.watch();
    f.wake().await;
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_string()]);
    let sent = sent_contributions(&mut rx);
    assert_eq!(sent.len(), 1, "the crossing goes out at once");
    assert!(sent[0].1 > 100.0);
}

#[tokio::test]
async fn another_devices_count_near_the_limit_brings_this_devices_send_forward() {
    let f = fixture();
    let mut other = OtherDevice::add(&f);
    let rule = f.youtube_limit(600).await.rule.id;
    f.front(YOUTUBE).await;
    f.pass(MINUTE).await;
    let window = f.window_start().await;
    f.pass(20_000).await;
    let mut rx = f.node.watch();

    // Far from the limit, the other device's count changes nothing.
    other.contribute(&f, &rule, window, 100.0).await;
    assert!(sent_contributions(&mut rx).is_empty());

    // With 450 counted there, 70 s are left: a share is 35 s, and this
    // device has 20 s unsent; it wakes when it reaches the share, so the
    // other device hears before the total can pass the limit.
    other.contribute(&f, &rule, window, 450.0).await;
    assert!(sent_contributions(&mut rx).is_empty());
    // u + x = (H - x) / 2 with u = 20 and H = 70: x = 10 s.
    let woke = f.wake().await;
    assert_eq!(woke, START.plus(90_000));
    let sent = sent_contributions(&mut rx);
    assert_eq!(sent, vec![(woke, 90.0)]);

    // With 505 counted there, 5 s are left: the next five seconds go out
    // when they are counted (the floor of a step), and the crossing a
    // millisecond later, when this device blocks.
    other.contribute(&f, &rule, window, 505.0).await;
    let woke = f.wake().await;
    assert_eq!(woke, START.plus(95_000));
    assert_eq!(sent_contributions(&mut rx), vec![(woke, 95.0)]);
    assert!(f.blocked_apps().is_empty());
    let woke = f.wake().await;
    assert_eq!(woke, START.plus(95_001));
    assert_eq!(sent_contributions(&mut rx), vec![(woke, 95.001)]);
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_string()]);
}

/// The run loop sleeps until the next tick or the next planned wake-up. An
/// evaluation outside the loop can bring that wake-up forward: here the
/// other device's count arrives from the relay while this device counts,
/// leaving 5 s of the limit. The loop must wake for the new plan, not sleep
/// out the tick it planned before; that slept up to 15 s past a shared
/// limit (`killjoy-node-e2e`, "one shared limit of 8 seconds").
#[tokio::test]
async fn the_run_loop_wakes_for_a_wake_up_brought_forward_while_it_sleeps() {
    let f = fixture();
    let mut other = OtherDevice::add(&f);
    let rule = f.youtube_limit(600).await.rule.id;
    let node = f.node.clone();
    let handle = tokio::spawn(async move { node.run().await });
    // YouTube comes to the front through the platform, as on a device.
    // Far from the limit the loop plans to sleep a whole tick.
    let in_front = || {
        f.node
            .state()
            .unwrap()
            .foreground
            .as_ref()
            .and_then(|fg| fg.app.clone())
            == Some(YOUTUBE.to_string())
    };
    for _ in 0..100 {
        if in_front() {
            break;
        }
        f.platform
            .push(FakePlatform::foreground(f.clock.now(), YOUTUBE));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(in_front());
    let window = f.window_start().await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    // The other device has counted 595 of 600 s. This device crosses the
    // limit 5 s on.
    other.contribute(&f, &rule, window, 595.0).await;
    f.clock.advance(5_001);
    let mut blocked = false;
    for _ in 0..100 {
        if f.blocked_apps() == vec![YOUTUBE.to_string()] {
            blocked = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    f.node.shutdown();
    handle.await.unwrap().unwrap();
    assert!(blocked, "the loop slept through the limit");
}

#[tokio::test]
async fn a_contribution_replaced_before_it_was_sent_leaves_the_engine() {
    let f = fixture();
    f.youtube_limit(3600).await;
    f.front(YOUTUBE).await;
    let held = |f: &Fixture| {
        let st = f.node.state().unwrap();
        st.engine.snapshot()["events"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["body"]["type"] == "core/contribution")
            .count()
    };
    // Ten minutes without reaching the relay: ten contributions recorded,
    // each replacing the one before.
    for _ in 0..40 {
        f.clock.advance(15_000);
        f.node.tick().await.unwrap();
    }
    assert_eq!(held(&f), 1);
    let pending = f
        .node
        .state()
        .unwrap()
        .store
        .pending_outbox_count()
        .unwrap();
    f.node.flush_outbox().await.unwrap();
    assert_eq!(held(&f), 1);
    // Only the latest of them was sent.
    let contributions = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/contribution".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(contributions.len(), 1);
    assert!(pending < 40, "{pending} events were waiting");
}

#[tokio::test]
async fn a_local_site_budget_wakes_at_the_limit_without_navigation_or_contributions() {
    let f = fixture();
    f.node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "Brief YouTube visit",
            "target": { "any": [{ "service": "youtube" }] },
            "when": { "aggregate": { "source": "target_seconds", "window": "day",
                                     "scope": "local", "cmp": "at_least", "value": 4 } },
            "action": [{ "do": "block", "close": true }],
        })))
        .await
        .unwrap();
    let mut events = f.node.watch();
    f.front(YOUTUBE).await;
    let deadline = f.clock.now().plus(4_000);
    assert_eq!(f.next_change(), Some(deadline));
    f.pass(1_000).await;
    assert_eq!(f.next_change(), Some(deadline));
    assert!(f.blocked_apps().is_empty());
    f.wake().await;
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_string()]);
    assert!(sent_contributions(&mut events).is_empty());
}

#[tokio::test]
async fn coming_to_the_front_plans_the_wake_at_the_limit() {
    let f = fixture();
    f.youtube_limit(10).await;
    f.front(YOUTUBE).await;
    // The interval has no length yet, but it will count: wake when the
    // limit is passed, not at the next tick.
    let start = f.clock.now();
    assert_eq!(f.next_change(), Some(start.plus(10_001)));
    f.wake().await;
    assert_eq!(f.blocked_apps(), vec![YOUTUBE.to_string()]);

    // Something the rule doesn't count plans nothing of the sort.
    let g = fixture();
    g.youtube_limit(10).await;
    g.front("org.example.notes").await;
    assert!(g
        .next_change()
        .is_none_or(|t| t.since(g.clock.now()) > 15_000));
}

// ---- Cancelling a waiting pairing ----

/// A relay that knows only the pairing mailbox and the time, each side
/// written once as the real one does, or that answers every request with a
/// server error while `down`.
#[derive(Clone, Default)]
struct Mailbox {
    sides: Arc<std::sync::Mutex<BTreeMap<String, String>>>,
    down: Arc<std::sync::atomic::AtomicBool>,
}

impl Mailbox {
    async fn start() -> (Self, String) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mailbox = Mailbox::default();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let served = mailbox.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let mailbox = served.clone();
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    // Read the head, then as much body as it announces.
                    let (head, body) = loop {
                        let Ok(n) = stream.read(&mut buf).await else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        raw.extend_from_slice(&buf[..n]);
                        let text = String::from_utf8_lossy(&raw).to_string();
                        if let Some(at) = text.find("\r\n\r\n") {
                            let head = text[..at].to_string();
                            let length = head
                                .lines()
                                .find_map(|l| {
                                    let l = l.to_ascii_lowercase();
                                    l.strip_prefix("content-length:")
                                        .and_then(|v| v.trim().parse::<usize>().ok())
                                })
                                .unwrap_or(0);
                            if raw.len() >= at + 4 + length {
                                break (head, text[at + 4..at + 4 + length].to_string());
                            }
                        }
                    };
                    let (status, reply) = mailbox.answer(&head, &body);
                    let resp = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                        reply.len()
                    );
                    let _ = stream.write_all(resp.as_bytes()).await;
                });
            }
        });
        (mailbox, format!("http://{addr}"))
    }

    fn answer(&self, head: &str, body: &str) -> (u16, String) {
        let error = |code: &str| format!(r#"{{"error":{{"code":"{code}","message":"{code}"}}}}"#);
        if self.down.load(std::sync::atomic::Ordering::SeqCst) {
            return (500, error("internal"));
        }
        let mut words = head.split_whitespace();
        let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or(""));
        if path == "/v1/time" {
            return (
                200,
                format!(r#"{{"now":{}}}"#, killjoy_platform::now_ms().0),
            );
        }
        let Some(side) = path.strip_prefix("/v1/pairings/") else {
            return (404, error("not_found"));
        };
        let mut sides = self.sides.lock().unwrap();
        match method {
            "GET" => match sides.get(side) {
                Some(sealed) => (200, format!(r#"{{"box":"{sealed}"}}"#)),
                None => (404, error("not_found")),
            },
            "PUT" => {
                let sealed = serde_json::from_str::<serde_json::Value>(body).unwrap()["box"]
                    .as_str()
                    .unwrap()
                    .to_string();
                match sides.get(side) {
                    Some(old) if *old != sealed => (409, error("conflict")),
                    _ => {
                        sides.insert(side.to_string(), sealed);
                        (200, "{}".into())
                    }
                }
            }
            _ => (404, error("not_found")),
        }
    }

    fn get(&self, mailbox: &str, side: &str) -> Option<String> {
        self.sides
            .lock()
            .unwrap()
            .get(&format!("{mailbox}/{side}"))
            .cloned()
    }

    fn put(&self, mailbox: &str, side: &str, sealed: String) {
        self.sides
            .lock()
            .unwrap()
            .insert(format!("{mailbox}/{side}"), sealed);
    }
}

fn start(relay: &str) -> StartPairing {
    StartPairing {
        relay: relay.into(),
        device_name: "phone".into(),
    }
}

#[tokio::test]
async fn cancelling_a_waiting_pairing_closes_its_mailbox_and_lets_another_start() {
    let (mailbox, relay) = Mailbox::start().await;
    let f = fixture();
    let started = f.node.start_pairing(start(&relay)).await.unwrap();
    assert!(matches!(
        f.node.start_pairing(start(&relay)).await,
        Err(NodeError::Conflict(_))
    ));

    let cancelled = f.node.cancel_pairing().await.unwrap();
    assert_eq!(cancelled.code, started.code);
    assert!(cancelled.withdrawn);
    // The side an existing device would answer in now says so.
    let secret = killjoy_crypto::PairingSecret::from_code(&started.code).unwrap();
    let closed = mailbox.get(&secret.id(), "response").expect("closed");
    assert!(secret.is_withdrawn_pairing(&closed));
    // Nothing is left: no pairing, no account, the same identity.
    tokio::task::yield_now().await;
    assert!(matches!(
        f.node.pairing_state().await,
        Err(NodeError::NotFound(_))
    ));
    let status = f.node.status().await.unwrap();
    assert!(status.account.is_none());
    assert!(matches!(
        f.node.cancel_pairing().await,
        Err(NodeError::NotFound(_))
    ));

    // Another pairing can start, and its state isn't touched by the old one.
    let again = f.node.start_pairing(start(&relay)).await.unwrap();
    assert_ne!(again.code, started.code);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert!(matches!(
        f.node.pairing_state().await.unwrap(),
        PairingState::Waiting { code, .. } if code == again.code
    ));
    f.node.cancel_pairing().await.unwrap();
}

#[tokio::test]
async fn cancelling_while_the_relay_is_unreachable_stops_all_the_same() {
    let (mailbox, relay) = Mailbox::start().await;
    let f = fixture();
    f.node.start_pairing(start(&relay)).await.unwrap();
    mailbox
        .down
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let cancelled = f.node.cancel_pairing().await.unwrap();
    assert!(!cancelled.withdrawn, "the relay wasn't told");
    assert!(matches!(
        f.node.pairing_state().await,
        Err(NodeError::NotFound(_))
    ));
    mailbox
        .down
        .store(false, std::sync::atomic::Ordering::SeqCst);
    f.node.start_pairing(start(&relay)).await.unwrap();
}

#[tokio::test]
async fn a_pairing_already_answered_is_not_cancelled() {
    let (mailbox, relay) = Mailbox::start().await;
    let f = fixture();
    let started = f.node.start_pairing(start(&relay)).await.unwrap();
    let secret = killjoy_crypto::PairingSecret::from_code(&started.code).unwrap();
    // Another device answered (here with something this one can't use).
    mailbox.put(&secret.id(), "response", secret.seal_withdrawn_admission());
    assert!(matches!(
        f.node.cancel_pairing().await,
        Err(NodeError::Conflict(_))
    ));
}

#[tokio::test]
async fn cancelling_a_wait_to_be_admitted_as_a_person_closes_the_grant_mailbox() {
    let (mailbox, relay) = Mailbox::start().await;
    let root = killjoy_crypto::Identity::generate();
    let secret = killjoy_crypto::PairingSecret::generate();
    let invite = killjoy_model::PersonInvite {
        relay: relay.clone(),
        account: killjoy_model::AccountId::new_unchecked("a_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
        roots: vec![root.sign_key().to_b64()],
        account_secret: "A".repeat(43),
        issuer: root.client_id().clone(),
    };
    mailbox.put(&secret.invite_id(), "request", secret.seal_invite(&invite));
    let f = fixture();
    let code = secret.code().to_string();
    f.node
        .join_as_person(JoinAsPerson {
            relay: relay.clone(),
            code: code.clone(),
            device_name: "new phone".into(),
        })
        .await
        .unwrap();
    let cancelled = f.node.cancel_pairing().await.unwrap();
    assert_eq!(cancelled.code, code);
    assert!(cancelled.withdrawn);
    // The root would find the grant mailbox closed and refuse to admit.
    let closed = mailbox
        .get(&secret.invite_grant_id(), "request")
        .expect("closed");
    assert!(secret.is_withdrawn_admission(&closed));
    assert!(f.node.status().await.unwrap().account.is_none());
}

/// Each admission makes a new person, and no device takes a second grant
/// that gives a client another person. So a phone whose join failed after
/// it was admitted (say, refused on the cut-off) would, on its next try
/// with the same key, believe it is the new person while the account holds
/// it as the first. Every answer is made with a key of its own.
#[tokio::test]
async fn each_answer_to_an_invitation_is_made_with_a_new_key() {
    let (mailbox, relay) = Mailbox::start().await;
    let root = killjoy_crypto::Identity::generate();
    let f = fixture();
    let standalone = f.node.state().unwrap().me().clone();
    let mut answered = Vec::new();
    for _ in 0..2 {
        let secret = killjoy_crypto::PairingSecret::generate();
        let invite = killjoy_model::PersonInvite {
            relay: relay.clone(),
            account: killjoy_model::AccountId::new_unchecked("a_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            roots: vec![root.sign_key().to_b64()],
            account_secret: "A".repeat(43),
            issuer: root.client_id().clone(),
        };
        mailbox.put(&secret.invite_id(), "request", secret.seal_invite(&invite));
        f.node
            .join_as_person(JoinAsPerson {
                relay: relay.clone(),
                code: secret.code().to_string(),
                device_name: "new phone".into(),
            })
            .await
            .unwrap();
        let sealed = mailbox
            .get(&secret.invite_id(), "response")
            .expect("answered");
        let answer = secret.open_answer(&sealed).unwrap();
        // Read as a grant with a placeholder for the root's signature,
        // which parsing doesn't check.
        let grant = format!(
            "{}.{}.{}",
            answer.payload,
            "A".repeat(86),
            answer.person_sig
        );
        let account = killjoy_model::AccountId::new_unchecked("a_aaaaaaaaaaaaaaaaaaaaaaaaaa");
        let signed =
            killjoy_crypto::Signed::<killjoy_model::GrantPayload>::parse(&grant, &account).unwrap();
        answered.push(signed.payload.client);
        f.node.cancel_pairing().await.unwrap();
    }
    assert_ne!(answered[0], answered[1]);
    assert!(!answered.contains(&standalone));
}

#[tokio::test]
async fn a_root_withdraws_an_invitation_and_nobody_can_join_on_it() {
    let (mailbox, relay) = Mailbox::start().await;
    let root = root_on(&relay);
    let invited = root.node.invite_person().await.unwrap();
    let withdrawn = root.node.withdraw_invitation(&invited.code).await.unwrap();
    assert!(withdrawn.withdrawn);
    let secret = killjoy_crypto::PairingSecret::from_code(&invited.code).unwrap();
    let closed = mailbox
        .get(&secret.invite_grant_id(), "request")
        .expect("closed");
    assert!(secret.is_withdrawn_admission(&closed));
    // Withdrawing again is as good.
    assert!(
        root.node
            .withdraw_invitation(&invited.code)
            .await
            .unwrap()
            .withdrawn
    );

    // A phone that tries the code is told, and answers nothing.
    let joiner = fixture();
    let refused = joiner
        .node
        .join_as_person(JoinAsPerson {
            relay: relay.clone(),
            code: invited.code.clone(),
            device_name: "their phone".into(),
        })
        .await;
    assert!(
        matches!(&refused, Err(NodeError::Conflict(m)) if m.contains("withdrawn")),
        "{refused:?}"
    );
    assert!(mailbox.get(&secret.invite_id(), "response").is_none());
    assert!(joiner.node.status().await.unwrap().account.is_none());
}

/// A root standing by to admit a person through the fake relay at `relay`:
/// the fixture's standalone account is a root's, pointed at that relay.
fn root_on(relay: &str) -> Fixture {
    let f = fixture();
    let (identity, account) = {
        let st = f.node.state().unwrap();
        (st.account.identity.clone(), st.account.id.clone())
    };
    let client = RelayClient::new(relay, Arc::new(identity)).unwrap();
    *lock(&f.node.inner.relay).unwrap() = Some((client, account));
    f
}

/// What a new person's device would answer the invitation `secret` with,
/// after `change` has had its way with the payload. The person key signs
/// it, as `join_as_person` would.
fn answer_invitation(
    f: &Fixture,
    mailbox: &Mailbox,
    secret: &killjoy_crypto::PairingSecret,
    person_key: &killjoy_crypto::PersonKey,
    change: impl FnOnce(&mut killjoy_model::GrantPayload),
) {
    let (account, issuer, now) = {
        let st = f.node.state().unwrap();
        (st.account.id.clone(), st.me().clone(), st.now())
    };
    let identity = killjoy_crypto::Identity::generate();
    let mut payload =
        crate::account::first_device_grant(&identity, &account, person_key, &issuer, now);
    change(&mut payload);
    let payload_b64 = encode_payload(&payload);
    let answer = killjoy_model::PersonAnswer {
        name: "their phone".into(),
        person_sig: person_key.sign_grant(&payload_b64),
        payload: payload_b64,
    };
    mailbox.put(&secret.invite_id(), "response", secret.seal_answer(&answer));
}

/// The fake relay has no grant routes, so a refusal that came from the
/// relay rather than from the root's own checks would be `NotFound`.
fn refused_as_not_a_new_person(result: Result<PairingAccepted>) {
    match result {
        Err(NodeError::BadRequest(message)) => assert!(
            message.contains("doesn't ask for a new person's first device"),
            "{message}"
        ),
        other => panic!("expected the root to refuse the answer, got {other:?}"),
    }
}

/// A change that makes an answer ask for less.
type Weaken = Box<dyn FnOnce(&mut killjoy_model::GrantPayload)>;

#[tokio::test]
async fn a_root_refuses_to_admit_a_person_asking_for_less_than_a_full_device() {
    let (mailbox, relay) = Mailbox::start().await;
    let f = root_on(&relay);
    // A grant with fewer than every right can't let its device link others
    // (the grant format refuses that), so each lesser answer also drops
    // `issue`, as an honest one would.
    let weakened: Vec<(&str, Weaken)> = vec![
        ("may not link devices", Box::new(|p| p.issue = false)),
        (
            "expires",
            Box::new(|p| p.expires_at = Some(p.issued_at.plus(MINUTE))),
        ),
        (
            "may only add blocks that retire within a day",
            Box::new(|p| {
                p.issue = false;
                let rules = p.rules.as_mut().unwrap();
                rules.add_block.as_mut().unwrap().max_retire_ms = Some(86_400_000);
            }),
        ),
        (
            "may not add allows",
            Box::new(|p| {
                p.issue = false;
                p.rules.as_mut().unwrap().add_allow = false;
            }),
        ),
        (
            "may only read",
            Box::new(|p| {
                p.issue = false;
                for ops in p.streams.values_mut() {
                    ops.retain(|op| *op == killjoy_model::StreamOp::Read);
                }
            }),
        ),
    ];
    for (what, change) in weakened {
        let secret = killjoy_crypto::PairingSecret::generate();
        let person_key = killjoy_crypto::PersonKey::generate();
        answer_invitation(&f, &mailbox, &secret, &person_key, change);
        let result = f
            .node
            .admit_person(AdmitPerson {
                code: secret.code().to_string(),
            })
            .await;
        eprintln!("an answer that {what}:");
        refused_as_not_a_new_person(result);
        // Nothing was answered: the new device is left waiting.
        assert!(mailbox.get(&secret.invite_grant_id(), "request").is_none());
    }
}

#[tokio::test]
async fn a_root_refuses_to_admit_an_answer_naming_its_own_person() {
    let (mailbox, relay) = Mailbox::start().await;
    let f = root_on(&relay);

    // An answer can name a person only under that person's key, and the
    // root's person key was erased once it signed the root's grant. So
    // claiming the root's person with another key fails the person
    // signature check.
    let secret = killjoy_crypto::PairingSecret::generate();
    let root_person = f.node.state().unwrap().account.person.clone();
    answer_invitation(
        &f,
        &mailbox,
        &secret,
        &killjoy_crypto::PersonKey::generate(),
        |p| p.person = root_person,
    );
    let result = f
        .node
        .admit_person(AdmitPerson {
            code: secret.code().to_string(),
        })
        .await;
    assert!(
        !matches!(result, Ok(_) | Err(NodeError::NotFound(_))),
        "{result:?}"
    );
    assert!(mailbox.get(&secret.invite_grant_id(), "request").is_none());

    // And were that key still about, the root refuses all the same: a new
    // person is never the root's own. (Stand the root in that person's
    // shoes by giving it the answering key's person.)
    let secret = killjoy_crypto::PairingSecret::generate();
    let person_key = killjoy_crypto::PersonKey::generate();
    answer_invitation(&f, &mailbox, &secret, &person_key, |_| {});
    f.node.state().unwrap().account.person = person_key.person_id();
    let result = f
        .node
        .admit_person(AdmitPerson {
            code: secret.code().to_string(),
        })
        .await;
    refused_as_not_a_new_person(result);
    assert!(mailbox.get(&secret.invite_grant_id(), "request").is_none());
}

/// Decision G: a rule another person makes about this device's person
/// counts only once a device of this person accepts it.
#[tokio::test]
async fn a_rule_about_this_person_counts_once_accepted_here() {
    use killjoy_crypto::{sign_grant, Identity, PersonKey};
    use killjoy_model::{Decoded, GrantPayload, Rule, RuleKind};

    let f = fixture();
    let youtube_allowed = || async {
        f.node
            .decide(DecideQuery {
                app: Some(YOUTUBE.into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    };
    let partner_key = PersonKey::generate();
    let partner_phone = Identity::generate();
    let rule = {
        let mut st = f.node.state().unwrap();
        // The root admits the partner's first device, with their signature.
        let grant = sign_grant(
            &st.account.identity,
            &GrantPayload {
                v: killjoy_model::GRANT_VERSION,
                account: st.account.id.clone(),
                client: partner_phone.client_id().clone(),
                sign_key: partner_phone.sign_key().to_b64(),
                enc_key: partner_phone.enc_key().to_b64(),
                kind: ClientKind::Device,
                person: partner_key.person_id(),
                person_key: Some(partner_key.public_key().to_b64()),
                streams: device_streams(),
                rules: Some(device_rule_caps()),
                issue: true,
                issued_at: START,
                expires_at: None,
                issuer: st.me().clone(),
            },
            Some(&partner_key),
        );
        st.account
            .add_grants(&[killjoy_store::StoredGrant {
                grant,
                registered_at: START,
            }])
            .unwrap();
        st.refresh_facts();
        // The partner blocks YouTube for this device's person.
        let rule = Rule {
            id: RuleId::new_unchecked("r_partnerruleaaaaaaaaaaaaaaa"),
            kind: RuleKind::Block,
            owner: partner_key.person_id(),
            subject: st.account.person.clone(),
            name: "No YouTube".into(),
            target: Target::Any(vec![Matcher::Service("youtube".into())]),
            when: killjoy_model::Condition::Always,
            unless: None,
            action: vec![Action::Block { close: true }],
            time: Default::default(),
            on_silence: Default::default(),
            min_version: 1,
            retire: Default::default(),
        };
        let event = Decoded {
            id: EventId::new_unchecked("01JPARTNERRSE0000000000000"),
            stream: st.account.stream(StreamClass::Rules, None),
            sender: partner_phone.client_id().clone(),
            seq: Some(900),
            received: Some(START.plus(MINUTE)),
            body: CoreEvent::Rule(rule.clone()).to_body(START),
        };
        st.store.put_event(&event, None).unwrap();
        st.after_store(&event, false);
        rule
    };
    f.node.evaluate().await.unwrap();
    assert!(youtube_allowed().await);
    let listed = f.node.rules().await.unwrap();
    let waiting = listed.rules.iter().find(|r| r.rule.id == rule.id).unwrap();
    assert!(waiting.awaiting_acceptance);
    assert!(!waiting.in_force);

    let accepted = f.node.accept_rule(rule.id.clone()).await.unwrap();
    assert_eq!(accepted.rule_event.as_str(), "01JPARTNERRSE0000000000000");
    assert!(!youtube_allowed().await);
    let listed = f.node.rules().await.unwrap();
    let now_counts = listed.rules.iter().find(|r| r.rule.id == rule.id).unwrap();
    assert!(!now_counts.awaiting_acceptance);
    assert!(now_counts.accepted.is_some());
    assert!(now_counts.in_force);

    // Nothing is left to accept, and only the partner can retire it.
    assert!(matches!(
        f.node.accept_rule(rule.id.clone()).await,
        Err(NodeError::NotFound(_))
    ));
    assert!(matches!(
        f.node.retire_rule(rule.id.clone()).await,
        Err(NodeError::Forbidden(_))
    ));
    // A rule of this person's own needs no acceptance.
    let own = f.youtube_limit(60).await;
    assert!(matches!(
        f.node.accept_rule(own.rule.id).await,
        Err(NodeError::NotFound(_))
    ));
}

// ---- keeping time with a relay, with no account ----------------------------

/// A relay that answers `GET /v1/time` with `now()` and records each request
/// it receives, whole.
async fn start_time_relay(
    now: impl Fn() -> TimeMs + Send + Sync + 'static,
) -> (String, Arc<std::sync::Mutex<Vec<String>>>) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let seen = requests.clone();
    let now = Arc::new(now);
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let seen = seen.clone();
            let now = now.clone();
            tokio::spawn(async move {
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                seen.lock()
                    .unwrap()
                    .push(String::from_utf8_lossy(&buf[..n]).into_owned());
                let body = format!(r#"{{"now":{}}}"#, now().0);
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    (format!("http://{addr}"), requests)
}

impl Fixture {
    /// Measures the time relay's clock once, as the sync loop does.
    async fn keep_time_once(node: &Node) {
        let client = node.clock_client().unwrap().expect("a time relay");
        node.estimate_clock(&client).await.expect("measure");
    }

    async fn rule_state(node: &Node, rule: &RuleId) -> RuleState {
        node.rules()
            .await
            .unwrap()
            .rules
            .into_iter()
            .find(|r| &r.rule.id == rule)
            .expect("the rule")
    }

    async fn used(node: &Node, from: TimeMs, to: TimeMs) -> u64 {
        node.usage_summary(UsageSummaryQuery {
            from,
            to,
            group_by: GroupBy::Service,
            active: false,
        })
        .await
        .unwrap()
        .total_seconds
    }
}

/// Off by default: a standalone device that reboots resumes from its saved
/// time as before and says how far behind it is. Turned on, one measurement
/// makes the lost time up, and the relay saw nothing but a request for the
/// time.
#[tokio::test]
async fn a_standalone_device_keeps_time_with_a_relay_only_when_turned_on() {
    let f = fixture();
    f.youtube_limit(60 * 60).await;
    f.pass(MINUTE).await;
    let before = f.node.status().await.unwrap();
    assert_eq!(before.clock.ahead_ms, 0);
    assert!(!before.clock.corrected);
    assert_eq!(before.clock.time_relay, None);
    drop(f.node);

    f.clock.set_wall(f.clock.now().plus(8 * TimeMs::HOUR));
    f.clock.reboot();
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    let status = node.status().await.unwrap();
    assert_eq!(status.now, before.now);
    assert_eq!(status.clock.ahead_ms, 8 * TimeMs::HOUR);
    assert!(!status.clock.corrected);
    assert!(node.clock_client().unwrap().is_none());

    let clock = f.clock.clone();
    let (url, requests) = start_time_relay(move || clock.now()).await;
    let set = node.set_time_relay(Some(format!(" {url} "))).await.unwrap();
    assert_eq!(set.time_relay.as_deref(), Some(url.as_str()));
    assert!(set.corrected);
    Fixture::keep_time_once(&node).await;
    let status = node.status().await.unwrap();
    assert!(status.clock.ahead_ms.abs() < 1000, "{status:?}");
    assert!(status.clock.measured_at.is_some());
    assert!(status.account.is_none());

    // One plain request for the time: no signature, no device or account.
    let requests = requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 1);
    let request = requests[0].to_ascii_lowercase();
    assert!(request.starts_with("get /v1/time "), "{request}");
    let device = node.device().unwrap();
    let account = node.state().unwrap().account.id.clone();
    for secret in [
        "authorization",
        "signature",
        device.as_str(),
        account.as_str(),
        "test device",
    ] {
        assert!(!request.contains(&secret.to_ascii_lowercase()), "{request}");
    }

    // The choice outlives a restart, and turning it off stops it.
    drop(node);
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    assert!(node.status().await.unwrap().clock.corrected);
    let off = node.set_time_relay(None).await.unwrap();
    assert!(!off.corrected);
    drop(node);
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    assert!(node.clock_client().unwrap().is_none());
    assert!(node
        .set_time_relay(Some("ftp://nowhere".into()))
        .await
        .is_err());
}

/// A measurement after a long time off moves the estimate hours ahead at
/// once. Everything the rules depend on follows: a schedule entered while
/// off is in force, one left while off is not, the day's count starts over
/// at the day boundary, and a wait that ended while off has ended. Nothing
/// is counted for the time off, and nothing counted before is counted again.
#[tokio::test]
async fn a_measurement_after_time_off_skips_nothing_and_counts_nothing_twice() {
    let f = fixture();
    let clock = f.clock.clone();
    let (url, _) = start_time_relay(move || clock.now()).await;
    let limit = f.youtube_limit(60 * 60).await.rule.id;
    let bedtime = f
        .node
        .add_rule_from_template(Template::Bedtime(Bedtime {
            start: 22 * 60,
            end: 6 * 60,
            days: Vec::new(),
            allow: Vec::new(),
            terms: Terms::default(),
        }))
        .await
        .unwrap()
        .rule
        .id;
    // A rule retired at 10:00 on a day's delay: it ends at 10:00 tomorrow.
    let retiring = f.youtube_limit(10 * 60 * 60).await.rule.id;
    f.node.retire_rule(retiring.clone()).await.unwrap();
    f.node.flush_outbox().await.unwrap();
    f.node.set_time_relay(Some(url)).await.unwrap();

    // 10:00 to 10:45: three quarters of an hour of YouTube, then the device
    // switches off with it in front.
    f.front(YOUTUBE).await;
    f.pass(45 * MINUTE).await;
    let day1 = START.minus(6 * TimeMs::HOUR); // 04:00, the day's start
    assert_eq!(
        Fixture::used(&f.node, day1, START.plus(TimeMs::DAY)).await,
        45 * 60
    );
    drop(f.node);

    // Off until 23:00.
    f.clock.set_wall(START.plus(13 * TimeMs::HOUR));
    f.clock.reboot();
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    assert!(!Fixture::rule_state(&node, &bedtime).await.in_force);
    Fixture::keep_time_once(&node).await;
    node.tick().await.unwrap();
    let status = node.status().await.unwrap();
    assert!(status.clock.ahead_ms.abs() < 1000, "{status:?}");
    assert!(Fixture::rule_state(&node, &bedtime).await.in_force);
    let progress = Fixture::rule_state(&node, &limit).await.progress.unwrap();
    assert_eq!(progress.value, (45 * 60) as f64);
    assert!(Fixture::rule_state(&node, &retiring)
        .await
        .retired
        .is_none());
    node.tick().await.unwrap();
    drop(node);

    // Off overnight until 10:30: past 04:00, 06:00 and the wait's end.
    f.clock.set_wall(START.plus(TimeMs::DAY + 30 * MINUTE));
    f.clock.reboot();
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    Fixture::keep_time_once(&node).await;
    node.tick().await.unwrap();
    assert!(!Fixture::rule_state(&node, &bedtime).await.in_force);
    let progress = Fixture::rule_state(&node, &limit).await.progress.unwrap();
    assert_eq!(progress.value, 0.0);
    assert!(Fixture::rule_state(&node, &retiring)
        .await
        .retired
        .is_some());

    // Twenty minutes today count once, today; yesterday keeps its 45.
    let at = node.status().await.unwrap().now;
    node.observe(FakePlatform::foreground(at, YOUTUBE))
        .await
        .unwrap();
    for _ in 0..80 {
        f.clock.advance(15_000);
        node.tick().await.unwrap();
    }
    let progress = Fixture::rule_state(&node, &limit).await.progress.unwrap();
    assert_eq!(progress.value, (20 * 60) as f64);
    let day2 = day1.plus(TimeMs::DAY);
    assert_eq!(Fixture::used(&node, day1, day2).await, 45 * 60);
    assert_eq!(
        Fixture::used(&node, day2, day2.plus(TimeMs::DAY)).await,
        20 * 60
    );
}

/// Setting the device's clock ahead before a restart, with an honest time
/// relay: the relay answers the true time, so no wait ends early and no
/// schedule starts or ends early.
#[tokio::test]
async fn setting_the_clock_ahead_gains_nothing_with_a_time_relay() {
    let f = fixture();
    use std::sync::atomic::{AtomicI64, Ordering};
    let truth = Arc::new(AtomicI64::new(START.0));
    let relay_truth = truth.clone();
    let (url, _) = start_time_relay(move || TimeMs(relay_truth.load(Ordering::SeqCst))).await;
    let retiring = f.youtube_limit(60 * 60).await.rule.id;
    f.node.retire_rule(retiring.clone()).await.unwrap();
    f.node.set_time_relay(Some(url)).await.unwrap();
    f.pass(MINUTE).await;
    truth.fetch_add(MINUTE, Ordering::SeqCst);

    // Running: the clock set two days ahead, which the node notices.
    f.clock.set_wall(START.plus(2 * TimeMs::DAY));
    f.pass(MINUTE).await;
    truth.fetch_add(MINUTE, Ordering::SeqCst);
    Fixture::keep_time_once(&f.node).await;
    assert!(Fixture::rule_state(&f.node, &retiring)
        .await
        .retired
        .is_none());
    drop(f.node);

    // Off an hour, with the clock set a week ahead, then a restart.
    f.clock.set_wall(START.plus(7 * TimeMs::DAY));
    truth.fetch_add(TimeMs::HOUR, Ordering::SeqCst);
    f.clock.reboot();
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    Fixture::keep_time_once(&node).await;
    node.tick().await.unwrap();
    let now = node.status().await.unwrap().now;
    assert!(
        now.since(TimeMs(truth.load(Ordering::SeqCst))).abs() < 1000,
        "{now:?}"
    );
    assert!(Fixture::rule_state(&node, &retiring)
        .await
        .retired
        .is_none());
}

/// A device with no block has nothing to protect, so it takes the relay's
/// time whole, wherever its estimate started.
#[tokio::test]
async fn a_device_with_no_block_takes_the_relays_time_whole() {
    let f = fixture();
    let (url, _) = start_time_relay(|| START.plus(3 * TimeMs::DAY)).await;
    f.node.set_time_relay(Some(url)).await.unwrap();
    Fixture::keep_time_once(&f.node).await;
    let now = f.node.status().await.unwrap().now;
    assert!(now.since(START.plus(3 * TimeMs::DAY)).abs() < 1000);
}

/// The run loop measures the time relay as soon as it starts.
#[tokio::test]
async fn the_run_loop_keeps_time_with_the_relay() {
    let f = fixture();
    let (url, requests) = start_time_relay(|| START.plus(TimeMs::HOUR)).await;
    f.node.set_time_relay(Some(url)).await.unwrap();
    let node = f.node.clone();
    let handle = tokio::spawn(async move { node.run().await });
    let mut measured = false;
    for _ in 0..100 {
        if f.node.status().await.unwrap().clock.measured_at.is_some() {
            measured = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f.node.shutdown();
    handle.await.unwrap().unwrap();
    assert!(measured);
    assert!(!requests.lock().unwrap().is_empty());
    assert!(f.node.status().await.unwrap().now >= START.plus(TimeMs::HOUR));
}

// ---- keeping time with the system's network time, with no account ---------

/// A device with no account and no time relay measures the time the system
/// has itself fetched from the network, where it has one: the time it was
/// off is made up without asking any server, and the status says the clock
/// is corrected.
#[tokio::test]
async fn a_standalone_device_makes_up_time_off_from_the_systems_network_time() {
    let f = fixture();
    f.youtube_limit(60 * 60).await;
    f.pass(MINUTE).await;
    let before = f.node.status().await.unwrap();
    drop(f.node);

    // Off for eight hours. Started again, the system has no time from the
    // network yet, so nothing changes.
    f.clock.set_wall(f.clock.now().plus(8 * TimeMs::HOUR));
    f.clock.reboot();
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    assert!(!node.measure_time().await.unwrap());
    let status = node.status().await.unwrap();
    assert_eq!(status.now, before.now);
    assert_eq!(status.clock.ahead_ms, 8 * TimeMs::HOUR);
    assert!(!status.clock.corrected);

    // Once it has one, a measurement makes the eight hours up.
    f.clock.set_network_time(Some(f.clock.now()));
    assert!(node.measure_time().await.unwrap());
    let status = node.status().await.unwrap();
    assert!(status.clock.ahead_ms.abs() < 1000, "{status:?}");
    assert!(status.clock.corrected);
    assert!(status.clock.measured_at.is_some());
    assert_eq!(status.clock.time_relay, None);
}

/// Setting the device's clock ahead, running or across a restart, gains
/// nothing while the system's network time tells the truth: it is the
/// network time that is followed, and the wall clock only bounds it.
#[tokio::test]
async fn setting_the_clock_ahead_gains_nothing_with_network_time() {
    let f = fixture();
    f.clock.set_network_time(Some(START));
    let retiring = f.youtube_limit(60 * 60).await.rule.id;
    f.node.retire_rule(retiring.clone()).await.unwrap();
    f.pass(MINUTE).await;

    // Running: the clock set two days ahead. The network time doesn't move.
    f.clock.set_wall(START.plus(2 * TimeMs::DAY));
    f.pass(MINUTE).await;
    assert!(f.node.measure_time().await.unwrap());
    let truth = START.plus(2 * MINUTE);
    assert!(f.node.status().await.unwrap().now.since(truth).abs() < 1000);
    assert!(Fixture::rule_state(&f.node, &retiring)
        .await
        .retired
        .is_none());
    drop(f.node);

    // Off an hour, with the clock set a week ahead, then a restart.
    let truth = truth.plus(TimeMs::HOUR);
    f.clock.set_wall(START.plus(7 * TimeMs::DAY));
    f.clock.set_network_time(Some(truth));
    f.clock.reboot();
    let node = open_in(f.dir.path(), &f.clock, &f.platform);
    assert!(node.measure_time().await.unwrap());
    node.tick().await.unwrap();
    let now = node.status().await.unwrap().now;
    assert!(now.since(truth).abs() < 1000, "{now:?}");
    assert!(Fixture::rule_state(&node, &retiring)
        .await
        .retired
        .is_none());
}

/// A network time that runs ahead of what this device counted while it was
/// running is not followed, as a relay's isn't, and that is recorded. It is
/// followed back, which is stricter.
#[tokio::test]
async fn a_network_time_ahead_of_the_running_clock_is_not_followed() {
    let f = fixture();
    f.clock.set_network_time(Some(START));
    let retiring = f.youtube_limit(60 * 60).await.rule.id;
    f.node.retire_rule(retiring.clone()).await.unwrap();
    assert!(f.node.measure_time().await.unwrap());
    f.pass(MINUTE).await;

    f.clock.set_network_time(Some(START.plus(2 * TimeMs::DAY)));
    assert!(f.node.measure_time().await.unwrap());
    let now = f.node.status().await.unwrap().now;
    assert!(now.since(START.plus(MINUTE)).abs() < 5000, "{now:?}");
    assert!(Fixture::rule_state(&f.node, &retiring)
        .await
        .retired
        .is_none());
    let receipts = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/receipt".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert!(receipts.iter().any(|r| r.body.data["kind"] == "tamper"
        && r.body.data["detail"]
            .as_str()
            .is_some_and(|d| d.starts_with("this device's network time is"))));

    f.clock.set_network_time(Some(START.minus(TimeMs::HOUR)));
    assert!(f.node.measure_time().await.unwrap());
    let now = f.node.status().await.unwrap().now;
    assert!(now.since(START.minus(TimeMs::HOUR)).abs() < 1000, "{now:?}");
}

/// A time relay the person turned on is what the device keeps time with:
/// the system's network time is not asked.
#[tokio::test]
async fn a_time_relay_is_measured_instead_of_the_systems_network_time() {
    let f = fixture();
    f.clock.set_network_time(Some(START.plus(3 * TimeMs::DAY)));
    let (url, requests) = start_time_relay(|| START.plus(TimeMs::HOUR)).await;
    f.node.set_time_relay(Some(url)).await.unwrap();
    assert!(f.node.measure_time().await.unwrap());
    assert_eq!(requests.lock().unwrap().len(), 1);
    let now = f.node.status().await.unwrap().now;
    assert!(now.since(START.plus(TimeMs::HOUR)).abs() < 1000, "{now:?}");
}

/// The run loop measures the system's network time as soon as it starts. A
/// device with no block takes it whole.
#[tokio::test]
async fn the_run_loop_keeps_time_with_the_systems_network_time() {
    let f = fixture();
    f.clock.set_network_time(Some(START.plus(TimeMs::HOUR)));
    let node = f.node.clone();
    let handle = tokio::spawn(async move { node.run().await });
    let mut measured = false;
    for _ in 0..100 {
        if f.node.status().await.unwrap().clock.measured_at.is_some() {
            measured = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    f.node.shutdown();
    handle.await.unwrap().unwrap();
    assert!(measured);
    let status = f.node.status().await.unwrap();
    assert!(status.now >= START.plus(TimeMs::HOUR));
    assert!(status.clock.corrected);
}

/// An agent or app admitted on this device with `rules` rights, which can
/// seal events as if the relay had stamped them now.
struct TestClient {
    identity: killjoy_crypto::Identity,
    ext: killjoy_model::StreamId,
}

impl TestClient {
    /// Registers a grant for a new agent with `rules` rights, as a synced
    /// account would hold it, and gives it an `ext` stream.
    fn admit(f: &Fixture, rules: killjoy_model::RuleCaps) -> Self {
        use killjoy_model::{GrantPayload, StreamOp};
        let identity = killjoy_crypto::Identity::generate();
        let ext = killjoy_crypto::new_ext_stream_id();
        let mut st = f.node.state().unwrap();
        let now = st.now();
        let rules_stream = st.account.stream(StreamClass::Rules, None);
        let mut streams = BTreeMap::new();
        streams.insert(
            rules_stream.to_string(),
            vec![StreamOp::Read, StreamOp::Append],
        );
        streams.insert(ext.to_string(), vec![StreamOp::Append]);
        let payload = GrantPayload {
            v: killjoy_model::GRANT_VERSION,
            account: st.account.id.clone(),
            client: identity.client_id().clone(),
            sign_key: identity.sign_key().to_b64(),
            enc_key: identity.enc_key().to_b64(),
            kind: ClientKind::Agent,
            person: st.account.person.clone(),
            person_key: st.account.person_key().unwrap(),
            streams,
            rules: Some(rules),
            issue: false,
            issued_at: now,
            expires_at: None,
            issuer: st.me().clone(),
        };
        let stored = killjoy_store::StoredGrant {
            grant: killjoy_crypto::sign_payload(&st.account.identity, &payload),
            registered_at: now,
        };
        st.store
            .put_grants_and_revocations(std::slice::from_ref(&stored), &[])
            .unwrap();
        st.account.add_grants(&[stored]).unwrap();
        let me = st.me().clone();
        st.account.note_directory(
            &me,
            &killjoy_model::Directory {
                streams: vec![killjoy_model::DirectoryEntry {
                    stream: ext.clone(),
                    class: StreamClass::Ext,
                    owner: Some(identity.client_id().clone()),
                    name: "coach".into(),
                }],
                keepers: Vec::new(),
            },
        );
        let ext_key = st.account.new_key(ext.clone(), 1, now);
        Account::save_key(&st.store, &ext_key).unwrap();
        st.refresh_facts();
        Self { identity, ext }
    }

    /// Seals `event` into the `rules` stream, or into this client's `ext`
    /// stream, stamped as received at `received`.
    fn send(
        &self,
        f: &Fixture,
        rules: bool,
        event: Body,
        received: TimeMs,
    ) -> killjoy_model::Envelope {
        let mut st = f.node.state().unwrap();
        let stream = if rules {
            st.account.stream(StreamClass::Rules, None)
        } else {
            self.ext.clone()
        };
        let (epoch, public) = st.account.public[&stream].clone();
        let seq = st.take_loopback_seq();
        let mut env = killjoy_crypto::seal_event(
            &self.identity,
            &stream,
            epoch,
            &public,
            killjoy_crypto::new_event_id(received),
            None,
            &event,
        )
        .unwrap();
        env.seq = Some(seq);
        env.received = Some(received);
        env
    }
}

fn capped_at(max_retire_ms: u64) -> killjoy_model::RuleCaps {
    killjoy_model::RuleCaps {
        add_block: Some(killjoy_model::AddBlockCap {
            max_retire_ms: Some(max_retire_ms),
        }),
        add_allow: false,
        retire: false,
    }
}

async fn restricted_by(f: &Fixture, domain: &str) -> Vec<RuleId> {
    f.node
        .decide(DecideQuery {
            app: None,
            domain: Some(domain.into()),
        })
        .await
        .unwrap()
        .restrictions
        .into_iter()
        .map(|r| r.rule)
        .collect()
}

async fn games_block(f: &Fixture, name: &str, delay_ms: i64) -> RuleId {
    let added = f
        .node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": name,
            "target": { "any": [{ "category": "games" }] },
            "action": [{ "do": "block" }],
            "retire": { "delay_ms": delay_ms },
        })))
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();
    added.rule.id
}

/// Decision F on a device: a capped agent's add to a category is kept, and
/// counts against blocks it could have added itself, and only those, in
/// what the device decides and in the domains it hands the guard. People see
/// the label at once.
#[tokio::test]
async fn a_capped_agents_mapping_counts_against_blocks_within_its_cap() {
    let f = fixture();
    f.platform
        .set_hold_outcome(Some(killjoy_platform::Outcome::enforced_with("network")));
    let hour = games_block(&f, "Games, an hour to retire", TimeMs::HOUR).await;
    let week = games_block(&f, "Games, a week to retire", 7 * TimeMs::DAY).await;
    let agent = TestClient::admit(&f, capped_at(TimeMs::DAY as u64));

    let now = f.node.status().await.unwrap().now;
    let mapping = CoreEvent::Mapping(Mapping {
        op: MappingOp::Add,
        member: Matcher::Domain("chess.example.org".into()),
        label: killjoy_model::Label::Category("games".into()),
    });
    f.node
        .receive(vec![agent.send(&f, true, mapping.to_body(now), now)])
        .await
        .unwrap();
    assert_eq!(
        f.node.status().await.unwrap().dropped,
        0,
        "the mapping is kept"
    );
    assert_eq!(
        restricted_by(&f, "chess.example.org").await,
        vec![hour.clone()]
    );
    let mut both = vec![hour.clone(), week.clone()];
    both.sort();
    let mut steam = restricted_by(&f, "steampowered.com").await;
    steam.sort();
    assert_eq!(steam, both);

    f.platform.clear();
    f.pass(15_000).await;
    let (_, standing) = f.platform.holds().last().cloned().unwrap();
    let domains_of = |rule: &RuleId| match &standing.iter().find(|s| &s.rule == rule).unwrap().state
    {
        DeviceState::BlockDomains { matchers } => matchers.clone(),
        other => panic!("expected BlockDomains, got {other:?}"),
    };
    let chess = Matcher::Domain("chess.example.org".into());
    assert!(domains_of(&hour).contains(&chess));
    assert!(!domains_of(&week).contains(&chess));
    assert!(domains_of(&week).contains(&Matcher::Domain("steampowered.com".into())));

    // People see the agent's label.
    let detail = f
        .node
        .state()
        .unwrap()
        .labeler
        .labels(None, Some("chess.example.org"), None);
    assert_eq!(detail.category.as_deref(), Some("games"));

    // A removal needs `add_allow`, which the agent lacks: dropped.
    let removal = CoreEvent::Mapping(Mapping {
        op: MappingOp::Remove,
        member: Matcher::Domain("steampowered.com".into()),
        label: killjoy_model::Label::Category("games".into()),
    });
    f.node
        .receive(vec![agent.send(&f, true, removal.to_body(now), now)])
        .await
        .unwrap();
    assert_eq!(f.node.status().await.unwrap().dropped, 1);
}

/// A lock-out lets through what its `allow` names. A mapping that adds to
/// one of those labels after the block widens it, so the device hands the
/// guard the new domain only after the block's delay, as for an allow.
#[tokio::test]
async fn a_mapping_widens_what_a_lock_out_lets_through_only_after_its_delay() {
    let f = fixture();
    f.platform
        .set_hold_outcome(Some(killjoy_platform::Outcome::enforced_with("network")));
    let lock = f
        .node
        .add_rule(rule(serde_json::json!({
            "kind": "block",
            "name": "Mail only",
            "target": { "all_except": [] },
            "action": [{ "do": "lock_out", "allow": [{ "category": "mail" }] }],
            "retire": { "delay_ms": TimeMs::HOUR },
        })))
        .await
        .unwrap()
        .rule
        .id;
    f.node.flush_outbox().await.unwrap();
    // A mapping received no later than the block would count at once.
    f.pass(MINUTE).await;
    f.node
        .change_mapping(Mapping {
            op: MappingOp::Add,
            member: Matcher::Domain("reddit.com".into()),
            label: killjoy_model::Label::Category("mail".into()),
        })
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();

    let allowed = |f: &Fixture| {
        let (_, standing) = f.platform.holds().last().cloned().unwrap();
        match &standing.iter().find(|s| s.rule == lock).unwrap().state {
            DeviceState::LockOut { allow, .. } => allow.clone(),
            other => panic!("expected LockOut, got {other:?}"),
        }
    };
    f.pass(15_000).await;
    let reddit = Matcher::Domain("reddit.com".into());
    assert!(allowed(&f).contains(&Matcher::Domain("mail.google.com".into())));
    assert!(!allowed(&f).contains(&reddit), "not before the delay");
    f.pass(TimeMs::HOUR).await;
    assert!(allowed(&f).contains(&reddit), "after the delay");
}

/// An agent proposes putting a site under a category; the inbox says which
/// blocks that brings it under, and once a device accepts, the device's own
/// mapping counts at once against every block, beyond the agent's cap. A
/// proposed removal lists the blocks it would take the site out of.
#[tokio::test]
async fn a_proposed_mapping_shows_its_effect_and_counts_once_accepted() {
    let f = fixture();
    let week = games_block(&f, "Games, a week to retire", 7 * TimeMs::DAY).await;
    // A removal received no later than the block would count at once.
    f.pass(MINUTE).await;
    let agent = TestClient::admit(&f, capped_at(TimeMs::DAY as u64));
    let now = f.node.status().await.unwrap().now;
    let propose = |op: MappingOp, domain: &str| {
        let proposal = killjoy_model::Proposal {
            add: None,
            retire: None,
            mapping: Some(Mapping {
                op,
                member: Matcher::Domain(domain.into()),
                label: killjoy_model::Label::Category("games".into()),
            }),
            place: None,
            reason: "It's a game".into(),
        };
        agent.send(&f, false, CoreEvent::Proposal(proposal).to_body(now), now)
    };
    f.node
        .receive(vec![propose(MappingOp::Add, "chess.example.org")])
        .await
        .unwrap();
    let inbox = f.node.proposals().await.unwrap().proposals;
    assert_eq!(inbox.len(), 1);
    let effect = inbox[0].mapping_effect.as_ref().unwrap();
    assert_eq!(effect.category, None, "not under anything yet");
    assert_eq!(
        effect
            .brings_under
            .iter()
            .map(|r| &r.id)
            .collect::<Vec<_>>(),
        vec![&week]
    );
    assert!(effect.takes_out_of.is_empty());
    assert!(restricted_by(&f, "chess.example.org").await.is_empty());

    let accepted = f
        .node
        .accept_proposal(inbox[0].event.clone())
        .await
        .unwrap();
    assert!(accepted.mapped.is_some());
    assert!(accepted.added.is_none() && accepted.retired.is_none());
    f.node.flush_outbox().await.unwrap();
    assert_eq!(
        restricted_by(&f, "chess.example.org").await,
        vec![week.clone()]
    );
    assert!(f.node.proposals().await.unwrap().proposals.is_empty());

    // Taking a catalogue site out of the category waits out the week.
    f.node
        .receive(vec![propose(MappingOp::Remove, "steampowered.com")])
        .await
        .unwrap();
    let inbox = f.node.proposals().await.unwrap().proposals;
    let effect = inbox[0].mapping_effect.as_ref().unwrap();
    // The catalogue has Steam under `games/launchers`, which `games` covers.
    assert_eq!(effect.category.as_deref(), Some("games/launchers"));
    assert!(effect.brings_under.is_empty());
    assert_eq!(
        effect
            .takes_out_of
            .iter()
            .map(|r| (&r.id, r.delay_ms))
            .collect::<Vec<_>>(),
        vec![(&week, 7 * TimeMs::DAY as u64)]
    );
    f.node
        .accept_proposal(inbox[0].event.clone())
        .await
        .unwrap();
    f.node.flush_outbox().await.unwrap();
    assert_eq!(
        restricted_by(&f, "steampowered.com").await,
        vec![week.clone()]
    );
}

#[tokio::test]
async fn a_proposal_with_a_mapping_that_names_nothing_is_refused() {
    let f = fixture();
    let refused = f
        .node
        .add_event(killjoy_api::NewEvent {
            kind: "core/proposal".into(),
            time: None,
            data: serde_json::json!({
                "mapping": { "op": "add", "member": { "category": "video" }, "label": { "category": "games" } },
                "reason": "x",
            }),
        })
        .await;
    assert!(refused.is_err());
}

// ---- ways through -------------------------------------------------------

const WAY_RULE: &str = "r_aaaaaaaaaaaaaaaaaaaaaaaaaa";
const NOTES: &str = "org.example.notes";

impl Fixture {
    /// Adds a block on YouTube with `way` as its way through, built as the
    /// Android app and the node build it.
    async fn way_through(&self, way: killjoy_api::WayThrough) -> RuleId {
        let id = RuleId::new_unchecked(WAY_RULE);
        let me = self.node.device().unwrap();
        let exit = killjoy_view::ways::exit_of(&way, &id, Some(&me)).unwrap();
        self.node
            .add_rule(rule(serde_json::json!({
                "id": WAY_RULE,
                "kind": "block",
                "target": { "any": [{ "app": YOUTUBE }] },
                "action": [{ "do": "block" }],
                "retire": { "delay_ms": TimeMs::DAY },
                "unless": serde_json::to_value(&exit).unwrap(),
            })))
            .await
            .unwrap();
        self.pass(MINUTE).await;
        id
    }

    async fn youtube_allowed(&self) -> bool {
        self.node
            .decide(DecideQuery {
                app: Some(YOUTUBE.into()),
                domain: None,
            })
            .await
            .unwrap()
            .allowed
    }

    async fn way_state(&self, id: &RuleId) -> killjoy_api::WayState {
        let rules = self.node.rules().await.unwrap().rules;
        let state = rules.into_iter().find(|r| &r.rule.id == id).unwrap();
        state.way_through.unwrap()
    }
}

fn earn_notes() -> killjoy_api::WayThrough {
    killjoy_api::WayThrough {
        how: killjoy_api::WayHow::Earn {
            apps: vec![NOTES.into()],
            categories: Vec::new(),
            minutes: 30,
        },
        opens_minutes: 20,
        cap: None,
    }
}

/// Second review, finding 1 (`docs/security.md`, 2026-12-07): earned time
/// was checked only by the Android app, and `POST /attestations` recorded
/// the same claim with no check. Now the generic path refuses the kinds a
/// way through counts, and the node checks a claim against this device's
/// derived usage before recording it.
#[tokio::test]
async fn an_earned_way_through_cannot_be_claimed_without_earning_it() {
    let f = fixture();
    let id = f.way_through(earn_notes()).await;
    assert!(!f.youtube_allowed().await);

    // No notes were used. The claim through the local API is refused.
    let detail = killjoy_view::ways::earn_detail(&[NOTES.into()], &[], 30);
    let refused = f
        .node
        .add_attestation(Attestation {
            kind: "earned".into(),
            subject: Some(WAY_RULE.into()),
            value: None,
            detail: Some(detail),
            day: None,
        })
        .await;
    assert!(matches!(refused, Err(NodeError::BadRequest(_))));
    // So is one through the checked path.
    let refused = f.node.use_way(id.clone(), WayUse::Claim).await;
    assert!(
        matches!(&refused, Err(NodeError::Conflict(m)) if m == "That isn't earned yet."),
        "{refused:?}"
    );
    f.pass(30_000).await;
    assert!(
        !f.youtube_allowed().await,
        "a claim of nothing earned opened the block"
    );

    // Half an hour of notes earns it, once.
    f.front(NOTES).await;
    f.pass(31 * MINUTE).await;
    let earned = f.way_state(&id).await.earned_seconds.unwrap();
    assert!(earned >= 30 * 60, "earned {earned}");
    f.node.use_way(id.clone(), WayUse::Claim).await.unwrap();
    f.pass(15_000).await;
    assert!(f.youtube_allowed().await);
    f.pass(21 * MINUTE).await;
    assert!(!f.youtube_allowed().await);
    let refused = f.node.use_way(id, WayUse::Claim).await;
    assert!(
        matches!(&refused, Err(NodeError::Conflict(m)) if m == "Today's has been used."),
        "{refused:?}"
    );
}

/// A claim of earned time names the rule-day it was earned for, and counts
/// only if the relay takes it within that day (third review, question C).
/// A claim the relay took after its day has ended opens nothing and doesn't
/// use up today's: the device says it arrived too late, and time earned
/// today can still be claimed.
#[tokio::test]
async fn a_claim_that_reaches_the_relay_after_its_day_opens_nothing() {
    let f = fixture();
    let id = f.way_through(earn_notes()).await;
    let rule = f
        .node
        .rules()
        .await
        .unwrap()
        .rules
        .into_iter()
        .find(|r| r.rule.id == id)
        .unwrap()
        .rule;
    let today = |at: TimeMs| killjoy_engine::day_start(&rule.time, "Etc/UTC", at).unwrap();

    // Yesterday's claim, made while this device couldn't reach the relay,
    // which takes it today.
    {
        let mut st = f.node.state().unwrap();
        let now = st.now();
        let mut claim = killjoy_view::ways::use_of(&earn_notes(), &id).unwrap();
        claim.day = Some(today(now).minus(TimeMs::DAY));
        st.record_core(To::Rules, CoreEvent::Attestation(claim), now, None)
            .unwrap();
    }
    f.node.evaluate().await.unwrap();
    f.pass(15_000).await;
    assert!(!f.youtube_allowed().await, "a late claim opened the block");
    let state = f.way_state(&id).await;
    assert!(state.arrived_late, "{state:?}");
    assert_eq!(state.used, Some(0));

    // Earned today, the claim goes through, names today and opens it.
    f.front(NOTES).await;
    f.pass(31 * MINUTE).await;
    let used = f.node.use_way(id.clone(), WayUse::Claim).await.unwrap();
    let event = f
        .node
        .query_events(EventsQuery {
            kind: Some("core/attestation".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events
        .into_iter()
        .find(|e| e.id == used.event)
        .unwrap();
    let now = f.clock.now();
    assert_eq!(event.body.data["day"], serde_json::json!(today(now).0));
    f.pass(15_000).await;
    assert!(f.youtube_allowed().await);
    assert_eq!(f.way_state(&id).await.used, Some(1));
}

/// Third review, finding 4: earned time counts use by category, and a
/// mapping that adds an app to a category counts at once (for blocks an add
/// is the stricter side). Earning is the other way round: mapping what was
/// used today into the category that earns must not earn anything.
#[tokio::test]
async fn a_mapping_does_not_earn_time() {
    let f = fixture();
    let id = f
        .way_through(killjoy_api::WayThrough {
            how: killjoy_api::WayHow::Earn {
                apps: Vec::new(),
                categories: vec!["education".into()],
                minutes: 30,
            },
            opens_minutes: 20,
            cap: None,
        })
        .await;
    // Half an hour of something that isn't education.
    f.front("org.example.game").await;
    f.pass(31 * MINUTE).await;
    f.node
        .change_mapping(Mapping {
            op: MappingOp::Add,
            member: Matcher::App("org.example.game".into()),
            label: killjoy_model::Label::Category("education".into()),
        })
        .await
        .unwrap();
    let refused = f.node.use_way(id.clone(), WayUse::Claim).await;
    assert!(
        matches!(&refused, Err(NodeError::Conflict(m)) if m == "That isn't earned yet."),
        "{refused:?}"
    );
    f.pass(15_000).await;
    assert!(!f.youtube_allowed().await, "a mapping earned the time");
}

#[tokio::test]
async fn passes_are_counted_against_their_cap() {
    let f = fixture();
    let id = f
        .way_through(killjoy_api::WayThrough {
            how: killjoy_api::WayHow::Ask { wait_minutes: 0 },
            opens_minutes: 10,
            cap: Some(killjoy_api::WayCap {
                count: 2,
                per: killjoy_api::WayPer::Day,
            }),
        })
        .await;
    assert_eq!(f.way_state(&id).await.used, Some(0));

    // Saying it is something else is refused, so nothing is spent by mistake.
    assert!(matches!(
        f.node.use_way(id.clone(), WayUse::Ask).await,
        Err(NodeError::BadRequest(_))
    ));
    assert!(matches!(
        f.node.scan_tag(id.clone(), "04a1b2c3").await,
        Err(NodeError::BadRequest(_))
    ));

    for _ in 0..2 {
        let used = f.node.use_way(id.clone(), WayUse::Pass).await.unwrap();
        f.pass(15_000).await;
        assert!(f.youtube_allowed().await);
        f.pass(11 * MINUTE).await;
        assert!(!f.youtube_allowed().await);
        // The use is the device's own act, in the rules log.
        let event = f
            .node
            .events(EventsQuery {
                kind: Some("core/attestation".into()),
                ..EventsQuery::default()
            })
            .await
            .unwrap()
            .events
            .into_iter()
            .find(|e| e.id == used.event)
            .unwrap();
        assert_eq!(event.stream_class, StreamClass::Rules);
    }
    assert_eq!(f.way_state(&id).await.used, Some(2));
    let refused = f.node.use_way(id, WayUse::Pass).await;
    assert!(
        matches!(&refused, Err(NodeError::Conflict(m)) if m == "None left today."),
        "{refused:?}"
    );
}

#[tokio::test]
async fn an_ask_opens_after_its_wait() {
    let f = fixture();
    let id = f
        .way_through(killjoy_api::WayThrough {
            how: killjoy_api::WayHow::Ask { wait_minutes: 5 },
            opens_minutes: 10,
            cap: None,
        })
        .await;
    let asked = f.node.use_way(id.clone(), WayUse::Ask).await.unwrap();
    f.pass(15_000).await;
    let opens_at = f.way_state(&id).await.opens_at;
    assert!(opens_at.is_some(), "{:?}", asked.way);
    assert!(!f.youtube_allowed().await);
    // Asking again would start the wait over.
    let refused = f.node.use_way(id.clone(), WayUse::Ask).await;
    assert!(
        matches!(&refused, Err(NodeError::Conflict(m)) if m == "You've already asked."),
        "{refused:?}"
    );
    f.pass(5 * MINUTE).await;
    assert!(f.youtube_allowed().await);
}

#[tokio::test]
async fn only_the_rules_tag_opens_it() {
    let f = fixture();
    let id = f
        .way_through(killjoy_api::WayThrough {
            how: killjoy_api::WayHow::Tag {
                id: "04a1b2c3".into(),
            },
            opens_minutes: 10,
            cap: None,
        })
        .await;
    assert!(matches!(
        f.node.use_way(id.clone(), WayUse::Pass).await,
        Err(NodeError::BadRequest(_))
    ));
    assert!(matches!(
        f.node.scan_tag(id.clone(), "ffffffff").await,
        Err(NodeError::BadRequest(_))
    ));
    assert!(!f.youtube_allowed().await);
    f.node.scan_tag(id, "04a1b2c3").await.unwrap();
    f.pass(15_000).await;
    assert!(f.youtube_allowed().await);
}

/// Uses the Android app recorded before ways through moved into the node
/// went in the `state` stream. They still count, against the cap too.
#[tokio::test]
async fn uses_recorded_in_state_before_still_count() {
    let f = fixture();
    let id = f
        .way_through(killjoy_api::WayThrough {
            how: killjoy_api::WayHow::Ask { wait_minutes: 0 },
            opens_minutes: 10,
            cap: Some(killjoy_api::WayCap {
                count: 1,
                per: killjoy_api::WayPer::Day,
            }),
        })
        .await;
    {
        let mut st = f.node.state().unwrap();
        let now = st.now();
        st.record_core(
            To::State,
            CoreEvent::Attestation(Attestation {
                kind: "pass".into(),
                subject: Some(WAY_RULE.into()),
                value: None,
                detail: None,
                day: None,
            }),
            now,
            None,
        )
        .unwrap();
    }
    f.node.evaluate().await.unwrap();
    f.pass(15_000).await;
    assert!(f.youtube_allowed().await);
    assert_eq!(f.way_state(&id).await.used, Some(1));
    let refused = f.node.use_way(id, WayUse::Pass).await;
    assert!(
        matches!(refused, Err(NodeError::Conflict(_))),
        "{refused:?}"
    );
}

/// A use is in the `rules` stream, which every device's rules log counts,
/// so the store keeps it however old it gets.
#[tokio::test]
async fn uses_are_kept_past_history() {
    let f = fixture();
    let id = f
        .way_through(killjoy_api::WayThrough {
            how: killjoy_api::WayHow::Ask { wait_minutes: 0 },
            opens_minutes: 10,
            cap: Some(killjoy_api::WayCap {
                count: 1,
                per: killjoy_api::WayPer::Day,
            }),
        })
        .await;
    let used = f.node.use_way(id, WayUse::Pass).await.unwrap();
    f.pass(15_000).await;
    for _ in 0..2 {
        f.clock.advance(100 * TimeMs::DAY);
        f.node.tick().await.unwrap();
        f.node.prune().await.unwrap();
    }
    let st = f.node.state().unwrap();
    assert!(st.store.get_event(&used.event).unwrap().is_some());
}

#[tokio::test]
async fn limited_agent_gets_self_read_on_own_ext_without_reporting_read_ext() {
    let f = fixture();
    let agent = killjoy_crypto::Identity::generate();
    let st = f.node.state().unwrap();
    let now = st.now();
    let ext_stream = killjoy_crypto::ext_stream_for(&st.account.id, agent.client_id());
    let spec = GrantSpec {
        read: vec![StreamClass::Rules],
        write: vec![],
        rules: None,
        expires_at: None,
    };
    let streams = st
        .account
        .build_limited_streams(&spec, &ext_stream, now)
        .unwrap();
    let own_ops = streams.get(ext_stream.as_str()).unwrap();
    assert!(own_ops.contains(&StreamOp::Append));
    assert!(own_ops.contains(&StreamOp::Read));

    let payload = GrantPayload {
        v: killjoy_model::GRANT_VERSION,
        account: st.account.id.clone(),
        client: agent.client_id().clone(),
        sign_key: agent.sign_key().to_b64(),
        enc_key: agent.enc_key().to_b64(),
        kind: ClientKind::Agent,
        person: st.account.person.clone(),
        person_key: st.account.person_key().unwrap(),
        streams,
        rules: None,
        issue: false,
        issued_at: now,
        expires_at: None,
        issuer: st.me().clone(),
    };
    let summary = st.account.grant_summary(&payload, now);
    assert_eq!(summary.read, vec![StreamClass::Rules]);
    assert_eq!(summary.write, vec![StreamClass::Ext]);
}

#[tokio::test]
async fn approval_unlock_request_decline_cooldown_grant_and_cap_flow() {
    use killjoy_crypto::{ext_stream_for, new_event_id, sign_payload, Identity};
    use killjoy_model::{Approver, UnlockAnswer, UnlockDecision};

    let f = fixture();
    let agent = Identity::generate();

    // Admit an agent with read: [rules] and own ext stream.
    let agent_ext = {
        let mut st = f.node.state().unwrap();
        let now = st.now();
        let ext_stream = ext_stream_for(&st.account.id, agent.client_id());
        let streams = st
            .account
            .build_limited_streams(
                &GrantSpec {
                    read: vec![StreamClass::Rules],
                    write: vec![],
                    rules: None,
                    expires_at: None,
                },
                &ext_stream,
                now,
            )
            .unwrap();
        let payload = GrantPayload {
            v: killjoy_model::GRANT_VERSION,
            account: st.account.id.clone(),
            client: agent.client_id().clone(),
            sign_key: agent.sign_key().to_b64(),
            enc_key: agent.enc_key().to_b64(),
            kind: ClientKind::Agent,
            person: st.account.person.clone(),
            person_key: st.account.person_key().unwrap(),
            streams,
            rules: None,
            issue: false,
            issued_at: now,
            expires_at: None,
            issuer: st.me().clone(),
        };
        let grant = sign_payload(&st.account.identity, &payload);
        let stored = killjoy_store::StoredGrant {
            grant,
            registered_at: now,
        };
        st.store
            .put_grants_and_revocations(std::slice::from_ref(&stored), &[])
            .unwrap();
        st.account
            .roster
            .add_grants([(stored.grant.as_str(), stored.registered_at)]);
        st.account
            .roster
            .names
            .insert(agent.client_id().clone(), "Coach".into());
        st.refresh_facts();
        ext_stream
    };

    // Add an "Ask someone first" rule via template.
    let added = f
        .node
        .add_rule_from_template(Template::AskSomeone(killjoy_api::AskSomeone {
            target: Target::Any(vec![Matcher::Service("youtube".into())]),
            approver: Approver::Client {
                client: agent.client_id().clone(),
            },
            condition: Some("Show 500 words written".into()),
            opens_minutes: 15,
            cap: Some(killjoy_api::WayCap {
                count: 1,
                per: killjoy_api::WayPer::Day,
            }),
            action: vec![Action::Block { close: true }],
            terms: killjoy_api::Terms {
                name: Some("Thesis gate".into()),
                ..Default::default()
            },
        }))
        .await
        .unwrap();
    let rule_id = added.rule.id.clone();
    assert_eq!(added.rule.min_version, 3);
    assert!(!f.youtube_allowed().await);

    let way = f.way_state(&rule_id).await;
    assert_eq!(way.approver_valid, Some(true));
    assert_eq!(way.used, Some(0));
    assert!(matches!(
        &way.way.how,
        killjoy_api::WayHow::Approval {
            condition: Some(c),
            ..
        } if c == "Show 500 words written"
    ));

    // Request an unlock; stamp it via the fake relay helper.
    let req1 = f
        .node
        .request_unlock(
            rule_id.clone(),
            RequestUnlock {
                note: Some("Wrote 200 words".into()),
                expires_in_ms: None,
            },
        )
        .await
        .unwrap();
    // Duplicate while open is refused.
    assert!(matches!(
        f.node
            .request_unlock(rule_id.clone(), RequestUnlock::default())
            .await,
        Err(NodeError::Conflict(_))
    ));
    // Stamp the request event so it becomes Open.
    let req1_rec = {
        let mut st = f.node.state().unwrap();
        let now = st.now();
        let mut ev = st.store.get_event(&req1.event).unwrap().unwrap();
        ev.seq = Some(1);
        ev.received = Some(now);
        st.store.put_event(&ev, None).unwrap();
        st.after_store(&ev, false);
        now
    };

    // Requester cannot answer its own rule.
    assert!(matches!(
        f.node
            .answer_unlock_request(
                req1.event.clone(),
                AnswerUnlock {
                    decision: UnlockDecision::Grant,
                    note: None,
                },
            )
            .await,
        Err(NodeError::Forbidden(_))
    ));

    let list = f
        .node
        .unlock_requests(UnlockRequestsQuery::default())
        .await
        .unwrap();
    assert_eq!(list.requests.len(), 1);
    assert_eq!(list.requests[0].status, UnlockRequestStatus::Open);
    assert_eq!(list.requests[0].approver_name.as_deref(), Some("Coach"));

    // Agent declines req1 in its ext stream.
    {
        let mut st = f.node.state().unwrap();
        let ans_at = req1_rec.plus(MINUTE);
        let ans = Decoded {
            id: new_event_id(ans_at),
            stream: agent_ext.clone(),
            sender: agent.client_id().clone(),
            seq: Some(1),
            received: Some(ans_at),
            body: CoreEvent::UnlockAnswer(UnlockAnswer {
                rule: rule_id.clone(),
                request: Some(req1.event.clone()),
                decision: UnlockDecision::Decline,
                note: Some("Need 300 more words".into()),
            })
            .to_body(ans_at),
        };
        st.store.put_event(&ans, None).unwrap();
        st.after_store(&ans, false);
    }
    f.clock.advance(MINUTE);
    f.node.evaluate().await.unwrap();
    assert!(!f.youtube_allowed().await);
    let way = f.way_state(&rule_id).await;
    assert!(way.open_request.is_none());
    assert_eq!(
        way.last_answer.as_ref().and_then(|a| a.note.as_deref()),
        Some("Need 300 more words")
    );
    assert!(way.retry_after.is_some());

    // Cooldown refuses an immediate second request.
    assert!(matches!(
        f.node
            .request_unlock(rule_id.clone(), RequestUnlock::default())
            .await,
        Err(NodeError::Conflict(_))
    ));

    // Advance past the 5-minute cooldown, request again, and have the agent grant.
    f.clock.advance(6 * MINUTE);
    let req2 = f
        .node
        .request_unlock(
            rule_id.clone(),
            RequestUnlock {
                note: Some("Hit 520 words!".into()),
                expires_in_ms: None,
            },
        )
        .await
        .unwrap();
    let req2_rec = {
        let mut st = f.node.state().unwrap();
        let now = st.now();
        let mut ev = st.store.get_event(&req2.event).unwrap().unwrap();
        ev.seq = Some(2);
        ev.received = Some(now);
        st.store.put_event(&ev, None).unwrap();
        st.after_store(&ev, false);
        now
    };
    let grant_at = req2_rec.plus(MINUTE);
    {
        let mut st = f.node.state().unwrap();
        let ans = Decoded {
            id: new_event_id(grant_at),
            stream: agent_ext.clone(),
            sender: agent.client_id().clone(),
            seq: Some(2),
            received: Some(grant_at),
            body: CoreEvent::UnlockAnswer(UnlockAnswer {
                rule: rule_id.clone(),
                request: Some(req2.event.clone()),
                decision: UnlockDecision::Grant,
                note: Some("Nice work".into()),
            })
            .to_body(grant_at),
        };
        st.store.put_event(&ans, None).unwrap();
        st.after_store(&ans, false);
    }
    f.clock.advance(MINUTE);
    f.node.evaluate().await.unwrap();
    assert!(f.youtube_allowed().await);
    let state = f
        .node
        .rules()
        .await
        .unwrap()
        .rules
        .into_iter()
        .find(|r| r.rule.id == rule_id)
        .unwrap();
    assert!(state.lifted);
    assert_eq!(state.lifted_until, Some(grant_at.plus(15 * MINUTE + 1)));
    assert_eq!(state.way_through.as_ref().unwrap().used, Some(1));

    // After the 15-minute window ends, YouTube is blocked again and daily cap (1) blocks another request.
    f.clock.advance(16 * MINUTE);
    f.node.evaluate().await.unwrap();
    assert!(!f.youtube_allowed().await);
    assert!(matches!(
        f.node
            .request_unlock(rule_id.clone(), RequestUnlock::default())
            .await,
        Err(NodeError::Conflict(_))
    ));
}

#[tokio::test]
async fn places_and_context_observations_drive_enforcement_and_views() {
    let f = fixture();
    f.node
        .change_place(killjoy_model::Place {
            op: MappingOp::Add,
            name: "Office".into(),
            zone: killjoy_model::PlaceZone::Circle {
                lat: -33.8688,
                lon: 151.2093,
                radius_m: 150.0,
            },
        })
        .await
        .unwrap();
    f.node
        .change_place(killjoy_model::Place {
            op: MappingOp::Add,
            name: "Office".into(),
            zone: killjoy_model::PlaceZone::Wifi {
                ssid: "CorpWiFi".into(),
            },
        })
        .await
        .unwrap();

    // Create a block scoped to Office via BlockWhen template.
    let added = f
        .node
        .add_rule_from_template(Template::BlockWhen(BlockWhen {
            target: Target::Any(vec![Matcher::Service("youtube".into())]),
            action: vec![Action::Block { close: true }],
            terms: Terms {
                only: Some(WhenScope {
                    place: Some(PlaceScope {
                        name: "Office".into(),
                        negate: false,
                        scope: killjoy_model::Scope::Local,
                        max_age_ms: None,
                    }),
                    ..Default::default()
                }),
                ..Default::default()
            },
        }))
        .await
        .unwrap();
    assert_eq!(added.rule.min_version, 4);

    // No location or network observed yet -> fails closed (YouTube blocked).
    assert!(!f.youtube_allowed().await);
    let ctx = f.node.context().await.unwrap();
    assert!(ctx.needs_location);

    // Observe Home Wi-Fi + Home GPS -> unblocked.
    f.signal(ObservationKind::Context {
        key: "network".into(),
        value: "HomeWiFi".into(),
    })
    .await;
    f.signal(ObservationKind::Location(Some(killjoy_platform::GeoFix {
        lat: -33.9000,
        lon: 151.1800,
        accuracy_m: Some(12.0),
    })))
    .await;
    assert!(f.youtube_allowed().await);
    let places = f.node.places().await.unwrap();
    assert_eq!(places.places.len(), 1);
    assert_eq!(places.places[0].name, "Office");
    assert_eq!(places.places[0].zones.len(), 2);
    assert_eq!(places.places[0].rule_count, 1);
    assert!(!places.places[0].inside);

    // Arrive at Office GPS -> blocked and `inside == true`.
    f.clock.advance(MINUTE);
    f.signal(ObservationKind::Location(Some(killjoy_platform::GeoFix {
        lat: -33.8688,
        lon: 151.2093,
        accuracy_m: Some(8.0),
    })))
    .await;
    assert!(!f.youtube_allowed().await);
    let places = f.node.places().await.unwrap();
    assert!(places.places[0].inside);
    let ctx = f.node.context().await.unwrap();
    assert_eq!(ctx.inside_places, vec!["Office".to_owned()]);
}
