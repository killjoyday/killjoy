//! The [`Device`] UniFFI object: wraps [`mast_node::Node`], an owned Tokio
//! runtime and the [`CallbackPlatform`] bridge.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono::{Datelike, NaiveDate, TimeZone, Timelike};
use chrono_tz::Tz;
use mast_catalog::Catalog;
use mast_crypto::{new_event_id, new_rule_id};
use mast_model::{
    Action, Aggregate, Attestation, ClientId, ClientKind, Condition, CoreEvent, Decoded, Matcher,
    Rule, RuleId, RuleKind, RuleTime, Schedule, Scope, Source, StreamClass, Target, TimeMs, Window,
};
use mast_node::api::{
    AcceptPairing, CreateAccount, DecideQuery, DeviceInfo, EventsQuery, NewEvent, NewRule, Order,
    PairingState, RuleState, StartPairing, Status, UsageDetailQuery, WatchMessage,
};
use mast_node::clock::{Clock, SystemClock};
use mast_node::tracker::{Foreground as TrackerForeground, Signal, Tracker};
use mast_node::{Node, NodeConfig};
use mast_platform::{
    Foreground as PlatformForeground, Observation as PlatformObservation,
    ObservationKind as PlatformObservationKind,
};
use mast_store::{SecretStore, Store};
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

use crate::draft::{draft_from_rule, first_limit, rule_from_draft, RuleDraft};
use crate::migrate::{
    load_or_init_meta, migrate_legacy_into_store, needs_legacy_migration, save_meta, FfiMeta,
};
use crate::platform::{view_action, CallbackPlatform, PlatformCallback};
use crate::secrets::{CallbackSecretStore, SecretStoreCallback};
use crate::types::{
    AccountCreatedView, AccountStatusView, AppStats, AppUsageSummary, DayStats, DayTotal,
    DeviceCapabilitiesView, DeviceError, DeviceInfoView, DeviceRevokedView, DeviceStatus,
    DeviceUsage, EventView, EventsFilter, Observation, ObservationKind, PairingAcceptedView,
    PairingStartedView, PairingStateView, Progress, ReceiptOutcome, Restriction, RuleView,
};

/// The tracker writes an open interval out after a minute; a live figure
/// never needs to add more than that (plus a late tick).
const MAX_LIVE_MS: i64 = 90_000;

/// Live foreground tracking so `day()` reflects seconds in the currently-open
/// interval before the node's tracker flushes it at 60 seconds.
#[derive(Default)]
struct LiveState {
    foreground: Option<String>,
    open_since: Option<i64>,
    locked: bool,
}

#[derive(Default)]
struct RunnerState {
    run_handle: Option<JoinHandle<()>>,
    watch_handle: Option<JoinHandle<()>>,
    needs_reopen: bool,
}

#[derive(uniffi::Object)]
pub struct Device {
    dir: PathBuf,
    device_name: String,
    zone: RwLock<String>,
    clock: Arc<dyn Clock>,
    platform: Arc<CallbackPlatform>,
    secrets: Option<Arc<dyn SecretStore>>,
    runtime: Runtime,
    node: RwLock<Arc<Node>>,
    runner: Mutex<RunnerState>,
    live: Mutex<LiveState>,
    meta: Mutex<FfiMeta>,
}

impl Drop for Device {
    fn drop(&mut self) {
        self.stop();
    }
}

#[uniffi::export]
impl Device {
    /// Opens the device node in `dir`, creating a standalone identity on first
    /// use or migrating an earlier `device.json` + `events.jsonl` install.
    /// When `secrets` is supplied, sensitive keys live there instead of SQLite
    /// and any existing SQLite secrets are migrated over on open.
    #[uniffi::constructor]
    pub fn open(
        dir: String,
        device_name: String,
        zone: String,
        platform: Box<dyn PlatformCallback>,
        secrets: Option<Box<dyn SecretStoreCallback>>,
    ) -> Result<Arc<Self>, DeviceError> {
        let secret_store: Option<Arc<dyn SecretStore>> =
            secrets.map(|cb| CallbackSecretStore::new(Arc::from(cb)) as Arc<dyn SecretStore>);
        Self::open_with_clock_and_secrets(
            dir,
            device_name,
            zone,
            Arc::from(platform),
            Arc::new(SystemClock::new()),
            secret_store,
        )
    }

    /// Starts [`Node::run`] on the owned Tokio runtime. Safe to call again
    /// after [`Device::stop`]; idempotent while already running.
    pub fn start(&self) -> Result<(), DeviceError> {
        let mut runner = self.runner.lock().unwrap_or_else(|e| e.into_inner());
        if runner
            .run_handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return Ok(());
        }
        if runner.needs_reopen {
            let fresh = Node::open(self.node_config())?;
            *self.node.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(fresh);
            runner.needs_reopen = false;
        }
        let node = self.node();
        let run_node = Arc::clone(&node);
        let run_handle = self.runtime.spawn(async move {
            let _ = run_node.run().await;
        });

        let mut rx = node.watch();
        let platform = Arc::clone(&self.platform);
        let watch_handle = self.runtime.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(WatchMessage::Rules) => platform.notify_rules_changed(),
                    Ok(WatchMessage::Event { event }) => {
                        if matches!(
                            event.body.kind.as_str(),
                            "core/rule"
                                | "core/retire"
                                | "core/cancel"
                                | "core/contribution"
                                | "core/heartbeat"
                                | "core/capabilities"
                        ) {
                            platform.notify_rules_changed();
                        }
                    }
                    Ok(WatchMessage::Decision { .. }) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {
                        platform.notify_rules_changed();
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        runner.run_handle = Some(run_handle);
        runner.watch_handle = Some(watch_handle);
        Ok(())
    }

    /// Stops [`Node::run`] cleanly, flushing the tracker and outbox.
    pub fn stop(&self) {
        let (run_handle, watch_handle) = {
            let mut runner = self.runner.lock().unwrap_or_else(|e| e.into_inner());
            let run = runner.run_handle.take();
            let watch = runner.watch_handle.take();
            if run.is_some() {
                runner.needs_reopen = true;
            }
            (run, watch)
        };
        if let Some(watch) = watch_handle {
            watch.abort();
        }
        if let Some(handle) = run_handle {
            self.node().shutdown();
            let _ = self.runtime.block_on(async move {
                tokio::time::timeout(Duration::from_secs(6), handle).await
            });
        }
    }

    pub fn is_running(&self) -> bool {
        self.runner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .run_handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
    }

    pub fn set_zone(&self, zone: String) {
        *self.zone.write().unwrap_or_else(|e| e.into_inner()) = zone;
    }

    // ---- Observations from Android ----------------------------------------

