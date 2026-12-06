//! The node-backed FFI device, driven through a fake callback platform the way
//! the Android app drives it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use mast_ffi::{
    ApplyOutcome, Device, DeviceError, DraftAction, DraftSchedule, EventsFilter, Limit,
    Observation, ObservationKind, PairingStateView, Per, PlatformCallback, PlatformCapabilities,
    PlatformDirective, PlatformDirectiveKind, ReceiptOutcome, RuleDraft, SecretStoreCallback,
    SecretStoreError,
};
use mast_model::TimeMs;
use mast_node::clock::FakeClock;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
/// 2026-12-07 12:00:00 UTC, a Monday.
const NOON: i64 = 1_796_644_800_000;
const VIDEO: &str = "com.google.android.youtube";
const NOTES: &str = "com.example.notes";

#[derive(Default)]
struct FakePlatform {
    started: AtomicU32,
    stopped: AtomicU32,
    rules_changed: AtomicU32,
    directives: Mutex<Vec<PlatformDirective>>,
}

impl FakePlatform {
    fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn take_directives(&self) -> Vec<PlatformDirective> {
        std::mem::take(&mut *self.directives.lock().unwrap())
    }
}

impl PlatformCallback for FakePlatform {
    fn capabilities(&self) -> PlatformCapabilities {
        PlatformCapabilities {
            platform: "android".into(),
            observe: vec!["foreground".into(), "session".into(), "notification".into()],
            enforce: vec![
                "block".into(),
                "wait".into(),
                "intent".into(),
                "lock_out".into(),
            ],
        }
    }

    fn start_observing(&self) {
        self.started.fetch_add(1, Ordering::SeqCst);
    }

    fn stop_observing(&self) {
        self.stopped.fetch_add(1, Ordering::SeqCst);
    }

    fn apply(&self, directive: PlatformDirective) -> ApplyOutcome {
        self.directives.lock().unwrap().push(directive);
        ApplyOutcome::Enforced { detail: None }
    }

    fn on_rules_changed(&self) {
        self.rules_changed.fetch_add(1, Ordering::SeqCst);
    }
}

fn dir(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("ffi-node-{name}"));
    let _ = std::fs::remove_dir_all(&path);
    path.to_string_lossy().into_owned()
}

fn open(name: &str) -> (Arc<Device>, FakeClock, Arc<FakePlatform>) {
    let clock = FakeClock::new(TimeMs(NOON));
    let platform = FakePlatform::new();
    let device = Device::open_with_clock(
        dir(name),
        "test-phone".into(),
        "Etc/UTC".into(),
        platform.clone(),
        Arc::new(clock.clone()),
    )
    .unwrap();
    (device, clock, platform)
}

fn advance_to(clock: &FakeClock, target: i64) {
    let now = mast_node::clock::Clock::now(clock).0;
    if target > now {
        clock.advance(target - now);
    }
}

fn block(apps: &[&str]) -> RuleDraft {
    RuleDraft {
        name: String::new(),
        allow: false,
        apps: apps.iter().map(|app| app.to_string()).collect(),
        categories: Vec::new(),
        everything_except: false,
        limit: None,
        schedule: None,
        until: None,
        action: DraftAction::Block { close: false },
        retire_delay_ms: 0,
    }
}

/// Keeps `app` in front from `from` for `minutes`, advancing the clock and
/// ticking as the service does.
fn use_app(device: &Device, clock: &FakeClock, app: &str, from: i64, minutes: i64) -> i64 {
    advance_to(clock, from);
    device.foreground(Some(app.into()), from);
    let end = from + minutes * MINUTE;
    let mut at = from;
    while at < end {
        at += 15_000;
        advance_to(clock, at);
        device.tick(at);
    }
    advance_to(clock, end);
    device.foreground(None, end);
    end
}

