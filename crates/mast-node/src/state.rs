//! The node's state behind its lock, and everything done to it that doesn't
//! wait on the network or the platform.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use mast_api::{DeviceContribution, RuleProgress, StoredEvent, WatchMessage};
use mast_catalog::Catalog;
use mast_crypto::{
    holds_rules_log, new_event_id, open_event, rules_log, seal_event, CryptoError, Logged,
};
use mast_engine::{Activity, Engine, Facts, Now, Retention};
use mast_model::{
    Aggregate, Body, Capabilities, ClientId, ClientKind, Condition, Contribution, CoreEvent,
    Decoded, Envelope, EventId, GrantPayload, Heartbeat, Matcher, Rule, RuleId, RuleKind, RuleTime,
    Scope, SessionKind, SilencePolicy, Source, StreamClass, StreamId, Target, TimeMs, Total, Usage,
    Window, Zone, MODEL_VERSION, RULES_LOG_TYPES,
};
use mast_store::{DeliveredEvent, EventMeta, EventQuery, RejectedEvent, Store};
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, Notify};

use crate::account::Account;
use crate::browser::{
    self, BrowserState, SilentUsageRecord, BROWSER_SILENCE_USAGE_KEY, DEFAULT_BROWSER_SILENCE_MS,
    SILENT_USAGE_RETENTION_MS,
};
use crate::clock::{Clock, TimeKeeper};
use crate::error::{NodeError, Result};
use crate::labels::Labeler;
use crate::tracker::{Foreground, Tracker};

const EXIT_MEMORY_KEY: &str = "node/exit_memory";
/// The node's time, saved every tick so a restart resumes from it.
pub(crate) const CLOCK_KEY: &str = "node/clock";
pub(crate) const HIGH_WATER_KEY: &str = "node/clock_high_water";
const LOOPBACK_SEQ_KEY: &str = "node/loopback_seq";
pub(crate) const REVOKED_KEY: &str = "node/revoked";
/// Events in the `rules` stream this device read and refused (see
/// [`RefusedRule`]).
const RULES_REFUSED_KEY: &str = "node/rules_refused";

/// A `rules` event this device verified and decrypted but refused, because
/// its sender had no right to it or it was malformed. It is not missing, so
/// it still counts towards its sender's rules log: otherwise one bad event
/// from a device would block everything on every device for good.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RefusedRule {
    sender: ClientId,
    seq: u64,
    id: EventId,
    received: TimeMs,
}
pub(crate) const PRUNED_AT_KEY: &str = "node/pruned_at";
pub(crate) const REVOKED_MESSAGE: &str = "this device was removed from the account";

/// How long detailed history (`core/usage`, `core/session`, `core/receipt`,
/// `app.*`, etc.) stays in SQLite for local usage/event queries and the
/// dashboard's 90-day History screen after the rule engine no longer needs it.
pub(crate) const HISTORY_RETENTION_MS: i64 = 90 * TimeMs::DAY;

/// Ephemeral coordination events deleted from SQLite as soon as the engine
/// drops them.
const EPHEMERAL_KINDS: [&str; 4] = [
    "core/heartbeat",
    "core/contribution",
    "core/snapshot",
    "core/context",
];

/// What one pruning pass did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PruneReport {
    /// Events dropped from the in-memory rule engine.
    pub dropped_from_engine: usize,
    /// Events still held by the rule engine.
    pub kept_in_engine: usize,
    /// Events marked skipped on startup replay while kept in SQLite for history views.
    pub marked_for_history: usize,
    /// Events deleted from the SQLite store.
    pub deleted_from_store: usize,
}

/// Which of this device's streams an event goes to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum To {
    Summary,
    Rules,
    State,
    Detail,
    Ext,
}

/// What became of one incoming envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Accept {
    Stored,
    /// The sender, stream or key is unknown: refresh from the relay and try again.
    Retry,
    Dropped(String),
}

/// What has been published through slots, so it goes out again only when it
/// changes.
#[derive(Debug, Default)]
pub(crate) struct Published {
    pub contributions: BTreeMap<(mast_model::RuleId, u32), (TimeMs, f64)>,
    pub totals: BTreeMap<String, u32>,
    pub heartbeat: Option<TimeMs>,
    pub totals_at: Option<TimeMs>,
}

pub(crate) struct State {
    pub store: Store,
    pub clock: Arc<dyn Clock>,
    pub account: Account,
    pub engine: Engine,
    pub facts: Facts,
    pub tracker: Tracker,
    pub labeler: Labeler,
    pub time: TimeKeeper,
    pub zone: String,
    pub capabilities: Capabilities,
    /// When this device last heard from the relay.
    pub last_heard: Option<TimeMs>,
    pub connected: bool,
    pub revoked: bool,
    pub relay_error: Option<String>,
    pub dropped: u64,
    pub published: Published,
    /// What is in front according to the desktop platform (before browser enrichment).
    pub desktop_foreground: Option<Foreground>,
    /// Whether the desktop session is active (neither idle nor locked).
    pub desktop_active: bool,
    /// What is in front, labelled by the platform (and enriched by the browser
    /// extension when a browser is focused), and a number that changes each
    /// time something else comes to the front.
    pub foreground: Option<Foreground>,
    pub foreground_instance: u64,
    /// Per-browser extension state, keyed by canonical browser family.
    pub browsers: BTreeMap<String, BrowserState>,
    /// Synthetic usage intervals attributed while a browser was extension-silent
    /// for `SilencePolicy::CountAsUsage` rules.
    pub silent_usage: Vec<SilentUsageRecord>,
    /// The latest time at which `Engine::prune` ran. The engine is never
    /// called with an earlier time afterwards.
    pub pruned_at: Option<TimeMs>,
    /// The node time when this handle was opened, used to run an initial prune
    /// shortly after start.
    pub opened_at: TimeMs,
    /// Whether pruning has run at least once since this handle was opened.
    pub pruned_since_open: bool,
    pub events: broadcast::Sender<WatchMessage>,
    pub outbox: Arc<Notify>,
}

