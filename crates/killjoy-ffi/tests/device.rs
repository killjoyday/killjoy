//! The node-backed FFI device, driven through a fake callback platform the way
//! the Android app drives it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use killjoy_ffi::{
    ApplyOutcome, CapPer, Device, DeviceError, DraftAction, DraftExit, DraftSchedule, EventsFilter,
    ExitCap, ExitHow, Limit, Observation, ObservationKind, PairingStateView, Per, PlatformCallback,
    PlatformCapabilities, PlatformDirective, PlatformDirectiveKind, ReceiptOutcome, RuleDraft,
    SecretStoreCallback, SecretStoreError, SiteUsage,
};
use killjoy_model::TimeMs;
use killjoy_node::clock::FakeClock;

const MINUTE: i64 = 60_000;
const HOUR: i64 = 60 * MINUTE;
/// 2026-12-07 12:00:00 UTC, a Monday.
const NOON: i64 = 1_796_644_800_000;
const VIDEO: &str = "com.google.android.youtube";
const NOTES: &str = "com.example.notes";
const BROWSER: &str = "com.android.chrome";

#[derive(Default)]
struct FakePlatform {
    started: AtomicU32,
    stopped: AtomicU32,
    rules_changed: AtomicU32,
    directives: Mutex<Vec<PlatformDirective>>,
    /// What the system's network time is ahead of the real clock by, if the
    /// phone has one.
    network_ahead: Option<i64>,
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
                "inform".into(),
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

    fn network_time(&self) -> Option<i64> {
        self.network_ahead
            .map(|ahead| killjoy_platform::now_ms().0 + ahead)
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
    let now = killjoy_node::clock::Clock::now(clock).0;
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
        sites: Vec::new(),
        everything_except: false,
        limit: None,
        limit_here_only: false,
        schedules: Vec::new(),
        until: None,
        action: DraftAction::Block { close: false },
        retire_delay_ms: 0,
        keep_until: None,
        day_starts: 240,
        exit: None,
        only_device: None,
        only_place: None,
        only_network: None,
        only_focus: None,
    }
}

/// Lets time pass to `target`, ticking as the service does.
fn wait_until(device: &Device, clock: &FakeClock, target: i64) {
    let mut at = killjoy_node::clock::Clock::now(clock).0;
    while at < target {
        at = (at + 15_000).min(target);
        advance_to(clock, at);
        device.tick(at);
    }
}

/// Keeps `app` in front from `from` for `minutes`, advancing the clock and
/// ticking as the service does.
fn use_app(device: &Device, clock: &FakeClock, app: &str, from: i64, minutes: i64) -> i64 {
    use_site(device, clock, app, None, from, minutes)
}

/// The same, with a browser showing the address `site`.
fn use_site(
    device: &Device,
    clock: &FakeClock,
    app: &str,
    site: Option<&str>,
    from: i64,
    minutes: i64,
) -> i64 {
    advance_to(clock, from);
    device.foreground(Some(app.into()), site.map(str::to_owned), from);
    let end = from + minutes * MINUTE;
    let mut at = from;
    while at < end {
        at += 15_000;
        advance_to(clock, at);
        device.tick(at);
    }
    advance_to(clock, end);
    device.foreground(None, None, end);
    end
}

#[test]
fn a_block_applies_at_once_and_only_to_its_target() {
    let (device, clock, platform) = open("block");
    device.add_rule(block(&[VIDEO]), NOON).unwrap();
    advance_to(&clock, NOON + 1_000);
    let restrictions = device.decide(Some(VIDEO.into()), None, NOON + 1_000);
    assert_eq!(restrictions.len(), 1);
    assert_eq!(
        restrictions[0].actions,
        vec![DraftAction::Block { close: false }]
    );
    assert!(device
        .decide(Some(NOTES.into()), None, NOON + 1_000)
        .is_empty());

    // Bringing the blocked app to the foreground sends a directive through the callback platform.
    device.foreground(Some(VIDEO.into()), None, NOON + 2_000);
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
fn a_rule_from_another_person_counts_once_accepted_here() {
    // Decision G (docs/security.md): someone else's rule about this phone's
    // person waits for a device of theirs to accept it. The other person and
    // their rule are put straight into the store, as the relay would hand
    // them over.
    let (device, clock, _) = open("two-people");
    let target = killjoy_model::Target::Any(vec![killjoy_model::Matcher::App(VIDEO.into())]);
    let rule =
        killjoy_node::testing::another_persons_rule_about_me(&device.node_for_tests(), target)
            .unwrap();
    let id = rule.id.to_string();
    advance_to(&clock, NOON + 1_000);
    device.tick(NOON + 1_000);

    let waiting = device
        .rules(NOON + 1_000)
        .into_iter()
        .find(|r| r.id == id)
        .unwrap();
    assert!(waiting.awaiting_acceptance);
    assert!(waiting.awaiting_you);
    assert!(!waiting.in_force);
    assert_eq!(waiting.owner_id, Some(rule.owner.to_string()));
    assert_eq!(waiting.subject_id, None, "it is about this person");
    assert!(device
        .decide(Some(VIDEO.into()), None, NOON + 1_000)
        .is_empty());

    device.accept_rule(id.clone()).unwrap();
    advance_to(&clock, NOON + 2_000);
    let accepted = device
        .rules(NOON + 2_000)
        .into_iter()
        .find(|r| r.id == id)
        .unwrap();
    assert!(!accepted.awaiting_acceptance);
    assert!(!accepted.awaiting_you);
    assert!(accepted.in_force);
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, NOON + 2_000).len(),
        1
    );

    // Accepted once and for all, and only its owner can remove it.
    assert!(matches!(
        device.accept_rule(id.clone()),
        Err(DeviceError::NotFound(_))
    ));
    assert!(matches!(
        device.retire_rule(id, NOON + 2_000),
        Err(DeviceError::Forbidden(_))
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
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, NOON + 1_000).len(),
        1
    );
    assert!(device
        .decide(Some(NOTES.into()), None, NOON + 1_000)
        .is_empty());
}

