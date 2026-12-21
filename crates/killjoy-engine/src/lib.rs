//! Killjoy rule evaluation.
//!
//! The engine is pure: decoded events and the current time go in, decisions
//! come out. It has no I/O, clock, randomness or threads, so every device
//! reaches the same answer from the same events. `docs/engine.md` records how
//! it reads the parts of `docs/spec.md` that leave room for choice.
//!
//! A device node uses it like this:
//!
//! 1. [`Engine::apply`] every verified, decrypted event, in any order, as
//!    often as it likes, including events it made itself and hasn't sent.
//! 2. [`Engine::evaluate`] for the blocks in force, the contributions and
//!    exit receipts to publish, and when to evaluate again.
//! 3. [`Engine::decide`] whenever the platform asks about one activity.
//! 4. [`Engine::prune`] now and then, to drop the events that can no longer
//!    change an answer.
//!
//! Answers depend only on the set of events held, the facts and the time.
//! Between calls the engine keeps an index of the events that count and each
//! rule's state, so a call costs what the rules and the events inside their
//! windows cost, not the whole history. None of that is visible from outside.

mod eval;
mod facts;
mod index;
mod prune;
#[cfg(feature = "reference")]
pub mod reference;
mod store;
pub mod templates;
mod time;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};

use killjoy_model::{
    Body, ClientId, Contribution, Decoded, EventId, Matcher, RuleId, RuleKind, StreamId, Target,
    TimeMs,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use eval::aggregates;
pub use facts::missing_rule_id;
pub use facts::{
    ActiveBlock, Activity, ClientFacts, Counted, Decision, Evaluation, ExplainedAggregate,
    Explanation, Facts, Now, Restriction, RuleState, RulesFrom, StreamFacts,
};
pub use prune::{Pruned, Retention};
pub use time::{day_start, interval_phase, on_its_day, schedule_holds, week_start, IntervalPhase};

use eval::{Act, Bound, Deps, Env, Frame, RuleCache, RuleEntry, View, Waker};
use index::{Cand, Consent, Dirty, Index};
use store::{plain_block, Stored};

/// The version of the snapshot format [`Engine::snapshot`] writes.
pub const SNAPSHOT_VERSION: u32 = 1;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum EngineError {
    #[error("unknown time zone {0:?}")]
    UnknownZone(String),
    #[error("malformed engine snapshot: {0}")]
    Snapshot(String),
}

/// The events the engine knows, plus one piece of memory: when it last saw
/// each rule's exit condition false (see [`Evaluation::exits_used`]).
#[derive(Debug, Clone, Default)]
pub struct Engine {
    events: BTreeMap<EventId, Stored>,
    exit_closed_seen: BTreeMap<RuleId, TimeMs>,
    /// What was worked out from `events` for the facts last given. It can be
    /// thrown away at any time without changing an answer.
    derived: Kept,
}

/// The derived state, behind a lock so [`Engine::decide`] and
/// [`Engine::rules`] can fill it in through `&self`.
#[derive(Debug, Default)]
struct Kept(Mutex<Option<Derived>>);

impl Clone for Kept {
    /// A copy of an engine works its derived state out again.
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Kept {
    fn lock(&self) -> MutexGuard<'_, Option<Derived>> {
        self.0.lock().unwrap_or_else(|poisoned| {
            // A panic part-way through an update: start again from the events.
            let mut guard = poisoned.into_inner();
            *guard = None;
            guard
        })
    }

    fn get_mut(&mut self) -> &mut Option<Derived> {
        self.0.get_mut().unwrap_or_else(|poisoned| {
            let derived = poisoned.into_inner();
            *derived = None;
            derived
        })
    }
}

/// The index for one set of facts, and the rules that count in one device zone.
#[derive(Debug)]
struct Derived {
    ix: Index,
    zone: String,
    slots: Vec<Slot>,
    /// Per rule id, in order: the slots of the events that claim it.
    by_rule: Vec<Vec<usize>>,
    /// Rule events waiting for their subject's acceptance, by rule id and
    /// then event id. They count nowhere and claim no rule id.
    awaiting: Vec<RuleEntry>,
}

#[derive(Debug)]
struct Slot {
    entry: RuleEntry,
    cache: RuleCache,
}

impl Derived {
    /// Brings the derived state in line with the events, the facts and the
    /// device's zone.
    fn sync<'d>(
        kept: &'d mut Option<Self>,
        events: &BTreeMap<EventId, Stored>,
        facts: &Facts,
        zone: &str,
    ) -> &'d mut Self {
        let current = kept.take().filter(|derived| derived.ix.facts == *facts);
        let derived = kept.insert(current.unwrap_or_else(|| Self {
            ix: Index::build(events.values(), facts),
            zone: zone.to_owned(),
            slots: Vec::new(),
            by_rule: Vec::new(),
            awaiting: Vec::new(),
        }));
        if derived.ix.dirty.all || derived.zone != zone {
            derived.rebuild_rules(events, zone);
        } else {
            derived.touch();
        }
        derived
    }

    /// Reads the rules again after a change to the rules stream, the
    /// approvals or the device's zone. Everything kept per rule goes.
    fn rebuild_rules(&mut self, events: &BTreeMap<EventId, Stored>, zone: &str) {
        let device_zone = time::parse_zone(zone);
        self.zone = zone.to_owned();
        self.ix.mappings.refresh();
        self.ix.places.refresh();
        self.slots.clear();
        self.by_rule.clear();
        self.awaiting.clear();
        for cands in self.ix.cands.values() {
            let mut group = Vec::new();
            let mut awaiting = Vec::new();
            for cand in cands {
                let consent = self.ix.consent(cand);
                let Some(entry) = rule_entry(cand, consent, device_zone) else {
                    continue;
                };
                if consent == Consent::Awaiting {
                    awaiting.push(entry);
                    continue;
                }
                group.push(self.slots.len());
                self.slots.push(Slot {
                    entry,
                    cache: RuleCache::default(),
                });
            }
            // Rules waiting for acceptance are listed only while nothing
            // that counts holds their id.
            if group.is_empty() {
                awaiting.sort_by(|a, b| a.event.cmp(&b.event));
                self.awaiting.extend(awaiting);
            } else {
                self.by_rule.push(group);
            }
        }
        for entry in self
            .slots
            .iter()
            .map(|slot| &slot.entry)
            .chain(self.awaiting.iter())
        {
            for kind in &entry.deps.kinds {
                self.ix.watch_kind(kind, events.values());
            }
        }
        self.ix.dirty = Dirty::default();
    }

    /// Forgets the state of the rules that events applied since the last
    /// call matter to.
    fn touch(&mut self) {
        let dirty = std::mem::take(&mut self.ix.dirty);
        for slot in &mut self.slots {
            let deps = &slot.entry.deps;
            if (dirty.target && deps.target)
                || (dirty.context && deps.context)
                || (dirty.heartbeats && deps.heartbeats)
                || dirty.rules.contains(&slot.entry.rule.id)
                || deps.kinds.iter().any(|kind| dirty.kinds.contains(kind))
            {
                slot.cache.touch();
            }
        }
    }

    /// The slot of each rule that counts, ordered by rule id. Rule ids are
    /// unique; if several events claim one, the first to arrive wins.
    fn winners(&self, now: TimeMs) -> Vec<usize> {
        let order = |slot: &usize| {
            let entry = &self.slots[*slot].entry;
            (entry.received_at(now), &entry.event)
        };
        self.by_rule
            .iter()
            .filter_map(|group| group.iter().copied().min_by(|a, b| order(a).cmp(&order(b))))
            .collect()
    }

    /// An unsent rule counts as received now, so which event wins a
    /// contested rule id changes as the clock passes the others' times.
    fn note_contested_ids(&self, w: &Waker) {
        for group in self.by_rule.iter().filter(|group| group.len() > 1) {
            let received = || group.iter().map(|slot| self.slots[*slot].entry.received);
            if received().any(|received| received.is_none()) {
                for t in received().flatten() {
                    w.note(t);
                    w.note(t.plus(1));
                }
            }
        }
    }

    /// Earliest time any contested rule id (with an unsent candidate) could
    /// flip winners, and the rule ids that have both unsent and stamped claims.
    fn contested(&self, now: TimeMs) -> (Bound, BTreeSet<RuleId>) {
        let mut bound = Bound::Never;
        let mut unsent_contested = BTreeSet::new();
        for group in self.by_rule.iter().filter(|group| group.len() > 1) {
            let has_unsent = group
                .iter()
                .any(|&slot| self.slots[slot].entry.received.is_none());
            if !has_unsent {
                continue;
            }
            let mut any_stamped = false;
            for &slot in group {
                if let Some(t) = self.slots[slot].entry.received {
                    any_stamped = true;
                    if t > now {
                        bound = bound.min(Bound::Until(t));
                    } else if t == now {
                        bound = Bound::AnyMoment;
                    }
                }
            }
            if any_stamped {
                unsent_contested.insert(self.slots[group[0]].entry.rule.id.clone());
            }
        }
        (bound, unsent_contested)
    }
}

