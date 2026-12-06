//! A standalone device: the engine, the usage tracker and the catalogue
//! behind one object an app can call.
//!
//! This is the part of `docs/node.md` a single device needs before
//! `mast-node` exists: observations go through the tracker and become
//! events, every event is applied to the engine and appended to a file, and
//! "sending" is a loopback that stamps `received` from the local clock.
//! There are no keys, no relay and no other devices. When the node is
//! wired in, it replaces the inside of [`Device`]; the methods an app calls
//! should not need to change.

use std::collections::{BTreeMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{Datelike, NaiveDate, TimeZone, Timelike};
use chrono_tz::Tz;
use mast_catalog::Catalog;
use mast_engine::{Activity, ClientFacts, Engine, Evaluation, Facts, Now, StreamFacts};
use mast_model::{
    Action, AddBlockCap, Body, Cancel, ClientId, ClientKind, Condition, CoreEvent, Decoded,
    EventId, PersonId, Receipt, ReceiptKind, Report, Retire, Rule, RuleCaps, RuleId, RuleKind,
    RuleTime, Schedule, StreamClass, StreamId, TimeMs, Window,
};
use mast_node::tracker::{Foreground, Signal, Tracker};
use rand::Rng as _;
use serde::{Deserialize, Serialize};

use crate::draft::{draft_from_rule, first_limit, rule_from_draft, DraftAction, RuleDraft};

/// Usage older than this is dropped when the device is opened. The longest
/// window a rule can count over is a week.
const KEEP_HISTORY_MS: i64 = 9 * TimeMs::DAY;
/// The tracker writes an open interval out after a minute; a live figure
/// never needs to add more than that (plus a late tick).
const MAX_LIVE_MS: i64 = 90_000;

#[derive(Debug, thiserror::Error, uniffi::Error)]
#[uniffi(flat_error)]
pub enum DeviceError {
    #[error("{0}")]
    Invalid(String),
    #[error("Mast couldn't read or write its data: {0}")]
    Storage(String),
}

impl From<std::io::Error> for DeviceError {
    fn from(error: std::io::Error) -> Self {
        Self::Storage(error.to_string())
    }
}

/// One block that restricts an app right now.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Restriction {
    pub rule_id: String,
    pub rule_name: String,
    /// In order of preference: use the first one the platform can enforce.
    pub actions: Vec<DraftAction>,
    /// When the rule stops being in force, if that can be known ahead.
    pub until: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, uniffi::Record)]
pub struct Progress {
    /// Seconds or opens so far in the limit's window.
    pub value: f64,
    pub limit: f64,
}

