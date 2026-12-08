//! Dropping the events that can no longer change an answer.
//!
//! "Retention" in `docs/engine.md` states the rules; this file applies them.
//! The promise is about every later call with a time no earlier than the
//! prune: `evaluate`, `decide` and `rules` answer as they would have without
//! it. It holds for the rules held when pruning, and for a rule that arrives
//! later as long as it reads no further back than [`Retention::keep_ms`].

use std::collections::{BTreeMap, BTreeSet};

use killjoy_model::{ClientId, EventId, RuleId, Source, StreamId, TimeMs, Window};

use crate::eval::{aggregates, Env, Waker};
use crate::store::{end_of, Parsed, Stored};
use crate::{Derived, Engine, Facts, Now};

/// How much recent history [`Engine::prune`] keeps whatever the rules say.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retention {
    /// Events received within this long before the prune are kept, and so is
    /// this device's usage that ended within it. A rule added later is
    /// evaluated exactly if its windows reach no further back. A retired
    /// rule's windows are also kept for this long after it retires. The
    /// default is nine days, which covers every hour, day and week window.
    pub keep_ms: u64,
}

impl Default for Retention {
    fn default() -> Self {
        Self {
            keep_ms: 9 * TimeMs::DAY as u64,
        }
    }
}

/// What a prune did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Pruned {
    /// The ids of the events dropped, in order. The engine no longer needs
    /// them; whoever keeps them for other reasons still may.
    pub dropped: Vec<EventId>,
    /// How many events the engine still holds.
    pub kept: usize,
}

// The longest a calendar window can be. Days and weeks get slack for
// daylight-saving changes and for zones that have skipped a calendar day.
const HOUR_REACH: i64 = 2 * TimeMs::HOUR;
const DAY_REACH: i64 = 50 * TimeMs::HOUR;
const WEEK_REACH: i64 = 8 * TimeMs::DAY + 2 * TimeMs::HOUR;

/// Core types the relay keeps only the latest of per slot. Recent ones are
/// not kept for their own sake.
const REPLACED: [&str; 7] = [
    "core/heartbeat",
    "core/contribution",
    "core/capabilities",
    "core/total",
    "core/snapshot",
    "core/directory",
    "core/location",
];

/// How far back something has to be kept.
#[derive(Debug, Clone, Copy, Default)]
struct Reach {
    ms: i64,
    /// Back to this device's latest unlock.
    session: bool,
}

impl Reach {
    fn add(&mut self, window: Window) {
        let ms = match window {
            Window::Hour => HOUR_REACH,
            Window::Day => DAY_REACH,
            Window::Week => WEEK_REACH,
            Window::RollingMs(length) => i64::try_from(length).unwrap_or(i64::MAX),
            Window::Session => {
                self.session = true;
                0
            }
        };
        self.ms = self.ms.max(ms);
    }

    /// The earliest time still needed.
    fn cut(self, now: TimeMs, session_start: TimeMs) -> TimeMs {
        let cut = now.minus(self.ms);
        if self.session {
            cut.min(session_start)
        } else {
            cut
        }
    }
}