/// The rule a `core/rule` event stands for in this device's zone, if any.
fn rule_entry(
    cand: &Cand,
    consent: Consent,
    device_zone: Option<chrono_tz::Tz>,
) -> Option<RuleEntry> {
    let mut rule = cand.read.rule.clone();
    let mut unreadable = cand.read.unreadable;
    let mut zone = chrono_tz::Tz::UTC;
    if !unreadable {
        match time::rule_zone(&rule.time, device_zone) {
            Some(resolved) => zone = resolved,
            // An allow we can't place in time would only loosen things.
            None if rule.kind == RuleKind::Allow => return None,
            // A zone we can't resolve fails closed like an unreadable rule.
            None => {
                unreadable = true;
                rule = plain_block(rule);
            }
        }
    }
    Some(RuleEntry {
        deps: Deps::of(&rule, unreadable),
        rule,
        event: cand.event.clone(),
        received: consent.counts_from(cand.received),
        unreadable,
        retirable: cand.read.retirable,
        zone,
        consent,
    })
}

impl Engine {
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds an event. Returns whether anything changed: applying an event
    /// again does nothing, except that a copy with a `received` time replaces
    /// an unsent one.
    pub fn apply(&mut self, event: &Decoded) -> bool {
        if let Some(known) = self.events.get(&event.id) {
            if known.received.is_some() || event.received.is_none() {
                return false;
            }
        }
        let stored = Stored::of(event);
        if let Some(derived) = self.derived.get_mut() {
            derived.ix.update(self.events.get(&event.id), Some(&stored));
        }
        self.events.insert(event.id.clone(), stored);
        true
    }