/// A rule and where it stands now.
#[derive(Debug, Clone, PartialEq, uniffi::Record)]
pub struct RuleView {
    pub id: String,
    pub draft: RuleDraft,
    /// The rule holds something `draft` can't express.
    pub custom: bool,
    pub json: String,
    pub added_at: i64,
    pub in_force: bool,
    /// While in force: when it stops, if that can be known ahead.
    pub in_force_until: Option<i64>,
    /// For a scheduled rule not in force: when its next window starts.
    pub next_start: Option<i64>,
    pub progress: Option<Progress>,
    /// Removal has been asked for and takes effect at this time.
    pub retiring_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct AppStats {
    pub app: String,
    pub seconds: u32,
    pub opens: u32,
    pub notifications: u32,
}

/// One of the device's days, which run from 04:00 to 04:00.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DayStats {
    pub start: i64,
    pub end: i64,
    pub total_seconds: u32,
    pub unlocks: u32,
    pub notifications: u32,
    /// Seconds of use in each hour of the day, from `start`.
    pub hours: Vec<u32>,
    /// Most used first.
    pub apps: Vec<AppStats>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct DayTotal {
    pub start: i64,
    pub seconds: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ObservationKind {
    /// `None` when nothing trackable is in front, such as the home screen.
    Foreground {
        app: Option<String>,
    },
    Locked,
    Unlocked,
}

/// Something the platform saw in the past, for [`Device::import`].
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct Observation {
    pub at: i64,
    pub kind: ObservationKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum ReceiptOutcome {
    /// An action was applied.
    Enforced,
    /// The person tried to use something that was blocked.
    Attempt,
    /// The device could enforce none of the rule's actions.
    Unenforced,
    /// The service or its permissions were interfered with.
    Tamper,
}

/// Who this device is. Made once and kept in `device.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Identity {
    client: ClientId,
    person: PersonId,
    rules: StreamId,
    state: StreamId,
    detail: StreamId,
    created_at: i64,
    /// Whether usage from before `created_at` has been imported.
    #[serde(default)]
    backfilled: bool,
}

/// One line of `events.jsonl`.
#[derive(Serialize, Deserialize)]
struct Line {
    id: EventId,
    stream: StreamId,
    received: TimeMs,
    body: Body,
}

struct StoredRule {
    rule: Rule,
    added: TimeMs,
}

struct Retirement {
    event: EventId,
    rule: RuleId,
    received: TimeMs,
}

/// What the screens ask about, kept beside the events so each question
/// doesn't decode every event again.
#[derive(Default)]
struct Index {
    rules: Vec<StoredRule>,
    retirements: Vec<Retirement>,
    cancelled: HashSet<EventId>,
    /// Start, seconds, app.
    usage: Vec<(i64, u32, String)>,
    opens: Vec<(i64, String)>,
    unlocks: Vec<i64>,
    notifications: Vec<(i64, String)>,
}

impl Index {
    fn add(&mut self, event: &Decoded) {
        let received = event.received.unwrap_or(event.body.time);
        let time = event.body.time.0;
        // An event that doesn't parse was never valid; the engine ignores it too.
        match CoreEvent::from_body(&event.body) {
            Ok(Some(CoreEvent::Rule(rule))) => {
                if !self.rules.iter().any(|known| known.rule.id == rule.id) {
                    self.rules.push(StoredRule {
                        rule,
                        added: received,
                    });
                }
            }
            Ok(Some(CoreEvent::Retire(retire))) => self.retirements.push(Retirement {
                event: event.id.clone(),
                rule: retire.rule,
                received,
            }),
            Ok(Some(CoreEvent::Cancel(cancel))) => {
                self.cancelled.insert(cancel.retire);
            }
            Ok(Some(CoreEvent::Usage(usage))) => {
                if let Some(app) = usage.app {
                    self.usage.push((time, usage.seconds, app));
                }
            }
            Ok(Some(CoreEvent::Session(session))) => match session.app {
                Some(app) => self.opens.push((time, app)),
                None => self.unlocks.push(time),
            },
            Ok(Some(CoreEvent::Notification(notification))) => {
                self.notifications.push((time, notification.app));
            }
            _ => {}
        }
    }
}

struct Inner {
    dir: PathBuf,
    zone: String,
    identity: Identity,
    facts: Facts,
    engine: Engine,
    index: Index,
    tracker: Tracker,
    /// When the interval the tracker is counting started, for live figures.
    open_since: Option<i64>,
    last_at: i64,
}

#[derive(uniffi::Object)]
pub struct Device {
    inner: Mutex<Inner>,
}

#[uniffi::export]
impl Device {
    /// Opens the device kept in `dir`, creating it on first use. `zone` is
    /// the device's IANA time zone and `at` the current time.
    #[uniffi::constructor]
    pub fn open(dir: String, zone: String, at: i64) -> Result<Arc<Self>, DeviceError> {
        Ok(Arc::new(Self {
            inner: Mutex::new(Inner::open(PathBuf::from(dir), zone, at)?),
        }))
    }

    pub fn set_zone(&self, zone: String) {
        self.lock().zone = zone;
    }

    // What the platform sees.

    /// A different app is in front, or nothing trackable is (`None`).
    pub fn foreground(&self, app: Option<String>, at: i64) {
        let foreground = app.map(|app| Foreground {
            app: Some(app),
            ..Foreground::default()
        });
        self.lock().signal(at, Signal::Foreground(foreground));
    }

    /// The screen went off.
    pub fn locked(&self, at: i64) {
        self.lock().signal(at, Signal::Locked);
    }

    pub fn unlocked(&self, at: i64) {
        self.lock().signal(at, Signal::Unlocked);
    }

    pub fn notification(&self, app: String, at: i64) {
        self.lock().signal(at, Signal::Notification { app });
    }

    /// Time passed. Call at least once a minute while the service runs.
    pub fn tick(&self, at: i64) {
        self.lock().signal(at, Signal::Tick);
    }

    /// Records what enforcement did or saw.
    pub fn receipt(
        &self,
        outcome: ReceiptOutcome,
        rule_id: Option<String>,
        action: Option<String>,
        app: Option<String>,
        detail: Option<String>,
        at: i64,
    ) {
        let receipt = Receipt {
            kind: match outcome {
                ReceiptOutcome::Enforced => ReceiptKind::Enforced,
                ReceiptOutcome::Attempt => ReceiptKind::Attempt,
                ReceiptOutcome::Unenforced => ReceiptKind::Unenforced,
                ReceiptOutcome::Tamper => ReceiptKind::Tamper,
            },
            rule: rule_id.and_then(|id| RuleId::parse(id).ok()),
            action,
            app,
            detail,
        };
        self.lock().observed(at, CoreEvent::Receipt(receipt));
    }

    /// Records why the person said they were opening `app`.
    pub fn stated_intent(&self, app: String, text: String, at: i64) {
        let report = Report {
            kind: "intent".into(),
            text: Some(text),
            value: None,
            app: Some(app),
        };
        self.lock().observed(at, CoreEvent::Report(report));
    }

    // What to enforce.

    /// The blocks that restrict `app` now. Empty means it may be used.
    pub fn decide(&self, app: String, at: i64) -> Vec<Restriction> {
        self.lock().decide(&app, at)
    }

    /// The lock-out in force now, if any: a block whose first action locks
    /// the whole device.
    pub fn lock_out(&self, at: i64) -> Option<Restriction> {
        let mut inner = self.lock();
        let evaluation = inner.evaluate(at);
        evaluation
            .blocks
            .iter()
            .filter(|block| matches!(block.action.first(), Some(Action::LockOut { .. })))
            .find_map(|block| inner.restriction(&block.rule, &block.action, at))
    }

    /// The earliest time an answer could change without a new observation.
    pub fn next_change(&self, at: i64) -> Option<i64> {
        self.lock().evaluate(at).next_change.map(|time| time.0)
    }

    // Rules.

    /// The rule a draft would become, as JSON, without adding it.
    pub fn preview(&self, draft: RuleDraft, at: i64) -> Result<String, DeviceError> {
        let inner = self.lock();
        let rule = inner.build(&draft, at)?;
        serde_json::to_string_pretty(&rule).map_err(|error| DeviceError::Invalid(error.to_string()))
    }

    /// Adds a rule. A block applies at once. Returns the new rule's id.
    pub fn add_rule(&self, draft: RuleDraft, at: i64) -> Result<String, DeviceError> {
        let mut inner = self.lock();
        let rule = inner.build(&draft, at)?;
        inner.add(rule, at)
    }

    /// Adds a rule written as JSON, for rules an editor can't express. Its
    /// `id`, `owner` and `subject` are replaced with this device's own.
    pub fn add_rule_json(&self, json: String, at: i64) -> Result<String, DeviceError> {
        let mut inner = self.lock();
        let mut value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| DeviceError::Invalid(error.to_string()))?;
        let Some(fields) = value.as_object_mut() else {
            return Err(DeviceError::Invalid("A rule is a JSON object.".into()));
        };
        let person = inner.identity.person.as_str().to_owned();
        fields.insert("id".into(), random_id("r_").into());
        fields.insert("owner".into(), person.clone().into());
        fields.insert("subject".into(), person.into());
        let rule: Rule = serde_json::from_value(value)
            .map_err(|error| DeviceError::Invalid(error.to_string()))?;
        rule.validate()
            .map_err(|error| DeviceError::Invalid(error.to_string()))?;
        inner.add(rule, at)
    }

    /// Every rule that still applies, newest first.
    pub fn rules(&self, at: i64) -> Vec<RuleView> {
        self.lock().rules(at)
    }

    /// Asks for a rule to be removed. A block keeps applying for its own
    /// delay; returns when it stops.
    pub fn retire_rule(&self, rule_id: String, at: i64) -> Result<i64, DeviceError> {
        self.lock().retire(&rule_id, at)
    }

    /// Takes back a removal that hasn't taken effect yet.
    pub fn keep_rule(&self, rule_id: String, at: i64) -> Result<(), DeviceError> {
        self.lock().keep(&rule_id, at)
    }

    // Figures for the screens.

    /// The day containing `at`.
    pub fn day(&self, at: i64) -> DayStats {
        let inner = self.lock();
        let (start, end) = inner.day_window(at);
        inner.day_stats(start, end, at)
    }

    /// Totals for the `days` days ending with the one containing `at`,
    /// oldest first, for `app` or for everything.
    pub fn daily_totals(&self, app: Option<String>, days: u32, at: i64) -> Vec<DayTotal> {
        let inner = self.lock();
        let mut totals = Vec::new();
        let mut cursor = at;
        for _ in 0..days {
            let (start, end) = inner.day_window(cursor);
            let seconds = inner.seconds_in(start, end, app.as_deref(), at);
            totals.push(DayTotal { start, seconds });
            cursor = start - TimeMs::HOUR;
        }
        totals.reverse();
        totals
    }

    /// The catalogue's category for an app, such as `social`.
    pub fn category_of(&self, app: String) -> Option<String> {
        Catalog::builtin().labels(Some(&app), None).category
    }

    // Usage from before Mast was installed.

    /// The time before which the platform's own usage records can be
    /// imported, or `None` once that has been done.
    pub fn import_before(&self) -> Option<i64> {
        let inner = self.lock();
        (!inner.identity.backfilled).then_some(inner.identity.created_at)
    }

    /// Imports what the platform saw before Mast started, oldest first.
    /// Works once; later calls do nothing.
    pub fn import(&self, observations: Vec<Observation>) -> Result<(), DeviceError> {
        self.lock().import(observations)
    }
}

impl Device {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while holding the lock leaves the data as it was written.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Inner {
    fn open(dir: PathBuf, zone: String, at: i64) -> Result<Self, DeviceError> {
        fs::create_dir_all(&dir)?;
        let identity_path = dir.join("device.json");
        let identity = match fs::read_to_string(&identity_path) {
            Ok(json) => serde_json::from_str(&json)
                .map_err(|error| DeviceError::Storage(format!("device.json: {error}")))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let identity = Identity {
                    client: ClientId::new_unchecked(random_id("c_")),
                    person: PersonId::new_unchecked(random_id("p_")),
                    rules: StreamId::new_unchecked(random_id("s_")),
                    state: StreamId::new_unchecked(random_id("s_")),
                    detail: StreamId::new_unchecked(random_id("s_")),
                    created_at: at,
                    backfilled: false,
                };
                write_atomically(&identity_path, &to_json(&identity)?)?;
                identity
            }
            Err(error) => return Err(error.into()),
        };