#[test]
fn a_block_applies_at_once_and_only_to_its_target() {
    let (device, clock, platform) = open("block");
    device.add_rule(block(&[VIDEO]), NOON).unwrap();
    advance_to(&clock, NOON + 1_000);
    let restrictions = device.decide(VIDEO.into(), NOON + 1_000);
    assert_eq!(restrictions.len(), 1);
    assert_eq!(
        restrictions[0].actions,
        vec![DraftAction::Block { close: false }]
    );
    assert!(device.decide(NOTES.into(), NOON + 1_000).is_empty());

    // Bringing the blocked app to the foreground sends a directive through the callback platform.
    device.foreground(Some(VIDEO.into()), NOON + 2_000);
    let directives = platform.take_directives();
    assert!(directives.iter().any(|d| matches!(
        &d.kind,
        PlatformDirectiveKind::App {
            app,
            action: DraftAction::Block { close: false }
        } if app == VIDEO
    )));
}

#[test]
fn a_rule_of_your_own_needs_no_acceptance() {
    // Rules someone else makes about this person need a device of theirs to
    // accept them; the node tests cover that. A rule this person makes about
    // themselves counts at once and there is nothing to accept.
    let (device, clock, _) = open("own-rule");
    let id = device.add_rule(block(&[VIDEO]), NOON).unwrap();
    advance_to(&clock, NOON + 1_000);
    let rule = &device.rules(NOON + 1_000)[0];
    assert!(!rule.awaiting_acceptance);
    assert!(!rule.awaiting_you);
    assert_eq!(rule.owner_id, None);
    assert_eq!(rule.subject_id, None);
    assert!(matches!(
        device.accept_rule(id),
        Err(DeviceError::NotFound(_))
    ));
    assert!(matches!(
        device.accept_rule("not a rule id".into()),
        Err(DeviceError::Invalid(_))
    ));
}

#[test]
fn a_category_block_covers_apps_the_catalogue_knows() {
    let (device, clock, _) = open("category");
    let mut draft = block(&[]);
    draft.categories = vec!["video".into()];
    device.add_rule(draft, NOON).unwrap();
    advance_to(&clock, NOON + 1_000);
    assert_eq!(device.category_of(VIDEO.into()).as_deref(), Some("video"));
    assert_eq!(device.decide(VIDEO.into(), NOON + 1_000).len(), 1);
    assert!(device.decide(NOTES.into(), NOON + 1_000).is_empty());
}

#[test]
fn a_daily_limit_bites_once_it_is_used_up_and_lifts_at_the_day_reset() {
    let (device, clock, _) = open("limit");
    let mut draft = block(&[VIDEO]);
    draft.limit = Some(Limit::Time {
        minutes: 2,
        per: Per::Day,
    });
    device.add_rule(draft, NOON).unwrap();

    let after_one = use_app(&device, &clock, VIDEO, NOON, 1);
    assert!(device.decide(VIDEO.into(), after_one).is_empty());
    let rule = &device.rules(after_one)[0];
    assert!(!rule.in_force);
    assert!(rule.shared);
    let progress = rule.progress.unwrap();
    assert_eq!((progress.value, progress.limit), (60.0, 120.0));

    let after_three = use_app(&device, &clock, VIDEO, after_one + MINUTE, 2);
    let restrictions = device.decide(VIDEO.into(), after_three);
    assert_eq!(restrictions.len(), 1);
    // The day resets at 04:00 the next morning.
    assert_eq!(restrictions[0].until, Some(NOON + 16 * HOUR));
    assert!(device.rules(after_three)[0].in_force);

    advance_to(&clock, NOON + 17 * HOUR);
    assert!(device.decide(VIDEO.into(), NOON + 17 * HOUR).is_empty());
}