/// The editor's app list and the names on screen follow the account's own
/// mappings, as the node's summaries do: an app mapped into a category
/// reads as being in it, a category only a mapping knows is offered, and a
/// rule on that category covers the app.
#[test]
fn the_accounts_mappings_name_apps_and_categories() {
    use killjoy_model::{Label, Mapping, MappingOp, Matcher};
    let (device, clock, _) = open("mappings");
    assert_eq!(device.category_of(NOTES.into()), None);
    assert_eq!(device.app_service_name(NOTES.into()), None);
    assert!(!device
        .categories()
        .iter()
        .any(|c| c.path == "hobbies/birds"));

    let node = device.node_for_tests();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let map = |member: Matcher, label: Label| {
        let mapping = Mapping {
            op: MappingOp::Add,
            member,
            label,
        };
        runtime.block_on(node.change_mapping(mapping)).unwrap();
    };
    map(
        Matcher::App(NOTES.into()),
        Label::Category("hobbies/birds".into()),
    );
    map(
        Matcher::App(NOTES.into()),
        Label::Service("field_notes".into()),
    );
    map(
        Matcher::App(VIDEO.into()),
        Label::Category("education".into()),
    );

    assert_eq!(
        device.category_of(NOTES.into()).as_deref(),
        Some("hobbies/birds")
    );
    assert_eq!(
        device.category_of(VIDEO.into()).as_deref(),
        Some("education")
    );
    assert_eq!(
        device.app_service_name(NOTES.into()).as_deref(),
        Some("Field notes")
    );
    assert_eq!(
        device.app_service_name(VIDEO.into()).as_deref(),
        Some("YouTube")
    );
    let categories = device.categories();
    let birds = categories
        .iter()
        .find(|c| c.path == "hobbies/birds")
        .unwrap();
    assert_eq!(birds.name, "Birds");
    assert_eq!(
        categories.iter().filter(|c| c.path == "education").count(),
        1,
        "a catalogue category a mapping names is listed once"
    );

    let mut draft = block(&[]);
    draft.categories = vec!["hobbies/birds".into()];
    device.add_rule(draft, NOON).unwrap();
    advance_to(&clock, NOON + 1_000);
    assert_eq!(
        device.decide(Some(NOTES.into()), None, NOON + 1_000).len(),
        1
    );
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
    assert!(device
        .decide(Some(VIDEO.into()), None, after_one)
        .is_empty());
    let rule = &device.rules(after_one)[0];
    assert!(!rule.in_force);
    assert!(rule.shared);
    let progress = rule.progress.unwrap();
    assert_eq!((progress.value, progress.limit), (60.0, 120.0));

    let after_three = use_app(&device, &clock, VIDEO, after_one + MINUTE, 2);
    let restrictions = device.decide(Some(VIDEO.into()), None, after_three);
    assert_eq!(restrictions.len(), 1);
    // The day resets at 04:00 the next morning.
    assert_eq!(restrictions[0].until, Some(NOON + 16 * HOUR));
    assert!(device.rules(after_three)[0].in_force);

    advance_to(&clock, NOON + 17 * HOUR);
    assert!(device
        .decide(Some(VIDEO.into()), None, NOON + 17 * HOUR)
        .is_empty());
}

/// A video left playing in a floating mini viewer is use of the video app:
/// it uses up a limit on it, and the day counts each minute once.
#[test]
fn time_in_a_mini_viewer_counts_and_uses_up_a_limit() {
    let (device, clock, _) = open("mini-viewer");
    let mut draft = block(&[VIDEO]);
    draft.limit = Some(Limit::Time {
        minutes: 2,
        per: Per::Day,
    });
    device.add_rule(draft, NOON).unwrap();

    // A minute over the home screen, then two with notes in front.
    device.floating(Some(VIDEO.into()), NOON);
    wait_until(&device, &clock, NOON + MINUTE);
    assert!(device
        .decide(Some(VIDEO.into()), None, NOON + MINUTE)
        .is_empty());
    let end = use_app(&device, &clock, NOTES, NOON + MINUTE, 2);
    assert_eq!(device.decide(Some(VIDEO.into()), None, end).len(), 1);
    assert_eq!(device.rules(end)[0].progress.unwrap().value, 180.0);
    device.floating(None, end);

    let day = device.day(end);
    assert_eq!(day.total_seconds, 3 * 60);
    assert_eq!(day.this_device_seconds, 3 * 60);
    assert_eq!(day.hours[8], 3 * 60);
    let seconds = |app: &str| day.apps.iter().find(|a| a.app == app).map(|a| a.seconds);
    assert_eq!(seconds(VIDEO), Some(3 * 60));
    assert_eq!(seconds(NOTES), Some(2 * 60));
    assert_eq!(device.app_usage(VIDEO.into(), 7, end).today_seconds, 3 * 60);
    assert_eq!(device.daily_totals(None, 7, end)[6].seconds, 3 * 60);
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
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, NOON + HOUR).len(),
        1
    );

    device.keep_rule(id.clone(), NOON + HOUR).unwrap();
    advance_to(&clock, NOON + 3 * HOUR);
    assert_eq!(device.rules(NOON + 3 * HOUR)[0].retiring_at, None);
    assert_eq!(
        device
            .decide(Some(VIDEO.into()), None, NOON + 3 * HOUR)
            .len(),
        1
    );

    let ends = device.retire_rule(id, NOON + 3 * HOUR).unwrap();
    advance_to(&clock, ends - 1);
    assert_eq!(device.decide(Some(VIDEO.into()), None, ends - 1).len(), 1);
    advance_to(&clock, ends);
    assert!(device.decide(Some(VIDEO.into()), None, ends).is_empty());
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
    assert_eq!(
        device.decide(Some(NOTES.into()), None, NOON + MINUTE).len(),
        1
    );

    // Asking to remove it doesn't end it early.
    assert_eq!(device.retire_rule(id, NOON + MINUTE).unwrap(), NOON + HOUR);
    advance_to(&clock, NOON + 59 * MINUTE);
    assert_eq!(
        device
            .decide(Some(NOTES.into()), None, NOON + 59 * MINUTE)
            .len(),
        1
    );

    advance_to(&clock, NOON + HOUR);
    device.tick(NOON + HOUR);
    assert!(device.lock_out(NOON + HOUR).is_none());
    assert!(device
        .decide(Some(NOTES.into()), None, NOON + HOUR)
        .is_empty());
    assert!(device.rules(NOON + HOUR).is_empty());

    let lifted = platform.take_directives();
    assert!(lifted.iter().any(|d| matches!(
        &d.kind,
        PlatformDirectiveKind::LockOut { active: false, .. }
    )));
}

#[test]
fn a_timed_block_starts_at_once_when_the_nodes_clock_is_behind() {
    let (device, clock, _platform) = open("behind");
    // The phone's clock reads two minutes later than the node's, as it does
    // once the app has been restarted a few times.
    let wall = NOON + 2 * MINUTE;
    clock.set_wall(TimeMs(wall));
    let mut draft = block(&[NOTES]);
    draft.until = Some(wall + 15 * MINUTE);
    device.add_rule(draft, wall).unwrap();
    let holding = device.decide(Some(NOTES.into()), None, wall);
    assert_eq!(holding.len(), 1);

    // What comes back says its times by the phone's clock too, so "15
    // minutes left" is what the person reads and what is left.
    assert_eq!(holding[0].until, Some(wall + 15 * MINUTE));
    let rule = &device.rules(wall)[0];
    assert_eq!(rule.draft.until, Some(wall + 15 * MINUTE));
    assert_eq!(rule.in_force_until, Some(wall + 15 * MINUTE));
    assert_eq!(rule.added_at, wall);

    // What the phone records is in the node's time, like everything else
    // the node holds: a receipt made now is not two minutes after the rule.
    device.receipt(
        ReceiptOutcome::Attempt,
        Some(rule.id.clone()),
        None,
        Some(NOTES.into()),
        None,
        wall,
    );
    let recorded = device
        .query_events(EventsFilter {
            kind: Some("core/receipt".into()),
            ..EventsFilter::default()
        })
        .unwrap();
    assert!(recorded
        .iter()
        .any(|e| e.time == NOON && e.data_json.contains("\"kind\":\"attempt\"")));

    // It lasts the fifteen minutes it was given.
    clock.advance(14 * MINUTE);
    device.tick(wall + 14 * MINUTE);
    assert_eq!(
        device
            .decide(Some(NOTES.into()), None, wall + 14 * MINUTE)
            .len(),
        1
    );
    clock.advance(MINUTE);
    device.tick(wall + 15 * MINUTE);
    assert!(device
        .decide(Some(NOTES.into()), None, wall + 15 * MINUTE)
        .is_empty());
}