impl Engine {
    /// Drops every event that can no longer change an answer and says which.
    ///
    /// Later calls must not use a time earlier than `now.time`. The result
    /// lists what was dropped so the caller can stop feeding those events
    /// back in (after a restart, say). A [`Engine::snapshot`] taken afterwards
    /// carries only what was kept.
    pub fn prune(&mut self, facts: &Facts, now: &Now, retention: &Retention) -> Pruned {
        let keep = i64::try_from(retention.keep_ms).unwrap_or(i64::MAX);
        let time = now.time;
        let me = &facts.this_device;

        // What the rules read: this device's own usage and opens, and event
        // types named by `events` sources.
        let derived = Derived::sync(self.derived.get_mut(), &self.events, facts, &now.zone);
        let env = Env {
            facts,
            ix: &derived.ix,
            events: &self.events,
            now: time,
            last_heard: now.last_heard,
        };
        // Rules whose retirement took effect at least `keep` ago read nothing.
        let w = Waker::new(time);
        let settled: BTreeSet<&EventId> = derived
            .winners(time)
            .into_iter()
            .map(|i| &derived.slots[i].entry)
            .filter(|r| {
                env.retired_at(r, &w)
                    .is_some_and(|at| at.plus(keep) <= time)
            })
            .map(|r| &r.event)
            .collect();
        let mut own = Reach {
            ms: keep,
            session: false,
        };
        let mut kinds: BTreeMap<&str, Reach> = BTreeMap::new();
        let mut buyouts: Vec<&killjoy_model::RetireEvent> = Vec::new();
        for e in self.events.values() {
            let Parsed::Rule(Some(read)) = &e.parsed else {
                continue;
            };
            // Keep any event matching a held rule's buyout clause forever so
            // pruning never un-retires a bought-out rule.
            if let Some(ev) = &read.rule.retire.or_event {
                buyouts.push(ev);
            }
            if read.unreadable || settled.contains(&e.id) {
                continue;
            }
            for aggregate in aggregates(&read.rule) {
                match &aggregate.source {
                    Source::Events { kind, .. } => {
                        kinds.entry(kind).or_default().add(aggregate.window);
                    }
                    _ => own.add(aggregate.window),
                }
            }
        }
        let unlocks = &derived.ix.unlocks;
        let session_start = unlocks
            .range(..(time.plus(1), crate::index::first_id()))
            .next_back()
            .map_or(TimeMs(i64::MIN), |(t, _)| *t);
        let own_cut = own.cut(time, session_start);
        let recent = time.minus(keep);

        // The latest of each thing only the latest of matters.
        let mut latest = Latest::default();
        for e in self.events.values() {
            latest.see(e, time);
        }

        // Foreground intervals stand for usage only together with the
        // presence intervals that overlap them, so those stay as long as any
        // kept foreground interval reaches them. Similarly, any kept
        // `core/unlock_answer` referencing a request pins both that request
        // and every other answer to the same request (so an earlier decline
        // is never dropped while a later grant for the same request stays).
        let mut presence_cut = own_cut;
        let keeps_base = |e: &Stored, presence_cut: TimeMs| -> bool {
            let Some(received) = e.received else {
                // Not sent yet: the stamped copy will replace it.
                return true;
            };
            let kind = e.body.kind.as_str();
            if buyouts.iter().any(|ev| {
                ev.kind == kind
                    && ev.from == e.sender
                    && ev
                        .matching
                        .iter()
                        .all(|(k, v)| e.body.data.get(k).and_then(|val| val.as_str()) == Some(v))
            }) {
                return true;
            }
            if kinds
                .get(kind)
                .is_some_and(|reach| received >= reach.cut(time, session_start))
            {
                return true;
            }
            if received >= recent && !REPLACED.contains(&kind) {
                return true;
            }
            match &e.parsed {
                Parsed::Rule(_)
                | Parsed::Retire(_)
                | Parsed::Cancel(_)
                | Parsed::Release(_)
                | Parsed::Mapping(_)
                | Parsed::Place(_)
                | Parsed::Approval { .. }
                | Parsed::Accept { .. } => true,
                Parsed::UnlockRequest(req) => req.expires_at > time,
                Parsed::Usage { seconds, .. } => {
                    let end = e.body.time.plus(i64::from(*seconds) * TimeMs::SECOND);
                    &e.sender == me && end >= own_cut
                }
                Parsed::Foreground { duration_ms, .. } => {
                    &e.sender == me
                        && (end_of(e.body.time, *duration_ms) >= own_cut || latest.holds(e))
                }
                Parsed::Floating { duration_ms, .. } => {
                    &e.sender == me && end_of(e.body.time, *duration_ms) >= own_cut
                }
                Parsed::Presence { duration_ms, .. } => {
                    &e.sender == me
                        && (end_of(e.body.time, *duration_ms) > presence_cut || latest.holds(e))
                }
                Parsed::Open { .. } => &e.sender == me && e.body.time >= own_cut,
                _ => latest.holds(e),
            }
        };
        let mut pinned_requests: BTreeSet<&EventId> = BTreeSet::new();
        for e in self.events.values() {
            if matches!(
                e.parsed,
                Parsed::Foreground { .. } | Parsed::Floating { .. }
            ) && keeps_base(e, own_cut)
            {
                presence_cut = presence_cut.min(e.body.time);
            }
            if let Parsed::UnlockAnswer(ans) = &e.parsed {
                if keeps_base(e, own_cut) {
                    if let Some(req_id) = &ans.request {
                        pinned_requests.insert(req_id);
                    }
                }
            }
        }
        let keeps = |e: &Stored, presence_cut: TimeMs| -> bool {
            if keeps_base(e, presence_cut) {
                return true;
            }
            match &e.parsed {
                Parsed::UnlockRequest(_) => pinned_requests.contains(&e.id),
                Parsed::UnlockAnswer(ans) => ans
                    .request
                    .as_ref()
                    .is_some_and(|req_id| pinned_requests.contains(req_id)),
                _ => false,
            }
        };
        let dropped: Vec<EventId> = self
            .events
            .values()
            .filter(|e| !keeps(e, presence_cut))
            .map(|e| e.id.clone())
            .collect();
        for id in &dropped {
            self.events.remove(id);
        }
        if !dropped.is_empty() {
            // Worked out again from what is left, at the next call.
            *self.derived.get_mut() = None;
        }
        Pruned {
            dropped,
            kept: self.events.len(),
        }
    }
}