#[test]
fn removing_a_block_takes_its_delay_and_can_be_taken_back() {
    let (device, clock, _) = open("retire");
    let mut draft = block(&[VIDEO]);
    draft.retire_delay_ms = 2 * HOUR as u64;
    let id = device.add_rule(draft, NOON).unwrap();

    advance_to(&clock, NOON + MINUTE);
    let ends = device.retire_rule(id.clone(), NOON + MINUTE).unwrap();
    assert_eq!(ends, NOON + MINUTE + 2 * HOUR);
    advance_to(&clock, NOON + HOUR);
    assert_eq!(device.rules(NOON + HOUR)[0].retiring_at, Some(ends));
    assert_eq!(device.decide(VIDEO.into(), NOON + HOUR).len(), 1);

    device.keep_rule(id.clone(), NOON + HOUR).unwrap();
    advance_to(&clock, NOON + 3 * HOUR);
    assert_eq!(device.rules(NOON + 3 * HOUR)[0].retiring_at, None);
    assert_eq!(device.decide(VIDEO.into(), NOON + 3 * HOUR).len(), 1);

    let ends = device.retire_rule(id, NOON + 3 * HOUR).unwrap();
    advance_to(&clock, ends - 1);
    assert_eq!(device.decide(VIDEO.into(), ends - 1).len(), 1);
    advance_to(&clock, ends);
    assert!(device.decide(VIDEO.into(), ends).is_empty());
    assert!(device.rules(ends).is_empty());
}

#[test]
fn a_timed_lock_covers_everything_and_ends_by_itself() {
    let (device, clock, platform) = open("lock");
    let mut draft = block(&[]);
    draft.everything_except = true;
    draft.until = Some(NOON + HOUR);
    draft.action = DraftAction::LockOut {
        allow: vec!["com.example.dialer".into()],
        screen_off: true,
    };
    let id = device.add_rule(draft, NOON).unwrap();

    let directives = platform.take_directives();
    assert!(directives.iter().any(|d| matches!(
        &d.kind,
        PlatformDirectiveKind::LockOut {
            active: true,
            screen_off: true,
            ..
        }
    )));

    advance_to(&clock, NOON + MINUTE);
    let lock = device.lock_out(NOON + MINUTE).unwrap();
    assert_eq!(lock.until, Some(NOON + HOUR));
    assert!(matches!(lock.actions[0], DraftAction::LockOut { .. }));
    assert_eq!(device.decide(NOTES.into(), NOON + MINUTE).len(), 1);

    // Asking to remove it doesn't end it early.
    assert_eq!(device.retire_rule(id, NOON + MINUTE).unwrap(), NOON + HOUR);
    advance_to(&clock, NOON + 59 * MINUTE);
    assert_eq!(device.decide(NOTES.into(), NOON + 59 * MINUTE).len(), 1);

    advance_to(&clock, NOON + HOUR);
    device.tick(NOON + HOUR);
    assert!(device.lock_out(NOON + HOUR).is_none());
    assert!(device.decide(NOTES.into(), NOON + HOUR).is_empty());
    assert!(device.rules(NOON + HOUR).is_empty());

    let lifted = platform.take_directives();
    assert!(lifted.iter().any(|d| matches!(
        &d.kind,
        PlatformDirectiveKind::LockOut { active: false, .. }
    )));
}

#[test]
fn a_schedule_says_when_it_starts_and_ends() {
    let (device, clock, _) = open("schedule");
    let mut draft = block(&[VIDEO]);
    draft.schedule = Some(DraftSchedule {
        days: Vec::new(),
        start: 22 * 60,
        end: 6 * 60,
    });
    device.add_rule(draft, NOON).unwrap();

    let rule = &device.rules(NOON)[0];
    assert!(!rule.in_force);
    assert_eq!(rule.next_start, Some(NOON + 10 * HOUR));

    advance_to(&clock, NOON + 11 * HOUR);
    let rule = &device.rules(NOON + 11 * HOUR)[0];
    assert!(rule.in_force);
    assert_eq!(rule.in_force_until, Some(NOON + 18 * HOUR));
}

