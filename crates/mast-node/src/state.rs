//! The node's state behind its lock, and everything done to it that doesn't
//! wait on the network or the platform.

use std::collections::BTreeMap;
use std::sync::Arc;

use mast_api::{StoredEvent, WatchMessage};
use mast_catalog::Catalog;
use mast_crypto::{new_event_id, open_event, seal_event, CryptoError};
use mast_engine::{Activity, Engine, Facts, Now};
use mast_model::{
    Body, Capabilities, ClientId, Contribution, CoreEvent, Decoded, Envelope, Heartbeat, RuleTime,
    StreamClass, StreamId, TimeMs, Total, Zone, MODEL_VERSION,
};
use mast_store::{DeliveredEvent, EventQuery, RejectedEvent, Store};
use tokio::sync::{broadcast, Notify};

use crate::account::Account;
use crate::clock::{Clock, TimeKeeper};
use crate::error::{NodeError, Result};
use crate::labels::Labeler;
use crate::tracker::{Foreground, Tracker};

const EXIT_MEMORY_KEY: &str = "node/exit_memory";
pub(crate) const OFFSET_KEY: &str = "node/clock_offset";
pub(crate) const HIGH_WATER_KEY: &str = "node/clock_high_water";
const LOOPBACK_SEQ_KEY: &str = "node/loopback_seq";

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
    pub relay_error: Option<String>,
    pub dropped: u64,
    pub published: Published,
    /// What is in front, labelled by the platform, and a number that changes
    /// each time something else comes to the front.
    pub foreground: Option<Foreground>,
    pub foreground_instance: u64,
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

    pub fn engine_now(&self) -> Now {
        let now = self.now();
        Now {
            time: now,
            zone: self.zone.clone(),
            // A standalone device's loopback always answers.
            last_heard: if self.account.standalone() {
                Some(now)
            } else {
                self.last_heard
            },
        }
    }

    pub fn me(&self) -> &ClientId {
        self.account.me()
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
                CoreEvent::Mapping(mapping) if class == Some(StreamClass::Rules) => {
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
                    CoreEvent::Mapping(m) if class == Some(StreamClass::Rules) => {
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

    /// Records what the tracker produced, relabelled with the account's mappings.
    pub fn record_tracked(&mut self, events: Vec<(TimeMs, CoreEvent)>) -> Result<()> {
        for (time, event) in events {
            let event = match event {
                CoreEvent::Usage(mut usage) => {
                    let labels = self
                        .labeler
                        .labels(usage.app.as_deref(), usage.domain.as_deref());
                    usage.service = labels.service;
                    usage.category = labels.category;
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
        }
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
            }),
            now,
            Some("heartbeat".into()),
        )?;
        self.published.heartbeat = Some(now);
        Ok(())
    }

    pub fn publish_capabilities(&mut self) -> Result<()> {
        let now = self.now();
        self.record_core(
            To::State,
            CoreEvent::Capabilities(self.capabilities.clone()),
            now,
            Some("capabilities".into()),
        )?;
        let directory = self.account.directory();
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

    /// Whether this device has blocks, live or waiting to retire. A
    /// standalone device with any can't be moved onto an account, because its
    /// rules would be left behind.
    pub fn has_unretired_blocks(&self) -> bool {
        self.engine
            .rules(&self.facts, &self.engine_now())
            .iter()
            .any(|r| r.rule.kind == mast_model::RuleKind::Block && !r.retired)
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