        let mut facts = Facts::new(identity.client.clone());
        facts.clients.insert(
            identity.client.clone(),
            ClientFacts {
                kind: ClientKind::Device,
                person: identity.person.clone(),
                rules: Some(RuleCaps {
                    add_block: Some(AddBlockCap {
                        max_retire_ms: None,
                    }),
                    add_allow: true,
                    retire: true,
                }),
            },
        );
        for (stream, class, owner) in [
            (&identity.rules, StreamClass::Rules, None),
            (&identity.state, StreamClass::State, None),
            (
                &identity.detail,
                StreamClass::Detail,
                Some(identity.client.clone()),
            ),
        ] {
            facts
                .streams
                .insert(stream.clone(), StreamFacts { class, owner });
        }

        let mut inner = Self {
            dir,
            zone,
            identity,
            facts,
            engine: Engine::new(),
            index: Index::default(),
            tracker: Tracker::new(Catalog::builtin()),
            open_since: None,
            last_at: at,
        };
        inner.load(at)?;
        Ok(inner)
    }

    /// Reads `events.jsonl`, dropping history too old to matter.
    fn load(&mut self, at: i64) -> Result<(), DeviceError> {
        let path = self.events_path();
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let mut kept = String::new();
        let mut dropped = false;
        for line in text.lines() {
            // A line cut short by a crash mid-write is the last one; skip it.
            let Ok(parsed) = serde_json::from_str::<Line>(line) else {
                dropped = true;
                continue;
            };
            let history = parsed.stream == self.identity.detail;
            if history && parsed.body.time.0 < at - KEEP_HISTORY_MS {
                dropped = true;
                continue;
            }
            kept.push_str(line);
            kept.push('\n');
            self.apply(&Decoded {
                id: parsed.id,
                stream: parsed.stream,
                sender: self.identity.client.clone(),
                seq: None,
                received: Some(parsed.received),
                body: parsed.body,
            });
        }
        if dropped {
            write_atomically(&path, &kept)?;
        }
        Ok(())
    }