#[test]
fn a_schedule_says_when_it_starts_and_ends() {
    let (device, clock, _) = open("schedule");
    let mut draft = block(&[VIDEO]);
    draft.schedules = vec![DraftSchedule {
        days: Vec::new(),
        start: 22 * 60,
        end: 6 * 60,
    }];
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
fn a_rule_with_two_sets_of_hours_holds_in_either() {
    let (device, clock, _) = open("two-schedules");
    let mut draft = block(&[VIDEO]);
    draft.schedules = vec![
        DraftSchedule {
            days: Vec::new(),
            start: 13 * 60,
            end: 14 * 60,
        },
        DraftSchedule {
            days: Vec::new(),
            start: 16 * 60,
            end: 17 * 60,
        },
    ];
    device.add_rule(draft, NOON).unwrap();
    assert!(device.decide(Some(VIDEO.into()), None, NOON).is_empty());
    for (hour, held) in [(1, true), (3, false), (4, true), (5, false)] {
        let at = NOON + hour * HOUR + MINUTE;
        advance_to(&clock, at);
        assert_eq!(
            device.decide(Some(VIDEO.into()), None, at).len(),
            usize::from(held),
            "at {hour} pm"
        );
    }
}

#[test]
fn a_sitting_limit_starts_again_at_each_unlock() {
    let (device, clock, _) = open("sitting");
    let mut draft = block(&[VIDEO]);
    draft.limit = Some(Limit::Time {
        minutes: 2,
        per: Per::Sitting,
    });
    device.add_rule(draft, NOON).unwrap();
    device.unlocked(NOON);
    let end = use_app(&device, &clock, VIDEO, NOON, 3);
    assert_eq!(device.decide(Some(VIDEO.into()), None, end).len(), 1);

    device.locked(end + MINUTE);
    advance_to(&clock, end + 2 * MINUTE);
    device.unlocked(end + 2 * MINUTE);
    advance_to(&clock, end + 2 * MINUTE + 1_000);
    assert!(device
        .decide(Some(VIDEO.into()), None, end + 2 * MINUTE + 1_000)
        .is_empty());
}

#[test]
fn an_unlock_limit_counts_this_devices_unlocks() {
    let (device, clock, _) = open("unlocks");
    let mut draft = block(&[VIDEO]);
    draft.limit = Some(Limit::Unlocks {
        count: 2,
        per: Per::Day,
    });
    device.add_rule(draft, NOON).unwrap();
    let mut at = NOON;
    for unlock in 1..=3 {
        at += MINUTE;
        advance_to(&clock, at);
        device.locked(at);
        at += MINUTE;
        advance_to(&clock, at);
        device.unlocked(at);
        advance_to(&clock, at + 1_000);
        let held = device.decide(Some(VIDEO.into()), None, at + 1_000).len();
        assert_eq!(held, usize::from(unlock > 2), "after unlock {unlock}");
    }
    let progress = device.rules(at + 1_000)[0].progress.unwrap();
    assert_eq!((progress.value, progress.limit), (3.0, 2.0));
}

#[test]
fn a_rule_that_only_tells_sends_a_notice_and_stops_nothing() {
    let (device, clock, platform) = open("inform");
    let mut draft = block(&[VIDEO]);
    draft.action = DraftAction::Inform;
    device.add_rule(draft, NOON).unwrap();
    advance_to(&clock, NOON + 1_000);
    device.foreground(Some(VIDEO.into()), None, NOON + 1_000);
    let directives = platform.take_directives();
    assert!(directives.iter().any(|d| matches!(
        &d.kind,
        PlatformDirectiveKind::App { app, action: DraftAction::Inform } if app == VIDEO
    )));
}

fn through(how: ExitHow, opens_minutes: u32, cap: Option<ExitCap>) -> RuleDraft {
    let mut draft = block(&[VIDEO]);
    draft.exit = Some(DraftExit {
        how,
        opens_minutes,
        cap,
    });
    draft
}

#[test]
fn a_pass_opens_a_block_for_a_while_and_runs_out() {
    let (device, clock, _) = open("pass");
    let cap = ExitCap {
        count: 2,
        per: CapPer::Day,
    };
    let draft = through(ExitHow::Ask { wait_minutes: 0 }, 15, Some(cap));
    let id = device.add_rule(draft, NOON).unwrap();
    wait_until(&device, &clock, NOON + MINUTE);
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, NOON + MINUTE).len(),
        1
    );
    assert_eq!(
        device.rules(NOON + MINUTE)[0].exit.as_ref().unwrap().used,
        Some(0)
    );

    device.ask_exit(id.clone(), NOON + MINUTE).unwrap();
    let at = NOON + MINUTE + 1_000;
    wait_until(&device, &clock, at);
    assert!(
        device.decide(Some(VIDEO.into()), None, at).is_empty(),
        "the pass opens it"
    );
    let rule = &device.rules(at)[0];
    assert!(rule.lifted);
    let until = rule.lifted_until.unwrap();
    assert!((NOON + 16 * MINUTE..=NOON + 16 * MINUTE + 1_000).contains(&until));
    assert_eq!(rule.exit.as_ref().unwrap().used, Some(1));

    wait_until(&device, &clock, until + MINUTE);
    assert_eq!(
        device
            .decide(Some(VIDEO.into()), None, until + MINUTE)
            .len(),
        1,
        "and closes again"
    );

    device.ask_exit(id.clone(), until + MINUTE).unwrap();
    wait_until(&device, &clock, until + 2 * MINUTE);
    assert!(device
        .decide(Some(VIDEO.into()), None, until + 2 * MINUTE)
        .is_empty());

    // Both of the day's passes are spent.
    wait_until(&device, &clock, until + 30 * MINUTE);
    assert_eq!(
        device
            .decide(Some(VIDEO.into()), None, until + 30 * MINUTE)
            .len(),
        1
    );
    assert!(matches!(
        device.ask_exit(id.clone(), until + 30 * MINUTE),
        Err(DeviceError::Conflict(_))
    ));

    // The next day there are two again.
    let tomorrow = NOON + 17 * HOUR;
    wait_until(&device, &clock, tomorrow);
    assert_eq!(
        device.rules(tomorrow)[0].exit.as_ref().unwrap().used,
        Some(0)
    );
    device.ask_exit(id, tomorrow).unwrap();
    wait_until(&device, &clock, tomorrow + MINUTE);
    assert!(device
        .decide(Some(VIDEO.into()), None, tomorrow + MINUTE)
        .is_empty());
}

