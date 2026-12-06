//! The standalone device, driven the way the Android app drives it.

use std::path::PathBuf;
use std::sync::Arc;

use mast_ffi::{
    Device, DraftAction, DraftSchedule, Limit, Observation, ObservationKind, Per, RuleDraft,
};

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
/// 2026-12-07 12:00:00 UTC, a Monday.
const NOON: i64 = 1_796_644_800_000;
const VIDEO: &str = "com.google.android.youtube";
const NOTES: &str = "com.example.notes";

fn dir(name: &str) -> String {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("device-{name}"));
    let _ = std::fs::remove_dir_all(&path);
    path.to_string_lossy().into_owned()
}

fn open(name: &str) -> Arc<Device> {
    Device::open(dir(name), "Etc/UTC".into(), NOON).unwrap()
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

/// Keeps `app` in front from `from` for `minutes`, ticking as the service does.
fn use_app(device: &Device, app: &str, from: i64, minutes: i64) -> i64 {
    device.foreground(Some(app.into()), from);
    let end = from + minutes * MINUTE;
    let mut at = from;
    while at < end {
        at += 15_000;
        device.tick(at);
    }
    device.foreground(None, end);
    end
}

#[test]
fn a_block_applies_at_once_and_only_to_its_target() {
    let device = open("block");
    device.add_rule(block(&[VIDEO]), NOON).unwrap();
    let restrictions = device.decide(VIDEO.into(), NOON + 1);
    assert_eq!(restrictions.len(), 1);
    assert_eq!(
        restrictions[0].actions,
        vec![DraftAction::Block { close: false }]
    );
    assert!(device.decide(NOTES.into(), NOON + 1).is_empty());
}

#[test]
fn a_category_block_covers_apps_the_catalogue_knows() {
    let device = open("category");
    let mut draft = block(&[]);
    draft.categories = vec!["video".into()];
    device.add_rule(draft, NOON).unwrap();
    assert_eq!(device.category_of(VIDEO.into()).as_deref(), Some("video"));
    assert_eq!(device.decide(VIDEO.into(), NOON + 1).len(), 1);
    assert!(device.decide(NOTES.into(), NOON + 1).is_empty());
}

#[test]
fn a_daily_limit_bites_once_it_is_used_up_and_lifts_at_the_day_reset() {
    let device = open("limit");
    let mut draft = block(&[VIDEO]);
    draft.limit = Some(Limit::Time {
        minutes: 2,
        per: Per::Day,
    });
    device.add_rule(draft, NOON).unwrap();

    let after_one = use_app(&device, VIDEO, NOON, 1);
    assert!(device.decide(VIDEO.into(), after_one).is_empty());
    let rule = &device.rules(after_one)[0];
    assert!(!rule.in_force);
    let progress = rule.progress.unwrap();
    assert_eq!((progress.value, progress.limit), (60.0, 120.0));

    let after_three = use_app(&device, VIDEO, after_one + MINUTE, 2);
    let restrictions = device.decide(VIDEO.into(), after_three);
    assert_eq!(restrictions.len(), 1);
    // The day resets at 04:00 the next morning.
    assert_eq!(restrictions[0].until, Some(NOON + 16 * HOUR));
    assert!(device.rules(after_three)[0].in_force);
    assert!(device.decide(VIDEO.into(), NOON + 17 * HOUR).is_empty());
}

#[test]
fn removing_a_block_takes_its_delay_and_can_be_taken_back() {
    let device = open("retire");
    let mut draft = block(&[VIDEO]);
    draft.retire_delay_ms = 2 * HOUR as u64;
    let id = device.add_rule(draft, NOON).unwrap();

    let ends = device.retire_rule(id.clone(), NOON + MINUTE).unwrap();
    assert_eq!(ends, NOON + MINUTE + 2 * HOUR);
    assert_eq!(device.rules(NOON + HOUR)[0].retiring_at, Some(ends));
    assert_eq!(device.decide(VIDEO.into(), NOON + HOUR).len(), 1);

    device.keep_rule(id.clone(), NOON + HOUR).unwrap();
    assert_eq!(device.rules(NOON + 3 * HOUR)[0].retiring_at, None);
    assert_eq!(device.decide(VIDEO.into(), NOON + 3 * HOUR).len(), 1);

    let ends = device.retire_rule(id, NOON + 3 * HOUR).unwrap();
    assert!(device.decide(VIDEO.into(), ends - 1).len() == 1);
    assert!(device.decide(VIDEO.into(), ends).is_empty());
    assert!(device.rules(ends).is_empty());
}

#[test]
fn a_timed_lock_covers_everything_and_ends_by_itself() {
    let device = open("lock");
    let mut draft = block(&[]);
    draft.everything_except = true;
    draft.until = Some(NOON + HOUR);
    draft.action = DraftAction::LockOut {
        allow: vec!["com.example.dialer".into()],
        screen_off: true,
    };
    let id = device.add_rule(draft, NOON).unwrap();

    let lock = device.lock_out(NOON + MINUTE).unwrap();
    assert_eq!(lock.until, Some(NOON + HOUR));
    assert!(matches!(lock.actions[0], DraftAction::LockOut { .. }));
    assert_eq!(device.decide(NOTES.into(), NOON + MINUTE).len(), 1);

    // Asking to remove it doesn't end it early.
    assert_eq!(device.retire_rule(id, NOON + MINUTE).unwrap(), NOON + HOUR);
    assert_eq!(device.decide(NOTES.into(), NOON + 59 * MINUTE).len(), 1);

    assert!(device.lock_out(NOON + HOUR).is_none());
    assert!(device.decide(NOTES.into(), NOON + HOUR).is_empty());
    assert!(device.rules(NOON + HOUR).is_empty());
}

#[test]
fn a_schedule_says_when_it_starts_and_ends() {
    let device = open("schedule");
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

    let rule = &device.rules(NOON + 11 * HOUR)[0];
    assert!(rule.in_force);
    assert_eq!(rule.in_force_until, Some(NOON + 18 * HOUR));
}

#[test]
fn an_older_allow_wins_against_a_later_lock() {
    let device = open("allow");
    let mut allow = block(&[NOTES]);
    allow.allow = true;
    device.add_rule(allow, NOON).unwrap();
    let mut lock = block(&[]);
    lock.everything_except = true;
    device.add_rule(lock, NOON + MINUTE).unwrap();

    assert!(device.decide(NOTES.into(), NOON + 2 * MINUTE).is_empty());
    assert_eq!(device.decide(VIDEO.into(), NOON + 2 * MINUTE).len(), 1);
}

#[test]
fn the_day_adds_up_use_opens_unlocks_and_notifications() {
    let device = open("stats");
    device.unlocked(NOON);
    let end = use_app(&device, VIDEO, NOON, 3);
    let end = use_app(&device, NOTES, end, 1);
    device.notification(NOTES.into(), end);
    // Still in front, and not yet written out by the tracker.
    device.foreground(Some(VIDEO.into()), end);

    let day = device.day(end + 30_000);
    assert_eq!(day.start, NOON - 8 * HOUR);
    assert_eq!(day.total_seconds, 4 * 60 + 30);
    assert_eq!(day.unlocks, 1);
    assert_eq!(day.notifications, 1);
    assert_eq!(day.hours[8], 4 * 60 + 30);
    assert_eq!(day.apps[0].app, VIDEO);
    assert_eq!((day.apps[0].seconds, day.apps[0].opens), (3 * 60 + 30, 2));
    assert_eq!(day.apps[1].notifications, 1);

    let week = device.daily_totals(Some(NOTES.into()), 7, end);
    assert_eq!(week.len(), 7);
    assert_eq!(week[6].seconds, 60);
    assert_eq!(week[5].seconds, 0);
}

#[test]
fn rules_and_history_survive_a_restart() {
    let path = dir("restart");
    let device = Device::open(path.clone(), "Etc/UTC".into(), NOON).unwrap();
    device.add_rule(block(&[VIDEO]), NOON).unwrap();
    let end = use_app(&device, NOTES, NOON, 2);
    drop(device);

    let device = Device::open(path, "Etc/UTC".into(), end).unwrap();
    assert_eq!(device.decide(VIDEO.into(), end).len(), 1);
    assert_eq!(device.day(end).total_seconds, 120);
}

#[test]
fn earlier_usage_is_imported_once() {
    let device = open("import");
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
    let device = open("raw");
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