    /// Replaces an event this device hasn't sent with a newer version of
    /// it, or adds it. This is how the node grows the foreground and presence
    /// intervals it is still observing: each is an unsent event that gets
    /// longer until it is finished and sent. An event the relay has stamped
    /// can't be revised, and a stamped copy is applied as by
    /// [`Engine::apply`].
    pub fn revise(&mut self, event: &Decoded) -> bool {
        if event.received.is_some() {
            return self.apply(event);
        }
        if let Some(known) = self.events.get(&event.id) {
            if known.received.is_some() || known.body == event.body {
                return false;
            }
        }
        let stored = Stored::of(event);
        if let Some(derived) = self.derived.get_mut() {
            derived.ix.update(self.events.get(&event.id), Some(&stored));
        }
        self.events.insert(event.id.clone(), stored);
        true
    }

    /// Drops an event, such as one of this device's unsent events that a
    /// newer event in the same slot replaced before it was sent: the stamped
    /// copy that would otherwise replace it will never come. Returns whether
    /// the engine held it.
    pub fn remove(&mut self, id: &EventId) -> bool {
        let Some(old) = self.events.remove(id) else {
            return false;
        };
        if let Some(derived) = self.derived.get_mut() {
            derived.ix.update(Some(&old), None);
        }
        true
    }

