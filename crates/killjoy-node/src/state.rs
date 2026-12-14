//! The node's state behind its lock, and everything done to it that doesn't
//! wait on the network or the platform.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use killjoy_api::{StoredEvent, WatchMessage};
use killjoy_catalog::Catalog;
use killjoy_crypto::{new_event_id, open_event, rules_log, seal_event, CryptoError, Logged};
use killjoy_engine::{Activity, Engine, Explanation, Facts, Now, Retention, RuleState};
use killjoy_model::{
    Body, Capabilities, ClientId, ClientKind, Cmp, Contribution, CoreEvent, Decoded, Envelope,
    EventId, GrantPayload, Heartbeat, MappingOp, PersonId, RuleId, RuleKind, RuleTime, Scope,
    SilencePolicy, Source, StreamClass, StreamId, StreamOp, TimeMs, Total, WantedKey, Zone,
    MODEL_VERSION, RULES_LOG_TYPES,
};
use killjoy_store::{DeliveredEvent, EventMeta, EventQuery, RejectedEvent, Store};
use tokio::sync::{broadcast, Notify};

use crate::account::Account;
use crate::browser::{
    self, BrowserState, SilentUsageRecord, BROWSER_SILENCE_USAGE_KEY, DEFAULT_BROWSER_SILENCE_MS,
    SILENT_USAGE_RETENTION_MS,
};
use crate::clock::{Clock, TimeKeeper};
use crate::contribute;
use crate::error::{NodeError, Result};
use crate::tracker::{Foreground, Tracker};
use killjoy_view::ingest::{self, RefusedRule};
pub(crate) use killjoy_view::one_off_end;
use killjoy_view::Labeler;
use killjoy_view::{History, Query, Reader, ViewError};

const EXIT_MEMORY_KEY: &str = "node/exit_memory";
/// The node's time, saved every tick so a restart resumes from it.
pub(crate) const CLOCK_KEY: &str = "node/clock";
pub(crate) const HIGH_WATER_KEY: &str = "node/clock_high_water";
const LOOPBACK_SEQ_KEY: &str = "node/loopback_seq";
pub(crate) const REVOKED_KEY: &str = "node/revoked";
/// Events in the `rules` stream this device read and refused (see
/// [`RefusedRule`]).
const RULES_REFUSED_KEY: &str = "node/rules_refused";
/// The intervals the tracker was still growing at the last tick (see
/// [`State::open`]), so a restart after an unclean stop records them.
pub(crate) const OPEN_INTERVALS_KEY: &str = "node/open_intervals";
/// Silent-browser time is attributed in steps of at least this much while an
/// interval grows, and the rest when it finishes.
const SILENT_STEP_MS: i64 = 60_000;

pub(crate) const PRUNED_AT_KEY: &str = "node/pruned_at";
/// Stream epochs this device dropped events of because it holds no key for
/// them (see [`Unreadable`]).
pub(crate) const UNREADABLE_KEY: &str = "node/unreadable";

/// A stream epoch this device has no key for, and a sender whose events in
/// it were dropped for that reason. Kept so the person can be told why a
/// device's rules are missing, and forgotten once the key arrives.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Unreadable {
    pub stream: StreamId,
    pub epoch: u32,
    pub sender: ClientId,
}
pub(crate) const REVOKED_MESSAGE: &str = "this device was removed from the account";

/// How long detailed history (`core/usage`, `core/session`, `core/receipt`,
/// `app.*`, etc.) stays in SQLite for local usage/event queries and the
/// dashboard's 90-day History screen after the rule engine no longer needs it.
pub(crate) const HISTORY_RETENTION_MS: i64 = 90 * TimeMs::DAY;