#[test]
fn an_ask_with_a_wait_opens_only_after_the_wait() {
    let (device, clock, _) = open("wait-exit");
    let draft = through(ExitHow::Ask { wait_minutes: 20 }, 10, None);
    let id = device.add_rule(draft, NOON).unwrap();
    wait_until(&device, &clock, NOON + MINUTE);
    device.ask_exit(id.clone(), NOON + MINUTE).unwrap();

    let soon = NOON + 10 * MINUTE;
    wait_until(&device, &clock, soon);
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, soon).len(),
        1,
        "still waiting"
    );
    let opens = device.rules(soon)[0]
        .exit
        .as_ref()
        .unwrap()
        .opens_at
        .unwrap();
    // The ask is stamped when the node next sends, within a tick of asking.
    assert!((NOON + 21 * MINUTE..=NOON + 21 * MINUTE + 30_000).contains(&opens));
    assert!(matches!(
        device.ask_exit(id.clone(), soon),
        Err(DeviceError::Conflict(_))
    ));

    wait_until(&device, &clock, opens + MINUTE);
    assert!(
        device
            .decide(Some(VIDEO.into()), None, opens + MINUTE)
            .is_empty(),
        "the wait is over"
    );
    let rule = &device.rules(opens + MINUTE)[0];
    assert!(rule.lifted);
    assert_eq!(rule.exit.as_ref().unwrap().opens_at, None);

    wait_until(&device, &clock, opens + 12 * MINUTE);
    assert_eq!(
        device
            .decide(Some(VIDEO.into()), None, opens + 12 * MINUTE)
            .len(),
        1
    );
    // It doesn't open a second time from the same ask.
    wait_until(&device, &clock, opens + 50 * MINUTE);
    assert_eq!(
        device
            .decide(Some(VIDEO.into()), None, opens + 50 * MINUTE)
            .len(),
        1
    );
}

#[test]
fn only_the_right_tag_opens_a_tag_rule() {
    let (device, clock, _) = open("tag");
    let draft = through(
        ExitHow::Tag {
            id: "04a1b2c3".into(),
        },
        30,
        None,
    );
    let id = device.add_rule(draft, NOON).unwrap();
    wait_until(&device, &clock, NOON + MINUTE);
    assert!(matches!(
        device.scan_tag(id.clone(), "deadbeef".into(), NOON + MINUTE),
        Err(DeviceError::Invalid(_))
    ));
    assert!(matches!(
        device.ask_exit(id.clone(), NOON + MINUTE),
        Err(DeviceError::Invalid(_))
    ));
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, NOON + MINUTE).len(),
        1
    );

    device
        .scan_tag(id, "04a1b2c3".into(), NOON + MINUTE)
        .unwrap();
    wait_until(&device, &clock, NOON + 2 * MINUTE);
    assert!(device
        .decide(Some(VIDEO.into()), None, NOON + 2 * MINUTE)
        .is_empty());
    wait_until(&device, &clock, NOON + 33 * MINUTE);
    assert_eq!(
        device
            .decide(Some(VIDEO.into()), None, NOON + 33 * MINUTE)
            .len(),
        1
    );
}

#[test]
fn time_in_another_app_earns_a_way_through_to_ask_for() {
    let (device, clock, _) = open("earn");
    let how = ExitHow::Earn {
        apps: vec![NOTES.into()],
        categories: Vec::new(),
        minutes: 5,
    };
    let id = device.add_rule(through(how, 20, None), NOON).unwrap();
    device.unlocked(NOON);
    let end = use_app(&device, &clock, NOTES, NOON, 3);
    assert_eq!(device.decide(Some(VIDEO.into()), None, end).len(), 1);
    assert_eq!(
        device.rules(end)[0].exit.as_ref().unwrap().earned_seconds,
        Some(180)
    );
    assert!(
        matches!(
            device.ask_exit(id.clone(), end),
            Err(DeviceError::Conflict(_))
        ),
        "not earned yet"
    );

    // Earned time waits to be asked for: it doesn't start running by itself.
    let end = use_app(&device, &clock, NOTES, end, 3);
    wait_until(&device, &clock, end + 10 * MINUTE);
    let at = end + 10 * MINUTE;
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, at).len(),
        1,
        "not asked for"
    );
    assert_eq!(device.rules(at)[0].exit.as_ref().unwrap().used, Some(0));

    device.ask_exit(id.clone(), at).unwrap();
    wait_until(&device, &clock, at + MINUTE);
    assert!(
        device
            .decide(Some(VIDEO.into()), None, at + MINUTE)
            .is_empty(),
        "open"
    );
    let until = device.rules(at + MINUTE)[0].lifted_until.unwrap();
    assert!((at + 20 * MINUTE..at + 21 * MINUTE).contains(&until));

    // Once a day: it can't be asked for again, however much more is earned.
    let end = use_app(&device, &clock, NOTES, until + MINUTE, 6);
    wait_until(&device, &clock, end + MINUTE);
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, end + MINUTE).len(),
        1
    );
    assert_eq!(
        device.rules(end + MINUTE)[0].exit.as_ref().unwrap().used,
        Some(1)
    );
    assert!(matches!(
        device.ask_exit(id, end + MINUTE),
        Err(DeviceError::Conflict(_))
    ));
}

/// "Earn it" as the Android build before December 2026 wrote it counted
/// `core/usage` events, which devices no longer record. An upgraded phone
/// reads it as today's form: it shows as earned time, and earning it here
/// and asking opens the block.
#[test]
fn earned_time_from_an_earlier_build_can_still_be_earned() {
    let (device, clock, _) = open("earn-earlier");
    let id = "r_abcdefghijklmnopqrstuvwxyz";
    let json = format!(
        r#"{{
        "id": "{id}", "kind": "block",
        "target": {{ "any": [{{ "app": "{VIDEO}" }}] }},
        "action": [{{ "do": "block", "close": false }}],
        "unless": {{"grants_ms":600000,"when":{{"all":[
            {{"aggregate":{{"cmp":"at_least","scope":"local","source":{{"events":{{"field":"seconds","matching":{{"app":"{NOTES}"}},"type":"core/usage"}}}},"value":300.0,"window":"day"}}}},
            {{"aggregate":{{"cmp":"at_least","scope":"local","source":{{"events":{{"matching":{{"kind":"pass","subject":"{id}"}},"type":"core/attestation"}}}},"value":1.0,"window":{{"rolling_ms":60000}}}}}},
            {{"aggregate":{{"cmp":"under","scope":"local","source":{{"events":{{"matching":{{"kind":"pass","subject":"{id}"}},"type":"core/attestation"}}}},"value":2.0,"window":"day"}}}}]}}}}
    }}"#
    );
    // Added as written, id and all: the exit names the rule's id.
    let rule =
        killjoy_node::api::NewRule::from_value(serde_json::from_str(&json).unwrap()).unwrap();
    let node = device.node_for_tests();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(node.add_rule(rule)).unwrap();
    let rule = &device.rules(NOON)[0];
    assert!(!rule.custom, "it reads as a rule the editor could make");
    assert_eq!(
        rule.draft.exit.as_ref().map(|exit| exit.how.clone()),
        Some(ExitHow::Earn {
            apps: vec![NOTES.into()],
            categories: Vec::new(),
            minutes: 5,
        })
    );

    device.unlocked(NOON);
    let end = use_app(&device, &clock, NOTES, NOON, 6);
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, end).len(),
        1,
        "not asked for"
    );
    device.ask_exit(id.into(), end).unwrap();
    wait_until(&device, &clock, end + MINUTE);
    assert!(
        device
            .decide(Some(VIDEO.into()), None, end + MINUTE)
            .is_empty(),
        "open"
    );
}