    fn events_path(&self) -> PathBuf {
        self.dir.join("events.jsonl")
    }

    fn apply(&mut self, event: &Decoded) {
        self.engine.apply(event);
        self.index.add(event);
    }

    /// Makes an event of this device's, applies it and appends it to the
    /// file. `received` is the loopback's stamp: the local clock.
    fn record(
        &mut self,
        stream: StreamId,
        time: i64,
        received: i64,
        event: &CoreEvent,
    ) -> Result<(), DeviceError> {
        let decoded = Decoded {
            id: ulid(received),
            stream,
            sender: self.identity.client.clone(),
            seq: None,
            received: Some(TimeMs(received)),
            body: event.to_body(TimeMs(time)),
        };
        let line = to_json(&Line {
            id: decoded.id.clone(),
            stream: decoded.stream.clone(),
            received: TimeMs(received),
            body: decoded.body.clone(),
        })?;
        let mut file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.events_path())?;
        file.write_all(format!("{line}\n").as_bytes())?;
        self.apply(&decoded);
        Ok(())
    }

    /// Records something observed. There is nobody to tell if the write
    /// fails, and the next observation will try the file again.
    fn observed(&mut self, at: i64, event: CoreEvent) {
        let _ = self.record(self.identity.detail.clone(), at, at, &event);
    }