    /// The number of events held.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    /// Works out what is in force now. Also remembers which exit conditions
    /// it saw closed, which is why it takes `&mut self`.
    pub fn evaluate(&mut self, facts: &Facts, now: &Now) -> Evaluation {
        let derived = Derived::sync(self.derived.get_mut(), &self.events, facts, &now.zone);
        let winners = derived.winners(now.time);
        let w = Waker::new(now.time);
        derived.note_contested_ids(&w);
        let (contested_bound, unsent_contested) = derived.contested(now.time);
        let Derived { ix, slots, .. } = derived;
        let env = Env {
            facts,
            ix,
            events: &self.events,
            now: now.time,
            last_heard: now.last_heard,
        };
        let mut out = Evaluation::default();
        let mut closed_seen = Vec::new();
        // The rules that cover this device's person, and whether each is live.
        let mut here: Vec<(usize, bool)> = Vec::new();
        // Active blocks' slot indices and `when_bound`, filled in after all
        // frames (including allows) have been evaluated.
        let mut active_blocks: Vec<(usize, Bound)> = Vec::new();
        // Unretired allows covering this device's person (including future-stamped).
        let mut unretired_allows: Vec<usize> = Vec::new();
        for i in winners {
            let Slot { entry: r, cache } = &mut slots[i];
            if !env.applies_here(r) {
                continue;
            }
            let frame = env.frame(r, cache);
            w.note_opt(frame.next_change(&env));
            here.push((i, frame.live));
            if r.rule.kind == RuleKind::Allow && frame.retired_at.is_none_or(|at| now.time < at) {
                unretired_allows.push(i);
            }
            if !frame.live {
                continue;
            }
            let block = r.rule.kind == RuleKind::Block;
            if block && frame.when && !frame.lifted {
                active_blocks.push((i, frame.when_bound));
            }
            let granted = r.rule.unless.as_ref().and_then(|u| u.grants_ms).is_some();
            if let (true, Some(exit_open)) = (granted, frame.exit_open) {
                if !exit_open {
                    closed_seen.push(r.rule.id.clone());
                } else if frame.when && !frame.lifted && exit_armed(&env, r, &self.exit_closed_seen)
                {
                    out.exits_used.push(r.rule.id.clone());
                }
            }
            for (aggregate, window_start, value) in &frame.contributions {
                out.contributions.push(Contribution {
                    rule: r.rule.id.clone(),
                    aggregate: *aggregate,
                    window_start: *window_start,
                    value: *value,
                });
            }
        }
        let allow_frames: Vec<(&RuleEntry, &Frame)> = unretired_allows
            .iter()
            .filter_map(|&i| {
                let slot = &slots[i];
                Some((&slot.entry, slot.cache.cached_frame()?))
            })
            .collect();
        for (i, when_bound) in active_blocks {
            let r = &slots[i].entry;
            let b_contested = r.received.is_none() && unsent_contested.contains(&r.rule.id);
            let holds_until =
                env.holds_until(r, when_bound, b_contested, contested_bound, &allow_frames);
            out.blocks.push(ActiveBlock {
                rule: r.rule.id.clone(),
                target: r.rule.target.clone(),
                action: r.rule.action.clone(),
                unreadable: r.unreadable,
                holds_until,
            });
        }
        // Report when allows and mapping removals mature against blocks,
        // whichever activity they end up mattering for.
        let is = |i: usize, kind: RuleKind| slots[i].entry.rule.kind == kind;
        let allows: Vec<usize> = here
            .iter()
            .filter(|(i, live)| *live && is(*i, RuleKind::Allow))
            .map(|(i, _)| *i)
            .collect();
        let blocks: Vec<usize> = here
            .iter()
            .filter(|(i, _)| is(*i, RuleKind::Block))
            .map(|(i, _)| *i)
            .collect();
        for b in blocks {
            for a in &allows {
                env.allow_wins(&slots[*a].entry, &slots[b].entry, &w);
            }
            let Slot { entry, cache } = &mut slots[b];
            env.note_mapping_maturity(entry, cache, &w);
        }
        env.note_future_mappings(&w);
        out.next_change = w.get();
        for rule in closed_seen {
            self.exit_closed_seen.insert(rule, now.time);
        }
        out
    }