#[test]
fn an_older_allow_wins_against_a_later_lock() {
    let (device, clock, _) = open("allow");
    let mut allow = block(&[NOTES]);
    allow.allow = true;
    device.add_rule(allow, NOON).unwrap();
    advance_to(&clock, NOON + MINUTE);
    let mut lock = block(&[]);
    lock.everything_except = true;
    device.add_rule(lock, NOON + MINUTE).unwrap();

    advance_to(&clock, NOON + 2 * MINUTE);
    assert!(device.decide(NOTES.into(), NOON + 2 * MINUTE).is_empty());
    assert_eq!(device.decide(VIDEO.into(), NOON + 2 * MINUTE).len(), 1);
}

#[test]
fn the_day_adds_up_use_opens_unlocks_and_notifications() {
    let (device, clock, _) = open("stats");
    device.unlocked(NOON);
    let end = use_app(&device, &clock, VIDEO, NOON, 3);
    let end = use_app(&device, &clock, NOTES, end, 1);
    device.notification(NOTES.into(), end);
    // Still in front: the interval is open, and counts up to the last tick.
    device.foreground(Some(VIDEO.into()), end);
    for at in [end + 15_000, end + 30_000] {
        advance_to(&clock, at);
        device.tick(at);
    }

    let day = device.day(end + 30_000);
    assert_eq!(day.start, NOON - 8 * HOUR);
    assert_eq!(day.total_seconds, 4 * 60 + 30);
    assert_eq!(day.this_device_seconds, 4 * 60 + 30);
    assert_eq!(day.unlocks, 1);
    assert_eq!(day.notifications, 1);
    assert_eq!(day.hours[8], 4 * 60 + 30);
    assert_eq!(day.apps[0].app, VIDEO);
    assert_eq!((day.apps[0].seconds, day.apps[0].opens), (3 * 60 + 30, 2));
    assert_eq!(day.apps[1].notifications, 1);
    assert_eq!(day.devices.len(), 1);
    assert!(day.devices[0].this_device);

    let week = device.daily_totals(Some(NOTES.into()), 7, end);
    assert_eq!(week.len(), 7);
    assert_eq!(week[6].seconds, 60);
    assert_eq!(week[5].seconds, 0);

    let summary = device.app_usage(VIDEO.into(), 7, end + 30_000);
    assert_eq!(summary.today_seconds, 3 * 60 + 30);
    assert_eq!(summary.opens, 2);
}

/// Usage comes from `core/foreground` and `core/presence` intervals: time
/// with the screen off never counts, and the phone's figures agree with each
/// other however they are asked for.
#[test]
fn locked_time_is_not_use() {
    let (device, clock, _) = open("locked");
    let end = use_app(&device, &clock, VIDEO, NOON, 2);
    device.foreground(Some(VIDEO.into()), end);
    advance_to(&clock, end + 15_000);
    device.tick(end + 15_000);
    device.locked(end + 15_000);
    let back = end + 15_000 + 10 * MINUTE;
    let mut at = end + 15_000;
    while at < back {
        at += 15_000;
        advance_to(&clock, at);
        device.tick(at);
    }
    device.unlocked(back);
    let done = use_app(&device, &clock, VIDEO, back, 1);

    let day = device.day(done);
    assert_eq!(day.total_seconds, 3 * 60 + 15);
    assert_eq!(day.unlocks, 1);
    assert_eq!(day.hours.iter().sum::<u32>(), day.total_seconds);
    assert_eq!(day.apps[0].seconds, day.total_seconds);
    assert_eq!(
        device.app_usage(VIDEO.into(), 7, done).today_seconds,
        day.total_seconds
    );
    assert_eq!(
        device.daily_totals(None, 1, done)[0].seconds,
        day.total_seconds
    );
}

#[test]
fn rules_and_history_survive_a_restart() {
    let path = dir("restart");
    let clock = FakeClock::new(TimeMs(NOON));
    let device = Device::open_with_clock(
        path.clone(),
        "phone".into(),
        "Etc/UTC".into(),
        FakePlatform::new(),
        Arc::new(clock.clone()),
    )
    .unwrap();
    device.add_rule(block(&[VIDEO]), NOON).unwrap();
    let end = use_app(&device, &clock, NOTES, NOON, 2);
    drop(device);

    let device = Device::open_with_clock(
        path,
        "phone".into(),
        "Etc/UTC".into(),
        FakePlatform::new(),
        Arc::new(clock),
    )
    .unwrap();
    assert_eq!(device.decide(VIDEO.into(), end).len(), 1);
    assert_eq!(device.day(end).total_seconds, 120);
}