    fn signal(&mut self, at: i64, signal: Signal) {
        // Observations come from several Android callbacks and can arrive a
        // little out of order; the tracker needs time to move forward.
        let at = at.max(self.last_at);
        self.last_at = at;
        let before = self.tracker.counting().cloned();
        let events = self.tracker.on(TimeMs(at), signal);
        let flushed = events
            .iter()
            .any(|(_, event)| matches!(event, CoreEvent::Usage(_)));
        match self.tracker.counting() {
            None => self.open_since = None,
            Some(counting) => {
                if flushed || before.as_ref() != Some(counting) || self.open_since.is_none() {
                    self.open_since = Some(at);
                }
            }
        }
        for (time, event) in events {
            let _ = self.record(self.identity.detail.clone(), time.0, at, &event);
        }
    }

    fn now(&self, at: i64) -> Now {
        Now {
            time: TimeMs(at),
            zone: self.zone.clone(),
            // Standalone: the loopback is always reachable.
            last_heard: Some(TimeMs(at)),
        }
    }

    fn tz(&self) -> Tz {
        self.zone.parse().unwrap_or(Tz::UTC)
    }

    fn evaluate(&mut self, at: i64) -> Evaluation {
        let now = self.now(at);
        let evaluation = self.engine.evaluate(&self.facts, &now);
        // The engine asks for a receipt when a granted exit opens.
        for rule in &evaluation.exits_used {
            self.observed(
                at,
                CoreEvent::Receipt(Receipt {
                    kind: ReceiptKind::ExitUsed,
                    rule: Some(rule.clone()),
                    action: None,
                    app: None,
                    detail: None,
                }),
            );
        }
        evaluation
    }

    fn decide(&mut self, app: &str, at: i64) -> Vec<Restriction> {
        let labels = Catalog::builtin().labels(Some(app), None);
        let activity = Activity {
            app: Some(app.to_owned()),
            service: labels.service,
            category: labels.category,
            ..Activity::default()
        };
        let decision = self.engine.decide(&self.facts, &self.now(at), &activity);
        decision
            .restrictions
            .iter()
            .filter_map(|restriction| self.restriction(&restriction.rule, &restriction.action, at))
            .collect()
    }

    fn restriction(&self, rule: &RuleId, action: &[Action], at: i64) -> Option<Restriction> {
        let stored = self
            .index
            .rules
            .iter()
            .find(|known| &known.rule.id == rule)?;
        Some(Restriction {
            rule_id: rule.to_string(),
            rule_name: stored.rule.name.clone(),
            actions: action.iter().map(view_action).collect(),
            until: self.in_force_until(&stored.rule, at),
        })
    }

    fn build(&self, draft: &RuleDraft, at: i64) -> Result<Rule, DeviceError> {
        rule_from_draft(
            draft,
            RuleId::new_unchecked(random_id("r_")),
            &self.identity.person,
            TimeMs(at),
        )
        .map_err(DeviceError::Invalid)
    }

    fn add(&mut self, rule: Rule, at: i64) -> Result<String, DeviceError> {
        let id = rule.id.to_string();
        self.record(self.identity.rules.clone(), at, at, &CoreEvent::Rule(rule))?;
        Ok(id)
    }

    /// When a rule stops applying because its removal was asked for.
    /// This mirrors "Retirement" in `docs/engine.md` for rules this device
    /// made (no approver), so a screen can show the countdown; the engine
    /// remains what decides.
    fn retiring_at(&self, rule: &Rule) -> Option<i64> {
        self.index
            .retirements
            .iter()
            .filter(|retirement| {
                retirement.rule == rule.id && !self.index.cancelled.contains(&retirement.event)
            })
            .map(|retirement| match rule.kind {
                RuleKind::Allow => retirement.received.0,
                RuleKind::Block => {
                    let delay = i64::try_from(rule.retire.delay_ms).unwrap_or(i64::MAX);
                    let after_delay = retirement.received.plus(delay).0;
                    after_delay.max(rule.retire.not_before.map_or(i64::MIN, |t| t.0))
                }
            })
            .min()
    }

    fn applies(&self, rule: &Rule, at: i64) -> bool {
        let retired = self.retiring_at(rule).is_some_and(|time| time <= at);
        let over = one_off_end(&rule.when).is_some_and(|to| to <= at);
        !retired && !over
    }