    /// Whether one activity on this device may be used now, and if not,
    /// which blocks restrict it with which actions.
    pub fn decide(&self, facts: &Facts, now: &Now, activity: &Activity) -> Decision {
        let mut kept = self.derived.lock();
        let derived = Derived::sync(&mut kept, &self.events, facts, &now.zone);
        let winners = derived.winners(now.time);
        let Derived { ix, slots, .. } = derived;
        let env = Env {
            facts,
            ix,
            events: &self.events,
            now: now.time,
            last_heard: now.last_heard,
        };
        let act = Act::of(&facts.this_device, activity);
        // The blocks and allows in force for this device's person.
        let (mut blocks, mut allows) = (Vec::new(), Vec::new());
        for i in winners {
            let Slot { entry: r, cache } = &mut slots[i];
            if !env.applies_here(r) {
                continue;
            }
            let frame = env.frame(r, cache);
            if !frame.live || !frame.when {
                continue;
            }
            match r.rule.kind {
                RuleKind::Block if !frame.lifted => blocks.push(i),
                RuleKind::Block => {}
                RuleKind::Allow => allows.push(i),
            }
        }
        let entry = |i: usize| &slots[i].entry;
        let allows: Vec<&RuleEntry> = allows.into_iter().map(entry).collect();
        // Nothing is kept from matching one activity, so its wakes go nowhere.
        let w = Waker::new(now.time);
        let restrictions = blocks
            .into_iter()
            .map(entry)
            .filter(|b| env.matches(&b.rule.target, &act, View::block(b), &w))
            .filter(|b| {
                !allows.iter().any(|a| {
                    env.matches(&a.rule.target, &act, View::allow(b), &w)
                        && env.allow_wins(a, b, &w)
                        && env.allow_when_against(a, b)
                })
            })
            .map(|b| Restriction {
                rule: b.rule.id.clone(),
                action: b.rule.action.clone(),
            })
            .collect();
        Decision { restrictions }
    }

    /// Every rule that counts, with its state now, ordered by rule id. Unlike
    /// [`Engine::evaluate`] this includes rules for other people and rules
    /// that have retired, and it changes nothing.
    pub fn rules(&self, facts: &Facts, now: &Now) -> Vec<RuleState> {
        let mut kept = self.derived.lock();
        let derived = Derived::sync(&mut kept, &self.events, facts, &now.zone);
        let winners = derived.winners(now.time);
        let Derived {
            ix,
            slots,
            awaiting,
            ..
        } = derived;
        let env = Env {
            facts,
            ix,
            events: &self.events,
            now: now.time,
            last_heard: now.last_heard,
        };
        let mut states = Vec::new();
        // The live blocks, and the live allows by their place in `states`.
        let (mut blocks, mut allows) = (Vec::new(), Vec::new());
        for i in winners {
            let Slot { entry: r, cache } = &mut slots[i];
            let frame = env.frame(r, cache);
            let block = r.rule.kind == RuleKind::Block;
            let here = env.applies_here(r);
            match (frame.live, block) {
                (true, true) => blocks.push(i),
                (true, false) => allows.push((states.len(), i)),
                _ => {}
            }
            states.push(RuleState {
                rule: r.rule.clone(),
                event: r.event.clone(),
                received: r.received_at(now.time),
                unreadable: r.unreadable,
                applies_here: here,
                in_force: frame.live && frame.when && if block { !frame.lifted } else { here },
                lifted: frame.lifted,
                lifted_until: frame.lifted_until,
                retiring_at: frame.retired_at.filter(|at| *at > now.time),
                retired: frame.retired_at.is_some_and(|at| at <= now.time),
                wins_against: Vec::new(),
                awaiting_acceptance: false,
                accepted: match r.consent {
                    Consent::Given(at) => Some(at.unwrap_or(now.time)),
                    _ => None,
                },
            });
        }
        let w = Waker::new(now.time);
        for r in awaiting.iter() {
            let retired_at = env.retired_at(r, &w);
            states.push(RuleState {
                rule: r.rule.clone(),
                event: r.event.clone(),
                received: r.received_at(now.time),
                unreadable: r.unreadable,
                applies_here: env.applies_here(r),
                in_force: false,
                lifted: false,
                lifted_until: None,
                retiring_at: retired_at.filter(|at| *at > now.time),
                retired: retired_at.is_some_and(|at| at <= now.time),
                wins_against: Vec::new(),
                awaiting_acceptance: true,
                accepted: None,
            });
        }
        for (state, a) in allows {
            states[state].wins_against = blocks
                .iter()
                .map(|b| &slots[*b].entry)
                .filter(|b| env.allow_wins(&slots[a].entry, b, &w))
                .map(|b| b.rule.id.clone())
                .collect();
        }
        // Stable: of one rule id, either the winner or the events waiting.
        states.sort_by(|a, b| a.rule.id.cmp(&b.rule.id));
        states
    }