#[test]
fn time_in_a_category_earns_with_the_categories_beneath_it() {
    // WhatsApp is `social/messaging` in the catalogue, so it counts for `social`.
    let (device, clock, _) = open("earn-category");
    let how = ExitHow::Earn {
        apps: Vec::new(),
        categories: vec!["social".into()],
        minutes: 5,
    };
    let id = device.add_rule(through(how, 20, None), NOON).unwrap();
    device.unlocked(NOON);
    let end = use_app(&device, &clock, "com.whatsapp", NOON, 6);
    wait_until(&device, &clock, end + MINUTE);
    let at = end + MINUTE;
    assert!(device.rules(at)[0].exit.as_ref().unwrap().earned_seconds >= Some(300));
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, at).len(),
        1,
        "not asked for"
    );
    device.ask_exit(id, at).unwrap();
    wait_until(&device, &clock, at + MINUTE);
    assert!(
        device
            .decide(Some(VIDEO.into()), None, at + MINUTE)
            .is_empty(),
        "open"
    );
}

/// Whether the platform was told to block `app` since the last look.
fn told_to_block(platform: &FakePlatform, app: &str) -> bool {
    platform.take_directives().iter().any(|directive| {
        matches!(
            &directive.kind,
            PlatformDirectiveKind::App {
                app: blocked,
                action: DraftAction::Block { .. },
            } if blocked == app
        )
    })
}

#[test]
fn an_app_left_in_front_is_taken_back_when_its_way_through_runs_out() {
    let earn = ExitHow::Earn {
        apps: vec![NOTES.into()],
        categories: Vec::new(),
        minutes: 5,
    };
    let pass = ExitHow::Ask { wait_minutes: 0 };
    let cap = ExitCap {
        count: 2,
        per: CapPer::Day,
    };
    for (name, how, cap) in [("back-pass", pass, Some(cap)), ("back-earn", earn, None)] {
        let (device, clock, platform) = open(name);
        let id = device.add_rule(through(how, 5, cap), NOON).unwrap();
        device.unlocked(NOON);
        let end = use_app(&device, &clock, NOTES, NOON, 6);

        // The blocked app comes to the front and is sent away.
        device.foreground(Some(VIDEO.into()), None, end);
        wait_until(&device, &clock, end + 30_000);
        assert!(told_to_block(&platform, VIDEO), "{name}: blocked at first");
        // The platform says the app has gone. The node acts on an app when it
        // comes to the front, so one it believes never left is not stopped
        // again; Android reports this itself when it sends an app home.
        device.foreground(None, None, end + 30_000);

        // The way through is used, and the app is opened and left open.
        let asked = end + 30_000;
        device.ask_exit(id, asked).unwrap();
        wait_until(&device, &clock, asked + 50_000);
        device.foreground(Some(VIDEO.into()), None, asked + 50_000);
        wait_until(&device, &clock, asked + 4 * MINUTE);
        assert!(!told_to_block(&platform, VIDEO), "{name}: open meanwhile");

        // Nothing else happens on the phone. Time alone takes it back.
        wait_until(&device, &clock, asked + 6 * MINUTE);
        assert!(told_to_block(&platform, VIDEO), "{name}: taken back");
    }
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
    assert!(device
        .decide(Some(NOTES.into()), None, NOON + 2 * MINUTE)
        .is_empty());
    assert_eq!(
        device
            .decide(Some(VIDEO.into()), None, NOON + 2 * MINUTE)
            .len(),
        1
    );
}

#[test]
fn the_day_adds_up_use_opens_unlocks_and_notifications() {
    let (device, clock, _) = open("stats");
    device.unlocked(NOON);
    let end = use_app(&device, &clock, VIDEO, NOON, 3);
    let end = use_app(&device, &clock, NOTES, end, 1);
    device.notification(NOTES.into(), end);
    // Still in front: the interval is open, and counts up to the last tick.
    device.foreground(Some(VIDEO.into()), None, end);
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
/// An open counts when the front moves into the app from something else,
/// on the day's list and on the app's page alike. Going from YouTube to
/// YouTube Music, the same service, opens YouTube Music but not YouTube's
/// service again; coming back from another app opens it again.
#[test]
fn opens_count_moves_into_an_app_from_something_else() {
    const MUSIC: &str = "com.google.android.apps.youtube.music";
    let (device, clock, _) = open("opens-from");
    let mut at = NOON;
    for app in [VIDEO, MUSIC, VIDEO, NOTES, VIDEO] {
        advance_to(&clock, at);
        device.foreground(Some(app.into()), None, at);
        at += MINUTE;
        advance_to(&clock, at);
        device.tick(at);
    }
    let day = device.day(at);
    let opens = |app: &str| day.apps.iter().find(|a| a.app == app).map(|a| a.opens);
    assert_eq!(opens(VIDEO), Some(3));
    assert_eq!(opens(MUSIC), Some(1));
    assert_eq!(opens(NOTES), Some(1));
    // YouTube's page counts its service: the first open, and the one back
    // from the notes app. The moves between YouTube and YouTube Music stay
    // within it.
    assert_eq!(device.app_usage(VIDEO.into(), 7, at).opens, 2);
}

#[test]
fn locked_time_is_not_use() {
    let (device, clock, _) = open("locked");
    let end = use_app(&device, &clock, VIDEO, NOON, 2);
    device.foreground(Some(VIDEO.into()), None, end);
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
    assert_eq!(device.decide(Some(VIDEO.into()), None, end).len(), 1);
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

/// Phones before the catalogue's tree offered "Messaging apps" as the
/// category `messaging`, which is now `social/messaging`. Such a rule still
/// blocks messaging apps and reads as a rule on them, instead of quietly
/// covering nothing.
#[test]
fn a_rule_on_messaging_from_an_older_phone_still_covers_messaging_apps() {
    let (device, _, _) = open("messaging");
    let json = r#"{
        "id": "r_zzzzzzzzzzzzzzzzzzzzzzzzzz", "kind": "block",
        "owner": "p_zzzzzzzzzzzzzzzzzzzzzzzzzz", "subject": "p_zzzzzzzzzzzzzzzzzzzzzzzzzz",
        "target": { "any": [{ "category": "messaging" }] },
        "action": [{ "do": "block" }]
    }"#;
    device.add_rule_json(json.into(), NOON).unwrap();
    assert_eq!(
        device.decide(Some("com.whatsapp".into()), None, NOON).len(),
        1
    );
    assert_eq!(
        device
            .decide(Some("org.thoughtcrime.securesms".into()), None, NOON)
            .len(),
        1
    );
    assert!(device.decide(Some(VIDEO.into()), None, NOON).is_empty());
    let rule = &device.rules(NOON)[0];
    assert!(!rule.custom);
    assert_eq!(rule.draft.categories, vec!["social/messaging".to_string()]);
}

#[test]
fn a_raw_rule_is_adopted_by_this_device() {
    let (device, _, _) = open("raw");
    let json = r#"{
        "id": "r_zzzzzzzzzzzzzzzzzzzzzzzzzz", "kind": "block",
        "owner": "p_zzzzzzzzzzzzzzzzzzzzzzzzzz", "subject": "p_zzzzzzzzzzzzzzzzzzzzzzzzzz",
        "target": { "any": [{ "service": "youtube" }, { "app": "com.example.notes" }] },
        "action": [{ "do": "grayscale" }, { "do": "block" }]
    }"#;
    device.add_rule_json(json.into(), NOON).unwrap();
    let rule = &device.rules(NOON)[0];
    assert!(rule.custom);
    let restrictions = device.decide(Some(NOTES.into()), None, NOON);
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
    device.foreground(Some(VIDEO.into()), None, NOON + 1_000);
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
    assert_eq!(device.decide(Some(VIDEO.into()), None, NOON).len(), 1);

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
    assert_eq!(
        device
            .decide(Some(VIDEO.into()), None, NOON + 2 * HOUR)
            .len(),
        1
    );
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
    assert_eq!(upgraded.decide(Some(VIDEO.into()), None, NOON).len(), 1);
    drop(upgraded);

    // All secrets moved into the callback store and out of SQLite.
    let keys: Vec<String> = callback.entries.lock().unwrap().keys().cloned().collect();
    assert!(keys.iter().any(|k| k == "identity_key"));
    assert!(keys.iter().any(|k| k == "account_secret"));
    assert!(keys.iter().any(|k| k.starts_with("stream_private_key/")));

    let sqlite = killjoy_store::Store::open(PathBuf::from(&path).join("node.db")).unwrap();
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
    assert_eq!(reopened.decide(Some(VIDEO.into()), None, NOON).len(), 1);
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

    // The device's clock set an hour ahead shows as Killjoy being behind.
    clock.set_wall(TimeMs(NOON + HOUR));
    assert_eq!(device.clock_status().unwrap().ahead_ms, HOUR);
}