#[test]
fn earlier_usage_is_imported_once() {
    let (device, _, _) = open("import");
    let before = device.import_before().unwrap();
    assert_eq!(before, NOON);
    let seen = |at, app: Option<&str>| Observation {
        at,
        kind: ObservationKind::Foreground {
            app: app.map(str::to_owned),
        },
    };
    let earlier = vec![
        seen(NOON - 2 * HOUR, Some(VIDEO)),
        seen(NOON - 2 * HOUR + MINUTE, None),
        // Not before the device was made, so the tracker already saw it.
        seen(NOON + MINUTE, Some(VIDEO)),
    ];
    device.import(earlier.clone()).unwrap();
    assert_eq!(device.import_before(), None);
    device.import(earlier).unwrap();
    assert_eq!(device.day(NOON).total_seconds, 60);
}

#[test]
fn a_raw_rule_is_adopted_by_this_device() {
    let (device, _, _) = open("raw");
    let json = r#"{
        "id": "r_zzzzzzzzzzzzzzzzzzzzzzzzzz", "kind": "block",
        "owner": "p_zzzzzzzzzzzzzzzzzzzzzzzzzz", "subject": "p_zzzzzzzzzzzzzzzzzzzzzzzzzz",
        "target": { "any": [{ "domain": "example.com" }, { "app": "com.example.notes" }] },
        "action": [{ "do": "grayscale" }, { "do": "block" }]
    }"#;
    device.add_rule_json(json.into(), NOON).unwrap();
    let rule = &device.rules(NOON)[0];
    assert!(rule.custom);
    let restrictions = device.decide(NOTES.into(), NOON);
    assert_eq!(restrictions[0].actions.len(), 2);
    assert!(device.add_rule_json("[]".into(), NOON).is_err());
}

#[test]
fn node_status_devices_events_and_run_lifecycle_work() {
    let (device, _, platform) = open("lifecycle");

    let status = device.status().unwrap();
    assert!(status.account.is_none());
    assert!(!status.removed);
    assert_eq!(status.device_name, "test-phone");
    assert_eq!(device.pairing_state().unwrap(), PairingStateView::None);
    // Nothing to cancel, and no relay to invite a person through.
    assert!(matches!(
        device.cancel_pairing(),
        Err(DeviceError::NotFound(_))
    ));
    assert!(device.invite_person().is_err());

    let devices = device.devices().unwrap();
    assert_eq!(devices.len(), 1);
    assert!(devices[0].this_device);
    assert!(devices[0].valid);
    assert_eq!(devices[0].kind, "device");

    // Start, verify observing callback + live observation delivery, then stop and restart cleanly.
    device.start().unwrap();
    assert!(device.is_running());
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(platform.started.load(Ordering::SeqCst), 1);

    device.add_rule(block(&[VIDEO]), NOON).unwrap();
    device.foreground(Some(VIDEO.into()), NOON + 1_000);
    // Give the background run loop a moment to process the queued observation.
    for _ in 0..20 {
        if !platform.directives.lock().unwrap().is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(!platform.take_directives().is_empty());

    device.stop();
    assert!(!device.is_running());
    std::thread::sleep(Duration::from_millis(50));
    assert!(platform.stopped.load(Ordering::SeqCst) >= 1);

    // Restarting after stop reopens the node cleanly.
    device.start().unwrap();
    assert!(device.is_running());
    device.stop();

    // Custom app event, intent and tamper attestation are recorded and queryable.
    let event_id = device
        .add_event(
            "app.focus/session".into(),
            r#"{"minutes": 25}"#.into(),
            Some(NOON + 5_000),
        )
        .unwrap();
    device.stated_intent(VIDEO.into(), "checking a tutorial".into(), NOON + 6_000);
    device.receipt(
        ReceiptOutcome::Tamper,
        None,
        None,
        None,
        Some("accessibility off".into()),
        NOON + 7_000,
    );

    let events = device
        .query_events(EventsFilter {
            kind: Some("app.focus/*".into()),
            ..EventsFilter::default()
        })
        .unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].id, event_id);
    assert!(!events[0].trusted);

    let tampers = device
        .query_events(EventsFilter {
            kind: Some("core/receipt".into()),
            ..EventsFilter::default()
        })
        .unwrap();
    assert!(tampers
        .iter()
        .any(|e| e.data_json.contains("\"kind\":\"tamper\"")
            && e.data_json.contains("accessibility off")));
    assert!(tampers.iter().all(|e| e.trusted));

    let reports = device
        .query_events(EventsFilter {
            kind: Some("core/report".into()),
            ..EventsFilter::default()
        })
        .unwrap();
    assert_eq!(reports.len(), 1);
    assert!(reports[0].trusted);
    assert!(reports[0].data_json.contains("\"kind\":\"intent\""));
    assert!(reports[0].data_json.contains("checking a tutorial"));
}