    /// Which of this device's usage intervals (or opens) each of the rule's
    /// target aggregates counts now, and what other devices contribute: the
    /// working behind its value. `None` if no rule with this id counts. It
    /// reads what evaluation reads and changes nothing. Silent devices'
    /// time, which `count_as_usage` adds, isn't listed.
    pub fn explain(&self, facts: &Facts, now: &Now, rule: &RuleId) -> Option<Explanation> {
        let mut kept = self.derived.lock();
        let derived = Derived::sync(&mut kept, &self.events, facts, &now.zone);
        let winners = derived.winners(now.time);
        let Derived { ix, slots, .. } = derived;
        let env = Env {
            facts,
            ix,
            events: &self.events,
            now: now.time,
            last_heard: now.last_heard,
        };
        let entry = winners
            .into_iter()
            .map(|i| &slots[i].entry)
            .find(|entry| &entry.rule.id == rule)?;
        Some(Explanation {
            rule: rule.clone(),
            aggregates: env.explain(entry),
        })
    }

    /// Whether `activity` recorded on `device` matches `rule`'s target under
    /// the mappings that apply to `rule` at `now`. Used by `killjoy-view` to list
    /// other devices' matching pieces alongside their contributions.
    pub fn rule_matches_activity(
        &self,
        facts: &Facts,
        now: &Now,
        rule: &RuleId,
        device: &ClientId,
        activity: &Activity,
    ) -> bool {
        self.with_rule(facts, now, rule, |env, entry, w| {
            let act = Act::of(device, activity);
            env.matches(&entry.rule.target, &act, eval::View::block(entry), w)
        })
    }

    /// Whether `activity` on `device` matches aggregate `index` of `rule`
    /// (using the aggregate's own `target` when set, and the exit mapping view
    /// when the aggregate sits inside `unless`).
    pub fn aggregate_matches_activity(
        &self,
        facts: &Facts,
        now: &Now,
        rule: &RuleId,
        index: u32,
        device: &ClientId,
        activity: &Activity,
    ) -> bool {
        self.with_rule(facts, now, rule, |env, entry, w| {
            let list = eval::aggregates_with_context(&entry.rule);
            let Some((agg, in_exit)) = list.get(index as usize) else {
                return false;
            };
            let act = Act::of(device, activity);
            let target = agg.target.as_ref().unwrap_or(&entry.rule.target);
            let view = if *in_exit {
                eval::View::allow(entry)
            } else {
                eval::View::block(entry)
            };
            env.matches(target, &act, view, w)
        })
    }

    /// Whether `matchers`, read as what a lock-out by block `rule` lets
    /// through (the `allow` of its `lock_out` action), cover `activity` on
    /// this device at `now`. They are read as the block's exceptions are: a
    /// mapping that adds to them loosens the block, so it counts like an
    /// allow, at once only if received no later than the block and otherwise
    /// after the block's retirement terms; one that removes from them counts
    /// at once, within the sender's cap (decision F). False for a rule that
    /// doesn't count or can't be read, which keeps everything locked out.
    pub fn lock_out_lets_through(
        &self,
        facts: &Facts,
        now: &Now,
        rule: &RuleId,
        matchers: &[Matcher],
        activity: &Activity,
    ) -> bool {
        self.with_rule(facts, now, rule, |env, entry, w| {
            let act = Act::of(&facts.this_device, activity);
            let except = Target::AllExcept(matchers.to_vec());
            !env.matches(&except, &act, eval::View::block(entry), w)
        })
    }