/// Whether a directive to block `app` is among `directives`.
fn blocks(directives: &[PlatformDirective], app: &str) -> bool {
    directives.iter().any(|d| {
        matches!(
            &d.kind,
            PlatformDirectiveKind::App { app: on, action: DraftAction::Block { .. } } if on == app
        )
    })
}

#[test]
fn a_site_is_blocked_in_a_browser_and_the_browser_is_not() {
    let (device, clock, platform) = open("site-block");
    let mut draft = block(&[]);
    draft.sites = vec!["reddit.com".into()];
    device.add_rule(draft, NOON).unwrap();
    advance_to(&clock, NOON + 1_000);

    let on = |address: &str| {
        device
            .decide(Some(BROWSER.into()), Some(address.into()), NOON + 1_000)
            .len()
    };
    assert_eq!(on("old.reddit.com/r/all"), 1);
    assert_eq!(on("https://www.reddit.com"), 1);
    assert_eq!(on("en.wikipedia.org/wiki/Reddit"), 0);
    assert_eq!(on("notreddit.com"), 0);
    // The browser's own pages, and a browser whose address can't be read.
    assert_eq!(on("chrome://newtab"), 0);
    assert!(device
        .decide(Some(BROWSER.into()), None, NOON + 1_000)
        .is_empty());

    // The core is told the site with the app, and acts when it is the blocked one.
    device.foreground(
        Some(BROWSER.into()),
        Some("en.wikipedia.org/wiki/Reddit".into()),
        NOON + 2_000,
    );
    assert!(!blocks(&platform.take_directives(), BROWSER));
    advance_to(&clock, NOON + 3_000);
    device.foreground(
        Some(BROWSER.into()),
        Some("www.reddit.com/r/all".into()),
        NOON + 3_000,
    );
    assert!(blocks(&platform.take_directives(), BROWSER));
}

#[test]
fn time_on_a_site_uses_up_its_limit_and_other_sites_do_not() {
    let (device, clock, _) = open("site-limit");
    let mut draft = block(&[]);
    draft.sites = vec!["reddit.com".into()];
    draft.limit = Some(Limit::Time {
        minutes: 5,
        per: Per::Day,
    });
    device.add_rule(draft, NOON).unwrap();
    let held = |at: i64| {
        device
            .decide(Some(BROWSER.into()), Some("reddit.com".into()), at)
            .len()
    };

    let end = use_site(&device, &clock, BROWSER, Some("en.wikipedia.org"), NOON, 10);
    assert_eq!(held(end), 0);
    assert_eq!(device.rules(end)[0].progress.unwrap().value, 0.0);

    let end = use_site(
        &device,
        &clock,
        BROWSER,
        Some("old.reddit.com/r/all"),
        end,
        6,
    );
    assert_eq!(device.rules(end)[0].progress.unwrap().value, 360.0);
    assert_eq!(held(end), 1);
    assert!(device.decide(Some(BROWSER.into()), None, end).is_empty());

    // The day's figures count it all as time in the browser.
    let day = device.day(end);
    assert_eq!(day.total_seconds, 16 * 60);
    let browser = day.apps.iter().find(|a| a.app == BROWSER).unwrap();
    assert_eq!(browser.seconds, 16 * 60);
}

#[test]
fn a_day_says_how_long_each_site_was_open() {
    let (device, clock, _) = open("site-usage");
    let wiki = "en.wikipedia.org/wiki/Sail";
    let end = use_site(&device, &clock, BROWSER, Some(wiki), NOON, 10);
    let end = use_site(&device, &clock, BROWSER, Some("old.reddit.com"), end, 4);
    // A page that isn't a site, such as a new tab, is the browser's alone.
    let end = use_site(&device, &clock, BROWSER, None, end, 2);
    let end = use_site(&device, &clock, BROWSER, Some("wikipedia.org"), end, 1);
    let end = use_app(&device, &clock, VIDEO, end, 3);

    let sites = |sites: &[SiteUsage]| -> Vec<(String, u32)> {
        sites
            .iter()
            .map(|s| (s.domain.clone(), s.seconds))
            .collect()
    };
    let by_time = vec![
        ("wikipedia.org".to_owned(), 11 * 60),
        ("reddit.com".to_owned(), 4 * 60),
    ];

    let day = device.day(end);
    let browser = day.apps.iter().find(|a| a.app == BROWSER).unwrap();
    assert_eq!(browser.seconds, 17 * 60);
    assert_eq!(sites(&browser.sites), by_time);
    let video = day.apps.iter().find(|a| a.app == VIDEO).unwrap();
    assert!(video.sites.is_empty());

    // The browser's own page has the same list.
    let page = device.app_usage(BROWSER.into(), 7, end);
    assert_eq!(page.today_seconds, 17 * 60);
    assert_eq!(sites(&page.sites), by_time);

    // A site's page is about that site alone, however its address is put.
    let site = device.site_usage("https://www.wikipedia.org/".into(), 7, end);
    assert_eq!(site.app, "wikipedia.org");
    assert_eq!(site.today_seconds, 11 * 60);
    assert_eq!(site.this_device_today_seconds, 11 * 60);
    assert_eq!(site.week.last().unwrap().seconds, 11 * 60);
    // It was gone to twice: from the home screen, and from a blank page.
    assert_eq!(site.opens, 2);
    assert!(site.sites.is_empty());
    assert_eq!(
        device
            .site_usage("example.com".into(), 7, end)
            .today_seconds,
        0
    );
}