#[test]
fn existing_standalone_install_migrates_rules_retirements_and_history() {
    let path = dir("legacy-upgrade");
    let root = PathBuf::from(&path);
    std::fs::create_dir_all(&root).unwrap();

    // Write a legacy pre-node standalone install (`device.json` + `events.jsonl`).
    let legacy_person = "p_aaaaaaaaaaaaaaaaaaaaaaaaaa";
    let legacy_client = "c_aaaaaaaaaaaaaaaaaaaaaaaaaa";
    let rules_stream = "s_rrrrrrrrrrrrrrrrrrrrrrrrrr";
    let state_stream = "s_ssssssssssssssssssssssssss";
    let detail_stream = "s_dddddddddddddddddddddddddd";
    let rule_id = "r_bbbbbbbbbbbbbbbbbbbbbbbbbb";
    let retire_event_id = "01J00000000000000000000002";

    let device_json = serde_json::json!({
        "client": legacy_client,
        "person": legacy_person,
        "rules": rules_stream,
        "state": state_stream,
        "detail": detail_stream,
        "created_at": NOON - 3 * HOUR,
        "backfilled": true
    });
    std::fs::write(
        root.join("device.json"),
        serde_json::to_string(&device_json).unwrap(),
    )
    .unwrap();

    let lines = vec![
        // A block rule with a 2-hour removal delay.
        serde_json::json!({
            "id": "01J00000000000000000000001",
            "stream": rules_stream,
            "received": NOON - 2 * HOUR,
            "body": {
                "type": "core/rule",
                "time": NOON - 2 * HOUR,
                "data": {
                    "id": rule_id,
                    "kind": "block",
                    "owner": legacy_person,
                    "subject": legacy_person,
                    "name": "No video",
                    "target": { "any": [{ "app": VIDEO }] },
                    "when": "always",
                    "action": [{ "do": "block", "close": false }],
                    "retire": { "delay_ms": 2 * HOUR }
                }
            }
        }),
        // Pending removal asked 1 hour ago -> takes effect 1 hour from NOON.
        serde_json::json!({
            "id": retire_event_id,
            "stream": rules_stream,
            "received": NOON - HOUR,
            "body": {
                "type": "core/retire",
                "time": NOON - HOUR,
                "data": { "rule": rule_id }
            }
        }),
        // 5 minutes of usage of NOTES today.
        serde_json::json!({
            "id": "01J00000000000000000000003",
            "stream": detail_stream,
            "received": NOON - 30 * MINUTE,
            "body": {
                "type": "core/usage",
                "time": NOON - 35 * MINUTE,
                "data": { "seconds": 300, "app": NOTES }
            }
        }),
        // An unlock and an app open.
        serde_json::json!({
            "id": "01J00000000000000000000004",
            "stream": detail_stream,
            "received": NOON - 36 * MINUTE,
            "body": {
                "type": "core/session",
                "time": NOON - 36 * MINUTE,
                "data": { "kind": "unlock", "cause": "unknown" }
            }
        }),
        serde_json::json!({
            "id": "01J00000000000000000000005",
            "stream": detail_stream,
            "received": NOON - 35 * MINUTE,
            "body": {
                "type": "core/session",
                "time": NOON - 35 * MINUTE,
                "data": { "kind": "open", "app": NOTES, "cause": "unknown" }
            }
        }),
    ];
    let jsonl = lines
        .into_iter()
        .map(|v| serde_json::to_string(&v).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(root.join("events.jsonl"), jsonl).unwrap();

    // Open with the node-backed Device: migration runs automatically.
    let clock = FakeClock::new(TimeMs(NOON));
    let device = Device::open_with_clock(
        path.clone(),
        "upgraded-phone".into(),
        "Etc/UTC".into(),
        FakePlatform::new(),
        Arc::new(clock.clone()),
    )
    .unwrap();

    assert!(root.join("node.db").exists());
    assert!(!root.join("device.json").exists());
    assert!(!root.join("events.jsonl").exists());
    assert_eq!(device.import_before(), None, "backfilled flag preserved");

    // Migrated rule is active, still has its pending removal countdown, and can be kept.
    let rules = device.rules(NOON);
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].id, rule_id);
    assert!(rules[0].in_force);
    assert_eq!(rules[0].retiring_at, Some(NOON + HOUR));
    assert_eq!(device.decide(VIDEO.into(), NOON).len(), 1);

    // History survived intact.
    let day = device.day(NOON);
    assert_eq!(day.total_seconds, 300);
    assert_eq!(day.unlocks, 1);
    assert_eq!(day.apps[0].app, NOTES);
    assert_eq!(day.apps[0].opens, 1);

    // Cancelling the migrated pending removal works against the node's new person id.
    device.keep_rule(rule_id.into(), NOON).unwrap();
    advance_to(&clock, NOON + 2 * HOUR);
    assert_eq!(device.rules(NOON + 2 * HOUR).len(), 1);
    assert_eq!(device.rules(NOON + 2 * HOUR)[0].retiring_at, None);
    assert_eq!(device.decide(VIDEO.into(), NOON + 2 * HOUR).len(), 1);
}

