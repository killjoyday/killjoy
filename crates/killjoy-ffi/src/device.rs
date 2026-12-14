//! The [`Device`] UniFFI object: wraps [`killjoy_node::Node`], an owned Tokio
//! runtime and the [`CallbackPlatform`] bridge.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use chrono_tz::Tz;
use killjoy_crypto::new_rule_id;
use killjoy_model::{
    Action, ClientId, Condition, CoreEvent, EventId, MappingOp, Place, Receipt, ReceiptKind,
    Report, RuleId, RuleKind, RuleTime, SessionKind, StreamClass, TimeMs,
};
use killjoy_node::api::{
    AcceptPairing, AccountLinkState, AdmitPerson, AnswerUnlock, CompleteAccountLink, CreateAccount,
    DecideQuery, DeclineProposal, DeviceInfo, EventsQuery, InspectPairing, Interval, JoinAsPerson,
    NewEvent, NewRule, Order, PairingState, RequestUnlock, RuleState, StartAccountLink,
    StartPairing, UnlockRequestsQuery, UsageDetailQuery, WatchMessage, WayUse,
};
use killjoy_node::clock::Clock;
use killjoy_node::{Node, NodeConfig};
use killjoy_platform::{
    Foreground as PlatformForeground, GeoFix as PlatformGeoFix, Observation as PlatformObservation,
    ObservationKind as PlatformObservationKind,
};
use killjoy_store::SecretStore;
use tokio::runtime::Runtime;
use tokio::task::JoinHandle;

use crate::catalog::CategoryView;
use crate::clients::{
    grant_spec, kind_name, parse_kind, proposal_view, retire_event_view, GrantChoice,
    PairingPreviewView, ProposalAcceptedView, ProposalView,
};
use crate::draft::{draft_from_rule, rule_from_draft, RuleDraft};
use crate::migrate::{
    load_or_init_meta, migrate_legacy_into_store, needs_legacy_migration, save_meta, FfiMeta,
};
use crate::platform::{view_action, CallbackPlatform, HostClock, PlatformCallback};
use crate::secrets::{CallbackSecretStore, SecretStoreCallback};
use crate::site;
pub(crate) mod selection;
pub(crate) mod time;

use crate::types::{
    AccountCreatedView, AccountDetachedView, AccountLinkCancelledView, AccountLinkPurposeView,
    AccountLinkStartedView, AccountLinkStateView, AccountSignInStatusView, AccountStatusView,
    AppStats, AppUsageSummary, ContextEntryView, ContextStatusView, DayStats, DayTotal,
    DeviceCapabilitiesView, DeviceError, DeviceInfoView, DeviceRevokedView, DeviceStatus,
    DeviceUsage, EventView, EventsFilter, ExitState, LocationFixView, MissingRulesView,
    Observation, ObservationKind, PairingAcceptedView, PairingCancelledView, PairingStartedView,
    PairingStateView, PlaceView, PlaceZoneInput, PlaceZoneView, Progress, ReceiptOutcome,
    ReleaseStartedView, ReleaseView, ReleasesView, Restriction, RuleView, SiteUsage,
    UnlockAnsweredView, UnlockDecisionView, UnlockRequestCreatedView, UnlockRequestStatusView,
    UnlockRequestView,
};

#[derive(Default)]
struct RunnerState {
    run_handle: Option<JoinHandle<()>>,
    watch_handle: Option<JoinHandle<()>>,
}

#[derive(uniffi::Object)]
pub struct Device {
    dir: PathBuf,
    zone: RwLock<String>,
    platform: Arc<CallbackPlatform>,
    runtime: Runtime,
    node: Arc<Node>,
    runner: Mutex<RunnerState>,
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
        let platform: Arc<dyn PlatformCallback> = Arc::from(platform);
        Self::open_with_clock_and_secrets(
            dir,
            device_name,
            zone,
            Arc::clone(&platform),
            Arc::new(HostClock::new(platform)),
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
        let run_node = Arc::clone(&self.node);
        let run_handle = self.runtime.spawn(async move {
            let _ = run_node.run().await;
        });

        let mut rx = self.node.watch();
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
                                | "core/proposal"
                                | "core/attestation"
                                | "core/place"
                                | "core/context"
                                | "core/location"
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
            (runner.run_handle.take(), runner.watch_handle.take())
        };
        if let Some(watch) = watch_handle {
            watch.abort();
        }
        if let Some(handle) = run_handle {
            self.node.shutdown();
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
        *self.zone.write().unwrap_or_else(|e| e.into_inner()) = zone.clone();
        let _ = self.runtime.block_on(self.node.set_zone(zone));
    }

    /// Re-reads the platform's capabilities and publishes an update if they
    /// changed (for example when the Accessibility service connects).
    pub fn refresh_capabilities(&self) {
        let _ = self.runtime.block_on(self.node.refresh_capabilities());
    }

    // ---- Observations from Android ----------------------------------------