/// Who sent an event and where.
type Origin = (ClientId, StreamId);

/// The newest of each kind of event of which only the newest can matter,
/// per sender and stream so that no later change of facts picks a different
/// one.
#[derive(Default)]
struct Latest {
    heartbeats: BTreeMap<Origin, (TimeMs, EventId)>,
    locations: BTreeMap<Origin, (TimeMs, EventId)>,
    contributions: BTreeMap<(Origin, RuleId, u32), (TimeMs, EventId)>,
    /// By the event's own time.
    context: BTreeMap<(Origin, String), (TimeMs, EventId)>,
    /// By the event's own time: they hold the latest `audible` and
    /// `presence` context values.
    foreground: BTreeMap<Origin, (TimeMs, EventId)>,
    presence: BTreeMap<Origin, (TimeMs, EventId)>,
    /// By the event's own time, among those no later than now.
    unlocks: BTreeMap<Origin, TimeMs>,
    /// By `received`, among those no later than now.
    exits: BTreeMap<(Origin, RuleId), TimeMs>,
}

impl Latest {
    fn see(&mut self, e: &Stored, now: TimeMs) {
        fn newest<K: Ord, V: Ord>(map: &mut BTreeMap<K, V>, key: K, value: V) {
            match map.get_mut(&key) {
                Some(known) if *known >= value => {}
                Some(known) => *known = value,
                None => {
                    map.insert(key, value);
                }
            }
        }
        let Some(received) = e.received else {
            return;
        };
        let source = || (e.sender.clone(), e.stream.clone());
        let order = (received, e.id.clone());
        match &e.parsed {
            Parsed::Heartbeat { .. } => newest(&mut self.heartbeats, source(), order),
            Parsed::Location(_) => newest(&mut self.locations, source(), order),
            Parsed::Contribution(c) => newest(
                &mut self.contributions,
                (source(), c.rule.clone(), c.aggregate),
                order,
            ),
            Parsed::Context(c) => newest(
                &mut self.context,
                (source(), c.key.clone()),
                (e.body.time, e.id.clone()),
            ),
            Parsed::Foreground { .. } => {
                newest(&mut self.foreground, source(), (e.body.time, e.id.clone()))
            }
            Parsed::Presence { .. } => {
                newest(&mut self.presence, source(), (e.body.time, e.id.clone()));
            }
            Parsed::Unlock if e.body.time <= now => {
                newest(&mut self.unlocks, source(), e.body.time);
            }
            Parsed::ExitReceipt { rule: Some(rule) } if received <= now => {
                newest(&mut self.exits, (source(), rule.clone()), received);
            }
            _ => {}
        }
    }

    /// Whether `e` is the newest of its kind, or newer than the newest that
    /// has already happened.
    fn holds(&self, e: &Stored) -> bool {
        let Some(received) = e.received else {
            return true;
        };
        let source = || (e.sender.clone(), e.stream.clone());
        match &e.parsed {
            Parsed::Heartbeat { .. } => self
                .heartbeats
                .get(&source())
                .is_some_and(|(_, id)| id == &e.id),
            Parsed::Location(_) => self
                .locations
                .get(&source())
                .is_some_and(|(_, id)| id == &e.id),
            Parsed::Contribution(c) => self
                .contributions
                .get(&(source(), c.rule.clone(), c.aggregate))
                .is_some_and(|(_, id)| id == &e.id),
            Parsed::Context(c) => self
                .context
                .get(&(source(), c.key.clone()))
                .is_some_and(|(_, id)| id == &e.id),
            Parsed::Foreground { .. } => self
                .foreground
                .get(&source())
                .is_some_and(|(_, id)| id == &e.id),
            Parsed::Presence { .. } => self
                .presence
                .get(&source())
                .is_some_and(|(_, id)| id == &e.id),
            Parsed::Unlock => self
                .unlocks
                .get(&source())
                .is_none_or(|latest| e.body.time >= *latest),
            Parsed::ExitReceipt { rule: Some(rule) } => self
                .exits
                .get(&(source(), rule.clone()))
                .is_none_or(|latest| received >= *latest),
            _ => false,
        }
    }
}