impl State {
    pub fn catalog() -> &'static Catalog {
        Catalog::builtin()
    }

    /// The relay's time now, as well as this device can tell.
    pub fn now(&self) -> TimeMs {
        self.time.now(self.clock.as_ref())
    }

    /// Saves the node's time, so a restart resumes from it.
    pub fn save_time(&mut self) -> Result<()> {
        let saved = self.time.save(self.clock.as_ref());
        self.store.kv_set_json(CLOCK_KEY, &saved)?;
        Ok(())
    }

    pub fn engine_now(&self) -> Now {
        let now = self.now();
        // `Engine::prune` assumes no later call passes a time earlier than the
        // prune time; clamp to `pruned_at` so a slow clock or offset shift
        // never breaks that promise.
        let time = self.pruned_at.map_or(now, |p| now.max(p));
        Now {
            time,
            zone: self.zone.clone(),
            // A standalone device's loopback always answers.
            last_heard: if self.account.standalone() {
                Some(time)
            } else {
                self.last_heard
            },
        }
    }

    pub fn me(&self) -> &ClientId {
        self.account.me()
    }

    /// Marks this device as removed from its account (revoked), stopping sync
    /// while preserving all rules already held so enforcement fails closed.
    pub fn mark_revoked(&mut self) -> Result<()> {
        self.revoked = true;
        self.connected = false;
        self.relay_error = Some(REVOKED_MESSAGE.to_owned());
        self.store.kv_set_json(REVOKED_KEY, &true)?;
        Ok(())
    }

    pub fn stream_for(&self, to: To) -> StreamId {
        match to {
            To::Summary => self.account.stream(StreamClass::Summary, None),
            To::Rules => self.account.stream(StreamClass::Rules, None),
            To::State => self.account.stream(StreamClass::State, None),
            To::Detail => self.account.detail_stream(),
            To::Ext => self.account.settings.ext_stream.clone(),
        }
    }

    /// Records an event this device makes: seals it to its stream, stores it
    /// with its outbox entry in one transaction, and applies it to the engine.
    /// Every locally made event goes through here.
    pub fn record(&mut self, to: To, body: Body, slot: Option<String>) -> Result<Decoded> {
        let stream = self.stream_for(to);
        let (epoch, key) = self
            .account
            .public
            .get(&stream)
            .cloned()
            .ok_or_else(|| NodeError::Internal(format!("no key to seal to {stream}")))?;
        let id = new_event_id(self.now());
        let envelope = seal_event(
            &self.account.identity,
            &stream,
            epoch,
            &key,
            id.clone(),
            slot.as_deref(),
            &body,
        )?;
        let decoded = Decoded {
            id,
            stream,
            sender: self.me().clone(),
            seq: None,
            received: None,
            body,
        };
        self.store.record_local_event(&decoded, &envelope)?;
        self.after_store(&decoded, true);
        self.outbox.notify_one();
        Ok(decoded)
    }

    pub fn record_core(
        &mut self,
        to: To,
        event: CoreEvent,
        time: TimeMs,
        slot: Option<String>,
    ) -> Result<Decoded> {
        self.record(to, event.to_body(time), slot)
    }

    /// Applies a stored event to the engine and what else follows it, and
    /// tells watchers.
    pub fn after_store(&mut self, event: &Decoded, notify: bool) {
        self.engine.apply(event);
        let class = self.facts.streams.get(&event.stream).map(|s| s.class);
        let mut rules_changed = false;
        if let Ok(Some(core)) = CoreEvent::from_body(&event.body) {
            match core {
                CoreEvent::Mapping(mapping)
                    if class == Some(StreamClass::Rules) && self.sender_can_map(&event.sender) =>
                {
                    self.labeler.add(
                        event.received.unwrap_or(event.body.time),
                        event.id.clone(),
                        mapping,
                    );
                    rules_changed = true;
                }
                CoreEvent::Directory(directory) if class == Some(StreamClass::State) => {
                    if self
                        .account
                        .note_directory(&event.sender, &directory.streams)
                    {
                        self.refresh_facts();
                    }
                }
                CoreEvent::Rule(_) | CoreEvent::Retire(_) | CoreEvent::Cancel(_)
                    if class == Some(StreamClass::Rules) =>
                {
                    rules_changed = true;
                }
                _ => {}
            }
        } else if event.body.kind == "core/rule" && class == Some(StreamClass::Rules) {
            // A rule from a newer version: the engine reads it leniently.
            rules_changed = true;
        }
        // A heartbeat, or an event its rules log counts, can change whether
        // this device is missing the sender's rules.
        let kind = event.body.kind.as_str();
        let logged = (class == Some(StreamClass::Rules) && RULES_LOG_TYPES.contains(&kind))
            || (class == Some(StreamClass::State) && kind == "core/heartbeat");
        if logged && event.received.is_some() {
            rules_changed |= self.refresh_rules_missing_of(&event.sender.clone());
        }
        if notify {
            if let Some(event) = self.view(event) {
                let _ = self.events.send(WatchMessage::Event { event });
            }
            if rules_changed {
                let _ = self.events.send(WatchMessage::Rules);
            }
        }
    }

    pub fn refresh_facts(&mut self) {
        self.facts = self.account.facts(self.now());
        self.refresh_rules_missing();
    }

    /// Works out again which devices this device is missing `rules` events
    /// from (`docs/security.md`, decision D): those whose latest heartbeat
    /// counts events this device doesn't hold, or holds other copies of. A
    /// store error counts every device that sent a log as missing.
    pub fn refresh_rules_missing(&mut self) {
        let devices: Vec<ClientId> = self
            .facts
            .clients
            .iter()
            .filter(|(client, c)| c.kind == ClientKind::Device && *client != self.me())
            .map(|(client, _)| client.clone())
            .collect();
        self.facts.rules_missing = devices
            .into_iter()
            .filter(|device| self.is_missing_rules(device))
            .collect();
    }

    /// Updates [`Facts::rules_missing`] for one device. Returns whether it
    /// changed.
    fn refresh_rules_missing_of(&mut self, device: &ClientId) -> bool {
        let is_device = self
            .facts
            .clients
            .get(device)
            .is_some_and(|c| c.kind == ClientKind::Device);
        if !is_device || device == self.me() {
            return false;
        }
        let missing = self.is_missing_rules(device);
        let set = &mut self.facts.rules_missing;
        if missing {
            set.insert(device.clone())
        } else {
            set.remove(device)
        }
    }

    fn is_missing_rules(&self, device: &ClientId) -> bool {
        match self.latest_rules_log(device) {
            Ok(None) => false,
            Ok(Some(log)) => !self
                .rules_sent_by(device)
                .is_ok_and(|held| holds_rules_log(&held, &log)),
            Err(_) => true,
        }
    }

    /// The rules log in `device`'s latest heartbeat, if it carries one.
    fn latest_rules_log(&self, device: &ClientId) -> Result<Option<mast_model::RulesLog>> {
        let beats = self.store.query_events(
            &EventQuery::new()
                .kind("core/heartbeat")
                .sender(device.clone())
                .stream(self.account.stream(StreamClass::State, None)),
        )?;
        let latest = beats
            .into_iter()
            .filter(|e| e.received.is_some())
            .max_by_key(|e| (e.received, e.seq));
        Ok(latest.and_then(|e| match CoreEvent::from_body(&e.body) {
            Ok(Some(CoreEvent::Heartbeat(beat))) => beat.rules,
            _ => None,
        }))
    }

    /// The events `sender` sent to the `rules` stream that a rules log
    /// counts, as this device holds them, in the order of their `seq`:
    /// those stored and those read and refused.
    pub fn rules_sent_by(&self, sender: &ClientId) -> Result<Vec<Logged>> {
        let stored = self.store.query_events(
            &EventQuery::new()
                .kinds(RULES_LOG_TYPES)
                .sender(sender.clone())
                .stream(self.account.stream(StreamClass::Rules, None)),
        )?;
        let refused: Vec<RefusedRule> = self
            .store
            .kv_get_json(RULES_REFUSED_KEY)?
            .unwrap_or_default();
        let mut held: Vec<(u64, Logged)> = stored
            .into_iter()
            .filter_map(|e| Some((e.seq?, (e.id, e.received?))))
            .chain(
                refused
                    .into_iter()
                    .filter(|r| &r.sender == sender)
                    .map(|r| (r.seq, (r.id, r.received))),
            )
            .collect();
        held.sort_by_key(|(seq, _)| *seq);
        held.dedup_by_key(|(seq, _)| *seq);
        Ok(held.into_iter().map(|(_, logged)| logged).collect())
    }

    /// Whether this device holds `id`, stored or read and refused.
    pub fn holds(&self, id: &EventId) -> Result<bool> {
        if self.store.get_event(id)?.is_some() {
            return Ok(true);
        }
        let refused: Vec<RefusedRule> = self
            .store
            .kv_get_json(RULES_REFUSED_KEY)?
            .unwrap_or_default();
        Ok(refused.iter().any(|r| &r.id == id))
    }

    /// Notes a `rules` event read and refused, if a rules log counts it.
    fn note_refused(&mut self, envelope: &Envelope, kind: &str, received: TimeMs) {
        let Some(seq) = envelope.seq else {
            return;
        };
        if !RULES_LOG_TYPES.contains(&kind) {
            return;
        }
        let mut refused: Vec<RefusedRule> = self
            .store
            .kv_get_json(RULES_REFUSED_KEY)
            .ok()
            .flatten()
            .unwrap_or_default();
        if refused.iter().any(|r| r.id == envelope.id) {
            return;
        }
        refused.push(RefusedRule {
            sender: envelope.sender.clone(),
            seq,
            id: envelope.id.clone(),
            received,
        });
        // If this fails, the event counts as missing, which is stricter.
        let _ = self.store.kv_set_json(RULES_REFUSED_KEY, &refused);
    }

    /// The event as the local API shows it. `None` for an event in a stream
    /// this device can't place, which doesn't count.
    pub fn view(&self, event: &Decoded) -> Option<StoredEvent> {
        let class = self.facts.streams.get(&event.stream)?.class;
        Some(StoredEvent::new(event.clone(), class))
    }

    /// Verifies, decrypts, stores and applies one envelope from the relay.
    /// With `last_try`, anything that would be retried is dropped instead.
    pub fn accept(&mut self, envelope: &Envelope, last_try: bool) -> Accept {
        let retry_or_drop = |reason: &str| {
            if last_try {
                Accept::Dropped(reason.to_owned())
            } else {
                Accept::Retry
            }
        };
        let Some(received) = envelope.received else {
            return Accept::Dropped("no received time".into());
        };
        // A stamp further ahead than this device can account for is not
        // believed (`docs/security.md`, decision C). Dropping a `rules`
        // event this way makes its sender's rules unreadable (decision D).
        if received > self.time.latest_stamp(self.clock.as_ref()) {
            return Accept::Dropped("stamped further ahead than this device can count".into());
        }
        if self.account.grants.sign_key(&envelope.sender).is_none() {
            return retry_or_drop("unknown sender");
        }
        if let Err(error) = self.account.grants.verify_event(envelope, received) {
            return Accept::Dropped(error.to_string());
        }
        if !self.facts.streams.contains_key(&envelope.stream) {
            return retry_or_drop("unknown stream");
        }
        let Some(key) = self
            .account
            .private
            .get(&(envelope.stream.clone(), envelope.epoch))
        else {
            return retry_or_drop("no key for that stream epoch");
        };
        let body = match open_event(envelope, key) {
            Ok(body) => body,
            Err(CryptoError::Decrypt) => return Accept::Dropped("does not decrypt".into()),
            Err(error) => return Accept::Dropped(error.to_string()),
        };
        if self.facts.streams.get(&envelope.stream).map(|s| s.class) == Some(StreamClass::Rules) {
            let Some(grant) = self.account.grants.grant_at(&envelope.sender, received) else {
                return Accept::Dropped("sender has no valid grant".into());
            };
            if let Err(reason) = check_rules_stream_capability(grant, &body) {
                let kind = body.kind.clone();
                self.note_refused(envelope, &kind, received);
                self.refresh_rules_missing_of(&envelope.sender);
                return Accept::Dropped(reason.to_owned());
            }
        }
        let decoded = Decoded {
            id: envelope.id.clone(),
            stream: envelope.stream.clone(),
            sender: envelope.sender.clone(),
            seq: envelope.seq,
            received: Some(received),
            body,
        };
        if let Err(error) = self.store.put_event(&decoded, envelope.slot.as_deref()) {
            return Accept::Dropped(format!("store: {error}"));
        }
        // An event replaced through its slot by one already stored is gone:
        // don't apply it.
        match self.store.get_event(&decoded.id) {
            Ok(Some(stored)) => self.after_store(&stored, true),
            Ok(None) => {}
            Err(error) => return Accept::Dropped(format!("store: {error}")),
        }
        Accept::Stored
    }

    /// Marks outbox entries the relay (or the loopback) accepted or refused,
    /// and applies the stamped copies to the engine. Returns how many were accepted.
    pub fn delivered(
        &mut self,
        accepted: &[DeliveredEvent],
        rejected: &[RejectedEvent],
    ) -> Result<usize> {
        self.store.mark_outbox_results(accepted, rejected)?;
        for item in accepted {
            if let Some(event) = self.store.get_event(&item.id)? {
                self.after_store(&event, false);
            }
            self.last_heard = Some(
                self.last_heard
                    .map_or(item.received, |t| t.max(item.received)),
            );
        }
        Ok(accepted.len())
    }

    /// Stamps a batch as the loopback: `seq` from a local counter, `received`
    /// from the loopback clock, never going backwards.
    pub fn loopback_stamp(&mut self, envelopes: &[Envelope]) -> Result<Vec<DeliveredEvent>> {
        let mut seq: u64 = self.store.kv_get_json(LOOPBACK_SEQ_KEY)?.unwrap_or(0);
        let high: Option<TimeMs> = self.store.kv_get_json(HIGH_WATER_KEY)?;
        let received = high.map_or(self.now(), |h| h.max(self.now()));
        let out = envelopes
            .iter()
            .map(|e| {
                seq += 1;
                DeliveredEvent {
                    id: e.id.clone(),
                    seq,
                    received,
                }
            })
            .collect();
        self.store.kv_set_json(LOOPBACK_SEQ_KEY, &seq)?;
        self.store.kv_set_json(HIGH_WATER_KEY, &received)?;
        Ok(out)
    }

    /// Rebuilds the engine from the store, keeping its memory of exits. Events
    /// replaced through their slots drop out of the engine this way.
    pub fn rebuild_engine(&mut self) -> Result<()> {
        let memory = self.exit_memory();
        let mut engine = Engine::new();
        self.labeler.clear();
        let store = self.store.clone();
        let mut events = Vec::new();
        store.replay_events(None, 500, |event| events.push(event))?;
        for event in &events {
            engine.apply(event);
        }
        if let Some(memory) = memory {
            let mut snapshot = engine.snapshot();
            snapshot["exit_closed_seen"] = memory;
            engine = Engine::restore(&snapshot)?;
        }
        self.engine = engine;
        // Directories and mappings come from the same events.
        for event in &events {
            if let Ok(Some(core)) = CoreEvent::from_body(&event.body) {
                let class = self.facts.streams.get(&event.stream).map(|s| s.class);
                match core {
                    CoreEvent::Directory(d) if class == Some(StreamClass::State) => {
                        self.account.note_directory(&event.sender, &d.streams);
                    }
                    CoreEvent::Mapping(m)
                        if class == Some(StreamClass::Rules)
                            && self.sender_can_map(&event.sender) =>
                    {
                        self.labeler.add(
                            event.received.unwrap_or(event.body.time),
                            event.id.clone(),
                            m,
                        );
                    }
                    _ => {}
                }
            }
        }
        self.refresh_facts();
        // Replay persisted synthetic usage from silent-browser attribution.
        let cutoff = self.now().minus(SILENT_USAGE_RETENTION_MS);
        let stored_silent: Vec<SilentUsageRecord> = self
            .store
            .kv_get_json(BROWSER_SILENCE_USAGE_KEY)?
            .unwrap_or_default();
        self.silent_usage = stored_silent
            .into_iter()
            .filter(|rec| rec.start >= cutoff)
            .collect();
        let detail = self.account.detail_stream();
        let me = self.me().clone();
        for rec in &self.silent_usage {
            self.engine
                .apply(&rec.to_decoded(detail.clone(), me.clone()));
        }
        Ok(())
    }

    /// The engine's memory of when it last saw each exit closed, from the
    /// running engine or, before it has any events, from the store.
    fn exit_memory(&self) -> Option<serde_json::Value> {
        if !self.engine.is_empty() {
            return self.engine.snapshot().get("exit_closed_seen").cloned();
        }
        self.store
            .kv_get_json::<serde_json::Value>(EXIT_MEMORY_KEY)
            .ok()
            .flatten()
    }

    pub fn save_exit_memory(&self) -> Result<()> {
        if let Some(memory) = self.engine.snapshot().get("exit_closed_seen") {
            self.store.kv_set_json(EXIT_MEMORY_KEY, memory)?;
        }
        Ok(())
    }

    /// Prunes the rule engine and cleans up the store:
    ///
    /// - Events `Engine::prune` drops are never replayed into the engine on
    ///   restart (`engine_pruned = 1`), except `core/directory` which
    ///   `rebuild_engine` reads to restore `ext` stream ownership.
    /// - Ephemeral coordination events (`core/heartbeat`, `core/contribution`,
    ///   `core/snapshot`, `core/context`) are deleted from SQLite as soon as
    ///   the engine drops them.
    /// - Detailed history (`core/usage`, `core/session`, `core/notification`,
    ///   `core/receipt`, `core/report`, answered `core/proposal`, `app.*`, ...)
    ///   is kept in SQLite for `HISTORY_RETENTION_MS` (90 days, matching the
    ///   dashboard's History view) and deleted once older than that.
    /// - `core/capabilities`, `core/total`, open `core/proposal` events, and
    ///   the `proposal_accepted`/`proposal_declined` attestations for stored
    ///   proposals are kept in SQLite.
    pub fn prune(&mut self) -> Result<PruneReport> {
        let now = self.engine_now();
        let pruned = self.engine.prune(&self.facts, &now, &Retention::default());
        self.pruned_at = Some(self.pruned_at.map_or(now.time, |p| p.max(now.time)));
        self.pruned_since_open = true;
        self.store.kv_set_json(PRUNED_AT_KEY, &self.pruned_at)?;
        self.save_exit_memory()?;

        let history_cutoff = now.time.minus(HISTORY_RETENTION_MS);
        let dropped_meta = self.store.event_meta_for_ids(&pruned.dropped)?;
        let aged_meta = self.store.pruned_events_before(history_cutoff)?;

        let mut to_mark: Vec<EventId> = Vec::new();
        let mut to_delete: Vec<EventId> = Vec::new();
        let mut delete_candidates: Vec<EventMeta> = Vec::new();

        for meta in dropped_meta {
            if meta.kind == "core/directory" {
                continue;
            }
            if EPHEMERAL_KINDS.contains(&meta.kind.as_str()) {
                to_delete.push(meta.id);
            } else if matches!(meta.kind.as_str(), "core/capabilities" | "core/total") {
                to_mark.push(meta.id);
            } else if meta.time < history_cutoff {
                delete_candidates.push(meta);
            } else {
                to_mark.push(meta.id);
            }
        }
        for meta in aged_meta {
            if matches!(
                meta.kind.as_str(),
                "core/directory" | "core/capabilities" | "core/total"
            ) {
                continue;
            }
            delete_candidates.push(meta);
        }

        if !delete_candidates.is_empty() {
            let needs_proposal_check = delete_candidates
                .iter()
                .any(|m| m.kind == "core/proposal" || m.kind == "core/attestation");
            let answered = if needs_proposal_check {
                crate::node::answered_proposals(self)?
            } else {
                BTreeSet::new()
            };

            let mut deleting_proposals: BTreeSet<EventId> = BTreeSet::new();
            let mut deferred_attestations: Vec<EventMeta> = Vec::new();

            for meta in delete_candidates {
                match meta.kind.as_str() {
                    "core/proposal" => {
                        if answered.contains(&meta.id) {
                            deleting_proposals.insert(meta.id.clone());
                            to_delete.push(meta.id);
                        } else {
                            // Keep unanswered proposals open until decided.
                            to_mark.push(meta.id);
                        }
                    }
                    "core/attestation" => {
                        deferred_attestations.push(meta);
                    }
                    _ => to_delete.push(meta.id),
                }
            }

            for meta in deferred_attestations {
                let keep_for_proposal = self
                    .store
                    .get_event(&meta.id)?
                    .and_then(|e| match CoreEvent::from_body(&e.body) {
                        Ok(Some(CoreEvent::Attestation(a)))
                            if matches!(
                                a.kind.as_str(),
                                "proposal_accepted" | "proposal_declined"
                            ) =>
                        {
                            a.subject.and_then(|s| EventId::parse(s).ok())
                        }
                        _ => None,
                    })
                    .is_some_and(|subject| {
                        !deleting_proposals.contains(&subject)
                            && self.store.get_event(&subject).ok().flatten().is_some()
                    });
                if keep_for_proposal {
                    to_mark.push(meta.id);
                } else {
                    to_delete.push(meta.id);
                }
            }
        }

        let marked_for_history = self.store.mark_events_pruned(&to_mark)?;
        let deleted_from_store = self.store.delete_events(&to_delete)?;
        Ok(PruneReport {
            dropped_from_engine: pruned.dropped.len(),
            kept_in_engine: pruned.kept,
            marked_for_history,
            deleted_from_store,
        })
    }

    /// Deletes stored events of `clients` that don't count under the grants
    /// now known: those received after the client was revoked.
    pub fn purge(&mut self, clients: &[ClientId]) -> Result<usize> {
        let mut gone = Vec::new();
        for client in clients {
            if client == self.me() {
                continue;
            }
            for event in self
                .store
                .query_events(&EventQuery::new().sender(client.clone()))?
            {
                let counts = event
                    .received
                    .is_some_and(|at| self.account.grants.grant_at(client, at).is_some());
                if !counts {
                    gone.push(event.id);
                }
            }
        }
        if !gone.is_empty() {
            self.store.delete_events(&gone)?;
            self.rebuild_engine()?;
            let _ = self.events.send(WatchMessage::Rules);
        }
        Ok(gone.len())
    }

    /// Labels for an activity: the catalogue, then the account's mappings.
    pub fn activity(&self, foreground: &Foreground) -> Activity {
        let labels = self
            .labeler
            .labels(foreground.app.as_deref(), foreground.domain.as_deref());
        Activity {
            app: foreground.app.clone(),
            domain: foreground.domain.clone(),
            service: labels.service,
            category: labels.category,
            section: foreground.section.clone(),
            local: None,
        }
    }

    /// Updates `self.foreground` and bumps `foreground_instance` whenever the
    /// tracked activity `(app, domain, section)` changes.
    pub fn set_effective_foreground(&mut self, fg: Option<Foreground>) {
        let same = match (&self.foreground, &fg) {
            (Some(a), Some(b)) => a.app == b.app && a.domain == b.domain && a.section == b.section,
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.foreground_instance += 1;
        }
        self.foreground = fg;
    }

    /// Merges the latest fresh browser observation into a desktop foreground
    /// when the desktop reports a browser window without its own domain.
    pub fn enrich_foreground(&self, desktop: Option<Foreground>) -> Option<Foreground> {
        let mut fg = desktop?;
        if fg.domain.is_some() {
            return Some(fg);
        }
        let Some(app) = fg.app.as_deref() else {
            return Some(fg);
        };
        if !browser::is_browser(Self::catalog(), app) {
            return Some(fg);
        }
        let canon = browser::canonical_browser(app);
        let Some(bstate) = self.browsers.get(&canon) else {
            return Some(fg);
        };
        let now = self.now();
        if bstate.last_heartbeat.as_ref().is_some_and(|hb| !hb.enabled) {
            return Some(fg);
        }
        let fresh = browser::heartbeat_healthy(Some(bstate), now)
            || bstate
                .last_observation_at
                .is_some_and(|at| now.since(at) <= DEFAULT_BROWSER_SILENCE_MS);
        if !fresh {
            return Some(fg);
        }
        if let Some(obs) = &bstate.last_observation {
            if obs.domain.is_some() {
                fg.domain = obs.domain.clone();
                fg.section = obs.section.clone();
                if obs.incognito {
                    fg.title = None;
                } else if obs.title.is_some() {
                    fg.title = obs.title.clone();
                }
            }
        }
        Some(fg)
    }

    /// Records what the tracker produced, relabelled with the account's mappings.
    pub fn record_tracked(&mut self, events: Vec<(TimeMs, CoreEvent)>) -> Result<()> {
        for (time, event) in events {
            let mut silent_browser: Option<(String, u32)> = None;
            let event = match event {
                CoreEvent::Usage(mut usage) => {
                    let labels = self
                        .labeler
                        .labels(usage.app.as_deref(), usage.domain.as_deref());
                    usage.service = labels.service;
                    usage.category = labels.category;
                    if usage.seconds > 0 && usage.domain.is_none() {
                        if let Some(app) = &usage.app {
                            if browser::is_browser(Self::catalog(), app) {
                                silent_browser = Some((app.clone(), usage.seconds));
                            }
                        }
                    }
                    CoreEvent::Usage(usage)
                }
                CoreEvent::Session(mut session) => {
                    let labels = self.labeler.labels(session.app.as_deref(), None);
                    session.service = labels.service;
                    session.category = labels.category;
                    CoreEvent::Session(session)
                }
                CoreEvent::Notification(mut notification) => {
                    notification.service =
                        self.labeler.labels(Some(&notification.app), None).service;
                    CoreEvent::Notification(notification)
                }
                other => other,
            };
            self.record_core(To::Detail, event, time, None)?;
            if let Some((browser_app, seconds)) = silent_browser {
                self.attribute_silent_browser_usage(&browser_app, time, seconds)?;
            }
        }
        Ok(())
    }

    /// Attributes foreground time spent in an extension-silent browser to any
    /// live block rule whose `on_silence` policy is `CountAsUsage`.
    fn attribute_silent_browser_usage(
        &mut self,
        browser_app: &str,
        start: TimeMs,
        seconds: u32,
    ) -> Result<()> {
        let now = self.now();
        let engine_now = self.engine_now();
        let canon = browser::canonical_browser(browser_app);
        let bstate = self.browsers.get(&canon);
        let rules = self.engine.rules(&self.facts, &engine_now);
        let mut added = Vec::new();
        for rs in &rules {
            if rs.rule.kind != RuleKind::Block
                || rs.retired
                || rs.lifted
                || !rs.applies_here
                || rs.rule.on_silence.policy != SilencePolicy::CountAsUsage
                || !browser::target_reachable_via_browser(&rs.rule.target, browser_app)
            {
                continue;
            }
            let threshold = browser::silence_threshold_ms(rs.rule.on_silence.after_ms);
            if browser::silence_reason(bstate, now, threshold).is_some() {
                if let Some(usage) =
                    browser::synthetic_usage_for_rule(&rs.rule, browser_app, seconds, &self.labeler)
                {
                    added.push(SilentUsageRecord {
                        id: new_event_id(now),
                        start,
                        usage,
                    });
                }
            }
        }
        if added.is_empty() {
            return Ok(());
        }
        let detail = self.account.detail_stream();
        let me = self.me().clone();
        for rec in &added {
            self.engine
                .apply(&rec.to_decoded(detail.clone(), me.clone()));
        }
        let cutoff = now.minus(SILENT_USAGE_RETENTION_MS);
        self.silent_usage.retain(|rec| rec.start >= cutoff);
        self.silent_usage.extend(added);
        self.store
            .kv_set_json(BROWSER_SILENCE_USAGE_KEY, &self.silent_usage)?;
        Ok(())
    }

    pub fn publish_heartbeat(&mut self) -> Result<()> {
        let now = self.now();
        self.record_core(
            To::State,
            CoreEvent::Heartbeat(Heartbeat {
                version: MODEL_VERSION,
                clock: self.clock.now(),
                platform: self.capabilities.platform.clone(),
                rules: Some(rules_log(&self.rules_sent_by(&self.me().clone())?)),
            }),
            now,
            Some("heartbeat".into()),
        )?;
        self.published.heartbeat = Some(now);
        Ok(())
    }

    pub fn sender_can_map(&self, sender: &ClientId) -> bool {
        let Some(client) = self.facts.clients.get(sender) else {
            return false;
        };
        client.kind == ClientKind::Device
            || client.rules_at(None).is_some_and(|c| {
                c.add_allow
                    && c.add_block
                        .as_ref()
                        .is_some_and(|b| b.max_retire_ms.is_none())
            })
    }

    pub fn publish_capabilities(&mut self) -> Result<()> {
        let now = self.now();
        self.record_core(
            To::State,
            CoreEvent::Capabilities(self.capabilities.clone()),
            now,
            Some("capabilities".into()),
        )?;
        self.publish_directory()
    }

    pub fn publish_directory(&mut self) -> Result<()> {
        let now = self.now();
        let directory = self.account.directory(now);
        self.record_core(
            To::State,
            CoreEvent::Directory(directory),
            now,
            Some("directory".into()),
        )?;
        Ok(())
    }

    /// Publishes each contribution whose value or window changed.
    pub fn publish_contributions(&mut self, contributions: Vec<Contribution>) -> Result<()> {
        let now = self.now();
        for c in contributions {
            let key = (c.rule.clone(), c.aggregate);
            let value = (c.window_start, c.value);
            if self.published.contributions.get(&key) == Some(&value) {
                continue;
            }
            let slot = format!("contribution/{}/{}", c.rule, c.aggregate);
            self.record_core(To::State, CoreEvent::Contribution(c), now, Some(slot))?;
            self.published.contributions.insert(key, value);
        }
        Ok(())
    }

    /// This device's totals for its current day (from 04:00 in its zone) by
    /// category and by service, publishing those that changed.
    pub fn publish_totals(&mut self) -> Result<()> {
        let now = self.now();
        let calendar = RuleTime {
            zone: Zone::Device,
            day_resets: 4 * 60,
        };
        let start = mast_engine::day_start(&calendar, &self.zone, now)?;
        let day = local_date(&self.zone, start);
        let usage = self.store.query_events(
            &EventQuery::new()
                .kind("core/usage")
                .sender(self.me().clone())
                .stream(self.account.detail_stream())
                .from(start),
        )?;
        let mut sums: BTreeMap<(bool, String), u32> = BTreeMap::new();
        for event in usage {
            let Ok(Some(CoreEvent::Usage(u))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            if let Some(category) = u.category {
                *sums.entry((true, category)).or_default() += u.seconds;
            }
            if let Some(service) = u.service {
                *sums.entry((false, service)).or_default() += u.seconds;
            }
        }
        for ((is_category, label), seconds) in sums {
            let slot = format!(
                "total/{day}/{}/{label}",
                if is_category { "category" } else { "service" }
            );
            if self.published.totals.get(&slot) == Some(&seconds) {
                continue;
            }
            let total = Total {
                day: day.clone(),
                category: is_category.then(|| label.clone()),
                service: (!is_category).then(|| label.clone()),
                seconds,
            };
            self.record_core(
                To::Summary,
                CoreEvent::Total(total),
                now,
                Some(slot.clone()),
            )?;
            self.published.totals.insert(slot, seconds);
        }
        self.published.totals_at = Some(now);
        Ok(())
    }

    /// The names of rules, for directives.
    pub fn rule_names(&self) -> BTreeMap<mast_model::RuleId, String> {
        self.engine
            .rules(&self.facts, &self.engine_now())
            .into_iter()
            .map(|r| (r.rule.id, r.rule.name))
            .collect()
    }

    /// When the block `rule` is expected to stop being in force if no new
    /// events arrive, for telling the person how long it lasts: the engine is
    /// stepped through its own `next_change` times on a copy, up to a week
    /// ahead. `None` if it would still be in force then.
    pub fn block_ends(
        &self,
        rule: &mast_model::RuleId,
        facts: &Facts,
        now: &Now,
    ) -> Option<TimeMs> {
        const STEPS: usize = 200;
        let horizon = now.time.plus(7 * TimeMs::DAY);
        let mut engine = self.engine.clone();
        let mut at = now.clone();
        for _ in 0..STEPS {
            let evaluation = engine.evaluate(facts, &at);
            if !evaluation.blocks.iter().any(|b| &b.rule == rule) {
                return Some(at.time);
            }
            match evaluation.next_change {
                Some(next) if next > at.time && next <= horizon => at.time = next,
                _ => return None,
            }
        }
        None
    }

    /// When a block that is not currently in force is expected to next start
    /// applying if no new events arrive (for schedules and future one-offs):
    /// steps a copy of the engine through its `next_change` times up to eight
    /// days ahead.
    pub fn block_next_start(&self, rule: &Rule, facts: &Facts, now: &Now) -> Option<TimeMs> {
        if !has_timed_start(&rule.when) {
            return None;
        }
        const STEPS: usize = 200;
        let horizon = now.time.plus(8 * TimeMs::DAY);
        let mut engine = self.engine.clone();
        let mut at = now.clone();
        for _ in 0..STEPS {
            let evaluation = engine.evaluate(facts, &at);
            if evaluation.blocks.iter().any(|b| b.rule == rule.id) {
                return (at.time > now.time).then_some(at.time);
            }
            match evaluation.next_change {
                Some(next) if next > at.time && next <= horizon => at.time = next,
                _ => return None,
            }
        }
        None
    }

    /// Computes progress toward `rule`'s first aggregate condition (if any) in
    /// its current window. Shared aggregates use `own_contributions` from the
    /// engine plus other valid devices' latest contributions in the store;
    /// local / rolling / session aggregates query this device's events.
    pub fn rule_progress(
        &self,
        rule: &Rule,
        now: TimeMs,
        own_contributions: &BTreeMap<(RuleId, u32), (TimeMs, f64)>,
        other_contributions: &BTreeMap<(ClientId, RuleId), (TimeMs, f64)>,
        clients: &BTreeMap<ClientId, (String, bool)>,
    ) -> Result<Option<RuleProgress>> {
        let Some(limit) = first_aggregate(&rule.when) else {
            return Ok(None);
        };
        let shared = is_shared_aggregate(limit);
        if shared {
            let Some((win_start, own_value)) =
                own_contributions.get(&(rule.id.clone(), 0)).copied()
            else {
                return Ok(None);
            };
            let me = self.me();
            let mut total = own_value;
            let mut by_device = Vec::new();
            if own_value > 0.0 {
                by_device.push(DeviceContribution {
                    device: me.clone(),
                    name: clients
                        .get(me)
                        .map(|(name, _)| name.clone())
                        .or_else(|| Some(self.account.settings.device_name.clone())),
                    this_device: true,
                    value: own_value,
                });
            }
            for ((sender, rule_id), (ws, value)) in other_contributions {
                if rule_id != &rule.id || *ws != win_start || sender == me {
                    continue;
                }
                let Some((name, valid)) = clients.get(sender) else {
                    continue;
                };
                if !*valid {
                    continue;
                }
                total += *value;
                if *value > 0.0 {
                    by_device.push(DeviceContribution {
                        device: sender.clone(),
                        name: Some(name.clone()),
                        this_device: false,
                        value: *value,
                    });
                }
            }
            by_device.sort_by(|a, b| {
                b.value
                    .total_cmp(&a.value)
                    .then_with(|| a.name.cmp(&b.name))
                    .then_with(|| a.device.cmp(&b.device))
            });
            return Ok(Some(RuleProgress {
                value: total,
                limit: limit.value,
                shared: true,
                by_device,
            }));
        }

        let Some((win_start, win_end)) = self.aggregate_window(&rule.time, limit.window, now)?
        else {
            return Ok(None);
        };
        let value = self.own_aggregate_value(rule, limit, win_start, win_end)?;
        Ok(Some(RuleProgress {
            value,
            limit: limit.value,
            shared: false,
            by_device: Vec::new(),
        }))
    }

    fn aggregate_window(
        &self,
        time: &RuleTime,
        window: Window,
        now: TimeMs,
    ) -> Result<Option<(TimeMs, TimeMs)>> {
        Ok(match window {
            Window::Day => {
                let Ok(start) = mast_engine::day_start(time, &self.zone, now) else {
                    return Ok(None);
                };
                let end = mast_engine::day_start(time, &self.zone, start.plus(25 * TimeMs::HOUR))
                    .unwrap_or_else(|_| start.plus(TimeMs::DAY));
                Some((start, end))
            }
            Window::Week => {
                let Ok(start) = mast_engine::week_start(time, &self.zone, now) else {
                    return Ok(None);
                };
                let end = mast_engine::week_start(time, &self.zone, start.plus(8 * TimeMs::DAY))
                    .unwrap_or_else(|_| start.plus(7 * TimeMs::DAY));
                Some((start, end))
            }
            Window::Hour => {
                let start = TimeMs(now.0 - now.0.rem_euclid(TimeMs::HOUR));
                Some((start, start.plus(TimeMs::HOUR)))
            }
            Window::RollingMs(ms) => {
                let len = i64::try_from(ms).unwrap_or(i64::MAX);
                Some((now.minus(len), now))
            }
            Window::Session => {
                let unlocks = self.store.query_events(
                    &EventQuery::new()
                        .kind("core/session")
                        .sender(self.me().clone())
                        .stream(self.account.detail_stream())
                        .to(now.plus(1))
                        .newest_first(),
                )?;
                let start = unlocks
                    .into_iter()
                    .find_map(|e| match CoreEvent::from_body(&e.body) {
                        Ok(Some(CoreEvent::Session(s))) if s.kind == SessionKind::Unlock => {
                            Some(e.body.time)
                        }
                        _ => None,
                    })
                    .unwrap_or(TimeMs(0));
                Some((start, now.plus(1)))
            }
        })
    }

    fn own_aggregate_value(
        &self,
        rule: &Rule,
        limit: &Aggregate,
        win_start: TimeMs,
        win_end: TimeMs,
    ) -> Result<f64> {
        let me = self.me();
        let detail = self.account.detail_stream();
        match &limit.source {
            Source::TargetSeconds | Source::TargetItems => {
                let events = self.store.query_events(
                    &EventQuery::new()
                        .kind("core/usage")
                        .sender(me.clone())
                        .stream(detail)
                        .from(win_start.minus(TimeMs::HOUR))
                        .to(win_end)
                        .oldest_first(),
                )?;
                let mut total = 0.0;
                for event in events {
                    let Ok(Some(CoreEvent::Usage(usage))) = CoreEvent::from_body(&event.body)
                    else {
                        continue;
                    };
                    if !self.target_matches_usage(&rule.target, &usage, me) {
                        continue;
                    }
                    match limit.source {
                        Source::TargetSeconds => {
                            let start = event.body.time;
                            let end = start.plus(i64::from(usage.seconds) * TimeMs::SECOND);
                            let overlap = end.min(win_end).since(start.max(win_start)).max(0);
                            total += overlap as f64 / 1000.0;
                        }
                        Source::TargetItems => {
                            if event.body.time >= win_start && event.body.time < win_end {
                                total += f64::from(usage.items.unwrap_or(0));
                            }
                        }
                        _ => {}
                    }
                }
                Ok(total)
            }
            Source::TargetOpens => {
                let events = self.store.query_events(
                    &EventQuery::new()
                        .kind("core/session")
                        .sender(me.clone())
                        .stream(detail)
                        .from(win_start)
                        .to(win_end)
                        .oldest_first(),
                )?;
                let mut opens = 0u64;
                for event in events {
                    let Ok(Some(CoreEvent::Session(session))) = CoreEvent::from_body(&event.body)
                    else {
                        continue;
                    };
                    if session.kind != SessionKind::Open {
                        continue;
                    }
                    let synthetic = Usage {
                        app: session.app,
                        service: session.service,
                        category: session.category,
                        ..Usage::default()
                    };
                    if self.target_matches_usage(&rule.target, &synthetic, me) {
                        opens += 1;
                    }
                }
                Ok(opens as f64)
            }
            Source::Events {
                kind,
                from,
                field,
                matching,
            } => {
                let mut query = EventQuery::new().kind(kind.clone()).oldest_first();
                if let Some(sender) = from {
                    query = query.sender(sender.clone());
                }
                let mut total = 0.0;
                for event in self.store.query_events(&query)? {
                    let Some(received) = event.received else {
                        continue;
                    };
                    if received < win_start || received >= win_end {
                        continue;
                    }
                    if !self.facts.clients.contains_key(&event.sender) {
                        continue;
                    }
                    if !matching.is_empty() {
                        let matches = event.body.data.as_object().is_some_and(|obj| {
                            matching.iter().all(|(k, v)| {
                                obj.get(k).and_then(serde_json::Value::as_str) == Some(v.as_str())
                            })
                        });
                        if !matches {
                            continue;
                        }
                    }
                    match field {
                        None => total += 1.0,
                        Some(name) => {
                            if let Some(v) = event
                                .body
                                .data
                                .get(name)
                                .and_then(serde_json::Value::as_f64)
                                .filter(|v| v.is_finite())
                            {
                                total += v;
                            }
                        }
                    }
                }
                Ok(total)
            }
        }
    }

    fn target_matches_usage(&self, target: &Target, usage: &Usage, device: &ClientId) -> bool {
        let labels = self
            .labeler
            .labels(usage.app.as_deref(), usage.domain.as_deref());
        let service = labels.service.as_deref().or(usage.service.as_deref());
        let category = labels.category.as_deref().or(usage.category.as_deref());
        let matched = |m: &Matcher| match m {
            Matcher::App(a) => usage.app.as_deref() == Some(a.as_str()),
            Matcher::Domain(d) => usage.domain.as_deref().is_some_and(|u| {
                u == d || u.strip_suffix(d.as_str()).is_some_and(|r| r.ends_with('.'))
            }),
            Matcher::Service(s) => service == Some(s.as_str()),
            Matcher::Category(c) => category == Some(c.as_str()),
            Matcher::Section {
                service: want_service,
                section,
            } => {
                service == Some(want_service.as_str())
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

    /// Whether this device has blocks that can still apply (live, scheduled,
    /// or waiting to retire). Already-expired one-off blocks (`Between` with
    /// `to <= now`) can never take effect again and do not block moving onto
    /// an account.
    pub fn has_unretired_blocks(&self) -> bool {
        let now = self.engine_now();
        self.engine.rules(&self.facts, &now).iter().any(|r| {
            r.rule.kind == mast_model::RuleKind::Block
                && !r.retired
                && (r.unreadable || one_off_end(&r.rule.when).is_none_or(|to| to > now.time))
        })
    }
}

pub(crate) fn one_off_end(when: &Condition) -> Option<TimeMs> {
    match when {
        Condition::Between { to, .. } => Some(*to),
        Condition::All(parts) => parts.iter().filter_map(one_off_end).min(),
        _ => None,
    }
}

fn has_timed_start(when: &Condition) -> bool {
    match when {
        Condition::Schedule(_) | Condition::Between { .. } => true,
        Condition::All(parts) | Condition::Any(parts) => parts.iter().any(has_timed_start),
        _ => false,
    }
}

fn first_aggregate(when: &Condition) -> Option<&Aggregate> {
    match when {
        Condition::Aggregate(agg) => Some(agg),
        Condition::All(parts) | Condition::Any(parts) => parts.iter().find_map(first_aggregate),
        Condition::Not(inner) => first_aggregate(inner),
        _ => None,
    }
}

fn is_shared_aggregate(aggregate: &Aggregate) -> bool {
    aggregate.scope == Scope::Shared
        && matches!(aggregate.window, Window::Day | Window::Week | Window::Hour)
        && !matches!(aggregate.source, Source::Events { .. })
}

/// Checks whether `grant` allows the sender to write `body` to the `rules`
/// stream. Events that exceed the sender's rule capability cap are rejected
/// here so they are ignored and counted in `status.dropped`.
fn check_rules_stream_capability(
    grant: &GrantPayload,
    body: &Body,
) -> std::result::Result<(), &'static str> {
    let caps = grant.rules.as_ref();
    match body.kind.as_str() {
        "core/rule" => {
            let Some(caps) = caps else {
                return Err("sender grant has no rule capabilities");
            };
            let min_version = body
                .data
                .get("min_version")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1);
            if min_version > u64::from(MODEL_VERSION) {
                if body.data.get("kind").and_then(serde_json::Value::as_str) == Some("allow") {
                    if !caps.add_allow {
                        return Err("sender may not add allows");
                    }
                    return Ok(());
                }
                let Some(cap) = &caps.add_block else {
                    return Err("sender may not add blocks");
                };
                if cap.max_retire_ms.is_some() {
                    return Err("capped client may not add unreadable future-version rules");
                }
                return Ok(());
            }
            let Ok(Some(CoreEvent::Rule(rule))) = CoreEvent::from_body(body) else {
                return Err("malformed core/rule");
            };
            if rule.validate().is_err() {
                return Err("invalid core/rule");
            }
            if rule.owner != grant.person {
                return Err("rule owner does not match sender's person");
            }
            match rule.kind {
                RuleKind::Block => {
                    let Some(cap) = &caps.add_block else {
                        return Err("sender may not add blocks");
                    };
                    if let Some(max) = cap.max_retire_ms {
                        if rule.retire.delay_ms > max
                            || rule.retire.not_before.is_some()
                            || rule.retire.approver.is_some()
                        {
                            return Err("block exceeds sender's retirement delay cap");
                        }
                    }
                    Ok(())
                }
                RuleKind::Allow => {
                    if !caps.add_allow {
                        return Err("sender may not add allows");
                    }
                    Ok(())
                }
            }
        }
        "core/retire" => {
            if !caps.is_some_and(|c| c.retire) {
                return Err("sender may not retire rules");
            }
            Ok(())
        }
        "core/cancel" => {
            if grant.kind != ClientKind::Device && !caps.is_some_and(|c| c.retire) {
                return Err("sender may not cancel retirements");
            }
            Ok(())
        }
        "core/mapping" => {
            let allowed = grant.kind == ClientKind::Device
                || caps.is_some_and(|c| {
                    c.add_allow
                        && c.add_block
                            .as_ref()
                            .is_some_and(|b| b.max_retire_ms.is_none())
                });
            if !allowed {
                return Err("sender may not change mappings");
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

/// The local date, `YYYY-MM-DD`, of a moment in an IANA zone (UTC if the
/// zone is unknown).
pub(crate) fn local_date(zone: &str, at: TimeMs) -> String {
    let tz: chrono_tz::Tz = zone.parse().unwrap_or(chrono_tz::UTC);
    chrono::DateTime::from_timestamp_millis(at.0)
        .map(|t| t.with_timezone(&tz).format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}