    /// A different app is in the floating mini viewer (picture-in-picture),
    /// or with `None` the viewer went away. The core counts its time as use
    /// of that app, beside whatever is in front.
    pub fn floating(&self, app: Option<String>, at: i64) {
        let viewer = app.map(|app| PlatformForeground {
            app,
            ..Default::default()
        });
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Floating(viewer),
        ));
    }

    /// A different app is in front, or nothing trackable is (`None`). For a
    /// browser, `site` is the address it shows, if the app could read one:
    /// the core counts and judges the time as that site's.
    pub fn foreground(&self, app: Option<String>, site: Option<String>, at: i64) {
        let fg = app.map(|app| PlatformForeground {
            app,
            domain: site.as_deref().and_then(site::site),
            ..Default::default()
        });
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Foreground(fg),
        ));
    }

    /// The screen went off.
    pub fn locked(&self, at: i64) {
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Locked,
        ));
    }

    pub fn unlocked(&self, at: i64) {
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

    /// Records a platform context signal (e.g. `key = "network"` with Wi-Fi SSID,
    /// or `key = "focus_mode"` with `"dnd"` / `"off"`).
    pub fn observe_context(&self, key: String, value: String, at: i64) {
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Context { key, value },
        ));
    }

    /// Records a fresh geographic fix for this device (slotted in `state`, never
    /// leaving a location history trail).
    pub fn observe_location(&self, lat: f64, lon: f64, accuracy_m: Option<f64>, at: i64) {
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Location(Some(PlatformGeoFix {
                lat,
                lon,
                accuracy_m,
            })),
        ));
    }

    /// Records that location is currently unavailable on this device (permission
    /// denied, providers off, or no fix) so `Place` conditions fail closed.
    pub fn observe_location_unavailable(&self, at: i64) {
        self.send_observation(PlatformObservation::new(
            TimeMs(at),
            PlatformObservationKind::Location(None),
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

    /// Records platform tamper or friction receipts as `core/receipt` events.
    pub fn receipt(
        &self,
        outcome: ReceiptOutcome,
        rule_id: Option<String>,
        action: Option<String>,
        app: Option<String>,
        detail: Option<String>,
        at: i64,
    ) {
        let kind = match outcome {
            ReceiptOutcome::Enforced => ReceiptKind::Enforced,
            ReceiptOutcome::Attempt => ReceiptKind::Attempt,
            ReceiptOutcome::Unenforced => ReceiptKind::Unenforced,
            ReceiptOutcome::Tamper => ReceiptKind::Tamper,
        };
        // The missing-rules block is enforced too, under its `m_` id.
        let rule = rule_id.and_then(|id| RuleId::parse_enforced(id).ok());
        let receipt = Receipt {
            kind,
            rule,
            action,
            app,
            detail,
        };
        let at = self.clocks().node(at);
        let _ = self
            .runtime
            .block_on(self.node.record_receipt(receipt, Some(TimeMs(at))));
    }

    /// Records why the person said they were opening `app` as a `core/report`.
    pub fn stated_intent(&self, app: String, text: String, at: i64) {
        let report = Report {
            kind: "intent".into(),
            text: Some(text),
            value: None,
            app: Some(app),
        };
        let at = self.clocks().node(at);
        let _ = self
            .runtime
            .block_on(self.node.record_report(report, Some(TimeMs(at))));
    }

    // ---- Decisions --------------------------------------------------------

    /// The blocks that restrict `app` now, showing `site` if it is a browser
    /// showing one. Empty means it may be used.
    pub fn decide(&self, app: Option<String>, site: Option<String>, _at: i64) -> Vec<Restriction> {
        let node = self.node();
        let clocks = self.clocks();
        self.runtime.block_on(async {
            let Ok(decision) = node
                .decide(DecideQuery {
                    app,
                    domain: site.as_deref().and_then(site::site),
                })
                .await
            else {
                return Vec::new();
            };
            if decision.restrictions.is_empty() {
                return Vec::new();
            }
            let rules = node.rules().await.map(|r| r.rules).unwrap_or_default();
            decision
                .restrictions
                .into_iter()
                .filter_map(|restriction| {
                    let state = rules.iter().find(|r| r.rule.id == restriction.rule)?;
                    Some(Restriction {
                        rule_id: restriction.rule.to_string(),
                        rule_name: state.rule.name.clone(),
                        actions: restriction.action.iter().map(view_action).collect(),
                        until: state.in_force_until.map(|t| clocks.phone(t.0)),
                    })
                })
                .collect()
        })
    }

    /// The lock-out in force now, if any: a block whose first action locks
    /// the whole device.
    pub fn lock_out(&self, _at: i64) -> Option<Restriction> {
        let node = self.node();
        let clocks = self.clocks();
        self.runtime.block_on(async {
            let rules = node.rules().await.ok()?.rules;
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
                    until: state.in_force_until.map(|t| clocks.phone(t.0)),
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
    pub fn preview(&self, draft: RuleDraft, _at: i64) -> Result<String, DeviceError> {
        let node = self.node();
        let status = self.runtime.block_on(node.status())?;
        let draft = self.clocks().node_draft(draft);
        let rule = rule_from_draft(
            &draft,
            new_rule_id(),
            &status.person,
            &status.device,
            status.now,
        )
        .map_err(DeviceError::Invalid)?;
        serde_json::to_string_pretty(&rule).map_err(|error| DeviceError::Invalid(error.to_string()))
    }

    /// Adds a rule. A block applies at once. Returns the new rule's id.
    pub fn add_rule(&self, draft: RuleDraft, _at: i64) -> Result<String, DeviceError> {
        let node = self.node();
        self.runtime.block_on(async {
            let status = node.status().await?;
            let draft = self.clocks().node_draft(draft);
            let rule = rule_from_draft(
                &draft,
                new_rule_id(),
                &status.person,
                &status.device,
                status.now,
            )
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

    /// Accepts a rule someone else made about this device's person, so that
    /// it counts from now on. Only its owner can retire it afterwards.
    pub fn accept_rule(&self, rule_id: String) -> Result<(), DeviceError> {
        let parsed = RuleId::parse(&rule_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        self.runtime.block_on(node.accept_rule(parsed))?;
        Ok(())
    }

    /// Asks for a rule to be removed. A block keeps applying for its own
    /// delay; returns when it stops.
    pub fn retire_rule(&self, rule_id: String, at: i64) -> Result<i64, DeviceError> {
        let parsed = RuleId::parse(&rule_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        self.runtime.block_on(async {
            // If removal is already pending, return its effective time rather
            // than recording a duplicate retirement event.
            let clocks = self.clocks();
            let current = node.rules().await?.rules;
            if let Some(existing) = current.iter().find(|r| r.rule.id == parsed) {
                if let Some(pending) = retiring_at_of(existing) {
                    return Ok(clocks.phone(pending));
                }
            }
            let started = node.retire_rule(parsed).await?;
            Ok(started.at.map(|t| clocks.phone(t.0)).unwrap_or(at))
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

    // ---- Ways through ----------------------------------------------------

    /// Asks for the way through `rule_id` that the rule allows: a pass, the
    /// start of its wait, or the time it has earned. The node checks it as
    /// the rule would count it and records it (`Node::use_way`), so it counts
    /// against the rule's cap on every device. Refused when the cap is used
    /// up, an earlier ask is still waiting, or the time isn't earned yet.
    pub fn ask_exit(&self, rule_id: String, _at: i64) -> Result<(), DeviceError> {
        let parsed = RuleId::parse(&rule_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        self.runtime.block_on(async {
            let way = node
                .rules()
                .await?
                .rules
                .into_iter()
                .find(|state| state.rule.id == parsed && state.retired.is_none())
                .ok_or_else(|| DeviceError::NotFound("That rule no longer applies.".into()))?
                .way_through
                .ok_or_else(|| DeviceError::Invalid("This rule has no way through.".into()))?;
            let use_ = WayUse::of(&way.way.how)
                .ok_or_else(|| DeviceError::Invalid("This rule doesn't open by asking.".into()))?;
            node.use_way(parsed, use_).await?;
            Ok(())
        })
    }

    /// Records that this device scanned the tag that opens `rule_id`.
    /// Refused for any other tag, or when the rule's cap is used up.
    pub fn scan_tag(&self, rule_id: String, tag: String, _at: i64) -> Result<(), DeviceError> {
        let parsed = RuleId::parse(&rule_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        self.runtime.block_on(async {
            node.scan_tag(parsed, &tag).await?;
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
            .block_on(async { self.build_usage(&node, Subject::App(&app), days, at).await })
    }

    /// Usage of one site, in every browser and on every device that names
    /// the sites it shows. `site` is an address as [`crate::site_of`] gives
    /// it; anything else has no usage.
    pub fn site_usage(&self, site: String, days: u32, at: i64) -> AppUsageSummary {
        let node = self.node();
        let site = site::site(&site).unwrap_or(site);
        self.runtime.block_on(async {
            self.build_usage(&node, Subject::Site(&site), days, at)
                .await
        })
    }

    /// An app's category as people see it, such as `social`: the
    /// catalogue's, unless one of the account's mappings puts the app (or
    /// its service) somewhere else.
    pub fn category_of(&self, app: String) -> Option<String> {
        self.node().labels(Some(&app), None).ok()?.category
    }

    /// The name of the service an app belongs to, by the catalogue and the
    /// account's mappings, for an app this phone can't name itself.
    pub fn app_service_name(&self, app: String) -> Option<String> {
        let service = self.node().labels(Some(&app), None).ok()?.service?;
        Some(
            crate::catalog::service_name(service.clone())
                .unwrap_or_else(|| crate::catalog::humanize(&service)),
        )
    }

    /// Every category a rule can name: the catalogue's tree, then the ones
    /// the account's mappings made up (`reading` from "put this app under
    /// reading"), which have no description.
    pub fn categories(&self) -> Vec<CategoryView> {
        let mut all = crate::catalog::catalog_categories();
        let made_up = self.node().mapped_categories().unwrap_or_default();
        all.extend(made_up.into_iter().map(|path| CategoryView {
            name: crate::catalog::humanize(path.rsplit('/').next().unwrap_or(&path)),
            path,
            about: String::new(),
        }));
        all
    }

    // ---- Pre-install usage backfill ---------------------------------------

    /// The time before which the platform's own usage records can be
    /// imported, or `None` once that has been done.
    pub fn import_before(&self) -> Option<i64> {
        let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
        (!meta.backfilled).then_some(meta.created_at)
    }

    /// Imports what the platform saw before Killjoy started, oldest first.
    /// Works once; later calls do nothing.
    pub fn import(&self, observations: Vec<Observation>) -> Result<(), DeviceError> {
        let before = {
            let meta = self.meta.lock().unwrap_or_else(|e| e.into_inner());
            if meta.backfilled {
                return Ok(());
            }
            meta.created_at
        };

        let platform_obs: Vec<PlatformObservation> = observations
            .into_iter()
            .map(|o| {
                let kind = match o.kind {
                    ObservationKind::Foreground { app } => {
                        PlatformObservationKind::Foreground(app.map(|app| PlatformForeground {
                            app,
                            title: None,
                            ..Default::default()
                        }))
                    }
                    ObservationKind::Locked => PlatformObservationKind::Locked,
                    ObservationKind::Unlocked => PlatformObservationKind::Unlocked,
                };
                PlatformObservation::new(TimeMs(o.at), kind)
            })
            .collect();

        self.runtime
            .block_on(self.node.import_observations(platform_obs, TimeMs(before)))?;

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
            let removed = status.account.as_ref().is_some_and(|a| a.revoked);
            Ok(DeviceStatus {
                version: status.version,
                model_version: status.model_version,
                device_id: status.device.to_string(),
                device_name: status.device_name,
                person_id: status.person.to_string(),
                zone: status.zone.or_else(|| Some(self.zone_string())),
                now: status.now.0,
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
        let created = self
            .runtime
            .block_on(self.node.create_account(CreateAccount {
                relay,
                signup_token,
                device_name,
            }))?;
        Ok(AccountCreatedView {
            account_id: created.account.to_string(),
            person_id: created.person.to_string(),
            device_id: created.device.to_string(),
        })
    }

    /// Returns whether this phone has an account and a sign-in attached,
    /// whether it can attach a sign-in right now (or why not), and the state
    /// of any sign-in link in flight.
    ///
    /// Safe to call from any screen (onboarding or Settings -> Account); does
    /// not require network access.
    pub fn account_sign_in_status(&self) -> Result<AccountSignInStatusView, DeviceError> {
        let status = self.runtime.block_on(self.node.account_sign_in_status())?;
        Ok(AccountSignInStatusView {
            has_account: status.has_account,
            signed_in: status.signed_in,
            keeper_id: status.keeper.map(|id| id.to_string()),
            can_attach: status.can_attach,
            attach_blocked_reason: status.attach_blocked_reason,
            accounts_url: status.accounts_url,
            link: status
                .link
                .map(account_link_state_view)
                .unwrap_or(AccountLinkStateView::None),
        })
    }

    /// Starts signing in on a standalone (or revoked) phone to join an existing
    /// Killjoy account (`purpose = "join"`). If the sign-in in the browser has no
    /// Killjoy account yet and returns a signup ticket, the core transparently
    /// creates a new account and attaches the sign-in.
    ///
    /// Pass `accounts_url = None` to use the default (`https://accounts.killjoy.day`).
    /// Pass `device_name` (or an empty string to keep the device name passed to
    /// [`Device::open`]).
    ///
    /// Next steps for the UI:
    /// 1. Open `started.url` in an Android Custom Tab (so the person can sign in
    ///    with Google, GitHub, email, or a passkey / WebAuthn PRF).
    /// 2. Show `started.check_code` (`ABC-DEF`) visibly so the person confirms
    ///    the browser page shows the exact same code.
    /// 3. Poll [`Device::account_link_state`] until it returns `Done`, `Failed`,
    ///    or `Cancelled`. Call [`Device::cancel_account_link`] if the user
    ///    leaves the flow.
    pub fn start_account_sign_in(
        &self,
        accounts_url: Option<String>,
        device_name: String,
        return_to: Option<String>,
    ) -> Result<AccountLinkStartedView, DeviceError> {
        self.start_account_link_inner(
            killjoy_model::LinkPurpose::Join,
            accounts_url,
            device_name,
            return_to,
        )
    }

    /// Starts creating a brand-new Killjoy account on a standalone (or revoked)
    /// phone through the accounts service (`purpose = "attach"`).
    ///
    /// Pass `return_to = Some("https://accounts.killjoy.day/app/return")` for
    /// same-device sign-in with an App Link return, or `None` for other-device
    /// sign-in with a check code.
    pub fn start_account_create(
        &self,
        accounts_url: Option<String>,
        device_name: String,
        return_to: Option<String>,
    ) -> Result<AccountLinkStartedView, DeviceError> {
        self.start_account_link_inner(
            killjoy_model::LinkPurpose::Attach,
            accounts_url,
            device_name,
            return_to,
        )
    }

    /// Starts attaching a sign-in to this phone's existing account
    /// (`purpose = "attach"`).
    ///
    /// Pass `return_to = Some("https://accounts.killjoy.day/app/return")` for
    /// same-device sign-in with an App Link return, or `None` for other-device
    /// sign-in with a check code.
    pub fn start_account_attach(
        &self,
        accounts_url: Option<String>,
        return_to: Option<String>,
    ) -> Result<AccountLinkStartedView, DeviceError> {
        self.start_account_link_inner(
            killjoy_model::LinkPurpose::Attach,
            accounts_url,
            String::new(),
            return_to,
        )
    }

    /// Delivers the one-time return `code` received via the App Link redirect
    /// for a waiting same-device link.
    pub fn complete_account_link(&self, id: String, code: String) -> Result<(), DeviceError> {
        self.runtime.block_on(
            self.node
                .complete_account_link(CompleteAccountLink { id, code }),
        )?;
        Ok(())
    }

    /// Returns the state of the current or most recent account sign-in link
    /// started on this phone (`AccountLinkStateView::None` if none was started).
    ///
    /// Poll every 1-2 seconds while `Waiting`. Does not block on network I/O;
    /// background polling runs inside the node.
    pub fn account_link_state(&self) -> Result<AccountLinkStateView, DeviceError> {
        match self.runtime.block_on(self.node.account_link_state()) {
            Ok(state) => Ok(account_link_state_view(state)),
            Err(killjoy_node::NodeError::NotFound(_)) => Ok(AccountLinkStateView::None),
            Err(error) => Err(error.into()),
        }
    }

    /// Cancels a waiting sign-in link so another can be started. Returns
    /// `DeviceError::NotFound` if no link is currently waiting.
    pub fn cancel_account_link(&self) -> Result<AccountLinkCancelledView, DeviceError> {
        let cancelled = self.runtime.block_on(self.node.cancel_account_link())?;
        Ok(AccountLinkCancelledView { id: cancelled.id })
    }

    /// Detaches sign-in from this person's account by revoking the active
    /// keeper(s) on the relay and rotating every stream key.
    ///
    /// Existing devices stay signed in and unaffected; future devices will
    /// require pairing from an existing device unless a sign-in is attached
    /// again. Returns `DeviceError::NotFound` if no sign-in is attached.
    pub fn detach_account(&self) -> Result<AccountDetachedView, DeviceError> {
        let detached = self.runtime.block_on(self.node.detach_account())?;
        Ok(AccountDetachedView {
            revoked_ids: detached
                .revoked
                .into_iter()
                .map(|id| id.to_string())
                .collect(),
        })
    }

    pub fn start_pairing(
        &self,
        relay: String,
        device_name: String,
    ) -> Result<PairingStartedView, DeviceError> {
        let started = self
            .runtime
            .block_on(self.node.start_pairing(StartPairing { relay, device_name }))?;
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
            Err(killjoy_node::NodeError::NotFound(_)) => Ok(PairingStateView::None),
            Err(error) => Err(error.into()),
        }
    }

    /// Stops the pairing or invitation this device is waiting on, so another
    /// can start (say, against the right relay). Nothing about the device
    /// changes. `NotFound` if none is waiting; `Conflict` if the other device
    /// has already answered, since this device is then joining.
    pub fn cancel_pairing(&self) -> Result<PairingCancelledView, DeviceError> {
        let node = self.node();
        let cancelled = self.runtime.block_on(node.cancel_pairing())?;
        Ok(PairingCancelledView {
            code: cancelled.code,
            withdrawn: cancelled.withdrawn,
        })
    }

    /// Whether this device may add a person to the account: only a root may.
    pub fn can_invite_person(&self) -> Result<bool, DeviceError> {
        Ok(self.node().is_root()?)
    }

    /// On a root: invites a new person. Returns the code to give them; they
    /// enter it with [`Device::join_as_person`] on their first device, and
    /// then this device admits them with [`Device::admit_person`].
    pub fn invite_person(&self) -> Result<PairingStartedView, DeviceError> {
        let node = self.node();
        let started = self.runtime.block_on(node.invite_person())?;
        Ok(PairingStartedView {
            code: started.code,
            expires_at: started.expires_at.0,
        })
    }

    /// On a root: withdraws the invitation `code` it made, so nobody joins
    /// on it, and a phone waiting on it stops. `withdrawn` is false when the
    /// relay couldn't be reached. `Conflict` if the person was admitted.
    pub fn withdraw_invitation(&self, code: String) -> Result<PairingCancelledView, DeviceError> {
        let node = self.node();
        let withdrawn = self.runtime.block_on(node.withdraw_invitation(&code))?;
        Ok(PairingCancelledView {
            code: withdrawn.code,
            withdrawn: withdrawn.withdrawn,
        })
    }

    /// On a new person's first device: answers the invitation `code` and
    /// waits, in the background, for the root to admit it; `pairing_state`
    /// says how it went, as for `start_pairing`.
    pub fn join_as_person(
        &self,
        relay: String,
        code: String,
        device_name: String,
    ) -> Result<PairingStartedView, DeviceError> {
        let node = self.node();
        let started = self.runtime.block_on(node.join_as_person(JoinAsPerson {
            relay,
            code,
            device_name,
        }))?;
        Ok(PairingStartedView {
            code: started.code,
            expires_at: started.expires_at.0,
        })
    }

    /// On the root that made the invitation, once the new person's device
    /// has answered: admits it as that person's first device.
    pub fn admit_person(&self, code: String) -> Result<PairingAcceptedView, DeviceError> {
        let node = self.node();
        let accepted = self
            .runtime
            .block_on(node.admit_person(AdmitPerson { code }))?;
        Ok(PairingAcceptedView {
            device_id: accepted.device.to_string(),
            name: accepted.name,
        })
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

    /// Reads who is waiting with a pairing code, without admitting them.
    pub fn inspect_pairing(&self, code: String) -> Result<PairingPreviewView, DeviceError> {
        let node = self.node();
        let preview = self
            .runtime
            .block_on(node.inspect_pairing(InspectPairing { code }))?;
        Ok(PairingPreviewView {
            client_id: preview.client.to_string(),
            name: preview.name,
            kind: kind_name(preview.kind).to_owned(),
        })
    }

    /// Admits the app or agent waiting with `code`, with only the access in
    /// `grant`. The node refuses a grant this device may not give.
    pub fn admit_client(
        &self,
        code: String,
        kind: String,
        grant: GrantChoice,
    ) -> Result<PairingAcceptedView, DeviceError> {
        let kind = parse_kind(&kind)?;
        if kind == killjoy_model::ClientKind::Device {
            return Err(DeviceError::Invalid(
                "a device is linked with full access, not a grant".into(),
            ));
        }
        let spec = grant_spec(&grant)?;
        let node = self.node();
        let accepted = self.runtime.block_on(node.accept_pairing(AcceptPairing {
            code,
            kind: Some(kind),
            grant: Some(spec),
        }))?;
        Ok(PairingAcceptedView {
            device_id: accepted.device.to_string(),
            name: accepted.name,
        })
    }

    /// Open proposals from apps and agents, as the node lists them.
    pub fn proposals(&self) -> Result<Vec<ProposalView>, DeviceError> {
        let node = self.node();
        self.runtime.block_on(async {
            let listed = node.proposals().await?;
            let rules = node.rules().await?.rules;
            let device_names: HashMap<ClientId, String> = node
                .devices()
                .await
                .map(|d| d.devices)
                .unwrap_or_default()
                .into_iter()
                .map(|d| (d.id, d.name))
                .collect();
            Ok(listed
                .proposals
                .into_iter()
                .map(|item| proposal_view(item, &rules, &device_names))
                .collect())
        })
    }

    /// Accepts a proposal with this device's own rights. A removal still
    /// waits out the rule's delay.
    pub fn accept_proposal(&self, event_id: String) -> Result<ProposalAcceptedView, DeviceError> {
        let event = EventId::parse(&event_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        let accepted = self.runtime.block_on(node.accept_proposal(event))?;
        Ok(ProposalAcceptedView {
            added_rule_id: accepted.added.as_ref().map(|a| a.rule.id.to_string()),
            retiring: accepted.retired.is_some(),
            retiring_at: accepted.retired.as_ref().and_then(|r| r.at.map(|t| t.0)),
            retiring_needs_approval: accepted.retired.as_ref().is_some_and(|r| r.needs_approval),
            mapped: accepted.mapped.is_some(),
            placed: accepted.placed.is_some(),
        })
    }

    // ---- Places and live context ------------------------------------------

    /// Named places on this account with their zones and live match status.
    pub fn places(&self) -> Result<Vec<PlaceView>, DeviceError> {
        let node = self.node();
        let clocks = self.clocks();
        let listed = self.runtime.block_on(node.places())?;
        Ok(listed
            .places
            .into_iter()
            .map(|p| PlaceView {
                name: p.name,
                inside: p.inside,
                rule_count: u32::try_from(p.rule_count).unwrap_or(u32::MAX),
                zones: p
                    .zones
                    .into_iter()
                    .map(|z| PlaceZoneView {
                        zone: PlaceZoneInput::from(&z.zone),
                        matched: z.matched,
                        added_at: z.added_at.map(|t| clocks.phone(t.0)),
                        removing_at: z.removing_at.map(|t| clocks.phone(t.0)),
                    })
                    .collect(),
            })
            .collect())
    }

    /// Adds a geographic circle or Wi-Fi network zone to a named place.
    pub fn add_place_zone(
        &self,
        name: String,
        zone: PlaceZoneInput,
    ) -> Result<String, DeviceError> {
        let place = Place {
            op: MappingOp::Add,
            name: name.trim().to_owned(),
            zone: zone.into(),
        };
        let node = self.node();
        let recorded = self.runtime.block_on(node.change_place(place))?;
        Ok(recorded.event.to_string())
    }

    /// Removes a zone from a named place. Loosening changes wait out each
    /// dependent block's retirement delay automatically.
    pub fn remove_place_zone(
        &self,
        name: String,
        zone: PlaceZoneInput,
    ) -> Result<String, DeviceError> {
        let place = Place {
            op: MappingOp::Remove,
            name: name.trim().to_owned(),
            zone: zone.into(),
        };
        let node = self.node();
        let recorded = self.runtime.block_on(node.change_place(place))?;
        Ok(recorded.event.to_string())
    }

    /// Current context signals, latest device location fixes, and whether any
    /// active rule needs GPS location monitoring.
    pub fn context_status(&self) -> Result<ContextStatusView, DeviceError> {
        let node = self.node();
        let clocks = self.clocks();
        let ctx = self.runtime.block_on(node.context())?;
        Ok(ContextStatusView {
            entries: ctx
                .entries
                .into_iter()
                .map(|e| ContextEntryView {
                    key: e.key,
                    value: e.value,
                    observed_at: clocks.phone(e.observed_at.0),
                })
                .collect(),
            locations: ctx
                .locations
                .into_iter()
                .map(|l| LocationFixView {
                    device_id: l.device.to_string(),
                    device_name: l.device_name,
                    this_device: l.this_device,
                    lat: l.lat,
                    lon: l.lon,
                    accuracy_m: l.accuracy_m,
                    observed_at: clocks.phone(l.observed_at.0),
                })
                .collect(),
            inside_places: ctx.inside_places,
            needs_location: ctx.needs_location,
        })
    }

    /// Declines a proposal. Nothing changes but the record that it was declined.
    pub fn decline_proposal(
        &self,
        event_id: String,
        reason: Option<String>,
    ) -> Result<(), DeviceError> {
        let event = EventId::parse(&event_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        self.runtime
            .block_on(node.decline_proposal(event, DeclineProposal { reason }))?;
        Ok(())
    }

    /// Sends a `core/unlock_request` asking the approver on `rule_id` for a
    /// temporary unlock.
    pub fn request_unlock(
        &self,
        rule_id: String,
        note: Option<String>,
        expires_in_ms: Option<u64>,
    ) -> Result<UnlockRequestCreatedView, DeviceError> {
        let id = RuleId::parse(&rule_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        let created = self.runtime.block_on(node.request_unlock(
            id,
            RequestUnlock {
                note,
                expires_in_ms,
            },
        ))?;
        Ok(UnlockRequestCreatedView {
            event_id: created.event.to_string(),
            expires_at: created.expires_at.0,
            exit_state: ExitState::from(&created.way),
        })
    }

    /// Lists unlock requests visible to this device.
    pub fn unlock_requests(
        &self,
        status: Option<UnlockRequestStatusView>,
        for_me: bool,
        rule_id: Option<String>,
    ) -> Result<Vec<UnlockRequestView>, DeviceError> {
        let rule = rule_id
            .map(|r| RuleId::parse(&r).map_err(|e| DeviceError::Invalid(e.to_string())))
            .transpose()?;
        let node = self.node();
        let listed = self
            .runtime
            .block_on(node.unlock_requests(UnlockRequestsQuery {
                status: status.map(Into::into),
                for_me,
                rule,
            }))?;
        Ok(listed
            .requests
            .iter()
            .map(UnlockRequestView::from)
            .collect())
    }

    /// Grants or declines an open unlock request (`core/unlock_answer`).
    pub fn answer_unlock_request(
        &self,
        request_event_id: String,
        decision: UnlockDecisionView,
        note: Option<String>,
    ) -> Result<UnlockAnsweredView, DeviceError> {
        let event =
            EventId::parse(&request_event_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        let answered = self.runtime.block_on(node.answer_unlock_request(
            event,
            AnswerUnlock {
                decision: decision.into(),
                note,
            },
        ))?;
        Ok(UnlockAnsweredView {
            event_id: answered.event.to_string(),
            request_event_id: answered.request.to_string(),
            decision: answered.decision.into(),
            lifted_until: answered.lifted_until.map(|t| t.0),
        })
    }

    pub fn devices(&self) -> Result<Vec<DeviceInfoView>, DeviceError> {
        let node = self.node();
        let listed = self.runtime.block_on(node.devices())?;
        Ok(listed
            .devices
            .into_iter()
            .map(|d| DeviceInfoView {
                can_remove: node.may_revoke(&d.id).unwrap_or(false),
                id: d.id.to_string(),
                kind: kind_name(d.kind).to_owned(),
                access: d.grant.as_ref().map(|g| g.describe_capabilities(d.kind)),
                expires_at: d.grant.as_ref().and_then(|g| g.expires_at).map(|t| t.0),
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

    /// The devices this one is missing rules from, and the releases of
    /// them (`docs/local-api.md`, `GET /releases`).
    pub fn releases(&self) -> Result<ReleasesView, DeviceError> {
        let node = self.node();
        let listed = self.runtime.block_on(node.releases())?;
        let me = node.device()?;
        Ok(ReleasesView {
            missing: listed
                .missing
                .into_iter()
                .map(|m| MissingRulesView {
                    can_give_up: m.revoked || node.may_revoke(&m.device).unwrap_or(false),
                    rule_id: killjoy_engine::missing_rule_id(&m.device).to_string(),
                    device_id: m.device.to_string(),
                    name: m.name,
                    revoked: m.revoked,
                    pruned: m.pruned,
                    unreadable: m.unreadable,
                    blocking: m.blocking,
                    released_at: m.released_at.map(|t| t.0),
                })
                .collect(),
            releases: listed
                .releases
                .into_iter()
                .map(|r| ReleaseView {
                    by_this_device: r.by == me,
                    event_id: r.event.to_string(),
                    device_id: r.device.to_string(),
                    device_name: r.device_name,
                    by_name: r.by_name,
                    at: r.at.map(|t| t.0),
                    counts_here: r.counts_here,
                    cancelled: r.cancelled,
                    can_cancel: r.can_cancel,
                })
                .collect(),
        })
    }

    /// Gives up a lost device's missing rules, revoking it first if needed
    /// (`POST /devices/{id}/release`).
    pub fn release_device(&self, device_id: String) -> Result<ReleaseStartedView, DeviceError> {
        let parsed =
            ClientId::parse(&device_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        let started = self.runtime.block_on(node.release_device(parsed))?;
        Ok(ReleaseStartedView {
            event_id: started.event.to_string(),
            at: started.at.map(|t| t.0),
        })
    }

    /// Cancels a release during its week (`POST /releases/{event}/cancel`).
    pub fn cancel_release(&self, event_id: String) -> Result<(), DeviceError> {
        let event = EventId::parse(&event_id).map_err(|e| DeviceError::Invalid(e.to_string()))?;
        let node = self.node();
        self.runtime.block_on(node.cancel_release(event))?;
        Ok(())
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
            .thread_name("killjoy-node")
            .enable_all()
            .build()
            .map_err(|error| DeviceError::Storage(format!("runtime: {error}")))?;

        let mut config = NodeConfig::new(&dir, &device_name, &zone, callback_platform.clone())
            .with_clock(clock.clone());
        if let Some(store) = &secrets {
            config = config.with_secrets(Arc::clone(store));
        }
        #[cfg(debug_assertions)]
        {
            config = debug_release_delay(&dir, config);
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
            zone: RwLock::new(zone),
            platform: callback_platform,
            runtime,
            node: Arc::new(node),
            runner: Mutex::new(RunnerState::default()),
            meta: Mutex::new(meta),
        }))
    }

    fn node(&self) -> Arc<Node> {
        Arc::clone(&self.node)
    }

    fn start_account_link_inner(
        &self,
        purpose: killjoy_model::LinkPurpose,
        accounts_url: Option<String>,
        device_name: String,
        return_to: Option<String>,
    ) -> Result<AccountLinkStartedView, DeviceError> {
        let started = self
            .runtime
            .block_on(self.node.start_account_link(StartAccountLink {
                purpose,
                accounts_url,
                device_name,
                return_to,
            }))?;
        Ok(AccountLinkStartedView {
            id: started.id,
            url: started.url,
            check_code: started.check_code,
            purpose: account_link_purpose_view(started.purpose),
            expires_at: started.expires_at.0,
        })
    }

    /// The phone's clock beside the node's, now. If the node can't say, the
    /// two are taken to agree.
    fn clocks(&self) -> Clocks {
        Clocks {
            ahead_ms: self.node.clock_status().map_or(0, |clock| clock.ahead_ms),
        }
    }

    /// The node underneath, for Rust tests that need to set up what only a
    /// relay or another device could (`killjoy_node::testing`). Not exported
    /// to Kotlin.
    #[doc(hidden)]
    pub fn node_for_tests(&self) -> Arc<Node> {
        self.node()
    }

    fn zone_string(&self) -> String {
        self.zone.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn tz(&self) -> Tz {
        self.zone_string().parse().unwrap_or(Tz::UTC)
    }

    fn send_observation(&self, observation: PlatformObservation) {
        if let Some(observation) = self.platform.push_observation(observation) {
            let node = self.node();
            self.runtime.block_on(async {
                let _ = node.observe(observation).await;
                let _ = node.flush_outbox().await;
            });
        }
    }

    async fn build_rules(&self, node: &Node, at: i64) -> Vec<RuleView> {
        let Ok(rules) = node.rules().await else {
            return Vec::new();
        };
        let status = node.status().await.ok();
        let clocks = self.clocks();
        let now = status.as_ref().map_or_else(|| clocks.node(at), |s| s.now.0);
        let me = status.as_ref().map(|s| s.device.clone());
        let my_person = status.as_ref().map(|s| s.person.clone());
        let other_than_me = |person: &killjoy_model::PersonId| {
            (my_person.as_ref() != Some(person)).then(|| person.to_string())
        };
        let devices: Vec<DeviceInfo> = node.devices().await.map(|d| d.devices).unwrap_or_default();
        let device_names: HashMap<ClientId, String> =
            devices.into_iter().map(|d| (d.id, d.name)).collect();
        // The rules that stand for what this phone is missing, by their ids.
        let missing_from: HashMap<RuleId, String> = node
            .releases()
            .await
            .map(|r| r.missing)
            .unwrap_or_default()
            .into_iter()
            .map(|m| (killjoy_engine::missing_rule_id(&m.device), m.name))
            .collect();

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
            let draft = clocks.phone_draft(draft);
            let exit = match &state.way_through {
                Some(way) if draft.exit.is_some() => Some(ExitState {
                    opens_at: way.opens_at.map(|t| clocks.phone(t.0)),
                    ..ExitState::from(way)
                }),
                _ => None,
            };
            let exit_label = rule.unless.as_ref().and_then(|u| u.label.clone());
            let exit_url = rule.unless.as_ref().and_then(|u| u.url.clone());
            let retire_or_event = rule
                .retire
                .or_event
                .as_ref()
                .map(|ev| retire_event_view(ev, &device_names));
            let retiring_at = retiring_at_of(&state).map(|t| clocks.phone(t));
            let retiring_pending_sync = state
                .retiring
                .iter()
                .any(|r| r.requested.is_none() && !r.needs_approval);
            let retiring_needs_approval = state.retiring.iter().any(|r| r.needs_approval);
            let (sender_id, sender_name, from_this_device) = match &state.sender {
                Some(sender) => (
                    Some(sender.to_string()),
                    device_names.get(sender).cloned(),
                    me.as_ref() == Some(sender),
                ),
                None => (None, None, true),
            };
            let added_at = clocks.phone(state.received.map(|t| t.0).unwrap_or(now));

            let (progress, shared, contributions) = match state.progress {
                Some(p) => {
                    let contribs = p
                        .by_device
                        .into_iter()
                        .map(|c| DeviceUsage {
                            device_id: c.device.to_string(),
                            device_name: c.name.unwrap_or_else(|| c.device.to_string()),
                            this_device: c.this_device,
                            seconds: c.value.round().max(0.0) as u32,
                        })
                        .collect();
                    (
                        Some(Progress {
                            value: p.value,
                            limit: p.limit,
                        }),
                        p.shared,
                        contribs,
                    )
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
                in_force_until: state.in_force_until.map(|t| clocks.phone(t.0)),
                next_start: state.next_start.map(|t| clocks.phone(t.0)),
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
                lifted_until: state.lifted_until.map(|t| clocks.phone(t.0)),
                exit,
                unreadable: state.unreadable,
                awaiting_acceptance: state.awaiting_acceptance,
                awaiting_you: state.awaiting_acceptance
                    && my_person.as_ref() == Some(&state.rule.subject),
                owner_id: other_than_me(&state.rule.owner),
                subject_id: other_than_me(&state.rule.subject),
                missing_from: missing_from.get(&state.rule.id).cloned(),
                exit_label,
                exit_url,
                retire_or_event,
            });
        }
        views.sort_by_key(|view| std::cmp::Reverse(view.added_at));
        views
    }

    /// This person's use between `from` and `to`, on `device` or on any of
    /// their devices. The account's other people share its relay and its
    /// rules, not their day: the phone's usage screens are its person's own,
    /// as joining as a new person promises.
    async fn own_usage(
        &self,
        node: &Node,
        from: i64,
        to: i64,
        device: Option<ClientId>,
    ) -> Vec<Interval> {
        let me = node.device().ok();
        let person = node.status().await.ok().map(|s| s.person);
        let mine: HashSet<ClientId> = node
            .devices()
            .await
            .map(|d| d.devices)
            .unwrap_or_default()
            .into_iter()
            .filter(|d| Some(&d.person) == person.as_ref())
            .map(|d| d.id)
            .collect();
        node.usage_detail(UsageDetailQuery {
            from: TimeMs(from),
            to: TimeMs(to),
            device,
            limit: Some(100_000),
            ..UsageDetailQuery::default()
        })
        .await
        .map(|d| d.intervals)
        .unwrap_or_default()
        .into_iter()
        .filter(|iv| Some(&iv.device) == me.as_ref() || mine.contains(&iv.device))
        .collect()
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
        let intervals = self
            .own_usage(node, start, end, filter_client.clone())
            .await;

        let mut hours = vec![0u32; 24];
        let mut total_ms: i64 = 0;
        let mut ms_by_app: BTreeMap<String, i64> = BTreeMap::new();
        let mut ms_by_app_device: HashMap<(String, ClientId), i64> = HashMap::new();
        let mut labels_by_app: HashMap<String, (Option<String>, Option<String>)> = HashMap::new();
        let mut ms_by_device: HashMap<ClientId, i64> = HashMap::new();
        let mut ms_by_app_site: HashMap<String, HashMap<String, i64>> = HashMap::new();

        for iv in &intervals {
            let from = iv.start.0.max(start);
            let to = iv.end.0.min(end);
            if to <= from {
                continue;
            }
            let Some(app_key) = iv.usage.app.clone().or_else(|| iv.usage.domain.clone()) else {
                continue;
            };
            let dur = to - from;
            // A mini viewer with something in front covers time that is
            // already counted there: it adds to its own app's time, and not
            // to the day's total, the hours or the device's time.
            if iv.over.is_none() {
                total_ms += dur;
                *ms_by_device.entry(iv.device.clone()).or_default() += dur;
                add_to_hours(&mut hours, start, from, to);
            }
            if !counts_toward(Some(&app_key), None, iv) {
                continue;
            }
            *ms_by_app.entry(app_key.clone()).or_default() += dur;
            *ms_by_app_device
                .entry((app_key.clone(), iv.device.clone()))
                .or_default() += dur;
            if let (Some(_), Some(domain)) = (&iv.usage.app, &iv.usage.domain) {
                *ms_by_app_site
                    .entry(app_key.clone())
                    .or_default()
                    .entry(domain.clone())
                    .or_default() += dur;
            }
            labels_by_app
                .entry(app_key)
                .or_insert_with(|| (iv.usage.service.clone(), iv.usage.category.clone()));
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
                // An open of an app is one from another app: moving between
                // sites in a browser doesn't open the browser again.
                let from_app = session.from.as_ref().and_then(|from| from.app.as_ref());
                match (session.kind, session.app) {
                    (SessionKind::Unlock, _) => unlocks = unlocks.saturating_add(1),
                    (SessionKind::Open, Some(app)) if from_app != Some(&app) => {
                        *opens_by_app.entry(app).or_default() += 1;
                    }
                    _ => {}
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
        for (app, ms) in ms_by_app {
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
            let sites = sites_by_time(ms_by_app_site.remove(&app).unwrap_or_default());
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
                    sites,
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
                    sites: Vec::new(),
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
                    sites: Vec::new(),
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
        let app_service = app.and_then(|a| node.labels(Some(a), None).ok()?.service);

        let intervals = self
            .own_usage(node, first_start, last_end, filter_client.clone())
            .await;

        windows
            .into_iter()
            .map(|(start, end)| {
                let mut ms: i64 = 0;
                for iv in &intervals {
                    if !counts_toward(app, app_service.as_deref(), iv) {
                        continue;
                    }
                    let from = iv.start.0.max(start);
                    let to = iv.end.0.min(end);
                    if to > from {
                        ms += to - from;
                    }
                }
                DayTotal {
                    start,
                    seconds: u32::try_from(ms / 1000).unwrap_or(u32::MAX),
                }
            })
            .collect()
    }

    async fn build_usage(
        &self,
        node: &Node,
        subject: Subject<'_>,
        days: u32,
        at: i64,
    ) -> AppUsageSummary {
        let tz = self.tz();
        let (start, end) = day_window(tz, at);
        let key = subject.key();
        // A site's page is about the site alone: time in the app of the
        // same service is that app's, as a rule about the site leaves it.
        let labels = match subject {
            Subject::App(app) => node.labels(Some(app), None).unwrap_or_default(),
            Subject::Site(site) => killjoy_view::Labels {
                service: None,
                ..node.labels(None, Some(site)).unwrap_or_default()
            },
        };
        let me = node.device().ok();
        let devices_list = node.devices().await.map(|d| d.devices).unwrap_or_default();
        let device_meta: HashMap<ClientId, (String, bool)> = devices_list
            .iter()
            .map(|d| (d.id.clone(), (d.name.clone(), d.this_device)))
            .collect();

        let intervals = self.own_usage(node, start, end, None).await;

        let mut ms_by_device: HashMap<ClientId, i64> = HashMap::new();
        let mut ms_by_site: HashMap<String, i64> = HashMap::new();
        for iv in &intervals {
            if !counts_toward(Some(key), labels.service.as_deref(), iv) {
                continue;
            }
            let from = iv.start.0.max(start);
            let to = iv.end.0.min(end);
            if to <= from {
                continue;
            }
            *ms_by_device.entry(iv.device.clone()).or_default() += to - from;
            if let (Subject::App(app), Some(domain)) = (subject, &iv.usage.domain) {
                if iv.usage.app.as_deref() == Some(app) {
                    *ms_by_site.entry(domain.clone()).or_default() += to - from;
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
        // An open is a move into it from something else, as the day's
        // figures and opens limits count it: going between sites in a
        // browser, or between screens of one service, isn't another open of
        // the app, and going between pages of a site isn't another of the
        // site.
        let is_this =
            |app: Option<&String>, domain: Option<&String>, service: Option<&String>| match subject
            {
                Subject::App(this) => {
                    app.map(String::as_str) == Some(this)
                        || (labels.service.is_some() && service == labels.service.as_ref())
                }
                Subject::Site(this) => domain.map(String::as_str) == Some(this),
            };
        let opens = sessions
            .into_iter()
            .filter(|ev| match CoreEvent::from_body(&ev.body) {
                Ok(Some(CoreEvent::Session(s))) => {
                    s.kind == SessionKind::Open
                        && is_this(s.app.as_ref(), s.domain.as_ref(), s.service.as_ref())
                        && !s.from.as_ref().is_some_and(|from| {
                            is_this(
                                from.app.as_ref(),
                                from.domain.as_ref(),
                                from.service.as_ref(),
                            )
                        })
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
                    n.app == key || (labels.service.is_some() && n.service == labels.service)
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
            .build_daily_totals(node, Some(key), None, days, at)
            .await;

        AppUsageSummary {
            app: key.to_owned(),
            service: labels.service,
            category: labels.category,
            today_seconds: u32::try_from(total_ms / 1000).unwrap_or(u32::MAX),
            this_device_today_seconds: u32::try_from(this_device_ms / 1000).unwrap_or(u32::MAX),
            opens,
            notifications,
            by_device,
            week,
            sites: sites_by_time(ms_by_site),
        }
    }
}

/// What a page of usage is about.
#[derive(Clone, Copy)]
enum Subject<'a> {
    /// An app, with its service on this person's other devices.
    App(&'a str),
    /// A site, by the address a rule names it by, in whichever browser.
    Site(&'a str),
}

impl<'a> Subject<'a> {
    /// What stretches of use are recorded under: the app, or the site's
    /// address.
    fn key(self) -> &'a str {
        match self {
            Subject::App(key) | Subject::Site(key) => key,
        }
    }
}

// ---- Pure helpers ---------------------------------------------------------

/// The phone's clock beside the node's. The node keeps its own time
/// (`docs/security.md`, decision A), which runs behind the phone's once the
/// phone has been off, and everything it records and answers is in that
/// time. A person reads the phone's clock, so what a rule's screens show and
/// take is restated here: a rule "for 15 minutes" starts at once and ends
/// when the phone's clock reads the time that was chosen, and "12 minutes
/// left" is what is left. Only moments are restated; the phone's clock
/// decides nothing.
#[derive(Debug, Clone, Copy)]
struct Clocks {
    /// The phone's time less the node's.
    ahead_ms: i64,
}

impl Clocks {
    /// A moment of the node's, as the phone's clock reads it.
    fn phone(self, node: i64) -> i64 {
        node.saturating_add(self.ahead_ms)
    }

    /// A moment by the phone's clock, in the node's time.
    fn node(self, phone: i64) -> i64 {
        phone.saturating_sub(self.ahead_ms)
    }

    /// A draft that says its times by the phone's clock, in the node's time.
    fn node_draft(self, mut draft: RuleDraft) -> RuleDraft {
        draft.until = draft.until.map(|t| self.node(t));
        draft.keep_until = draft.keep_until.map(|t| self.node(t));
        draft
    }

    /// A rule's draft, saying its times by the phone's clock.
    fn phone_draft(self, mut draft: RuleDraft) -> RuleDraft {
        draft.until = draft.until.map(|t| self.phone(t));
        draft.keep_until = draft.keep_until.map(|t| self.phone(t));
        draft
    }
}

fn retiring_at_of(state: &RuleState) -> Option<i64> {
    state.retiring.first().and_then(|r| r.at.map(|t| t.0))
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

/// Sites and the time on each, most used first, without those that came
/// to less than a second.
fn sites_by_time(ms_by_site: HashMap<String, i64>) -> Vec<SiteUsage> {
    let mut sites: Vec<SiteUsage> = ms_by_site
        .into_iter()
        .map(|(domain, ms)| SiteUsage {
            domain,
            seconds: u32::try_from(ms / 1000).unwrap_or(u32::MAX),
        })
        .filter(|site| site.seconds > 0)
        .collect();
    sites.sort_by(|a, b| {
        b.seconds
            .cmp(&a.seconds)
            .then_with(|| a.domain.cmp(&b.domain))
    });
    sites
}

/// Whether a stretch of use adds to the time of `app` (or, with no app, of
/// everything): it is that app's, and it wasn't a mini viewer over
/// something that is too, whose own stretch already counts the time.
fn counts_toward(app: Option<&str>, app_service: Option<&str>, interval: &Interval) -> bool {
    matches_app_or_service(app, app_service, &interval.usage)
        && !interval
            .over
            .as_ref()
            .is_some_and(|over| matches_app_or_service(app, app_service, &over.as_usage()))
}

fn matches_app_or_service(
    app: Option<&str>,
    app_service: Option<&str>,
    usage: &killjoy_model::Usage,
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
    let start = killjoy_engine::day_start(&time, zone, TimeMs(at)).map_or(at, |t| t.0);
    // 25 hours on lands in the next day whether this one has 23, 24 or 25.
    let end = killjoy_engine::day_start(&time, zone, TimeMs(start + 25 * TimeMs::HOUR))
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

/// The file in a device's data directory that shortens the wait before a
/// release of a revoked device's missing rules takes effect, in
/// milliseconds. Only a core built with `debug_assertions` reads it (the
/// debug Android build, whose core uses the `android-debug` profile), so
/// someone can see a release take effect on an emulator without waiting a
/// week. A release build has no code that reads it.
#[cfg(debug_assertions)]
pub(crate) const RELEASE_DELAY_FILE: &str = "release-delay-ms";

#[cfg(debug_assertions)]
fn debug_release_delay(dir: &std::path::Path, config: NodeConfig) -> NodeConfig {
    match std::fs::read_to_string(dir.join(RELEASE_DELAY_FILE)) {
        Ok(text) => match text.trim().parse::<i64>() {
            Ok(ms) if ms >= 0 => config.with_release_delay(ms),
            _ => config,
        },
        Err(_) => config,
    }
}

fn account_link_purpose_view(purpose: killjoy_model::LinkPurpose) -> AccountLinkPurposeView {
    match purpose {
        killjoy_model::LinkPurpose::Join => AccountLinkPurposeView::Join,
        killjoy_model::LinkPurpose::Attach => AccountLinkPurposeView::Attach,
    }
}

fn account_link_state_view(state: AccountLinkState) -> AccountLinkStateView {
    match state {
        AccountLinkState::Waiting {
            id,
            url,
            check_code,
            purpose,
            expires_at,
        } => AccountLinkStateView::Waiting {
            id,
            url,
            check_code,
            purpose: account_link_purpose_view(purpose),
            expires_at: expires_at.0,
        },
        AccountLinkState::Done {
            purpose,
            account,
            person,
            keeper,
        } => AccountLinkStateView::Done {
            purpose: account_link_purpose_view(purpose),
            account_id: account.to_string(),
            person_id: person.to_string(),
            keeper_id: keeper.map(|id| id.to_string()),
        },
        AccountLinkState::Failed { reason } => AccountLinkStateView::Failed { reason },
        AccountLinkState::Cancelled => AccountLinkStateView::Cancelled,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts_delay(name: &str, file: Option<&str>) -> i64 {
        let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/ffi-unit")
            .join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        if let Some(text) = file {
            std::fs::write(dir.join(RELEASE_DELAY_FILE), text).unwrap();
        }
        let platform = killjoy_node::testing::FakePlatform::new(&[]);
        let config = debug_release_delay(&dir, NodeConfig::new(&dir, "phone", "Etc/UTC", platform));
        let delay = Node::open(config)
            .unwrap()
            .facts()
            .unwrap()
            .release_delay_ms;
        let _ = std::fs::remove_dir_all(&dir);
        delay
    }

    #[test]
    fn a_debug_core_reads_a_shorter_release_wait_from_its_data_directory() {
        assert_eq!(
            facts_delay("delay-none", None),
            killjoy_model::RELEASE_DELAY_MS
        );
        assert_eq!(facts_delay("delay-set", Some("60000\n")), 60_000);
        // Anything unreadable leaves the week alone.
        assert_eq!(
            facts_delay("delay-bad", Some("soon")),
            killjoy_model::RELEASE_DELAY_MS
        );
        assert_eq!(
            facts_delay("delay-negative", Some("-5")),
            killjoy_model::RELEASE_DELAY_MS
        );
    }
}