/// Ephemeral coordination events deleted from SQLite as soon as the engine
/// drops them.
const EPHEMERAL_KINDS: [&str; 5] = [
    "core/heartbeat",
    "core/contribution",
    "core/snapshot",
    "core/context",
    "core/location",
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
    /// What was last sent for each contribution, by rule and aggregate.
    pub contributions: BTreeMap<(RuleId, u32), contribute::Sent>,
    pub totals: BTreeMap<String, u32>,
    pub heartbeat: Option<TimeMs>,
    /// The keys the last heartbeat asked for.
    pub wants_keys: Vec<WantedKey>,
    pub totals_at: Option<TimeMs>,
    /// Last context value and timestamp published per key.
    pub context: BTreeMap<String, (String, TimeMs)>,
    /// Last location coords (`None` if unavailable) and timestamp published.
    pub location: Option<(Option<(f64, f64)>, TimeMs)>,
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
    /// The intervals the tracker is still growing, as the events they will
    /// be: in the engine as unsent events (revised each tick), not yet in
    /// the store. A finished interval is recorded with the same id.
    pub open: Vec<(EventId, Body)>,
    /// How much of the open foreground interval starting at this time has
    /// been attributed as silent-browser usage, in milliseconds.
    pub silent_attributed: Option<(TimeMs, i64)>,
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
    /// See `NodeConfig::with_release_delay`.
    pub release_delay_ms: i64,
    /// Another client's heartbeat asking for stream keys arrived since the
    /// node last answered (`Node::answer_key_requests`).
    pub key_requests: bool,
    /// A `core/directory` event named an `ext` stream owner whose grant is not
    /// in the roster yet, so the node should refresh grants and keys.
    pub directory_refresh: bool,
    /// Keys this device has wrapped to a client that asked for them, so it
    /// doesn't wrap them again on every heartbeat while the ask stands.
    pub keys_answered: BTreeSet<(ClientId, StreamId, u32)>,
    /// Stream epochs already verified (or repaired) on the relay for a valid
    /// keeper, so refreshes only check newly seen epochs or new keepers.
    pub keeper_keys_verified: BTreeSet<(ClientId, StreamId, u32)>,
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
        let id = new_event_id(self.now());
        self.record_as(to, id, body, slot)
    }

    /// [`State::record`] with the id given, for an interval that was shown
    /// to the engine under that id while it grew.
    pub fn record_as(
        &mut self,
        to: To,
        id: EventId,
        body: Body,
        slot: Option<String>,
    ) -> Result<Decoded> {
        let stream = self.stream_for(to);
        let (epoch, key) = self
            .account
            .public
            .get(&stream)
            .cloned()
            .ok_or_else(|| NodeError::Internal(format!("no key to seal to {stream}")))?;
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
        // An event this one replaced through its slot before it was sent
        // will never come back stamped: drop it from the engine too.
        for replaced in self.store.record_local_event(&decoded, &envelope)? {
            self.engine.remove(&replaced);
        }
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
        // Revise, not apply: a finished interval replaces the open one the
        // engine was shown under the same id.
        self.engine.revise(event);
        let class = self.facts.streams.get(&event.stream).map(|s| s.class);
        let mut rules_changed = false;
        if let Ok(Some(core)) = CoreEvent::from_body(&event.body) {
            match core {
                CoreEvent::Mapping(mapping)
                    if class == Some(StreamClass::Rules)
                        && self.shows_mapping(&event.sender, mapping.op) =>
                {
                    self.labeler.add(
                        event.received.unwrap_or(event.body.time),
                        event.id.clone(),
                        mapping,
                    );
                    rules_changed = true;
                }
                CoreEvent::Heartbeat(heartbeat)
                    if class == Some(StreamClass::State)
                        && !heartbeat.wants_keys.is_empty()
                        && event.sender != *self.me() =>
                {
                    self.key_requests = true;
                }
                CoreEvent::Directory(directory) if class == Some(StreamClass::State) => {
                    let has_unknown_owner = directory.streams.iter().any(|entry| {
                        entry.class == StreamClass::Ext
                            && entry.owner.as_ref().is_some_and(|owner| {
                                !self
                                    .account
                                    .roster
                                    .grant_list
                                    .iter()
                                    .any(|(g, _)| &g.client == owner)
                            })
                    });
                    if has_unknown_owner {
                        self.directory_refresh = true;
                    }
                    if self.account.note_directory(&event.sender, &directory) {
                        self.refresh_facts();
                    }
                }
                CoreEvent::Rule(_)
                | CoreEvent::Retire(_)
                | CoreEvent::Cancel(_)
                | CoreEvent::Release(_)
                | CoreEvent::Attestation(_)
                | CoreEvent::UnlockRequest(_)
                    if class == Some(StreamClass::Rules) =>
                {
                    rules_changed = true;
                }
                CoreEvent::UnlockAnswer(_) if class == Some(StreamClass::Ext) => {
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
        self.facts.this_platform =
            (!self.capabilities.platform.is_empty()).then(|| self.capabilities.platform.clone());
        self.facts.release_delay_ms = self.release_delay_ms;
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
        self.refresh_releases_held();
    }

    /// Works out again which releases name a prefix of the released
    /// device's rules log that this device holds (`Facts::releases_held`).
    /// Returns whether that changed. A store error counts none as held,
    /// which is stricter.
    fn refresh_releases_held(&mut self) -> bool {
        let held = self
            .store
            .kv_get_json::<Vec<RefusedRule>>(RULES_REFUSED_KEY)
            .ok()
            .and_then(|refused| {
                ingest::releases_held(
                    &StoreHistory(&self.store),
                    &self.account.roster,
                    &refused.unwrap_or_default(),
                )
                .ok()
            })
            .unwrap_or_default();
        let changed = held != self.facts.releases_held;
        self.facts.releases_held = held;
        changed
    }

    /// Updates [`Facts::rules_missing`] for one device. Returns whether it
    /// changed.
    fn refresh_rules_missing_of(&mut self, device: &ClientId) -> bool {
        let is_device = self
            .facts
            .clients
            .get(device)
            .is_some_and(|c| c.kind == ClientKind::Device);
        // A release, or an event of a device some release names, can
        // change which releases this device holds the prefix of.
        let releases = self.refresh_releases_held();
        if !is_device || device == self.me() {
            return releases;
        }
        let missing = self.is_missing_rules(device);
        let set = &mut self.facts.rules_missing;
        let changed = if missing {
            set.insert(device.clone())
        } else {
            set.remove(device)
        };
        changed || releases
    }

    fn is_missing_rules(&self, device: &ClientId) -> bool {
        let refused: Vec<RefusedRule> = match self.store.kv_get_json(RULES_REFUSED_KEY) {
            Ok(refused) => refused.unwrap_or_default(),
            Err(_) => return true,
        };
        ingest::is_missing_rules(
            &StoreHistory(&self.store),
            &self.account.roster,
            &refused,
            device,
        ) || self.pruned_what_it_may_not(device)
            || self.unreadable_rules_senders().contains(device)
    }

    /// The events `sender` sent to the `rules` stream that a rules log
    /// counts, as this device holds them, in the order of their `seq`.
    pub fn rules_sent_by(&self, sender: &ClientId) -> Result<Vec<Logged>> {
        let refused: Vec<RefusedRule> = self
            .store
            .kv_get_json(RULES_REFUSED_KEY)?
            .unwrap_or_default();
        Ok(ingest::rules_sent_by(
            &StoreHistory(&self.store),
            &self.account.roster,
            &refused,
            sender,
        )?)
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

    /// The time to put in a stream key record this device makes: its
    /// estimate of the relay's clock, but after every revocation it knows
    /// of, so that [`State::stale_streams`] never takes a key made since a
    /// revocation for one made before it.
    pub fn key_time(&self) -> TimeMs {
        let at = self.account.roster.check_time(self.now());
        let grants = &self.account.roster.grants;
        self.account
            .clients(at)
            .keys()
            .filter_map(|client| grants.revoked_at(client))
            .map(|revoked| revoked.plus(1))
            .fold(at, TimeMs::max)
    }

    /// The streams this device seals to whose current key a removed client
    /// could hold: the record of the epoch it seals to was made no later
    /// than the revocation of a client whose grant let it read the stream.
    /// Empty if this device may not announce keys.
    pub fn stale_streams(&self) -> Result<Vec<StreamId>> {
        let now = self.now();
        let grants = &self.account.roster.grants;
        let at = self.account.roster.check_time(now);
        if !grants.grant_at(self.me(), at).is_some_and(|g| g.issue) {
            return Ok(Vec::new());
        }
        let removed: Vec<(GrantPayload, TimeMs)> = self
            .account
            .clients(now)
            .into_iter()
            .filter_map(|(client, (grant, _))| grants.revoked_at(&client).map(|at| (grant, at)))
            .collect();
        if removed.is_empty() {
            return Ok(Vec::new());
        }
        let listed = self.store.list_stream_keys(None)?;
        let mut stale = Vec::new();
        for (stream, (epoch, _)) in &self.account.public {
            // Nobody will ever seal another event to a revoked client's own
            // `detail` or `ext` stream; rotating it only grows the key table.
            if self.is_revoked_clients_stream(stream) {
                continue;
            }
            let Some(last_removed) = removed
                .iter()
                .filter(|(grant, _)| grant.allows(stream, StreamOp::Read))
                .map(|(_, at)| *at)
                .max()
            else {
                continue;
            };
            let issued = listed
                .iter()
                .find(|k| &k.stream == stream && k.epoch == *epoch)
                .and_then(|k| grants.verify_stream_key_to_read(&k.record).ok())
                .map(|record| record.issued_at);
            // A key whose record this device can't find is taken as made
            // before: rotating it costs one epoch.
            if issued.is_none_or(|issued| issued <= last_removed) {
                stale.push(stream.clone());
            }
        }
        Ok(stale)
    }

    /// Whether `stream` is a per-client stream (`detail` or `ext`) whose sole
    /// owner has been revoked. No valid client will ever append to it again.
    pub fn is_revoked_clients_stream(&self, stream: &StreamId) -> bool {
        self.facts
            .streams
            .get(stream)
            .and_then(|meta| meta.owner.as_ref())
            .is_some_and(|owner| self.account.roster.grants.revoked_at(owner).is_some())
    }

    /// The stream epochs this device dropped events of for want of a key.
    /// A store error reads as none: what it is for is only an explanation.
    pub fn unreadable(&self) -> Vec<Unreadable> {
        self.store
            .kv_get_json(UNREADABLE_KEY)
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// The stream epochs this device asks for in its heartbeat: listed, in a
    /// stream its grant lets it read, announced by a device that could
    /// (`GrantSet::verify_stream_key_to_read`), and with no key here.
    pub fn wanted_keys(&self) -> Result<Vec<WantedKey>> {
        if self.account.standalone() {
            return Ok(Vec::new());
        }
        let grants = &self.account.roster.grants;
        let Some(mine) = grants.grant_at(self.me(), self.account.roster.check_time(self.now()))
        else {
            return Ok(Vec::new());
        };
        let mut wanted: Vec<WantedKey> = self
            .store
            .list_stream_keys(None)?
            .into_iter()
            .filter(|k| {
                mine.allows(&k.stream, StreamOp::Read)
                    && !self
                        .account
                        .private
                        .contains_key(&(k.stream.clone(), k.epoch))
                    && grants
                        .verify_stream_key_to_read(&k.record)
                        .is_ok_and(|p| p.stream == k.stream && p.epoch == k.epoch)
            })
            .map(|k| WantedKey {
                stream: k.stream,
                epoch: k.epoch,
            })
            .collect();
        wanted.sort();
        Ok(wanted)
    }

    /// The devices whose `rules` events this device dropped because it has
    /// no key for the stream epoch they were sealed to. Such a device counts
    /// as missing rules: an event that can't be read isn't held.
    pub fn unreadable_rules_senders(&self) -> BTreeSet<ClientId> {
        let rules = self.account.stream(StreamClass::Rules, None);
        self.unreadable()
            .into_iter()
            .filter(|u| u.stream == rules)
            .map(|u| u.sender)
            .collect()
    }

    fn note_unreadable(&mut self, envelope: &Envelope) {
        let note = Unreadable {
            stream: envelope.stream.clone(),
            epoch: envelope.epoch,
            sender: envelope.sender.clone(),
        };
        let mut notes = self.unreadable();
        if !notes.contains(&note) {
            notes.push(note);
            // If this fails, the person is told less about why, and a
            // dropped `rules` event goes uncounted until the key arrives.
            let _ = self.store.kv_set_json(UNREADABLE_KEY, &notes);
            if envelope.stream == self.account.stream(StreamClass::Rules, None) {
                self.refresh_rules_missing();
            }
        }
    }

    /// Forgets the notes for stream epochs this device now holds a key for.
    pub fn forget_readable(&mut self) -> Result<()> {
        let notes = self.unreadable();
        let left: Vec<Unreadable> = notes
            .iter()
            .filter(|u| {
                !self
                    .account
                    .private
                    .contains_key(&(u.stream.clone(), u.epoch))
            })
            .cloned()
            .collect();
        if left.len() != notes.len() {
            self.store.kv_set_json(UNREADABLE_KEY, &left)?;
        }
        Ok(())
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
        if self
            .account
            .roster
            .grants
            .sign_key(&envelope.sender)
            .is_none()
        {
            return retry_or_drop("unknown sender");
        }
        if let Err(error) = self.account.roster.grants.verify_event(envelope, received) {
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
            if last_try {
                self.note_unreadable(envelope);
            }
            return retry_or_drop("no key for that stream epoch");
        };
        let body = match open_event(envelope, key) {
            Ok(body) => body,
            Err(CryptoError::Decrypt) => return Accept::Dropped("does not decrypt".into()),
            Err(error) => return Accept::Dropped(error.to_string()),
        };
        if self.facts.streams.get(&envelope.stream).map(|s| s.class) == Some(StreamClass::Rules) {
            let Some(grant) = self
                .account
                .roster
                .grants
                .grant_at(&envelope.sender, received)
            else {
                return Accept::Dropped("sender has no valid grant".into());
            };
            if let Err(reason) = ingest::check_rules_stream_capability(grant, &body) {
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
    /// Takes the next `seq` the loopback would give, for a test that
    /// delivers another client's event as a relay would: the relay numbers
    /// every event of the account in one sequence, and the store checks the
    /// stamps of events that arrive below the sync cursor against it.
    #[cfg(test)]
    pub fn take_loopback_seq(&mut self) -> u64 {
        let seq: u64 = self
            .store
            .kv_get_json(LOOPBACK_SEQ_KEY)
            .unwrap()
            .unwrap_or(0)
            + 1;
        self.store.kv_set_json(LOOPBACK_SEQ_KEY, &seq).unwrap();
        seq
    }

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
                        self.account.note_directory(&event.sender, &d);
                    }
                    CoreEvent::Mapping(m)
                        if class == Some(StreamClass::Rules)
                            && self.shows_mapping(&event.sender, m.op) =>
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
        for event in self.open_events() {
            self.engine.revise(&event);
        }
        Ok(())
    }

    /// The open intervals as unsent events of this device.
    pub fn open_events(&self) -> Vec<Decoded> {
        let stream = self.account.detail_stream();
        self.open
            .iter()
            .map(|(id, body)| Decoded {
                id: id.clone(),
                stream: stream.clone(),
                sender: self.me().clone(),
                seq: None,
                received: None,
                body: body.clone(),
            })
            .collect()
    }

    /// Records the intervals that were open when the node last stopped
    /// without finishing them, as they were at its last tick.
    pub fn recover_open(&mut self) -> Result<()> {
        let saved: Vec<(EventId, Body)> = self
            .store
            .kv_get_json(OPEN_INTERVALS_KEY)?
            .unwrap_or_default();
        for (id, body) in saved {
            if self.store.get_event(&id)?.is_none() {
                self.record_as(To::Detail, id, body, None)?;
            }
        }
        self.store
            .kv_set_json(OPEN_INTERVALS_KEY, &Vec::<(EventId, Body)>::new())?;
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

            // Every event in the `rules` stream counts in its sender's rules
            // log, which other devices check against what they hold, so the
            // uses of ways through recorded there are never deleted.
            let rules_stream = self.account.stream(StreamClass::Rules, None);
            for meta in deferred_attestations {
                let event = self.store.get_event(&meta.id)?;
                if event.as_ref().is_some_and(|e| e.stream == rules_stream) {
                    to_mark.push(meta.id);
                    continue;
                }
                let keep_for_proposal = event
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
        if deleted_from_store >= 100 {
            let _ = self.store.vacuum();
        }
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
                    .is_some_and(|at| self.account.roster.grants.grant_at(client, at).is_some());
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
        // The catalogue's labels only: the engine applies mappings itself,
        // on each rule's terms.
        let labels = self
            .labeler
            .own(foreground.app.as_deref(), foreground.domain.as_deref());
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
            fg.audible = obs.audible;
            fg.video = obs.video;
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

    /// Records what the tracker produced, relabelled with the account's
    /// mappings, then shows the engine the intervals still growing.
    pub fn record_tracked(&mut self, events: Vec<(TimeMs, CoreEvent)>) -> Result<()> {
        for (time, event) in events {
            let event = self.relabel(event);
            let kind = event.type_name();
            let body = event.to_body(time);
            // A finished interval keeps the id it grew under.
            let id = match self
                .open
                .iter()
                .position(|(_, open)| open.kind == kind && open.time == time)
            {
                Some(i) => self.open.remove(i).0,
                None => new_event_id(self.now()),
            };
            if let CoreEvent::Foreground(f) = &event {
                self.attribute_silent(time, f, i64::try_from(f.duration_ms).unwrap_or(0), true)?;
            }
            self.record_as(To::Detail, id, body, None)?;
        }
        self.sync_open()
    }

    /// Shows the engine the intervals the tracker is still growing, as
    /// unsent events, and saves them so a restart can record them.
    fn sync_open(&mut self) -> Result<()> {
        let mut open = Vec::new();
        for (time, event) in self.tracker.open() {
            let event = self.relabel(event);
            let kind = event.type_name();
            let id = self
                .open
                .iter()
                .find(|(_, body)| body.kind == kind && body.time == time)
                .map_or_else(|| new_event_id(self.now()), |(id, _)| id.clone());
            if let CoreEvent::Foreground(f) = &event {
                self.attribute_silent(time, f, i64::try_from(f.duration_ms).unwrap_or(0), false)?;
            }
            open.push((id, event.to_body(time)));
        }
        if open == self.open {
            return Ok(());
        }
        self.open = open;
        for event in self.open_events() {
            self.engine.revise(&event);
        }
        self.store.kv_set_json(OPEN_INTERVALS_KEY, &self.open)?;
        Ok(())
    }

    /// The tracker's event with the catalogue's labels: recorded events
    /// carry the catalogue's labels only, so that a mapping counts on each
    /// rule's terms and nowhere else (`labels.rs`).
    pub fn relabel(&self, event: CoreEvent) -> CoreEvent {
        match event {
            CoreEvent::Foreground(mut f) => {
                let labels = self.labeler.own(f.app.as_deref(), f.domain.as_deref());
                f.service = labels.service;
                f.category = labels.category;
                CoreEvent::Foreground(f)
            }
            CoreEvent::Floating(mut f) => {
                let labels = self.labeler.own(f.app.as_deref(), f.domain.as_deref());
                f.service = labels.service;
                f.category = labels.category;
                if let Some(over) = &mut f.over {
                    let labels = self
                        .labeler
                        .own(over.app.as_deref(), over.domain.as_deref());
                    over.service = labels.service;
                    over.category = labels.category;
                }
                CoreEvent::Floating(f)
            }
            CoreEvent::Session(mut session) => {
                let labels = self
                    .labeler
                    .own(session.app.as_deref(), session.domain.as_deref());
                session.service = labels.service;
                session.category = labels.category;
                if let Some(from) = &mut session.from {
                    let labels = self
                        .labeler
                        .own(from.app.as_deref(), from.domain.as_deref());
                    from.service = labels.service;
                    from.category = labels.category;
                }
                CoreEvent::Session(session)
            }
            CoreEvent::Notification(mut notification) => {
                notification.service = self.labeler.own(Some(&notification.app), None).service;
                CoreEvent::Notification(notification)
            }
            other => other,
        }
    }

    /// Attributes the part of a foreground interval in a browser with no
    /// site not yet attributed: in steps of a minute or more while it
    /// grows, and all of the rest once it is `finished`.
    fn attribute_silent(
        &mut self,
        start: TimeMs,
        f: &killjoy_model::Foreground,
        len_ms: i64,
        finished: bool,
    ) -> Result<()> {
        let Some(app) = f
            .app
            .as_ref()
            .filter(|app| f.domain.is_none() && browser::is_browser(Self::catalog(), app))
        else {
            return Ok(());
        };
        let done = match self.silent_attributed {
            Some((at, done)) if at == start => done,
            _ => 0,
        };
        let step = (len_ms - done) / TimeMs::SECOND * TimeMs::SECOND;
        if step <= 0 || (!finished && step < SILENT_STEP_MS) {
            return Ok(());
        }
        let app = app.clone();
        let seconds = u32::try_from(step / TimeMs::SECOND).unwrap_or(u32::MAX);
        self.attribute_silent_browser_usage(&app, start.plus(done), seconds)?;
        self.silent_attributed = (!finished).then_some((start, done + step));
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
                || !browser::target_reachable_via_browser(
                    &rs.rule.target,
                    browser_app,
                    &self.labeler,
                )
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
        let wanted = self.wanted_keys()?;
        self.record_core(
            To::State,
            CoreEvent::Heartbeat(Heartbeat {
                version: MODEL_VERSION,
                clock: self.clock.now(),
                platform: self.capabilities.platform.clone(),
                rules: Some(rules_log(&self.rules_sent_by(&self.me().clone())?)),
                wants_keys: wanted.clone(),
            }),
            now,
            Some("heartbeat".into()),
        )?;
        self.published.heartbeat = Some(now);
        self.published.wants_keys = wanted;
        Ok(())
    }

    /// Whether a mapping from `sender` changes the labels people see; see
    /// [`ingest::shows_mapping`].
    pub fn shows_mapping(&self, sender: &ClientId, op: MappingOp) -> bool {
        ingest::shows_mapping(&self.facts, sender, op)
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

    /// Publishes this device's contributions to shared aggregates when they
    /// matter (see [`crate::contribute::plan`]). Returns when to look again
    /// if one is held back or this device's count would reach a limit.
    pub fn publish_contributions(
        &mut self,
        contributions: Vec<Contribution>,
        rules: &[RuleState],
        now: &Now,
    ) -> Result<Option<TimeMs>> {
        let mut wake: Option<TimeMs> = None;
        let mut explained: BTreeMap<RuleId, Option<Explanation>> = BTreeMap::new();
        let open_ends = self.open_foreground_ends();
        let starting = self.starting_to_count();
        // A local limit never produces a contribution. Plan its wake here
        // too, so an uninterrupted visit ends at the threshold instead of
        // waiting for the next periodic tick. No event needs to be sent.
        if self.tracker.counting() {
            for state in rules.iter().filter(|r| r.applies_here && !r.retired) {
                let id = &state.rule.id;
                for (index, agg) in killjoy_engine::aggregates(&state.rule)
                    .into_iter()
                    .enumerate()
                {
                    if agg.scope != Scope::Local || agg.source != Source::TargetSeconds {
                        continue;
                    }
                    let Some(value) = explained
                        .entry(id.clone())
                        .or_insert_with(|| self.engine.explain(&self.facts, now, id))
                        .as_ref()
                        .and_then(|e| e.aggregates.iter().find(|a| a.index as usize == index))
                    else {
                        continue;
                    };
                    let remaining = agg.value - value.own;
                    if remaining < 0.0 || (remaining == 0.0 && agg.cmp != Cmp::Over) {
                        continue;
                    }
                    if let Some(at) = self.growing_at(id, value, now, &open_ends, starting.as_ref())
                    {
                        let due =
                            contribute::crossing(at, remaining, agg.cmp).max(now.time.plus(1));
                        wake = Some(wake.map_or(due, |w| w.min(due)));
                    }
                }
            }
        }
        for c in contributions {
            let key = (c.rule.clone(), c.aggregate);
            let sent = self.published.contributions.get(&key).copied();
            let reading = rules
                .iter()
                .find(|r| r.rule.id == c.rule)
                .and_then(|state| {
                    let aggregate =
                        *killjoy_engine::aggregates(&state.rule).get(c.aggregate as usize)?;
                    let explained = explained
                        .entry(c.rule.clone())
                        .or_insert_with(|| self.engine.explain(&self.facts, now, &c.rule))
                        .as_ref()?
                        .aggregates
                        .iter()
                        .find(|a| a.index == c.aggregate)?;
                    let growing =
                        self.growing_at(&c.rule, explained, now, &open_ends, starting.as_ref());
                    Some(contribute::Reading {
                        now: now.time,
                        window_start: c.window_start,
                        value: c.value,
                        others: explained.contributions.iter().map(|(_, v)| v).sum(),
                        limit: aggregate.value,
                        cmp: aggregate.cmp,
                        devices: self.devices_of(&state.rule.subject),
                        seconds: aggregate.source == Source::TargetSeconds,
                        growing,
                    })
                });
            let mut plan = match &reading {
                Some(reading) => contribute::plan(sent.as_ref(), reading),
                // Nothing to judge by: send a new window at once and a new
                // value at most once a minute.
                None => contribute::Plan {
                    send: sent.is_none_or(|s| {
                        s.window_start != c.window_start
                            || (s.value != c.value
                                && now.time.since(s.at) >= contribute::MAX_WAIT_MS)
                    }),
                    wake: None,
                },
            };
            if plan.send {
                let slot = format!("contribution/{}/{}", c.rule, c.aggregate);
                let sent = contribute::Sent {
                    window_start: c.window_start,
                    value: c.value,
                    at: now.time,
                };
                self.record_core(To::State, CoreEvent::Contribution(c), now.time, Some(slot))?;
                self.published.contributions.insert(key, sent);
                // What comes next, now that this has gone.
                if let Some(reading) = &reading {
                    plan = contribute::plan(Some(&sent), reading);
                }
            }
            if let Some(at) = plan.wake {
                wake = Some(wake.map_or(at, |w| w.min(at)));
            }
        }
        Ok(wake)
    }

    fn growing_at(
        &self,
        rule: &RuleId,
        explained: &killjoy_engine::ExplainedAggregate,
        now: &Now,
        open_ends: &BTreeMap<EventId, TimeMs>,
        starting: Option<&(TimeMs, Activity)>,
    ) -> Option<TimeMs> {
        if !self.tracker.counting() {
            return None;
        }
        // Still counting if a piece it counts is the interval
        // the tracker is growing, up to its end; or if that
        // interval has only just started (it has no length to
        // count yet) on something the rule counts, while the
        // person is there or it plays sound.
        explained
            .counted
            .iter()
            .filter(|piece| open_ends.get(&piece.event) == Some(&piece.end))
            .map(|piece| piece.end)
            .max()
            .or_else(|| {
                let (at, activity) = starting?;
                self.engine
                    .rule_matches_activity(
                        &self.facts,
                        now,
                        rule,
                        &self.facts.this_device,
                        activity,
                    )
                    .then_some(*at)
            })
    }

    /// The ends of the foreground and mini viewer intervals the tracker is
    /// still growing, by the ids the engine knows them under.
    fn open_foreground_ends(&self) -> BTreeMap<EventId, TimeMs> {
        self.open
            .iter()
            .filter_map(|(id, body)| {
                let duration_ms = match CoreEvent::from_body(body) {
                    Ok(Some(CoreEvent::Foreground(f))) => f.duration_ms,
                    Ok(Some(CoreEvent::Floating(f))) => f.duration_ms,
                    _ => return None,
                };
                let length = i64::try_from(duration_ms).unwrap_or(i64::MAX / 4);
                Some((id.clone(), body.time.plus(length)))
            })
            .collect()
    }

    /// The foreground interval the tracker has only just started, if its
    /// time will count as use: when it started and what is in front.
    fn starting_to_count(&self) -> Option<(TimeMs, Activity)> {
        let (at, front) = self.tracker.starting()?;
        Some((at, self.activity(front)))
    }

    /// How many real (non-keeper) devices of `person` hold a grant now: the
    /// devices that may be counting toward a shared limit about them.
    fn devices_of(&self, person: &PersonId) -> usize {
        self.facts
            .clients
            .values()
            .filter(|c| {
                c.kind == ClientKind::Device
                    && !c.keeper
                    && &c.person == person
                    && c.rules_at(None).is_some()
            })
            .count()
            .max(1)
    }

    /// This device's totals for its current day (from 04:00 in its zone) by
    /// category and by service, publishing those that changed.
    pub fn publish_totals(&mut self) -> Result<()> {
        let now = self.now();
        let calendar = RuleTime {
            zone: Zone::Device,
            day_resets: 4 * 60,
        };
        let start = killjoy_engine::day_start(&calendar, &self.zone, now)?;
        let day = local_date(&self.zone, start);
        let mut sums: BTreeMap<(bool, String), i64> = BTreeMap::new();
        let history = StoreHistory(&self.store);
        for used in self
            .reader(&history)
            .used_in(start, now.max(start), false)?
        {
            if &used.device != self.me() {
                continue;
            }
            // A mini viewer over something with the same label adds
            // nothing: that label already counts the time.
            if let Some(category) = used.usage.category.clone() {
                if used.counts_under(|usage| usage.category.clone()) {
                    *sums.entry((true, category)).or_default() += used.ms();
                }
            }
            if let Some(service) = used.usage.service.clone() {
                if used.counts_under(|usage| usage.service.clone()) {
                    *sums.entry((false, service)).or_default() += used.ms();
                }
            }
        }
        for ((is_category, label), ms) in sums {
            let seconds = u32::try_from(ms / TimeMs::SECOND).unwrap_or(u32::MAX);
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
    pub fn rule_names(&self) -> BTreeMap<killjoy_model::RuleId, String> {
        self.engine
            .rules(&self.facts, &self.engine_now())
            .into_iter()
            .map(|r| (r.rule.id, r.rule.name))
            .collect()
    }

    /// When the block `rule` is expected to stop being in force; see
    /// [`killjoy_view::block_ends`].
    pub fn block_ends(
        &self,
        rule: &killjoy_model::RuleId,
        facts: &Facts,
        now: &Now,
    ) -> Option<TimeMs> {
        killjoy_view::block_ends(&self.engine, rule, facts, now)
    }

    /// The local API's read views over this device's store.
    pub fn reader<'a>(&'a self, history: &'a StoreHistory<'a>) -> Reader<'a> {
        Reader {
            history,
            roster: &self.account.roster,
            facts: &self.facts,
            labeler: &self.labeler,
            zone: &self.zone,
            name: &self.account.settings.device_name,
            open: self.open_events(),
        }
    }

    /// Whether this device has blocks that can still apply (live, scheduled,
    /// or waiting to retire). Already-expired one-off blocks (`Between` with
    /// `to <= now`) can never take effect again and do not block moving onto
    /// an account.
    pub fn has_unretired_blocks(&self) -> bool {
        let now = self.engine_now();
        self.engine.rules(&self.facts, &now).iter().any(|r| {
            r.rule.kind == killjoy_model::RuleKind::Block
                && !r.retired
                && (r.unreadable || one_off_end(&r.rule.when).is_none_or(|to| to > now.time))
        })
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

/// The store as the views read it.
pub(crate) struct StoreHistory<'a>(pub &'a Store);

impl History for StoreHistory<'_> {
    fn query(&self, query: &Query) -> std::result::Result<Vec<Decoded>, ViewError> {
        let mut store_query = EventQuery::new().kinds(query.kinds.iter().cloned());
        if let Some(from) = query.from {
            store_query = store_query.from(from);
        }
        if let Some(to) = query.to {
            store_query = store_query.to(to);
        }
        if let Some(sender) = &query.sender {
            store_query = store_query.sender(sender.clone());
        }
        if let Some(stream) = &query.stream {
            store_query = store_query.stream(stream.clone());
        }
        if query.newest_first {
            store_query = store_query.newest_first();
        }
        self.0
            .query_events(&store_query)
            .map_err(|error| ViewError::History(error.to_string()))
    }

    fn get(&self, id: &EventId) -> std::result::Result<Option<Decoded>, ViewError> {
        self.0
            .get_event(id)
            .map_err(|error| ViewError::History(error.to_string()))
    }
}