    /// Runs `f` on rule `rule`'s entry, if it counts and can be read.
    fn with_rule(
        &self,
        facts: &Facts,
        now: &Now,
        rule: &RuleId,
        f: impl FnOnce(&Env<'_>, &RuleEntry, &Waker) -> bool,
    ) -> bool {
        let mut kept = self.derived.lock();
        let derived = Derived::sync(&mut kept, &self.events, facts, &now.zone);
        let winners = derived.winners(now.time);
        let Derived { ix, slots, .. } = derived;
        let env = Env {
            facts,
            ix,
            events: &self.events,
            now: now.time,
            last_heard: now.last_heard,
        };
        let Some(entry) = winners
            .into_iter()
            .map(|i| &slots[i].entry)
            .find(|entry| &entry.rule.id == rule)
        else {
            return false;
        };
        if entry.unreadable {
            return false;
        }
        // Nothing is kept from matching one activity, so its wakes go nowhere.
        let w = Waker::new(now.time);
        f(&env, entry, &w)
    }

    /// The engine's whole state, for a `core/snapshot` or local storage: the
    /// events it holds and its memory of exits. After [`Engine::prune`] that
    /// is only what was kept.
    pub fn snapshot(&self) -> serde_json::Value {
        let state = SnapshotOut {
            version: SNAPSHOT_VERSION,
            events: self
                .events
                .values()
                .map(|e| SnapshotEventOut {
                    id: &e.id,
                    stream: &e.stream,
                    sender: &e.sender,
                    received: e.received,
                    body: &e.body,
                })
                .collect(),
            exit_closed_seen: &self.exit_closed_seen,
        };
        serde_json::to_value(state).unwrap_or(serde_json::Value::Null)
    }

    /// Rebuilds an engine from [`Engine::snapshot`] output.
    pub fn restore(state: &serde_json::Value) -> Result<Self, EngineError> {
        let state = SnapshotState::deserialize(state)
            .map_err(|error| EngineError::Snapshot(error.to_string()))?;
        if state.version != SNAPSHOT_VERSION {
            return Err(EngineError::Snapshot(format!(
                "version {} is not {SNAPSHOT_VERSION}",
                state.version
            )));
        }
        let mut engine = Self {
            exit_closed_seen: state.exit_closed_seen,
            ..Self::default()
        };
        for e in state.events {
            engine.apply(&Decoded {
                id: e.id,
                stream: e.stream,
                sender: e.sender,
                seq: None,
                received: e.received,
                body: e.body,
            });
        }
        Ok(engine)
    }
}

/// An exit may fire if no receipt is pending for the rule and the condition
/// has been seen closed since the latest receipt.
fn exit_armed(env: &Env, r: &RuleEntry, closed_seen: &BTreeMap<RuleId, TimeMs>) -> bool {
    let mut latest: Option<TimeMs> = None;
    for received in env.exit_receipts(r) {
        match received {
            None => return false,
            Some(t) => latest = latest.max(Some(t)),
        }
    }
    match latest {
        None => true,
        Some(t) => closed_seen.get(&r.rule.id).is_some_and(|seen| *seen > t),
    }
}

#[derive(Serialize)]
struct SnapshotOut<'a> {
    version: u32,
    events: Vec<SnapshotEventOut<'a>>,
    exit_closed_seen: &'a BTreeMap<RuleId, TimeMs>,
}

#[derive(Serialize)]
struct SnapshotEventOut<'a> {
    id: &'a EventId,
    stream: &'a StreamId,
    sender: &'a ClientId,
    #[serde(skip_serializing_if = "Option::is_none")]
    received: Option<TimeMs>,
    body: &'a Body,
}

#[derive(Deserialize)]
struct SnapshotState {
    version: u32,
    events: Vec<SnapshotEvent>,
    #[serde(default)]
    exit_closed_seen: BTreeMap<RuleId, TimeMs>,
}

#[derive(Deserialize)]
struct SnapshotEvent {
    id: EventId,
    stream: StreamId,
    sender: ClientId,
    #[serde(default)]
    received: Option<TimeMs>,
    body: Body,
}