#[test]
fn expired_standalone_one_off_does_not_block_account_setup() {
    let (device, clock, _) = open("expired-one-off");
    let mut draft = block(&[VIDEO]);
    draft.until = Some(NOON + 5 * MINUTE);
    device.add_rule(draft, NOON).unwrap();

    // While the one-off lock is still active, account setup must fail closed with Conflict.
    let active_err = device
        .start_pairing("http://127.0.0.1:1".into(), "test-phone".into())
        .unwrap_err();
    assert!(
        matches!(active_err, DeviceError::Conflict { .. }),
        "expected Conflict while active, got {active_err:?}"
    );

    // Once the one-off window has passed, start_pairing retires it first and proceeds to the relay
    // (failing on transport to the closed port rather than Conflict).
    advance_to(&clock, NOON + 6 * MINUTE);
    let expired_err = device
        .start_pairing("http://127.0.0.1:1".into(), "test-phone".into())
        .unwrap_err();
    assert!(
        !matches!(expired_err, DeviceError::Conflict { .. }),
        "expired one-off should not block setup, got {expired_err:?}"
    );
    assert!(device.rules(NOON + 6 * MINUTE).is_empty());
}

#[derive(Default)]
struct FakeSecretStore {
    entries: Mutex<HashMap<String, Vec<u8>>>,
}

impl SecretStoreCallback for FakeSecretStore {
    fn get(&self, key: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
        Ok(self.entries.lock().unwrap().get(&key).cloned())
    }