    fn rules(&mut self, at: i64) -> Vec<RuleView> {
        let evaluation = self.evaluate(at);
        let mut views: Vec<RuleView> = self
            .index
            .rules
            .iter()
            .filter(|stored| self.applies(&stored.rule, at))
            .map(|stored| {
                let rule = &stored.rule;
                let (draft, custom) = draft_from_rule(rule);
                let in_force = evaluation.blocks.iter().any(|block| block.rule == rule.id);
                let progress = first_limit(rule).and_then(|limit| {
                    evaluation
                        .contributions
                        .iter()
                        .find(|c| c.rule == rule.id && c.aggregate == 0)
                        .map(|c| Progress {
                            value: c.value,
                            limit: limit.value,
                        })
                });
                RuleView {
                    id: rule.id.to_string(),
                    draft,
                    custom,
                    json: serde_json::to_string_pretty(rule).unwrap_or_default(),
                    added_at: stored.added.0,
                    in_force,
                    in_force_until: in_force.then(|| self.in_force_until(rule, at)).flatten(),
                    next_start: (!in_force)
                        .then(|| schedule_of(&rule.when))
                        .flatten()
                        .and_then(|schedule| next_start(schedule, self.tz(), at)),
                    progress,
                    retiring_at: self.retiring_at(rule),
                }
            })
            .collect();
        views.sort_by_key(|view| std::cmp::Reverse(view.added_at));
        views
    }

    /// When a rule in force now will stop, where that follows from the
    /// clock alone: the earliest end among the parts of its condition.
    fn in_force_until(&self, rule: &Rule, at: i64) -> Option<i64> {
        let mut ends = Vec::new();
        collect_ends(&rule.when, self, at, &mut ends);
        ends.extend(self.retiring_at(rule));
        ends.into_iter().filter(|end| *end > at).min()
    }

    fn retire(&mut self, rule_id: &str, at: i64) -> Result<i64, DeviceError> {
        let rule = self.find(rule_id, at)?;
        if let Some(pending) = self.retiring_at(&rule) {
            return Ok(pending);
        }
        let retire = CoreEvent::Retire(Retire {
            rule: rule.id.clone(),
        });
        self.record(self.identity.rules.clone(), at, at, &retire)?;
        Ok(self.retiring_at(&rule).unwrap_or(at))
    }

    fn keep(&mut self, rule_id: &str, at: i64) -> Result<(), DeviceError> {
        let rule = self.find(rule_id, at)?;
        let pending: Vec<EventId> = self
            .index
            .retirements
            .iter()
            .filter(|r| r.rule == rule.id && !self.index.cancelled.contains(&r.event))
            .map(|r| r.event.clone())
            .collect();
        for retire in pending {
            let cancel = CoreEvent::Cancel(Cancel { retire });
            self.record(self.identity.rules.clone(), at, at, &cancel)?;
        }
        Ok(())
    }

    fn find(&self, rule_id: &str, at: i64) -> Result<Rule, DeviceError> {
        self.index
            .rules
            .iter()
            .find(|stored| stored.rule.id.as_str() == rule_id && self.applies(&stored.rule, at))
            .map(|stored| stored.rule.clone())
            .ok_or_else(|| DeviceError::Invalid("That rule no longer applies.".into()))
    }

    /// The device's day containing `at`: 04:00 to 04:00 in its zone, as
    /// the model's default `day_resets`.
    fn day_window(&self, at: i64) -> (i64, i64) {
        let time = RuleTime::default();
        let zone = self.tz().name();
        let start = mast_engine::day_start(&time, zone, TimeMs(at)).map_or(at, |t| t.0);
        // 25 hours on lands in the next day whether this one has 23, 24 or 25.
        let end = mast_engine::day_start(&time, zone, TimeMs(start + 25 * TimeMs::HOUR))
            .map_or(start + TimeMs::DAY, |t| t.0);
        (start, end)
    }

    /// Usage intervals as (start, end, app), with the one still open.
    fn intervals(&self, at: i64) -> impl Iterator<Item = (i64, i64, &str)> {
        let live = self.open_since.and_then(|since| {
            let app = self.tracker.counting()?.app.as_deref()?;
            Some((since.max(at - MAX_LIVE_MS), at, app))
        });
        self.index
            .usage
            .iter()
            .map(|(start, seconds, app)| (*start, start + i64::from(*seconds) * 1000, app.as_str()))
            .chain(live)
    }

    fn seconds_in(&self, start: i64, end: i64, app: Option<&str>, at: i64) -> u32 {
        let ms: i64 = self
            .intervals(at)
            .filter(|(_, _, used)| app.is_none_or(|app| app == *used))
            .map(|(from, to, _)| (to.min(end) - from.max(start)).max(0))
            .sum();
        u32::try_from(ms / 1000).unwrap_or(u32::MAX)
    }