#[test]
fn a_browser_can_be_blocked_apart_from_some_sites() {
    let (device, clock, _) = open("site-allow");
    device.add_rule(block(&[BROWSER]), NOON).unwrap();
    let mut allow = block(&[]);
    allow.allow = true;
    allow.sites = vec!["wikipedia.org".into()];
    device.add_rule(allow, NOON).unwrap();
    // An allow counts from when the relay has it; alone, this device's word does.
    wait_until(&device, &clock, NOON + MINUTE);

    let at = NOON + MINUTE;
    let held = |site: Option<&str>| {
        device
            .decide(Some(BROWSER.into()), site.map(str::to_owned), at)
            .len()
    };
    assert_eq!(held(Some("en.wikipedia.org/wiki/Killjoy")), 0);
    assert_eq!(held(Some("reddit.com")), 1);
    assert_eq!(held(None), 1);

    // Everything except one site: the same, as one rule.
    let (device, clock, _) = open("site-except");
    let mut except = block(&[]);
    except.everything_except = true;
    except.sites = vec!["wikipedia.org".into()];
    device.add_rule(except, NOON).unwrap();
    advance_to(&clock, at);
    let held = |app: &str, site: Option<&str>| {
        device
            .decide(Some(app.into()), site.map(str::to_owned), at)
            .len()
    };
    assert_eq!(held(BROWSER, Some("en.wikipedia.org/wiki/Killjoy")), 0);
    assert_eq!(held(BROWSER, Some("reddit.com")), 1);
    assert_eq!(held(BROWSER, None), 1);
    assert_eq!(held(NOTES, None), 1);
}

/// A phone opened the way the app opens it keeps time with the network time
/// its host reports: with no account and no block, the node takes it whole
/// soon after it starts, and says its clock is corrected.
#[test]
fn a_phone_keeps_time_with_the_network_time_its_host_reports() {
    let platform = FakePlatform {
        network_ahead: Some(3 * HOUR),
        ..FakePlatform::default()
    };
    let device = Device::open(
        dir("network-time"),
        "test-phone".into(),
        "Etc/UTC".into(),
        Box::new(platform),
        None,
    )
    .unwrap();
    device.start().unwrap();
    let mut clock = device.clock_status().unwrap();
    for _ in 0..100 {
        if clock.measured_at.is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
        clock = device.clock_status().unwrap();
    }
    device.stop();
    assert!(clock.corrected, "{clock:?}");
    assert_eq!(clock.time_relay, None);
    // Killjoy's clock is now three hours ahead of this machine's.
    assert!((clock.ahead_ms + 3 * HOUR).abs() < 10_000, "{clock:?}");
}

#[test]
fn rule_view_exposes_v2_exit_metadata_and_retire_buyout() {
    let (device, clock, _) = open("v2-primitives");
    let me = device.status().unwrap().device_id;
    let json = serde_json::json!({
        "kind": "block",
        "name": "Pay to unlock",
        "target": { "any": [{ "app": VIDEO }] },
        "when": "always",
        "unless": {
            "when": {
                "aggregate": {
                    "source": { "events": { "type": "app.pay/unlock", "from": me } },
                    "window": { "rolling_ms": 1_800_000 },
                    "cmp": "at_least",
                    "value": 1
                }
            },
            "grants_ms": 1_800_000,
            "label": "Pay $5 to unlock for 30 minutes",
            "url": "https://pay.example.com/unlock"
        },
        "action": [{ "do": "block" }],
        "retire": {
            "delay_ms": 86_400_000,
            "or_event": {
                "type": "app.pay/buyout",
                "from": me
            }
        }
    })
    .to_string();
    let id = device.add_rule_json(json, NOON).unwrap();
    advance_to(&clock, NOON + MINUTE);
    let view = device
        .rules(NOON + MINUTE)
        .into_iter()
        .find(|r| r.id == id)
        .expect("rule present");
    assert!(!view.unreadable);
    assert!(view.in_force);
    assert_eq!(
        view.exit_label.as_deref(),
        Some("Pay $5 to unlock for 30 minutes")
    );
    assert_eq!(
        view.exit_url.as_deref(),
        Some("https://pay.example.com/unlock")
    );
    let buyout = view.retire_or_event.expect("retire_or_event present");
    assert_eq!(buyout.kind, "app.pay/buyout");
    assert_eq!(buyout.from_id, me);
    assert_eq!(buyout.from_name.as_deref(), Some("test-phone"));
}

#[test]
fn standalone_device_reports_sign_in_status_and_refuses_detach_or_cancel() {
    let (device, _, _) = open("account-sign-in-standalone");
    let status = device.account_sign_in_status().unwrap();
    assert!(!status.has_account);
    assert!(!status.signed_in);
    assert!(status.keeper_id.is_none());
    assert!(!status.can_attach);
    assert!(status.attach_blocked_reason.is_some());
    assert_eq!(status.accounts_url, killjoy_node::DEFAULT_ACCOUNTS_URL);
    assert_eq!(status.link, killjoy_ffi::AccountLinkStateView::None);

    assert_eq!(
        device.account_link_state().unwrap(),
        killjoy_ffi::AccountLinkStateView::None
    );
    assert!(matches!(
        device.cancel_account_link(),
        Err(DeviceError::NotFound(_))
    ));
    assert!(matches!(
        device.detach_account(),
        Err(DeviceError::Unavailable(_))
    ));
}