    /// A different app is in front, or nothing trackable is (`None`).
    pub fn foreground(&self, app: Option<String>, at: i64) {
        {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            if live.foreground != app {
                live.foreground = app.clone();
                live.open_since = (!live.locked && app.is_some()).then_some(at);
            }
        }
        let fg = app.map(|app| PlatformForeground {
            app,
            title: None,
            domain: None,
        });
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Foreground(fg),
        ));
    }

    /// The screen went off.
    pub fn locked(&self, at: i64) {
        {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            live.locked = true;
            live.open_since = None;
        }
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Locked,
        ));
    }

    pub fn unlocked(&self, at: i64) {
        {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            live.locked = false;
            live.open_since = live.foreground.is_some().then_some(at);
        }
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Unlocked,
        ));
    }

    pub fn notification(&self, app: String, at: i64) {
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Notification { app },
        ));
    }

    /// Time passed. When [`Device::start`] is running, [`Node::run`] drives
    /// its own 15-second tick loop; when not running (for example in tests),
    /// this ticks the node directly.
    pub fn tick(&self, _at: i64) {
        if self.is_running() {
            return;
        }
        let node = self.node();
        self.runtime.block_on(async {
            let _ = node.tick().await;
            let _ = node.flush_outbox().await;
        });
    }

    /// Records platform tamper or friction receipts not produced directly from
    /// a `Platform::apply` directive outcome.
    pub fn receipt(
        &self,
        outcome: ReceiptOutcome,
        rule_id: Option<String>,
        action: Option<String>,
        app: Option<String>,
        detail: Option<String>,
        at: i64,
    ) {
        let node = self.node();
        match outcome {
            ReceiptOutcome::Tamper => {
                let attestation = Attestation {
                    kind: "tamper".into(),
                    subject: rule_id.or(app),
                    value: None,
                    detail,
                };
                let _ = self.runtime.block_on(node.add_attestation(attestation));
            }
            _ => {
                let kind_name = match outcome {
                    ReceiptOutcome::Enforced => "enforced",
                    ReceiptOutcome::Attempt => "attempt",
                    ReceiptOutcome::Unenforced => "unenforced",
                    ReceiptOutcome::Tamper => "tamper",
                };
                let event = NewEvent {
                    kind: "app.mast-android/receipt".into(),
                    time: Some(TimeMs(at)),
                    data: serde_json::json!({
                        "outcome": kind_name,
                        "rule": rule_id,
                        "action": action,
                        "app": app,
                        "detail": detail,
                    }),
                };
                let _ = self.runtime.block_on(node.add_event(event));
            }
        }
    }

    /// Records why the person said they were opening `app`.
    pub fn stated_intent(&self, app: String, text: String, at: i64) {
        let node = self.node();
        let event = NewEvent {
            kind: "app.mast-android/intent".into(),
            time: Some(TimeMs(at)),
            data: serde_json::json!({
                "app": app,
                "text": text,
            }),
        };
        let _ = self.runtime.block_on(node.add_event(event));
    }

    // ---- Decisions --------------------------------------------------------

    /// The blocks that restrict `app` now. Empty means it may be used.
    pub fn decide(&self, app: String, at: i64) -> Vec<Restriction> {
        let node = self.node();
        self.runtime.block_on(async {
            let Ok(decision) = node
                .decide(DecideQuery {
                    app: Some(app),
                    domain: None,
                })
                .await
            else {
                return Vec::new();
            };
            if decision.restrictions.is_empty() {
                return Vec::new();
            }
            let rules = node.rules().await.map(|r| r.rules).unwrap_or_default();
            let now = node.status().await.map(|s| s.now.0).unwrap_or(at);
            let tz = self.tz();
            decision
                .restrictions
                .into_iter()
                .filter_map(|restriction| {
                    let state = rules.iter().find(|r| r.rule.id == restriction.rule)?;
                    Some(Restriction {
                        rule_id: restriction.rule.to_string(),
                        rule_name: state.rule.name.clone(),
                        actions: restriction.action.iter().map(view_action).collect(),
                        until: in_force_until(&state.rule, retiring_at_of(state), tz, now),
                    })
                })
                .collect()
        })
    }

    /// The lock-out in force now, if any: a block whose first action locks
    /// the whole device.
    pub fn lock_out(&self, at: i64) -> Option<Restriction> {
        let node = self.node();
        self.runtime.block_on(async {
            let rules = node.rules().await.ok()?.rules;
            let now = node.status().await.map(|s| s.now.0).unwrap_or(at);
            let tz = self.tz();
            rules
                .iter()
                .filter(|state| {
                    state.retired.is_none()
                        && state.in_force
                        && state.rule.kind == RuleKind::Block
                        && matches!(state.rule.action.first(), Some(Action::LockOut { .. }))
                })
                .map(|state| Restriction {
                    rule_id: state.rule.id.to_string(),
                    rule_name: state.rule.name.clone(),
                    actions: state.rule.action.iter().map(view_action).collect(),
                    until: in_force_until(&state.rule, retiring_at_of(state), tz, now),
                })
                .next()
        })
    }

    /// Kept for compatibility; the node's own run loop tracks `next_change`.
    pub fn next_change(&self, _at: i64) -> Option<i64> {
        None
    }

    // ---- Rules ------------------------------------------------------------

    /// The rule a draft would become, as JSON, without adding it.
    pub fn preview(&self, draft: RuleDraft, at: i64) -> Result<String, DeviceError> {
        let node = self.node();
        let status = self.runtime.block_on(node.status())?;
        let rule = rule_from_draft(&draft, new_rule_id(), &status.person, TimeMs(at))
            .map_err(DeviceError::Invalid)?;
        serde_json::to_string_pretty(&rule).map_err(|error| DeviceError::Invalid(error.to_string()))
    }

    /// Adds a rule. A block applies at once. Returns the new rule's id.
    pub fn add_rule(&self, draft: RuleDraft, at: i64) -> Result<String, DeviceError> {
        let node = self.node();
        self.runtime.block_on(async {
            let status = node.status().await?;
            let rule = rule_from_draft(&draft, new_rule_id(), &status.person, TimeMs(at))
                .map_err(DeviceError::Invalid)?;
            let added = node.add_rule(NewRule::from_rule(&rule)).await?;
            Ok(added.rule.id.to_string())
        })
    }

    /// Adds a rule written as JSON, for rules an editor can't express. Its
    /// `id`, `owner` and `subject` are replaced with this device's own.
    pub fn add_rule_json(&self, json: String, _at: i64) -> Result<String, DeviceError> {
        let mut value: serde_json::Value =
            serde_json::from_str(&json).map_err(|error| DeviceError::Invalid(error.to_string()))?;
        let Some(fields) = value.as_object_mut() else {
            return Err(DeviceError::Invalid("A rule is a JSON object.".into()));
        };
        // Drop id/owner/subject so the node fills this device's own.
        fields.remove("id");
        fields.remove("owner");
        fields.remove("subject");
        let new_rule =
            NewRule::from_value(value).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        let added = self.runtime.block_on(node.add_rule(new_rule))?;
        Ok(added.rule.id.to_string())
    }

    /// Every rule that still applies, newest first, with state and retirement
    /// countdown answered by the node.
    pub fn rules(&self, at: i64) -> Vec<RuleView> {
        let node = self.node();
        self.runtime
            .block_on(async { self.build_rules(&node, at).await })
    }

    /// Asks for a rule to be removed. A block keeps applying for its own
    /// delay; returns when it stops.
    pub fn retire_rule(&self, rule_id: String, at: i64) -> Result<i64, DeviceError> {
        let parsed = RuleId::parse(&rule_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        self.runtime.block_on(async {
            // If removal is already pending, return its effective time rather
            // than recording a duplicate retirement event.
            let current = node.rules().await?.rules;
            if let Some(existing) = current.iter().find(|r| r.rule.id == parsed) {
                if let Some(pending) = retiring_at_of(existing) {
                    return Ok(pending);
                }
            }
            let started = node.retire_rule(parsed).await?;
            Ok(started.at.map(|t| t.0).unwrap_or(at))
        })
    }

    /// Takes back every pending removal on `rule_id`.
    pub fn keep_rule(&self, rule_id: String, _at: i64) -> Result<(), DeviceError> {
        let parsed = RuleId::parse(&rule_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        self.runtime.block_on(async {
            let current = node.rules().await?.rules;
            let state = current
                .into_iter()
                .find(|r| r.rule.id == parsed && r.retired.is_none())
                .ok_or_else(|| DeviceError::NotFound("That rule no longer applies.".into()))?;
            for retirement in state.retiring {
                node.cancel_retirement(retirement.event).await?;
            }
            Ok(())
        })
    }

    // ---- Usage figures ----------------------------------------------------

    /// The day containing `at`, across all devices on the account.
    pub fn day(&self, at: i64) -> DayStats {
        self.day_for_device(None, at)
    }

    /// The day containing `at`, optionally restricted to one device id.
    pub fn day_for_device(&self, device_id: Option<String>, at: i64) -> DayStats {
        let node = self.node();
        self.runtime
            .block_on(async { self.build_day(&node, device_id.as_deref(), at).await })
    }

    /// Totals for the `days` days ending with the one containing `at`,
    /// oldest first, for `app` (including its catalogue service across
    /// devices) or for everything.
    pub fn daily_totals(&self, app: Option<String>, days: u32, at: i64) -> Vec<DayTotal> {
        self.daily_totals_for_device(app, None, days, at)
    }

    /// Same as [`Device::daily_totals`], optionally restricted to one device.
    pub fn daily_totals_for_device(
        &self,
        app: Option<String>,
        device_id: Option<String>,
        days: u32,
        at: i64,
    ) -> Vec<DayTotal> {
        let node = self.node();
        self.runtime.block_on(async {
            self.build_daily_totals(&node, app.as_deref(), device_id.as_deref(), days, at)
                .await
        })
    }

    /// Full usage summary for one app (matching by package or shared catalogue
    /// service across devices) on its detail page.
    pub fn app_usage(&self, app: String, days: u32, at: i64) -> AppUsageSummary {
        let node = self.node();
        self.runtime
            .block_on(async { self.build_app_usage(&node, &app, days, at).await })
    }

    /// The catalogue's category for an app, such as `social`.
    pub fn category_of(&self, app: String) -> Option<String> {
        Catalog::builtin().labels(Some(&app), None).category
    }

    // ---- Pre-install usage backfill ---------------------------------------

    /// The time before which the platform's own usage records can be
    /// imported, or `None` once that has been done.
    pub fn import_before(&self) -> Option<i64> {
        let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        (!meta.backfilled).then_some(meta.created_at)
    }

    /// Imports what the platform saw before Mast started, oldest first.
    /// Works once; later calls do nothing.
    pub fn import(&self, observations: Vec<Observation>) -> Result<(), DeviceError> {
        let before = {
            let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if meta.backfilled {
                return Ok(());
            }
            meta.created_at
        };

        let mut tracker = Tracker::new(Catalog::builtin());
        let mut events = Vec::new();
        let mut last = None;
        for observation in observations.into_iter().filter(|o| o.at < before) {
            let signal = match observation.kind {
                ObservationKind::Foreground { app } => {
                    Signal::Foreground(app.map(|app| TrackerForeground {
                        app: Some(app),
                        ..TrackerForeground::default()
                    }))
                }
                ObservationKind::Locked => Signal::Locked,
                ObservationKind::Unlocked => Signal::Unlocked,
            };
            events.extend(tracker.on(TimeMs(observation.at), signal));
            last = Some(observation.at);
        }
        if let Some(last) = last {
            events.extend(tracker.stop(TimeMs(last)));
        }

        let node = self.node();
        let me = node.device()?;
        let facts = node.facts()?;
        let detail_stream = facts
            .streams
            .iter()
            .find(|(_, info)| info.class == StreamClass::Detail && info.owner.as_ref() == Some(&me))
            .map(|(id, _)| id.clone())
            .ok_or_else(|| DeviceError::Storage("missing device detail stream".into()))?;

        let store = Store::open(self.dir.join("node.db"))?;
        for (time, event) in events {
            let decoded = Decoded {
                id: new_event_id(time),
                stream: detail_stream.clone(),
                sender: me.clone(),
                seq: None,
                received: Some(time),
                body: event.to_body(time),
            };
            store.put_event(&decoded, None)?;
        }
        drop(store);

        let updated = {
            let mut meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            meta.backfilled = true;
            meta.clone()
        };
        save_meta(&self.dir, &updated)?;
        Ok(())
    }

    // ---- Status, account, pairing, devices, revocation, events ------------

    pub fn status(&self) -> Result<DeviceStatus, DeviceError> {
        let node = self.node();
        self.runtime.block_on(async {
            let status = node.status().await?;
            let devices = node.devices().await.ok().map(|d| d.devices);
            let removed = is_device_removed(&status, devices.as_deref());
            Ok(DeviceStatus {
                version: status.version,
                model_version: status.model_version,
                device_id: status.device.to_string(),
                device_name: status.device_name,
                person_id: status.person.to_string(),
                zone: Some(self.zone_string()),
                now: status.now.0,
                clock_offset_ms: status.clock_offset_ms,
                account: status.account.map(|a| AccountStatusView {
                    account_id: a.account.to_string(),
                    relay: a.relay,
                    connected: a.connected,
                    last_heard: a.last_heard.map(|t| t.0),
                }),
                outbox: status.outbox,
                rejected: status.rejected,
                dropped: status.dropped,
                relay_error: status.relay_error,
                removed,
            })
        })
    }

    pub fn create_account(
        &self,
        relay: String,
        signup_token: String,
        device_name: String,
    ) -> Result<AccountCreatedView, DeviceError> {
        let node = self.node();
        let created = self.runtime.block_on(async {
            self.retire_expired_one_offs(&node).await;
            node.create_account(CreateAccount {
                relay,
                signup_token,
                device_name,
            })
            .await
        })?;
        Ok(AccountCreatedView {
            account_id: created.account.to_string(),
            person_id: created.person.to_string(),
            device_id: created.device.to_string(),
        })
    }

    pub fn start_pairing(
        &self,
        relay: String,
        device_name: String,
    ) -> Result<PairingStartedView, DeviceError> {
        let node = self.node();
        let started = self.runtime.block_on(async {
            self.retire_expired_one_offs(&node).await;
            node.start_pairing(StartPairing { relay, device_name })
                .await
        })?;
        Ok(PairingStartedView {
            code: started.code,
            expires_at: started.expires_at.0,
        })
    }

    pub fn pairing_state(&self) -> Result<PairingStateView, DeviceError> {
        let node = self.node();
        match self.runtime.block_on(node.pairing_state()) {
            Ok(PairingState::Waiting { code, expires_at }) => Ok(PairingStateView::Waiting {
                code,
                expires_at: expires_at.0,
            }),
            Ok(PairingState::Done { account, person }) => Ok(PairingStateView::Done {
                account_id: account.to_string(),
                person_id: person.to_string(),
            }),
            Ok(PairingState::Failed { reason }) => Ok(PairingStateView::Failed { reason }),
            Err(mast_node::NodeError::NotFound(_)) => Ok(PairingStateView::None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn accept_pairing(&self, code: String) -> Result<PairingAcceptedView, DeviceError> {
        let node = self.node();
        let accepted = self.runtime.block_on(node.accept_pairing(AcceptPairing {
            code,
            // The phone admits whole devices only; apps and agents are
            // admitted from the desktop until the app has a screen for it.
            kind: None,
            grant: None,
        }))?;
        Ok(PairingAcceptedView {
            device_id: accepted.device.to_string(),
            name: accepted.name,
        })
    }

    pub fn devices(&self) -> Result<Vec<DeviceInfoView>, DeviceError> {
        let node = self.node();
        let listed = self.runtime.block_on(node.devices())?;
        Ok(listed
            .devices
            .into_iter()
            .map(|d| DeviceInfoView {
                id: d.id.to_string(),
                kind: client_kind_name(d.kind).to_owned(),
                name: d.name,
                person_id: d.person.to_string(),
                this_device: d.this_device,
                valid: d.valid,
                last_heartbeat: d.last_heartbeat.map(|t| t.0),
                capabilities: d.capabilities.map(|c| DeviceCapabilitiesView {
                    platform: c.platform,
                    observe: c.observe,
                    enforce: c.enforce,
                }),
            })
            .collect())
    }

    pub fn revoke_device(&self, device_id: String) -> Result<DeviceRevokedView, DeviceError> {
        let parsed =
            ClientId::parse(&device_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        let revoked = self.runtime.block_on(node.revoke_device(parsed, None))?;
        Ok(DeviceRevokedView {
            device_id: revoked.device.to_string(),
            revoked_at: revoked.revoked_at.0,
        })
    }

    pub fn query_events(&self, filter: EventsFilter) -> Result<Vec<EventView>, DeviceError> {
        let stream_class = match filter.stream_class.as_deref() {
            None => None,
            Some("summary") => Some(StreamClass::Summary),
            Some("rules") => Some(StreamClass::Rules),
            Some("state") => Some(StreamClass::State),
            Some("detail") => Some(StreamClass::Detail),
            Some("ext") => Some(StreamClass::Ext),
            Some(other) => {
                return Err(DeviceError::Invalid(format!(
                    "unknown stream class {other:?}"
                )))
            }
        };
        let sender = filter
            .sender
            .as_deref()
            .map(ClientId::parse)
            .transpose()
            .map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let query = EventsQuery {
            kind: filter.kind,
            stream_class,
            sender,
            from: filter.from.map(TimeMs),
            to: filter.to.map(TimeMs),
            limit: filter.limit,
            order: Some(if filter.newest_first {
                Order::Desc
            } else {
                Order::Asc
            }),
        };
        let node = self.node();
        let listed = self.runtime.block_on(node.query_events(query))?;
        Ok(listed
            .events
            .into_iter()
            .map(|e| EventView {
                id: e.id.to_string(),
                stream: e.stream.to_string(),
                stream_class: stream_class_name(e.stream_class).to_owned(),
                sender: e.sender.to_string(),
                seq: e.seq,
                received: e.received.map(|t| t.0),
                kind: e.body.kind,
                time: e.body.time.0,
                data_json: serde_json::to_string(&e.body.data).unwrap_or_default(),
                trusted: e.trusted,
            })
            .collect())
    }

    pub fn add_event(
        &self,
        kind: String,
        data_json: String,
        time: Option<i64>,
    ) -> Result<String, DeviceError> {
        let data: serde_json::Value = serde_json::from_str(&data_json)
            .map_err(|e| DeviceError::Invalid(format!("bad event JSON: {e}")))?;
        let node = self.node();
        let recorded = self.runtime.block_on(node.add_event(NewEvent {
            kind,
            time: time.map(TimeMs),
            data,
        }))?;
        Ok(recorded.event.to_string())
    }

    pub fn flush_outbox(&self) -> Result<u64, DeviceError> {
        let node = self.node();
        let sent = self.runtime.block_on(node.flush_outbox())?;
        Ok(sent as u64)
    }

    pub fn refresh_account(&self) -> Result<(), DeviceError> {
        let node = self.node();
        self.runtime.block_on(node.refresh_account())?;
        Ok(())
    }
}

// ---- Non-FFI helpers (including deterministic clock constructor for tests) -

impl Device {
    /// Opens a [`Device`] with a caller-supplied [`Clock`], for deterministic
    /// Rust tests.
    pub fn open_with_clock(
        dir: String,
        device_name: String,
        zone: String,
        platform: Arc<dyn PlatformCallback>,
        clock: Arc<dyn Clock>,
    ) -> Result<Arc<Self>, DeviceError> {
        Self::open_with_clock_and_secrets(dir, device_name, zone, platform, clock, None)
    }

    /// Opens a [`Device`] with caller-supplied [`Clock`] and [`SecretStore`].
    pub fn open_with_clock_and_secrets(
        dir: String,
        device_name: String,
        zone: String,
        platform: Arc<dyn PlatformCallback>,
        clock: Arc<dyn Clock>,
        secrets: Option<Arc<dyn SecretStore>>,
    ) -> Result<Arc<Self>, DeviceError> {
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir)?;
        let callback_platform = CallbackPlatform::new(platform);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("mast-node")
            .enable_all()
            .build()
            .map_err(|error| DeviceError::Storage(format!("runtime: {error}")))?;

        let mut config = NodeConfig::new(&dir, &device_name, &zone, callback_platform.clone())
            .with_clock(clock.clone());
        if let Some(store) = &secrets {
            config = config.with_secrets(Arc::clone(store));
        }

        let (node, meta) = if needs_legacy_migration(&dir) {
            let init_node = Node::open(config.clone())?;
            let person = runtime.block_on(init_node.status())?.person;
            let meta = migrate_legacy_into_store(&dir, &init_node, &person)?;
            drop(init_node);
            let reopened = Node::open(config)?;
            (reopened, meta)
        } else {
            let node = Node::open(config)?;
            let now = clock.now().0;
            let meta = load_or_init_meta(&dir, now)?;
            (node, meta)
        };

        Ok(Arc::new(Self {
            dir,
            device_name,
            zone: RwLock::new(zone),
            clock,
            platform: callback_platform,
            secrets,
            runtime,
            node: RwLock::new(Arc::new(node)),
            runner: Mutex::new(RunnerState::default()),
            live: Mutex::new(LiveState::default()),
            meta: Mutex::new(meta),
        }))
    }

    fn node(&self) -> Arc<Node> {
        Arc::clone(&self.node.read().unwrap_or_else(|e| e.into_inner()))
    }

    /// Retires standalone one-off blocks whose `between` window has already
    /// ended and whose retirement takes effect immediately. `mast-node`'s
    /// `has_unretired_blocks` otherwise blocks account setup on expired
    /// focus sessions and timed locks that never received a `core/retire`.
    async fn retire_expired_one_offs(&self, node: &Node) {
        let Ok(status) = node.status().await else {
            return;
        };
        if status.account.is_some() {
            return;
        }
        let now = status.now.0;
        let Ok(rules) = node.rules().await else {
            return;
        };
        for state in rules.rules {
            if state.retired.is_some() || state.rule.kind != RuleKind::Block {
                continue;
            }
            let expired = one_off_end(&state.rule.when).is_some_and(|to| to <= now);
            let instant = state.rule.retire.delay_ms == 0
                && state.rule.retire.approver.is_none()
                && state.rule.retire.not_before.is_none_or(|nb| nb.0 <= now);
            if expired && instant {
                let _ = node.retire_rule(state.rule.id).await;
            }
        }
    }

    fn zone_string(&self) -> String {
        self.zone.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn tz(&self) -> Tz {
        self.zone_string().parse().unwrap_or(Tz::UTC)
    }

    fn node_config(&self) -> NodeConfig {
        let mut config = NodeConfig::new(
            &self.dir,
            &self.device_name,
            self.zone_string(),
            self.platform.clone(),
        )
        .with_clock(self.clock.clone());
        if let Some(store) = &self.secrets {
            config = config.with_secrets(Arc::clone(store));
        }
        config
    }

    fn send_observation(&self, observation: PlatformObservation) {
        if let Err(observation) = self.platform.push_observation(observation) {
            let node = self.node();
            self.runtime.block_on(async {
                let _ = node.observe(observation).await;
                let _ = node.flush_outbox().await;
            });
        }
    }

    fn live_interval(&self, at: i64, latest_stored_end: i64) -> Option<(i64, i64, String)> {
        let live = self.live.lock().unwrap_or_else(|e| e.into_inner());
        let since = live.open_since?;
        let app = live.foreground.clone()?;
        let start = since.max(at - MAX_LIVE_MS).max(latest_stored_end);
        (at > start).then_some((start, at, app))
    }

    async fn build_rules(&self, node: &Node, at: i64) -> Vec<RuleView> {
        let Ok(rules) = node.rules().await else {
            return Vec::new();
        };
        let status = node.status().await.ok();
        let now = status.as_ref().map(|s| s.now.0).unwrap_or(at);
        let me = status.as_ref().map(|s| s.device.clone());
        let devices: Vec<DeviceInfo> = node.devices().await.map(|d| d.devices).unwrap_or_default();
        let device_names: HashMap<ClientId, (String, bool, bool)> = devices
            .iter()
            .map(|d| (d.id.clone(), (d.name.clone(), d.this_device, d.valid)))
            .collect();

        // Map each rule's event id to its sender and body time.
        let rule_events = node
            .query_events(EventsQuery {
                kind: Some("core/rule".into()),
                stream_class: Some(StreamClass::Rules),
                limit: Some(1000),
                ..EventsQuery::default()
            })
            .await
            .map(|e| e.events)
            .unwrap_or_default();
        let sender_by_event: HashMap<String, (ClientId, i64)> = rule_events
            .into_iter()
            .map(|e| (e.id.to_string(), (e.sender, e.body.time.0)))
            .collect();

        // Latest contribution per (sender, rule_id, aggregate=0) for shared limits.
        let contrib_events = node
            .query_events(EventsQuery {
                kind: Some("core/contribution".into()),
                stream_class: Some(StreamClass::State),
                limit: Some(1000),
                ..EventsQuery::default()
            })
            .await
            .map(|e| e.events)
            .unwrap_or_default();
        let mut contributions_map: HashMap<(ClientId, RuleId), (TimeMs, f64)> = HashMap::new();
        for ev in contrib_events {
            if let Ok(Some(CoreEvent::Contribution(c))) = CoreEvent::from_body(&ev.body) {
                if c.aggregate == 0 && c.value.is_finite() {
                    contributions_map
                        .insert((ev.sender, c.rule), (c.window_start, c.value.max(0.0)));
                }
            }
        }

        let tz = self.tz();
        let zone_name = tz.name().to_owned();
        let mut views = Vec::new();
        for state in rules.rules {
            if state.retired.is_some() {
                continue;
            }
            if one_off_end(&state.rule.when).is_some_and(|to| to <= now) {
                continue;
            }
            let rule = &state.rule;
            let (draft, custom) = draft_from_rule(rule);
            let retiring_at = retiring_at_of(&state);
            let retiring_pending_sync = state
                .retiring
                .iter()
                .any(|r| r.requested.is_none() && !r.needs_approval);
            let retiring_needs_approval = state.retiring.iter().any(|r| r.needs_approval);
            let (sender_id, sender_name, from_this_device, fallback_time) =
                match sender_by_event.get(state.event.as_str()) {
                    Some((sender, body_time)) => {
                        let is_me = me.as_ref() == Some(sender);
                        let name = device_names.get(sender).map(|(n, _, _)| n.clone());
                        (Some(sender.to_string()), name, is_me, *body_time)
                    }
                    None => (None, None, true, now),
                };
            let added_at = state.received.map(|t| t.0).unwrap_or(fallback_time);

            let (progress, shared, contributions) = match first_limit(rule) {
                Some(limit) => {
                    self.rule_progress(
                        node,
                        rule,
                        limit,
                        now,
                        &zone_name,
                        me.as_ref(),
                        &device_names,
                        &contributions_map,
                    )
                    .await
                }
                None => (None, false, Vec::new()),
            };

            views.push(RuleView {
                id: rule.id.to_string(),
                draft,
                custom,
                json: serde_json::to_string_pretty(rule).unwrap_or_default(),
                added_at,
                in_force: state.in_force,
                in_force_until: state
                    .in_force
                    .then(|| in_force_until(rule, retiring_at, tz, now))
                    .flatten(),
                next_start: (!state.in_force)
                    .then(|| schedule_of(&rule.when))
                    .flatten()
                    .and_then(|schedule| next_start(schedule, tz, now)),
                progress,
                retiring_at,
                sender_id,
                sender_name,
                from_this_device,
                shared,
                contributions,
                pending_sync: state.received.is_none(),
                retiring_pending_sync,
                retiring_needs_approval,
                lifted: state.lifted,
                lifted_until: state.lifted_until.map(|t| t.0),
                unreadable: state.unreadable,
            });
        }
        views.sort_by_key(|view| std::cmp::Reverse(view.added_at));
        views
    }

    #[allow(clippy::too_many_arguments)]
    async fn rule_progress(
        &self,
        node: &Node,
        rule: &Rule,
        limit: &Aggregate,
        now: i64,
        zone: &str,
        me: Option<&ClientId>,
        device_names: &HashMap<ClientId, (String, bool, bool)>,
        contributions_map: &HashMap<(ClientId, RuleId), (TimeMs, f64)>,
    ) -> (Option<Progress>, bool, Vec<DeviceUsage>) {
        let shared = is_shared_aggregate(limit);
        let Some((win_start, win_end)) = aggregate_window(&rule.time, limit.window, zone, now)
        else {
            return (None, shared, Vec::new());
        };

        let mut total = 0.0f64;
        let mut per_device = Vec::new();

        // Compute this device's own contribution directly so progress is exact
        // even before a periodic contribution flush.
        let own_value = self
            .own_aggregate_value(node, rule, limit, win_start, win_end, now, me)
            .await;

        if shared {
            if let Some(me_id) = me {
                let stored_own = contributions_map
                    .get(&(me_id.clone(), rule.id.clone()))
                    .filter(|(ws, _)| ws.0 == win_start)
                    .map(|(_, v)| *v)
                    .unwrap_or(0.0);
                let my_val = own_value.max(stored_own);
                total += my_val;
                if my_val > 0.0 && limit.source == Source::TargetSeconds {
                    let name = device_names
                        .get(me_id)
                        .map(|(n, _, _)| n.clone())
                        .unwrap_or_else(|| self.device_name.clone());
                    per_device.push(DeviceUsage {
                        device_id: me_id.to_string(),
                        device_name: name,
                        this_device: true,
                        seconds: my_val.round() as u32,
                    });
                }
            } else {
                total += own_value;
            }
            for ((sender, r_id), (ws, val)) in contributions_map {
                if r_id != &rule.id || ws.0 != win_start || me == Some(sender) {
                    continue;
                }
                let Some((name, is_me, valid)) = device_names.get(sender) else {
                    continue;
                };
                if !*valid {
                    continue;
                }
                total += *val;
                if *val > 0.0 && limit.source == Source::TargetSeconds {
                    per_device.push(DeviceUsage {
                        device_id: sender.to_string(),
                        device_name: name.clone(),
                        this_device: *is_me,
                        seconds: val.round() as u32,
                    });
                }
            }
            per_device.sort_by(|a, b| {
                b.seconds
                    .cmp(&a.seconds)
                    .then_with(|| a.device_name.cmp(&b.device_name))
            });
        } else {
            total = own_value;
        }

        (
            Some(Progress {
                value: total,
                limit: limit.value,
            }),
            shared,
            per_device,
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn own_aggregate_value(
        &self,
        node: &Node,
        rule: &Rule,
        limit: &Aggregate,
        win_start: i64,
        win_end: i64,
        now: i64,
        me: Option<&ClientId>,
    ) -> f64 {
        let Some(me) = me else {
            return 0.0;
        };
        let catalog = Catalog::builtin();
        match limit.source {
            Source::TargetSeconds => {
                let intervals = node
                    .usage_detail(UsageDetailQuery {
                        from: TimeMs(win_start),
                        to: TimeMs(win_end),
                        device: Some(me.clone()),
                        limit: Some(100_000),
                        ..UsageDetailQuery::default()
                    })
                    .await
                    .map(|d| d.intervals)
                    .unwrap_or_default();
                let mut total_ms: i64 = 0;
                let mut latest_end: i64 = i64::MIN;
                for iv in &intervals {
                    let end = iv.start.0 + i64::from(iv.usage.seconds) * 1000;
                    latest_end = latest_end.max(end);
                    if target_matches_usage(&rule.target, &iv.usage, me) {
                        total_ms += i64::from(iv.usage.seconds) * 1000;
                    }
                }
                if let Some((from, to, app)) = self.live_interval(now, latest_end) {
                    let clipped_from = from.max(win_start);
                    let clipped_to = to.min(win_end);
                    if clipped_to > clipped_from {
                        let labels = catalog.labels(Some(&app), None);
                        let synthetic = mast_model::Usage {
                            app: Some(app),
                            service: labels.service,
                            category: labels.category,
                            ..mast_model::Usage::default()
                        };
                        if target_matches_usage(&rule.target, &synthetic, me) {
                            total_ms += clipped_to - clipped_from;
                        }
                    }
                }
                total_ms as f64 / 1000.0
            }
            Source::TargetOpens => {
                let events = node
                    .query_events(EventsQuery {
                        kind: Some("core/session".into()),
                        sender: Some(me.clone()),
                        from: Some(TimeMs(win_start)),
                        to: Some(TimeMs(win_end)),
                        limit: Some(1000),
                        ..EventsQuery::default()
                    })
                    .await
                    .map(|e| e.events)
                    .unwrap_or_default();
                let mut opens = 0u64;
                for ev in events {
                    if let Ok(Some(CoreEvent::Session(session))) = CoreEvent::from_body(&ev.body) {
                        if let Some(app) = session.app {
                            let synthetic = mast_model::Usage {
                                app: Some(app),
                                service: session.service,
                                category: session.category,
                                ..mast_model::Usage::default()
                            };
                            if target_matches_usage(&rule.target, &synthetic, me) {
                                opens += 1;
                            }
                        }
                    }
                }
                opens as f64
            }
            _ => 0.0,
        }
    }

    async fn build_day(&self, node: &Node, filter_device: Option<&str>, at: i64) -> DayStats {
        let tz = self.tz();
        let (start, end) = day_window(tz, at);
        let me = node.device().ok();
        let devices_list = node.devices().await.map(|d| d.devices).unwrap_or_default();
        let device_meta: HashMap<ClientId, (String, bool)> = devices_list
            .iter()
            .map(|d| (d.id.clone(), (d.name.clone(), d.this_device)))
            .collect();

        let filter_client = filter_device.and_then(|id| ClientId::parse(id).ok());
        let intervals = node
            .usage_detail(UsageDetailQuery {
                from: TimeMs(start),
                to: TimeMs(end),
                device: filter_client.clone(),
                limit: Some(100_000),
                ..UsageDetailQuery::default()
            })
            .await
            .map(|d| d.intervals)
            .unwrap_or_default();

        let mut hours = vec![0u32; 24];
        let mut ms_by_app: BTreeMap<String, i64> = BTreeMap::new();
        let mut ms_by_app_device: HashMap<(String, ClientId), i64> = HashMap::new();
        let mut labels_by_app: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
        let mut ms_by_device: HashMap<ClientId, i64> = HashMap::new();
        let mut latest_own_end: i64 = i64::MIN;

        for iv in &intervals {
            let from = iv.start.0.max(start);
            let to = (iv.start.0 + i64::from(iv.usage.seconds) * 1000).min(end);
            if to <= from {
                continue;
            }
            if me.as_ref() == Some(&iv.device) {
                latest_own_end = latest_own_end.max(to);
            }
            let Some(app_key) = iv.usage.app.clone().or_else(|| iv.usage.domain.clone()) else {
                continue;
            };
            let dur = to - from;
            *ms_by_app.entry(app_key.clone()).or_default() += dur;
            *ms_by_app_device
                .entry((app_key.clone(), iv.device.clone()))
                .or_default() += dur;
            labels_by_app
                .entry(app_key)
                .or_insert_with(|| (iv.usage.service.clone(), iv.usage.category.clone()));
            *ms_by_device.entry(iv.device.clone()).or_default() += dur;
            add_to_hours(&mut hours, start, from, to);
        }

        // Add live open interval for this device if included in filter.
        let include_me = filter_client.is_none() || filter_client.as_ref() == me.as_ref();
        if include_me {
            if let (Some(me_id), Some((live_from, live_to, app))) =
                (me.as_ref(), self.live_interval(at, latest_own_end))
            {
                let from = live_from.max(start);
                let to = live_to.min(end);
                if to > from {
                    let dur = to - from;
                    let labels = Catalog::builtin().labels(Some(&app), None);
                    *ms_by_app.entry(app.clone()).or_default() += dur;
                    *ms_by_app_device
                        .entry((app.clone(), me_id.clone()))
                        .or_default() += dur;
                    labels_by_app
                        .entry(app)
                        .or_insert_with(|| (labels.service, labels.category));
                    *ms_by_device.entry(me_id.clone()).or_default() += dur;
                    add_to_hours(&mut hours, start, from, to);
                }
            }
        }

        // Sessions (opens + unlocks) and notifications.
        let sessions = node
            .query_events(EventsQuery {
                kind: Some("core/session".into()),
                sender: filter_client.clone(),
                from: Some(TimeMs(start)),
                to: Some(TimeMs(end)),
                limit: Some(1000),
                ..EventsQuery::default()
            })
            .await
            .map(|e| e.events)
            .unwrap_or_default();
        let notifications_events = node
            .query_events(EventsQuery {
                kind: Some("core/notification".into()),
                sender: filter_client,
                from: Some(TimeMs(start)),
                to: Some(TimeMs(end)),
                limit: Some(1000),
                ..EventsQuery::default()
            })
            .await
            .map(|e| e.events)
            .unwrap_or_default();

        let mut opens_by_app: HashMap<String, u32> = HashMap::new();
        let mut unlocks = 0u32;
        for ev in sessions {
            if let Ok(Some(CoreEvent::Session(session))) = CoreEvent::from_body(&ev.body) {
                match session.app {
                    Some(app) => *opens_by_app.entry(app).or_default() += 1,
                    None => unlocks = unlocks.saturating_add(1),
                }
            }
        }

        let mut notifs_by_app: HashMap<String, u32> = HashMap::new();
        let mut notifications = 0u32;
        for ev in notifications_events {
            if let Ok(Some(CoreEvent::Notification(n))) = CoreEvent::from_body(&ev.body) {
                *notifs_by_app.entry(n.app).or_default() += 1;
                notifications = notifications.saturating_add(1);
            }
        }

        let mut all_apps: BTreeMap<String, AppStats> = BTreeMap::new();
        let mut total_ms: i64 = 0;
        for (app, ms) in ms_by_app {
            total_ms += ms;
            let (service, category) = labels_by_app.get(&app).cloned().unwrap_or((None, None));
            let mut by_device: Vec<DeviceUsage> = ms_by_app_device
                .iter()
                .filter(|((a, _), _)| a == &app)
                .map(|((_, dev), d_ms)| {
                    let (name, is_me) = device_meta
                        .get(dev)
                        .cloned()
                        .unwrap_or_else(|| (dev.to_string(), me.as_ref() == Some(dev)));
                    DeviceUsage {
                        device_id: dev.to_string(),
                        device_name: name,
                        this_device: is_me,
                        seconds: u32::try_from(*d_ms / 1000).unwrap_or(u32::MAX),
                    }
                })
                .filter(|d| d.seconds > 0)
                .collect();
            by_device.sort_by(|a, b| {
                b.seconds
                    .cmp(&a.seconds)
                    .then_with(|| a.device_name.cmp(&b.device_name))
            });
            all_apps.insert(
                app.clone(),
                AppStats {
                    app,
                    service,
                    category,
                    seconds: u32::try_from(ms / 1000).unwrap_or(u32::MAX),
                    opens: 0,
                    notifications: 0,
                    by_device,
                },
            );
        }
        for (app, count) in opens_by_app {
            all_apps
                .entry(app.clone())
                .or_insert_with(|| AppStats {
                    app,
                    service: None,
                    category: None,
                    seconds: 0,
                    opens: 0,
                    notifications: 0,
                    by_device: Vec::new(),
                })
                .opens = count;
        }
        for (app, count) in notifs_by_app {
            all_apps
                .entry(app.clone())
                .or_insert_with(|| AppStats {
                    app,
                    service: None,
                    category: None,
                    seconds: 0,
                    opens: 0,
                    notifications: 0,
                    by_device: Vec::new(),
                })
                .notifications = count;
        }

        let mut apps: Vec<AppStats> = all_apps.into_values().collect();
        apps.sort_by(|a, b| b.seconds.cmp(&a.seconds).then_with(|| a.app.cmp(&b.app)));

        let this_device_ms = me
            .as_ref()
            .and_then(|id| ms_by_device.get(id).copied())
            .unwrap_or(0);

        let mut devices: Vec<DeviceUsage> = ms_by_device
            .into_iter()
            .map(|(dev, ms)| {
                let (name, is_me) = device_meta
                    .get(&dev)
                    .cloned()
                    .unwrap_or_else(|| (dev.to_string(), me.as_ref() == Some(&dev)));
                DeviceUsage {
                    device_id: dev.to_string(),
                    device_name: name,
                    this_device: is_me,
                    seconds: u32::try_from(ms / 1000).unwrap_or(u32::MAX),
                }
            })
            .filter(|d| d.seconds > 0)
            .collect();
        devices.sort_by(|a, b| {
            b.seconds
                .cmp(&a.seconds)
                .then_with(|| a.device_name.cmp(&b.device_name))
        });

        DayStats {
            start,
            end,
            total_seconds: u32::try_from(total_ms / 1000).unwrap_or(u32::MAX),
            this_device_seconds: u32::try_from(this_device_ms / 1000).unwrap_or(u32::MAX),
            unlocks,
            notifications,
            hours,
            apps,
            devices,
        }
    }

    async fn build_daily_totals(
        &self,
        node: &Node,
        app: Option<&str>,
        device_id: Option<&str>,
        days: u32,
        at: i64,
    ) -> Vec<DayTotal> {
        let tz = self.tz();
        let mut windows = Vec::with_capacity(days as usize);
        let mut cursor = at;
        for _ in 0..days {
            let (start, end) = day_window(tz, cursor);
            windows.push((start, end));
            cursor = start - TimeMs::HOUR;
        }
        windows.reverse();
        let Some(&(first_start, _)) = windows.first() else {
            return Vec::new();
        };
        let Some(&(_, last_end)) = windows.last() else {
            return Vec::new();
        };

        let filter_client = device_id.and_then(|id| ClientId::parse(id).ok());
        let app_service = app.and_then(|a| Catalog::builtin().labels(Some(a), None).service);
        let me = node.device().ok();

        let intervals = node
            .usage_detail(UsageDetailQuery {
                from: TimeMs(first_start),
                to: TimeMs(last_end),
                device: filter_client.clone(),
                limit: Some(100_000),
                ..UsageDetailQuery::default()
            })
            .await
            .map(|d| d.intervals)
            .unwrap_or_default();

        let mut latest_own_end = i64::MIN;
        for iv in &intervals {
            if me.as_ref() == Some(&iv.device) {
                latest_own_end =
                    latest_own_end.max(iv.start.0 + i64::from(iv.usage.seconds) * 1000);
            }
        }
        let include_me = filter_client.is_none() || filter_client.as_ref() == me.as_ref();
        let live = include_me
            .then(|| self.live_interval(at, latest_own_end))
            .flatten();

        windows
            .into_iter()
            .map(|(start, end)| {
                let mut ms: i64 = 0;
                for iv in &intervals {
                    if !matches_app_or_service(app, app_service.as_deref(), &iv.usage) {
                        continue;
                    }
                    let from = iv.start.0.max(start);
                    let to = (iv.start.0 + i64::from(iv.usage.seconds) * 1000).min(end);
                    if to > from {
                        ms += to - from;
                    }
                }
                if let Some((l_from, l_to, ref l_app)) = live {
                    let labels = Catalog::builtin().labels(Some(l_app), None);
                    let synthetic = mast_model::Usage {
                        app: Some(l_app.clone()),
                        service: labels.service,
                        category: labels.category,
                        ..mast_model::Usage::default()
                    };
                    if matches_app_or_service(app, app_service.as_deref(), &synthetic) {
                        let from = l_from.max(start);
                        let to = l_to.min(end);
                        if to > from {
                            ms += to - from;
                        }
                    }
                }
                DayTotal {
                    start,
                    seconds: u32::try_from(ms / 1000).unwrap_or(u32::MAX),
                }
            })
            .collect()
    }

    async fn build_app_usage(&self, node: &Node, app: &str, days: u32, at: i64) -> AppUsageSummary {
        let tz = self.tz();
        let (start, end) = day_window(tz, at);
        let labels = Catalog::builtin().labels(Some(app), None);
        let me = node.device().ok();
        let devices_list = node.devices().await.map(|d| d.devices).unwrap_or_default();
        let device_meta: HashMap<ClientId, (String, bool)> = devices_list
            .iter()
            .map(|d| (d.id.clone(), (d.name.clone(), d.this_device)))
            .collect();

        let intervals = node
            .usage_detail(UsageDetailQuery {
                from: TimeMs(start),
                to: TimeMs(end),
                limit: Some(100_000),
                ..UsageDetailQuery::default()
            })
            .await
            .map(|d| d.intervals)
            .unwrap_or_default();

        let mut ms_by_device: HashMap<ClientId, i64> = HashMap::new();
        let mut latest_own_end = i64::MIN;
        for iv in &intervals {
            if me.as_ref() == Some(&iv.device) {
                latest_own_end =
                    latest_own_end.max(iv.start.0 + i64::from(iv.usage.seconds) * 1000);
            }
            if !matches_app_or_service(Some(app), labels.service.as_deref(), &iv.usage) {
                continue;
            }
            let from = iv.start.0.max(start);
            let to = (iv.start.0 + i64::from(iv.usage.seconds) * 1000).min(end);
            if to > from {
                *ms_by_device.entry(iv.device.clone()).or_default() += to - from;
            }
        }
        if let (Some(me_id), Some((l_from, l_to, l_app))) =
            (me.as_ref(), self.live_interval(at, latest_own_end))
        {
            let l_labels = Catalog::builtin().labels(Some(&l_app), None);
            let synthetic = mast_model::Usage {
                app: Some(l_app),
                service: l_labels.service,
                category: l_labels.category,
                ..mast_model::Usage::default()
            };
            if matches_app_or_service(Some(app), labels.service.as_deref(), &synthetic) {
                let from = l_from.max(start);
                let to = l_to.min(end);
                if to > from {
                    *ms_by_device.entry(me_id.clone()).or_default() += to - from;
                }
            }
        }

        let sessions = node
            .query_events(EventsQuery {
                kind: Some("core/session".into()),
                from: Some(TimeMs(start)),
                to: Some(TimeMs(end)),
                limit: Some(1000),
                ..EventsQuery::default()
            })
            .await
            .map(|e| e.events)
            .unwrap_or_default();
        let opens = sessions
            .into_iter()
            .filter(|ev| match CoreEvent::from_body(&ev.body) {
                Ok(Some(CoreEvent::Session(s))) => {
                    s.app.as_deref() == Some(app)
                        || (labels.service.is_some() && s.service == labels.service)
                }
                _ => false,
            })
            .count() as u32;

        let notif_events = node
            .query_events(EventsQuery {
                kind: Some("core/notification".into()),
                from: Some(TimeMs(start)),
                to: Some(TimeMs(end)),
                limit: Some(1000),
                ..EventsQuery::default()
            })
            .await
            .map(|e| e.events)
            .unwrap_or_default();
        let notifications = notif_events
            .into_iter()
            .filter(|ev| match CoreEvent::from_body(&ev.body) {
                Ok(Some(CoreEvent::Notification(n))) => {
                    n.app == app || (labels.service.is_some() && n.service == labels.service)
                }
                _ => false,
            })
            .count() as u32;

        let total_ms: i64 = ms_by_device.values().sum();
        let this_device_ms = me
            .as_ref()
            .and_then(|id| ms_by_device.get(id).copied())
            .unwrap_or(0);
        let mut by_device: Vec<DeviceUsage> = ms_by_device
            .into_iter()
            .map(|(dev, ms)| {
                let (name, is_me) = device_meta
                    .get(&dev)
                    .cloned()
                    .unwrap_or_else(|| (dev.to_string(), me.as_ref() == Some(&dev)));
                DeviceUsage {
                    device_id: dev.to_string(),
                    device_name: name,
                    this_device: is_me,
                    seconds: u32::try_from(ms / 1000).unwrap_or(u32::MAX),
                }
            })
            .filter(|d| d.seconds > 0)
            .collect();
        by_device.sort_by(|a, b| {
            b.seconds
                .cmp(&a.seconds)
                .then_with(|| a.device_name.cmp(&b.device_name))
        });

        let week = self
            .build_daily_totals(node, Some(app), None, days, at)
            .await;

        AppUsageSummary {
            app: app.to_owned(),
            service: labels.service,
            category: labels.category,
            today_seconds: u32::try_from(total_ms / 1000).unwrap_or(u32::MAX),
            this_device_today_seconds: u32::try_from(this_device_ms / 1000).unwrap_or(u32::MAX),
            opens,
            notifications,
            by_device,
            week,
        }
    }
}

// ---- Pure helpers ---------------------------------------------------------

fn is_device_removed(status: &Status, devices: Option<&[DeviceInfo]>) -> bool {
    if status.account.is_none() {
        return false;
    }
    if let Some(list) = devices {
        if list.iter().any(|d| d.this_device && !d.valid) {
            return true;
        }
    }
    status.relay_error.as_deref().is_some_and(|err| {
        err.contains("Unauthenticated")
            || err.contains("no valid grant")
            || err.contains("HTTP 401")
    })
}

fn retiring_at_of(state: &RuleState) -> Option<i64> {
    state.retiring.first().and_then(|r| r.at.map(|t| t.0))
}

fn client_kind_name(kind: ClientKind) -> &'static str {
    match kind {
        ClientKind::Device => "device",
        ClientKind::App => "app",
        ClientKind::Agent => "agent",
    }
}

fn stream_class_name(class: StreamClass) -> &'static str {
    match class {
        StreamClass::Summary => "summary",
        StreamClass::Rules => "rules",
        StreamClass::State => "state",
        StreamClass::Detail => "detail",
        StreamClass::Ext => "ext",
    }
}

fn is_shared_aggregate(aggregate: &Aggregate) -> bool {
    aggregate.scope == Scope::Shared
        && matches!(aggregate.window, Window::Day | Window::Week | Window::Hour)
        && !matches!(aggregate.source, Source::Events { .. })
}

fn aggregate_window(time: &RuleTime, window: Window, zone: &str, now: i64) -> Option<(i64, i64)> {
    match window {
        Window::Day => {
            let start = mast_engine::day_start(time, zone, TimeMs(now)).ok()?.0;
            let end = mast_engine::day_start(time, zone, TimeMs(start + 25 * TimeMs::HOUR))
                .map_or(start + TimeMs::DAY, |t| t.0);
            Some((start, end))
        }
        Window::Week => {
            let start = mast_engine::week_start(time, zone, TimeMs(now)).ok()?.0;
            let end = mast_engine::week_start(time, zone, TimeMs(start + 8 * TimeMs::DAY))
                .map_or(start + 7 * TimeMs::DAY, |t| t.0);
            Some((start, end))
        }
        Window::Hour => {
            let start = now - now.rem_euclid(TimeMs::HOUR);
            Some((start, start + TimeMs::HOUR))
        }
        Window::RollingMs(ms) => {
            let len = i64::try_from(ms).unwrap_or(i64::MAX);
            Some((now.saturating_sub(len), now))
        }
        Window::Session => None,
    }
}

fn matches_app_or_service(
    app: Option<&str>,
    app_service: Option<&str>,
    usage: &mast_model::Usage,
) -> bool {
    let Some(app) = app else {
        return true;
    };
    if usage.app.as_deref() == Some(app) || usage.domain.as_deref() == Some(app) {
        return true;
    }
    if let (Some(want), Some(have)) = (app_service, usage.service.as_deref()) {
        if want == have {
            return true;
        }
    }
    false
}

fn target_matches_usage(target: &Target, usage: &mast_model::Usage, device: &ClientId) -> bool {
    let matched = |m: &Matcher| match m {
        Matcher::App(a) => usage.app.as_deref() == Some(a.as_str()),
        Matcher::Domain(d) => usage.domain.as_deref().is_some_and(|u| {
            u == d || u.strip_suffix(d.as_str()).is_some_and(|r| r.ends_with('.'))
        }),
        Matcher::Service(s) => usage.service.as_deref() == Some(s.as_str()),
        Matcher::Category(c) => usage.category.as_deref() == Some(c.as_str()),
        Matcher::Section { service, section } => {
            usage.service.as_deref() == Some(service.as_str())
                && usage.section.as_deref() == Some(section.as_str())
        }
        Matcher::Device(d) => d == device,
        Matcher::Local { .. } => false,
    };
    match target {
        Target::Any(matchers) => matchers.iter().any(matched),
        Target::AllExcept(matchers) => !matchers.iter().any(matched),
    }
}

fn add_to_hours(hours: &mut [u32], day_start: i64, from: i64, to: i64) {
    let mut cursor = from;
    while cursor < to {
        let hour = ((cursor - day_start) / TimeMs::HOUR).clamp(0, 23);
        let hour_end = (day_start + (hour + 1) * TimeMs::HOUR).max(cursor + 1);
        let piece = to.min(hour_end) - cursor;
        hours[usize::try_from(hour).unwrap_or(0)] += u32::try_from(piece / 1000).unwrap_or(0);
        cursor += piece;
    }
}

fn day_window(tz: Tz, at: i64) -> (i64, i64) {
    let time = RuleTime::default();
    let zone = tz.name();
    let start = mast_engine::day_start(&time, zone, TimeMs(at)).map_or(at, |t| t.0);
    // 25 hours on lands in the next day whether this one has 23, 24 or 25.
    let end = mast_engine::day_start(&time, zone, TimeMs(start + 25 * TimeMs::HOUR))
        .map_or(start + TimeMs::DAY, |t| t.0);
    (start, end)
}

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

fn in_force_until(rule: &Rule, retiring_at: Option<i64>, tz: Tz, at: i64) -> Option<i64> {
    let mut ends = Vec::new();
    collect_ends(&rule.when, tz, at, &mut ends);
    ends.extend(retiring_at);
    ends.into_iter().filter(|end| *end > at).min()
}

fn collect_ends(when: &Condition, tz: Tz, at: i64, ends: &mut Vec<i64>) {
    match when {
        Condition::All(parts) => {
            for part in parts {
                collect_ends(part, tz, at, ends);
            }
        }
        Condition::Between { to, .. } => ends.push(to.0),
        Condition::Schedule(schedule) => ends.extend(window_end(schedule, tz, at)),
        Condition::Aggregate(aggregate) => match aggregate.window {
            Window::Day => ends.push(day_window(tz, at).1),
            Window::Week => {
                let zone = tz.name();
                let start = mast_engine::week_start(&RuleTime::default(), zone, TimeMs(at));
                ends.extend(
                    start
                        .ok()
                        .map(|start| day_window(tz, start.0 + 8 * TimeMs::DAY - TimeMs::HOUR).0),
                );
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