    fn set(&self, key: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
        self.entries.lock().unwrap().insert(key, value);
        Ok(())
    }

    fn delete(&self, key: String) -> Result<(), SecretStoreError> {
        self.entries.lock().unwrap().remove(&key);
        Ok(())
    }
}

#[test]
fn secret_store_callback_migrates_existing_sqlite_secrets() {
    let path = dir("secret-migration");
    let clock = FakeClock::new(TimeMs(NOON));

    // Old install with no injected SecretStore keeps keys in SQLite.
    let old = Device::open_with_clock(
        path.clone(),
        "phone".into(),
        "Etc/UTC".into(),
        FakePlatform::new(),
        Arc::new(clock.clone()),
    )
    .unwrap();
    let old_id = old.status().unwrap().device_id;
    old.add_rule(block(&[VIDEO]), NOON).unwrap();
    drop(old);

    // Upgraded install injects a SecretStoreCallback via the UniFFI constructor.
    let callback = Arc::new(FakeSecretStore::default());
    struct SharedCallback(Arc<FakeSecretStore>);
    impl SecretStoreCallback for SharedCallback {
        fn get(&self, key: String) -> Result<Option<Vec<u8>>, SecretStoreError> {
            self.0.get(key)
        }
        fn set(&self, key: String, value: Vec<u8>) -> Result<(), SecretStoreError> {
            self.0.set(key, value)
        }
        fn delete(&self, key: String) -> Result<(), SecretStoreError> {
            self.0.delete(key)
        }
    }

    let upgraded = Device::open(
        path.clone(),
        "phone".into(),
        "Etc/UTC".into(),
        Box::new(FakePlatform::default()),
        Some(Box::new(SharedCallback(Arc::clone(&callback)))),
    )
    .unwrap();
    assert_eq!(upgraded.status().unwrap().device_id, old_id);
    assert_eq!(upgraded.decide(VIDEO.into(), NOON).len(), 1);
    drop(upgraded);

    // All secrets moved into the callback store and out of SQLite.
    let keys: Vec<String> = callback.entries.lock().unwrap().keys().cloned().collect();
    assert!(keys.iter().any(|k| k == "identity_key"));
    assert!(keys.iter().any(|k| k == "account_secret"));
    assert!(keys.iter().any(|k| k.starts_with("stream_private_key/")));

    let sqlite = mast_store::Store::open(PathBuf::from(&path).join("node.db")).unwrap();
    assert!(sqlite.get_identity_key().unwrap().is_none());
    assert!(sqlite.get_account_secret().unwrap().is_none());
    drop(sqlite);

    // Reopening again with the same callback store preserves identity and rules.
    let reopened = Device::open(
        path,
        "phone".into(),
        "Etc/UTC".into(),
        Box::new(FakePlatform::default()),
        Some(Box::new(SharedCallback(callback))),
    )
    .unwrap();
    assert_eq!(reopened.status().unwrap().device_id, old_id);
    assert_eq!(reopened.decide(VIDEO.into(), NOON).len(), 1);
}

#[test]
fn keeping_time_with_a_relay_can_be_turned_on_and_off() {
    let (device, clock, _) = open("time-relay");
    let off = device.clock_status().unwrap();
    assert_eq!(off.ahead_ms, 0);
    assert!(!off.corrected);
    assert_eq!(off.time_relay, None);

    // Nothing listens there: turning it on doesn't need the relay.
    let on = device
        .set_time_relay(Some("http://127.0.0.1:9".into()))
        .unwrap();
    assert!(on.corrected);
    assert_eq!(on.time_relay.as_deref(), Some("http://127.0.0.1:9"));
    assert!(device.set_time_relay(Some("not a url".into())).is_err());
    assert!(!device.set_time_relay(None).unwrap().corrected);

    // The device's clock set an hour ahead shows as Mast being behind.
    clock.set_wall(TimeMs(NOON + HOUR));
    assert_eq!(device.clock_status().unwrap().ahead_ms, HOUR);
}