#[test]
fn places_and_context_observations_enforce_and_update_views() {
    let (device, clock, _) = open("places-and-context");
    device
        .add_place_zone(
            "Office".into(),
            killjoy_ffi::PlaceZoneInput::Circle {
                lat: -33.8688,
                lon: 151.2093,
                radius_m: 200.0,
            },
        )
        .unwrap();
    device
        .add_place_zone(
            "Office".into(),
            killjoy_ffi::PlaceZoneInput::Wifi {
                ssid: "OfficeWiFi".into(),
            },
        )
        .unwrap();

    let mut rule = block(&[VIDEO]);
    rule.name = "Work focus".into();
    rule.only_place = Some(killjoy_ffi::DraftPlace {
        name: "Office".into(),
        away: false,
        shared: false,
    });
    rule.only_device = Some(killjoy_ffi::DraftDevice::Platform {
        platform: "android".into(),
    });
    device.add_rule(rule, NOON).unwrap();

    // Active rule with a circle place signals that the phone needs GPS.
    let ctx = device.context_status().unwrap();
    assert!(ctx.needs_location);

    // Without a location fix or matching Wi-Fi, fail closed: blocked!
    advance_to(&clock, NOON + 1_000);
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, NOON + 1_000).len(),
        1
    );

    // A fresh fix far away without Wi-Fi state still fails closed because the
    // Office place also has a Wi-Fi zone whose state is unknown.
    advance_to(&clock, NOON + 2_000);
    device.observe_location(-33.9000, 151.2093, Some(15.0), NOON + 2_000);
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, NOON + 2_000).len(),
        1
    );

    // Once Wi-Fi state is observed (disconnected / other network), both zones
    // are known to be false and the block lifts.
    advance_to(&clock, NOON + 2_500);
    device.observe_context("network".into(), "".into(), NOON + 2_500);
    assert!(device
        .decide(Some(VIDEO.into()), None, NOON + 2_500)
        .is_empty());

    // Connecting to OfficeWiFi matches the place and blocks again.
    advance_to(&clock, NOON + 3_000);
    device.observe_context("network".into(), "OfficeWiFi".into(), NOON + 3_000);
    assert_eq!(
        device.decide(Some(VIDEO.into()), None, NOON + 3_000).len(),
        1
    );
    let places = device.places().unwrap();
    assert_eq!(places.len(), 1);
    assert_eq!(places[0].name, "Office");
    assert!(places[0].inside);
    assert_eq!(places[0].rule_count, 1);
    assert_eq!(places[0].zones.len(), 2);

    // Focus mode condition also works cleanly.
    advance_to(&clock, NOON + 4_000);
    let mut dnd_rule = block(&[NOTES]);
    dnd_rule.only_focus = Some(killjoy_ffi::DraftFocus::Dnd);
    device.add_rule(dnd_rule, NOON + 4_000).unwrap();
    advance_to(&clock, NOON + 5_000);
    device.observe_context("focus_mode".into(), "off".into(), NOON + 5_000);
    assert!(device
        .decide(Some(NOTES.into()), None, NOON + 5_000)
        .is_empty());
    advance_to(&clock, NOON + 6_000);
    device.observe_context("focus_mode".into(), "dnd".into(), NOON + 6_000);
    assert_eq!(
        device.decide(Some(NOTES.into()), None, NOON + 6_000).len(),
        1
    );
}

#[test]
fn local_selection_is_scoped_and_expires_offline() {
    let (device, clock, _) = open("ios-selection");
    assert!(device.prepare_selection(NOON, NOON + MINUTE).is_err());
    assert!(device.prepare_selection(NOON, NOON + 24 * HOUR).is_err());
    let window = device.prepare_usage_window(NOON, NOON + 25 * HOUR).unwrap();
    assert!(device.commit_selection(window).is_err());
    assert!(device.prepare_usage_window(NOON, NOON + 26 * HOUR).is_err());
    let plan = device
        .prepare_selection(NOON + MINUTE, NOON + HOUR)
        .unwrap();
    let id = device.commit_selection(plan.clone()).unwrap();
    let rule = device.rules(NOON).into_iter().find(|r| r.id == id).unwrap();
    assert!(!rule.in_force);
    assert!(rule.json.contains(&device.status().unwrap().device_id));
    assert!(rule.json.contains("local"));
    advance_to(&clock, NOON + MINUTE);
    let active = device.refresh_selection(plan).unwrap();
    assert_eq!(
        killjoy_ffi::selection_phase(active.clone()),
        killjoy_ffi::SelectionPhase::Active
    );
    assert!(device.rules(NOON + MINUTE)[0].in_force);
    assert!(device
        .decide(Some(VIDEO.into()), None, NOON + MINUTE)
        .is_empty());
    advance_to(&clock, NOON + HOUR);
    let expired = device.refresh_selection(active).unwrap();
    assert_eq!(
        killjoy_ffi::selection_phase(expired),
        killjoy_ffi::SelectionPhase::Ended
    );
    assert!(!device.rules(NOON + HOUR).iter().any(|r| r.in_force));
}

#[test]
fn iphone_repeating_selection_uses_engine_pass_and_delayed_retirement() {
    let (device, clock, _) = open("ios-repeat");
    let plan = device
        .prepare_repeating_selection(
            NOON,
            DraftSchedule {
                days: vec![1, 2, 3, 4, 5],
                start: 720,
                end: 780,
            },
            "Etc/UTC".into(),
        )
        .unwrap();
    let id = device
        .commit_selection_with_exit(
            plan.clone(),
            Some(DraftExit {
                how: ExitHow::Ask { wait_minutes: 0 },
                opens_minutes: 10,
                cap: Some(ExitCap {
                    count: 1,
                    per: CapPer::Day,
                }),
            }),
        )
        .unwrap();
    wait_until(&device, &clock, NOON + MINUTE);
    assert!(device.rules(NOON + MINUTE)[0].in_force);
    assert!(device.selection_lift(id.clone()).unwrap().is_none());
    device.ask_exit(id.clone(), NOON + MINUTE).unwrap();
    wait_until(&device, &clock, NOON + 2 * MINUTE);
    assert!(device.selection_lift(id.clone()).unwrap().is_some());
    wait_until(&device, &clock, NOON + 15 * MINUTE);
    assert!(device.selection_lift(id.clone()).unwrap().is_none());
    assert!(device.ask_exit(id.clone(), NOON + 15 * MINUTE).is_err());
    device.retire_rule(id.clone(), NOON + 15 * MINUTE).unwrap();
    assert!(!device.retired_selections().unwrap().contains(&id));
    wait_until(&device, &clock, NOON + 25 * HOUR);
    assert!(device.retired_selections().unwrap().contains(&id));
}

#[test]
fn iphone_only_links_exact_schedules_and_keeps_allowances_private() {
    let (device, _, _) = open("ios-links");
    let mut draft = block(&[VIDEO]);
    draft.schedules.push(DraftSchedule {
        days: vec![1],
        start: 700,
        end: 800,
    });
    let id = device.add_rule(draft.clone(), NOON).unwrap();
    draft.schedules.push(DraftSchedule {
        days: vec![2],
        start: 700,
        end: 800,
    });
    device.add_rule(draft, NOON).unwrap();
    let links = device.linkable_selections().unwrap();
    assert_eq!(links.len(), 1);
    assert_eq!(links[0].rule_id, id);
    assert!(device.commit_selection(links[0].plan.clone()).is_err());
    let plan = device
        .repeating_allowance(NOON, vec![1, 3, 5], "Etc/UTC".into())
        .unwrap();
    assert_eq!(
        killjoy_ffi::selection_day(plan.clone()),
        Some(NOON - 12 * HOUR)
    );
    assert!(device.commit_selection(plan).is_err());
}