    fn day_stats(&self, start: i64, end: i64, at: i64) -> DayStats {
        let in_day = |time: i64| time >= start && time < end;
        let mut apps: BTreeMap<&str, AppStats> = BTreeMap::new();
        fn entry<'a, 'b>(
            apps: &'b mut BTreeMap<&'a str, AppStats>,
            app: &'a str,
        ) -> &'b mut AppStats {
            apps.entry(app).or_insert_with(|| AppStats {
                app: app.to_owned(),
                seconds: 0,
                opens: 0,
                notifications: 0,
            })
        }

        let mut hours = vec![0u32; 24];
        let mut ms_by_app: BTreeMap<&str, i64> = BTreeMap::new();
        for (from, to, app) in self.intervals(at) {
            let (from, to) = (from.max(start), to.min(end));
            if to <= from {
                continue;
            }
            *ms_by_app.entry(app).or_default() += to - from;
            // Split the interval over the hours it crosses.
            let mut cursor = from;
            while cursor < to {
                let hour = ((cursor - start) / TimeMs::HOUR).clamp(0, 23);
                let hour_end = (start + (hour + 1) * TimeMs::HOUR).max(cursor + 1);
                let piece = to.min(hour_end) - cursor;
                hours[usize::try_from(hour).unwrap_or(0)] +=
                    u32::try_from(piece / 1000).unwrap_or(0);
                cursor += piece;
            }
        }
        let mut total_ms = 0;
        for (app, ms) in ms_by_app {
            total_ms += ms;
            entry(&mut apps, app).seconds = u32::try_from(ms / 1000).unwrap_or(u32::MAX);
        }
        for (time, app) in &self.index.opens {
            if in_day(*time) {
                entry(&mut apps, app).opens += 1;
            }
        }
        let mut notifications = 0;
        for (time, app) in &self.index.notifications {
            if in_day(*time) {
                entry(&mut apps, app).notifications += 1;
                notifications += 1;
            }
        }
        let unlocks = self.index.unlocks.iter().filter(|t| in_day(**t)).count();

        let mut apps: Vec<AppStats> = apps.into_values().collect();
        apps.sort_by(|a, b| b.seconds.cmp(&a.seconds).then_with(|| a.app.cmp(&b.app)));
        DayStats {
            start,
            end,
            total_seconds: u32::try_from(total_ms / 1000).unwrap_or(u32::MAX),
            unlocks: u32::try_from(unlocks).unwrap_or(u32::MAX),
            notifications,
            hours,
            apps,
        }
    }

    fn import(&mut self, observations: Vec<Observation>) -> Result<(), DeviceError> {
        if self.identity.backfilled {
            return Ok(());
        }
        let before = self.identity.created_at;
        let mut tracker = Tracker::new(Catalog::builtin());
        let mut events = Vec::new();
        let mut last = None;
        for observation in observations.into_iter().filter(|o| o.at < before) {
            let signal = match observation.kind {
                ObservationKind::Foreground { app } => {
                    Signal::Foreground(app.map(|app| Foreground {
                        app: Some(app),
                        ..Foreground::default()
                    }))
                }
                ObservationKind::Locked => Signal::Locked,
                ObservationKind::Unlocked => Signal::Unlocked,
            };
            events.extend(tracker.on(TimeMs(observation.at), signal));
            last = Some(observation.at);
        }
        if let Some(last) = last {
            // Whatever was in front at the last record is cut off there,
            // not stretched to now: nothing says it stayed in front.
            events.extend(tracker.stop(TimeMs(last)));
        }
        for (time, event) in events {
            self.record(self.identity.detail.clone(), time.0, time.0, &event)?;
        }
        self.identity.backfilled = true;
        write_atomically(&self.dir.join("device.json"), &to_json(&self.identity)?)?;
        Ok(())
    }
}

fn view_action(action: &Action) -> DraftAction {
    match action {
        Action::Block { close } => DraftAction::Block { close: *close },
        Action::Wait { seconds } => DraftAction::Wait { seconds: *seconds },
        Action::Intent => DraftAction::Intent,
        Action::LockOut { allow, screen_off } => DraftAction::LockOut {
            allow: allow
                .iter()
                .filter_map(|matcher| match matcher {
                    mast_model::Matcher::App(app) => Some(app.clone()),
                    _ => None,
                })
                .collect(),
            screen_off: *screen_off,
        },
        other => DraftAction::Other {
            name: other.name().to_owned(),
        },
    }
}

/// The end of a one-off rule: the `between` at the top of its condition.
fn one_off_end(when: &Condition) -> Option<i64> {
    match when {
        Condition::Between { to, .. } => Some(to.0),
        Condition::All(parts) => parts.iter().filter_map(one_off_end).min(),
        _ => None,
    }
}

fn schedule_of(when: &Condition) -> Option<&Schedule> {
    match when {
        Condition::Schedule(schedule) => Some(schedule),
        Condition::All(parts) => parts.iter().find_map(schedule_of),
        _ => None,
    }
}

/// Adds, for each part of a condition that holds now and ends by the clock,
/// the time it ends.
fn collect_ends(when: &Condition, inner: &Inner, at: i64, ends: &mut Vec<i64>) {
    match when {
        Condition::All(parts) => {
            for part in parts {
                collect_ends(part, inner, at, ends);
            }
        }
        Condition::Between { to, .. } => ends.push(to.0),
        Condition::Schedule(schedule) => ends.extend(window_end(schedule, inner.tz(), at)),
        Condition::Aggregate(aggregate) => match aggregate.window {
            Window::Day => ends.push(inner.day_window(at).1),
            Window::Week => {
                let zone = inner.tz().name();
                let start = mast_engine::week_start(&RuleTime::default(), zone, TimeMs(at));
                ends.extend(start.ok().map(|start| {
                    // Eight days less an hour lands in the next week's first day.
                    inner.day_window(start.0 + 8 * TimeMs::DAY - TimeMs::HOUR).0
                }));
            }
            Window::Hour => ends.push(at - at.rem_euclid(TimeMs::HOUR) + TimeMs::HOUR),
            Window::Session | Window::RollingMs(_) => {}
        },
        _ => {}
    }
}

fn local_minute(tz: Tz, at: i64) -> Option<(NaiveDate, u16)> {
    let local = tz.timestamp_millis_opt(at).single()?;
    let minute = u16::try_from(local.hour() * 60 + local.minute()).ok()?;
    Some((local.date_naive(), minute))
}

fn at_local(tz: Tz, date: NaiveDate, minute: u16) -> Option<i64> {
    let naive = date.and_hms_opt(u32::from(minute / 60), u32::from(minute % 60), 0)?;
    tz.from_local_datetime(&naive)
        .earliest()
        .map(|time| time.timestamp_millis())
}

/// The end of the schedule window that `at` is in.
fn window_end(schedule: &Schedule, tz: Tz, at: i64) -> Option<i64> {
    let (today, minute) = local_minute(tz, at)?;
    let crosses_midnight = schedule.end <= schedule.start;
    let date = if crosses_midnight && minute >= schedule.start {
        today.succ_opt()?
    } else {
        today
    };
    at_local(tz, date, schedule.end)
}

/// The next time a schedule's window starts after `at`.
fn next_start(schedule: &Schedule, tz: Tz, at: i64) -> Option<i64> {
    let (today, _) = local_minute(tz, at)?;
    today
        .iter_days()
        .take(8)
        .filter(|date| {
            let weekday = u8::try_from(date.weekday().number_from_monday()).unwrap_or(0);
            schedule.days.is_empty() || schedule.days.contains(&weekday)
        })
        .filter_map(|date| at_local(tz, date, schedule.start))
        .find(|start| *start > at)
}

fn to_json<T: Serialize>(value: &T) -> Result<String, DeviceError> {
    serde_json::to_string(value).map_err(|error| DeviceError::Storage(error.to_string()))
}

fn write_atomically(path: &std::path::Path, contents: &str) -> std::io::Result<()> {
    let temporary = path.with_extension("tmp");
    fs::write(&temporary, contents)?;
    fs::rename(temporary, path)
}

/// `prefix` and 26 random base32 characters: the form of every Mast id
/// except event ids.
fn random_id(prefix: &str) -> String {
    const ALPHABET: &[u8] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut rng = rand::rng();
    let mut id = String::from(prefix);
    id.extend((0..26).map(|_| char::from(ALPHABET[rng.random_range(0..32)])));
    id
}

/// A ULID: 48 bits of time, then 80 random bits, in Crockford base32.
fn ulid(ms: i64) -> EventId {
    const ALPHABET: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let time = u128::try_from(ms.max(0)).unwrap_or(0) & 0xFFFF_FFFF_FFFF;
    let value = (time << 80) | (rand::random::<u128>() >> 48);
    let text: String = (0..26)
        .rev()
        .map(|i| char::from(ALPHABET[usize::try_from((value >> (i * 5)) & 31).unwrap_or(0)]))
        .collect();
    EventId::new_unchecked(text)
}
