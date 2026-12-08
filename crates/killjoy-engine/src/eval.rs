//! Rule evaluation over an [`Index`] at one moment, with what it worked out
//! kept for the next call.
//!
//! Each rule's state (retired or live, whether its condition and its exit
//! hold, whether it is lifted, its own aggregate values) is a [`Frame`]. A
//! frame stays good until an event that matters to the rule arrives or the
//! clock reaches the first instant at which any comparison made for it would
//! flip. Every comparison against the clock reports that instant through a
//! [`Waker`], which is also where an evaluation's `next_change` comes from.
//!
//! `docs/engine.md` gives the meaning of everything here. The `reference`
//! module computes the same answers the slow way, and the property tests in
//! `tests/properties.rs` hold the two together.

use std::cell::Cell;
use std::collections::BTreeMap;

use chrono_tz::Tz;
use killjoy_model::{
    category_covers, Aggregate, ClientId, ClientKind, Cmp, Condition, ContextIs, DeviceMatch,
    EventId, MappingOp, Matcher, PersonId, PlaceCondition, PlaceZone, PlaceZoneKey, Rule, RuleId,
    RuleKind, Schedule, Scope, SilencePolicy, Source, Target, TimeMs, Window,
};

use crate::facts::{Counted, ExplainedAggregate, Facts};
use crate::index::{first_id, Delta, Index, MappingRec, PlaceRec};
use crate::store::{ActOwned, Stored};
use crate::time;

/// The event type whose `events` sources count only a person's own acts.
const ATTESTATION: &str = "core/attestation";
const UNLOCK_ANSWER: &str = killjoy_model::UNLOCK_ANSWER;

/// A rule that counts, as evaluation reads it.
#[derive(Debug)]
pub(crate) struct RuleEntry {
    /// For an unreadable rule, a plain block of its target.
    pub rule: Rule,
    pub event: EventId,
    /// `None` for a block this device made and hasn't sent yet, which counts
    /// as received now at every evaluation.
    pub received: Option<TimeMs>,
    pub unreadable: bool,
    /// False when the retirement terms of an unreadable rule couldn't be read.
    pub retirable: bool,
    /// The zone its calendar follows. UTC for unreadable rules, which don't use it.
    pub zone: Tz,
    /// Which kinds of event its state depends on.
    pub deps: Deps,
    /// Where it stands on its subject's acceptance. `received` above is
    /// already the time it counts from.
    pub consent: crate::index::Consent,
}

impl RuleEntry {
    pub fn received_at(&self, now: TimeMs) -> TimeMs {
        self.received.unwrap_or(now)
    }

    /// Whether a client capped at `cap` could have added this rule: its
    /// retirement terms are readable, its delay is within the cap, and it
    /// has no end date or approver. Any rule is within no cap.
    pub fn within(&self, cap: &killjoy_model::AddBlockCap) -> bool {
        let terms = &self.rule.retire;
        cap.max_retire_ms.is_none_or(|max| {
            self.retirable
                && terms.delay_ms <= max
                && terms.not_before.is_none()
                && terms.approver.is_none()
        })
    }
}

#[derive(Debug, Default)]
pub(crate) struct Deps {
    /// It has an aggregate over its target: usage, opens and unlocks matter.
    pub target: bool,
    pub context: bool,
    /// It has a `Condition::Place` anywhere in `when` or `unless`.
    pub place: bool,
    /// Its silence policy isn't `ignore` (or it matches on device platform): heartbeats matter.
    pub heartbeats: bool,
    /// The event types its `events` sources name.
    pub kinds: Vec<String>,
}

impl Deps {
    pub fn of(rule: &Rule, unreadable: bool) -> Self {
        let mut deps = Self::default();
        if let Some(ev) = &rule.retire.or_event {
            deps.kinds.push(ev.kind.clone());
        }
        if unreadable {
            return deps;
        }
        deps.heartbeats = rule.on_silence.policy != SilencePolicy::Ignore;
        let mut conditions = vec![&rule.when];
        conditions.extend(rule.unless.as_ref().map(|exit| &exit.when));
        while let Some(condition) = conditions.pop() {
            match condition {
                Condition::All(parts) | Condition::Any(parts) => conditions.extend(parts),
                Condition::Not(inner) => conditions.push(inner),
                Condition::Context(_) => deps.context = true,
                Condition::Device(DeviceMatch::Platform(_)) => deps.heartbeats = true,
                Condition::Place(_) => {
                    deps.place = true;
                    deps.context = true;
                }
                Condition::Aggregate(aggregate) => match &aggregate.source {
                    Source::Events { kind, .. } => {
                        if !deps.kinds.contains(kind) {
                            deps.kinds.push(kind.clone());
                        }
                        // A session window starts at this device's unlock.
                        deps.target |= aggregate.window == Window::Session;
                    }
                    _ => deps.target = true,
                },
                _ => {}
            }
        }
        deps
    }
}

/// Collects the instants at which the answers being worked out could change.
pub(crate) struct Waker {
    now: TimeMs,
    at: Cell<Option<TimeMs>>,
    /// Set when an answer depended on an unsent event counting as received
    /// "now". Such an answer is good for this instant only.
    volatile: Cell<bool>,
}

impl Waker {
    pub fn new(now: TimeMs) -> Self {
        Self {
            now,
            at: Cell::new(None),
            volatile: Cell::new(false),
        }
    }

    /// Notes that an answer may change at `t`.
    pub fn note(&self, t: TimeMs) {
        if t > self.now && self.at.get().is_none_or(|w| t < w) {
            self.at.set(Some(t));
        }
    }

    pub fn note_opt(&self, t: Option<TimeMs>) {
        if let Some(t) = t {
            self.note(t);
        }
    }

    pub fn get(&self) -> Option<TimeMs> {
        self.at.get()
    }
}

/// One activity's identity, borrowed from an event or an [`crate::Activity`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Act<'a> {
    pub device: &'a killjoy_model::ClientId,
    pub app: Option<&'a str>,
    pub domain: Option<&'a str>,
    pub service: Option<&'a str>,
    pub category: Option<&'a str>,
    pub section: Option<&'a str>,
    pub local: Option<&'a str>,
}

impl<'a> Act<'a> {
    pub fn of(device: &'a killjoy_model::ClientId, activity: &'a crate::Activity) -> Self {
        Self {
            device,
            app: activity.app.as_deref(),
            domain: activity.domain.as_deref(),
            service: activity.service.as_deref(),
            category: activity.category.as_deref(),
            section: activity.section.as_deref(),
            local: activity.local.as_deref(),
        }
    }
}

/// How category and service mappings are read when matching a target.
///
/// A mapping change that makes things stricter counts at once. One that makes
/// things looser counts against the block `against` only after that block's
/// retirement terms, like an allow. Which operation is the stricter one
/// depends on where the matcher sits: inside a block's `any` target, adding a
/// member is stricter; inside an allow's target or an `all_except` list,
/// removing one is.
#[derive(Clone, Copy)]
pub(crate) struct View<'r> {
    against: &'r RuleEntry,
    stricter: MappingOp,
}

impl<'r> View<'r> {
    /// For matching a block's own target, or counting a rule's aggregates.
    pub fn block(against: &'r RuleEntry) -> Self {
        Self {
            against,
            stricter: MappingOp::Add,
        }
    }

    /// For matching an allow's target when judging it against `against`.
    pub fn allow(against: &'r RuleEntry) -> Self {
        Self::block(against).flipped()
    }

    fn flipped(self) -> Self {
        Self {
            against: self.against,
            stricter: match self.stricter {
                MappingOp::Add => MappingOp::Remove,
                MappingOp::Remove => MappingOp::Add,
            },
        }
    }
}

fn ms(value: u64) -> i64 {
    i64::try_from(value).unwrap_or(i64::MAX)
}

fn domain_matches(domain: &str, pattern: &str) -> bool {
    domain == pattern
        || domain
            .strip_suffix(pattern)
            .is_some_and(|rest| rest.ends_with('.'))
}

/// Visits a condition's aggregates in the order contributions number them.
fn walk_aggregates<'c>(condition: &'c Condition, visit: &mut impl FnMut(&'c Aggregate)) {
    match condition {
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter().for_each(|p| walk_aggregates(p, visit));
        }
        Condition::Not(inner) => walk_aggregates(inner, visit),
        Condition::Aggregate(aggregate) => visit(aggregate),
        _ => {}
    }
}

/// Every aggregate of a rule, numbered depth-first through `when` then
/// `unless`, as contributions and explanations number them.
pub fn aggregates(rule: &Rule) -> Vec<&Aggregate> {
    aggregates_with_context(rule)
        .into_iter()
        .map(|(a, _)| a)
        .collect()
}

/// Every aggregate of a rule paired with whether it sits inside `unless`.
pub(crate) fn aggregates_with_context(rule: &Rule) -> Vec<(&Aggregate, bool)> {
    let mut found = Vec::new();
    walk_aggregates(&rule.when, &mut |a| found.push((a, false)));
    if let Some(exit) = &rule.unless {
        walk_aggregates(&exit.when, &mut |a| found.push((a, true)));
    }
    found
}

/// Whether an aggregate is summed across devices through contributions.
fn is_shared(aggregate: &Aggregate) -> bool {
    aggregate.scope == Scope::Shared
        && matches!(aggregate.window, Window::Day | Window::Week | Window::Hour)
        && !matches!(aggregate.source, Source::Events { .. })
}

fn compare(cmp: Cmp, value: f64, threshold: f64) -> bool {
    match cmp {
        Cmp::Over => value > threshold,
        Cmp::AtLeast => value >= threshold,
        Cmp::Under => value < threshold,
    }
}

/// What evaluation reads besides the rule itself.
pub(crate) struct Env<'a> {
    pub facts: &'a Facts,
    pub ix: &'a Index,
    pub events: &'a BTreeMap<EventId, Stored>,
    pub now: TimeMs,
    pub last_heard: Option<TimeMs>,
}

/// How long a condition or rule factor is certain to hold its current value.
/// Ordered from strictest/earliest (`AnyMoment`) to never ending (`Never`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Bound {
    /// Could change at any moment (no guarantee).
    AnyMoment,
    /// Guaranteed to hold until at least this instant.
    Until(TimeMs),
    /// This factor alone will never end the hold.
    Never,
}

/// A rule's state at one moment, and how long it stays good.
#[derive(Debug)]
pub(crate) struct Frame {
    at: TimeMs,
    /// The first instant after `at` at which something here could change
    /// without a new event, apart from what `heard` covers.
    pub wake: Option<TimeMs>,
    volatile: bool,
    /// Set if the state depends on whether this device heard from the relay
    /// within this many milliseconds, and whether it had.
    heard: Option<(i64, bool)>,
    pub retired_at: Option<TimeMs>,
    /// Started and not retired.
    pub live: bool,
    /// For a live rule: whether its condition holds (for a block, also when a
    /// silent device enforces it).
    pub when: bool,
    /// For a live rule: how long `when` is certain to keep its current value
    /// (independent of `now` while this frame stays good).
    pub when_bound: Bound,
    /// For a live, readable block with an exit: whether the exit condition holds.
    pub exit_open: Option<bool>,
    pub lifted: bool,
    pub lifted_until: Option<TimeMs>,
    /// For a live, readable rule: aggregate index, window start and this
    /// device's own value of each shared target aggregate.
    pub contributions: Vec<(u32, TimeMs, f64)>,
}

impl Frame {
    fn good(&self, env: &Env) -> bool {
        self.at <= env.now
            && (!self.volatile || self.at == env.now)
            && self.wake.is_none_or(|wake| env.now < wake)
            && self
                .heard
                .is_none_or(|(after, ok)| env.heard_within(after) == ok)
    }

    /// The first instant at which this state could change, given when this
    /// device last heard from the relay.
    pub fn next_change(&self, env: &Env) -> Option<TimeMs> {
        let heard = match (self.heard, env.last_heard) {
            (Some((after, true)), Some(heard)) => Some(heard.plus(after).plus(1)),
            _ => None,
        };
        [self.wake, heard].into_iter().flatten().min()
    }
}

/// Cached activity matches for one target and mapping view: 0 unknown, 1 no, 2 yes.
#[derive(Debug, Default)]
struct ActMemo {
    by_act: Vec<u8>,
    /// The same, for where an open came from or what a mini viewer floated over,
    /// which mappings loosen the other way round (see [`RuleEval::opened`]).
    by_from: Vec<u8>,
}

/// Whether each of this device's activities matches a rule's target (and any
/// per-aggregate target or exit view), for counting its aggregates. Good until
/// a mapping starts to count.
#[derive(Debug, Default)]
struct Memo {
    /// Bumped whenever the answers are thrown away, so running values built
    /// on them know to start again.
    generation: u64,
    at: TimeMs,
    until: Option<TimeMs>,
    volatile: bool,
    /// Rule's own target in `when` (`View::block`).
    rule: ActMemo,
    /// Per-aggregate caches when an aggregate sets its own `target` or sits
    /// inside `unless` (`View::allow`). Keyed by aggregate index.
    extra: BTreeMap<u32, ActMemo>,
}

/// The running value of one aggregate over this device's usage or opens in a
/// calendar or session window.
#[derive(Debug)]
struct Running {
    generation: u64,
    start: TimeMs,
    end: Option<TimeMs>,
    /// The number of the next change in the index's log not yet counted.
    seen: usize,
    /// Milliseconds of matching use inside the window.
    ms: i64,
    items: u64,
    /// Matching events that start inside the window.
    count: u64,
}

/// What the engine keeps per rule between calls.
#[derive(Debug, Default)]
pub(crate) struct RuleCache {
    frame: Option<Frame>,
    memo: Memo,
    running: BTreeMap<u32, Running>,
    /// The day, week and hour containing some moment: when it was worked
    /// out, its start and its end.
    windows: [Option<(TimeMs, TimeMs, TimeMs)>; 3],
    /// Per schedule, in the order the conditions are walked: when it was
    /// worked out, the next boundary after that, and whether it held.
    schedules: Vec<(TimeMs, Option<TimeMs>, bool)>,
    /// For a block the relay has stamped: when each stamped mapping would
    /// start to count against it as a loosening, sorted.
    maturity: Option<Vec<TimeMs>>,
}

impl RuleCache {
    /// Forgets the rule's state because an event that matters to it arrived.
    /// Running aggregate values stay: they catch up from the index's log.
    pub fn touch(&mut self) {
        self.frame = None;
    }

    pub fn cached_frame(&self) -> Option<&Frame> {
        self.frame.as_ref()
    }
}

impl<'a> Env<'a> {
    fn me(&self) -> &'a killjoy_model::ClientId {
        &self.facts.this_device
    }

    pub fn applies_here(&self, r: &RuleEntry) -> bool {
        self.facts.is_here(&r.rule.subject)
    }

    fn heard_within(&self, after: i64) -> bool {
        self.last_heard
            .is_some_and(|heard| self.now.since(heard) <= after)
    }

    // ---- lifecycle ----

    /// When a loosening change received at `received` starts to count
    /// against block `b`: at once if it is no newer than the block, otherwise
    /// once it has stood for the block's retirement terms. `subject` is what an
    /// approval must name. `None` while it can't count yet for want of approval.
    fn loosening_from(&self, received: TimeMs, b: &RuleEntry, subject: &str) -> Option<TimeMs> {
        if received <= b.received_at(self.now) {
            return Some(received);
        }
        self.on_terms(received, b, subject)
    }

    /// The time `since + delay`, no earlier than `not_before` and the
    /// approval, if the block names an approver.
    fn on_terms(&self, since: TimeMs, b: &RuleEntry, subject: &str) -> Option<TimeMs> {
        if !b.retirable {
            return None;
        }
        let terms = &b.rule.retire;
        let mut at = since.plus(ms(terms.delay_ms));
        if let Some(not_before) = terms.not_before {
            at = at.max(not_before);
        }
        if let Some(approver) = &terms.approver {
            at = at.max(self.approval(subject, approver)?);
        }
        Some(at)
    }

    /// The earliest approval naming `subject` from a client of `person`.
    fn approval(&self, subject: &str, person: &PersonId) -> Option<TimeMs> {
        self.ix
            .approvals
            .get(subject)?
            .iter()
            .filter(|a| &a.person == person)
            .map(|a| a.received)
            .min()
    }

    /// Earliest stamped buyout event matching `r.rule.retire.or_event`
    /// received at or after `r.received`.
    fn buyout_at(&self, r: &RuleEntry) -> Option<TimeMs> {
        if r.rule.kind != RuleKind::Block || !r.retirable {
            return None;
        }
        let ev = r.rule.retire.or_event.as_ref()?;
        let rule_recv = r.received?;
        let index = self.ix.kinds.get(&ev.kind)?;
        index
            .stamped
            .range((rule_recv, first_id())..)
            .find_map(|(recv, id)| {
                let e = self.events.get(id)?;
                if e.sender != ev.from {
                    return None;
                }
                let matched = ev.matching.iter().all(|(key, value)| {
                    e.body.data.get(key).and_then(|v| v.as_str()) == Some(value)
                });
                matched.then_some(*recv)
            })
    }

    /// When the rule stops applying, if a retirement that counts exists.
    pub fn retired_at(&self, r: &RuleEntry, w: &Waker) -> Option<TimeMs> {
        if r.event.as_str() == crate::facts::MISSING_EVENT {
            return self.released_at(r, w);
        }
        let owner = &r.rule.owner;
        let retire_at = self
            .ix
            .retires
            .get(&r.rule.id)
            .into_iter()
            .flatten()
            .filter(|x| &x.person == owner && x.can_retire)
            .filter_map(|x| {
                let effect = match r.rule.kind {
                    RuleKind::Allow => Some(x.received),
                    RuleKind::Block => self.on_terms(x.received, r, x.event.as_str()),
                }?;
                let cancels = self.ix.cancels.get(&x.event).into_iter().flatten();
                let mut cancelled = false;
                for c in cancels.filter(|c| &c.person == owner) {
                    match c.received {
                        Some(received) if received < effect => return None,
                        Some(_) => {}
                        // An unsent cancel counts only until the retirement
                        // would take effect: after that it arrives too late.
                        None => cancelled |= self.now < effect,
                    }
                }
                if cancelled {
                    w.note(effect);
                    return None;
                }
                Some(effect)
            })
            .min();
        let at = [retire_at, self.buyout_at(r)].into_iter().flatten().min();
        w.note_opt(at);
        at
    }

    /// When a rule standing for what this device is missing from a device
    /// stops applying: the earliest release of that device that counts here,
    /// [`Facts::release_delay_ms`] after the relay received it, unless a
    /// cancellation that counts here was received before then. An unsent
    /// cancellation holds it only until that time, as for a retirement.
    fn released_at(&self, r: &RuleEntry, w: &Waker) -> Option<TimeMs> {
        let at = self
            .ix
            .releases
            .get(&r.rule.id)
            .into_iter()
            .flatten()
            .filter_map(|x| {
                let effect = x.received.plus(self.facts.release_delay_ms);
                let cancels = self.ix.cancels.get(&x.event).into_iter().flatten();
                let mut cancelled = false;
                for c in cancels.filter(|c| {
                    self.facts
                        .cancels_release(&c.sender, c.received, &x.signer, &x.device)
                }) {
                    match c.received {
                        Some(received) if received < effect => return None,
                        Some(_) => {}
                        None => cancelled |= self.now < effect,
                    }
                }
                if cancelled {
                    w.note(effect);
                    return None;
                }
                Some(effect)
            })
            .min();
        w.note_opt(at);
        at
    }

    /// `received` of each `exit_used` receipt for the rule from a device of its subject.
    pub fn exit_receipts<'s>(
        &'s self,
        r: &'s RuleEntry,
    ) -> impl Iterator<Item = Option<TimeMs>> + 's {
        self.ix
            .exits
            .get(&r.rule.id)
            .into_iter()
            .flatten()
            .filter(move |x| x.person == r.rule.subject)
            .map(|x| x.received)
    }

    /// Whether allow `a` beats block `b`. Both are assumed to match.
    pub fn allow_wins(&self, a: &RuleEntry, b: &RuleEntry, w: &Waker) -> bool {
        // An allow counts only once stamped, so `a.received` is always set.
        self.loosening_from(a.received_at(self.now), b, a.rule.id.as_str())
            .is_some_and(|from| {
                w.note(from);
                from <= self.now
            })
    }

    /// Reports when mappings and places the relay stamped later than now start to count.
    pub fn note_future_mappings(&self, w: &Waker) {
        for received in self.ix.mappings.list.iter().filter_map(|m| m.received) {
            w.note(received);
            w.note(received.plus(1));
        }
        for received in self.ix.places.list.iter().filter_map(|p| p.received) {
            w.note(received);
            w.note(received.plus(1));
        }
    }

    /// Reports when the next stamped mapping or place change would start to
    /// count against `b` as a loosening.
    pub fn note_mapping_maturity(&self, b: &RuleEntry, cache: &mut RuleCache, w: &Waker) {
        let times = |env: &Self| -> Vec<TimeMs> {
            let mappings = env
                .ix
                .mappings
                .list
                .iter()
                .filter_map(|m| env.loosening_from(m.received?, b, m.event.as_str()));
            let places = env
                .ix
                .places
                .list
                .iter()
                .filter_map(|p| env.loosening_from(p.received?, b, p.event.as_str()));
            mappings.chain(places).collect()
        };
        if b.received.is_none() {
            // Unsent: "no newer than the block" moves with the clock.
            times(self).into_iter().for_each(|t| w.note(t));
            return;
        }
        let sorted = cache.maturity.get_or_insert_with(|| {
            let mut times = times(self);
            times.sort_unstable();
            times
        });
        let next = sorted.partition_point(|t| *t <= self.now);
        w.note_opt(sorted.get(next).copied());
    }

    /// Earliest relay-clock time block `b` (currently in force) could stop
    /// being in force or be loosened on its own terms, or `None` if that could
    /// happen at any moment.
    pub fn holds_until(
        &self,
        b: &RuleEntry,
        when_bound: Bound,
        b_contested: bool,
        contested_bound: Bound,
        allows: &[(&RuleEntry, &Frame)],
    ) -> Option<TimeMs> {
        if b.event.as_str() == crate::facts::MISSING_EVENT
            || b.rule.unless.is_some()
            || (b.retirable && b.rule.retire.or_event.is_some())
            || b_contested
        {
            return None;
        }
        let mut bound = when_bound.min(contested_bound);

        let without_approver = |since: TimeMs| -> TimeMs {
            let mut at = since.plus(ms(b.rule.retire.delay_ms));
            if let Some(not_before) = b.rule.retire.not_before {
                at = at.max(not_before);
            }
            at
        };

        // Retirement bound: an existing uncancelled retirement, or a new one
        // submitted right now. An approver never extends the hold because
        // approval could arrive at any moment.
        if b.retirable {
            bound = bound.min(Bound::Until(without_approver(self.now)));
            for x in self
                .ix
                .retires
                .get(&b.rule.id)
                .into_iter()
                .flatten()
                .filter(|x| x.person == b.rule.owner && x.can_retire)
            {
                let min_eff = without_approver(x.received);
                let cancelled = self
                    .ix
                    .cancels
                    .get(&x.event)
                    .into_iter()
                    .flatten()
                    .any(|c| c.person == b.rule.owner && c.received.is_some_and(|cr| cr < min_eff));
                if !cancelled {
                    bound = bound.min(Bound::Until(min_eff));
                }
            }
        }

        // Allow bound: allows that haven't started yet, haven't matured yet,
        // or already win against `b` while their `when` is currently false.
        let w = Waker::new(self.now);
        for &(a, a_frame) in allows {
            let a_recv = a.received_at(self.now);
            if a_recv > self.now {
                bound = bound.min(Bound::Until(a_recv));
                continue;
            }
            if self.allow_wins(a, b, &w) {
                if !a_frame.when || a.deps.place {
                    bound = bound.min(a_frame.when_bound);
                }
            } else if b.retirable {
                let min_from = without_approver(a_recv);
                if min_from > self.now {
                    bound = bound.min(Bound::Until(min_from));
                } else {
                    bound = Bound::AnyMoment;
                }
            }
        }

        // Mapping bound: future-stamped mappings, and loosening mappings
        // received after `b` that haven't matured yet.
        let mut has_unsent_mapping = false;
        let mut has_now_mapping = false;
        for m in &self.ix.mappings.list {
            let Some(m_recv) = m.received else {
                has_unsent_mapping = true;
                continue;
            };
            if m_recv > self.now {
                bound = bound.min(Bound::Until(m_recv));
                continue;
            }
            if m_recv == self.now {
                has_now_mapping = true;
            }
            if m.add_allow && b.retirable && b.received.is_some_and(|b_recv| m_recv > b_recv) {
                let matured = self
                    .loosening_from(m_recv, b, m.event.as_str())
                    .is_some_and(|from| from <= self.now);
                if !matured {
                    let min_from = without_approver(m_recv);
                    if min_from > self.now {
                        bound = bound.min(Bound::Until(min_from));
                    } else {
                        bound = Bound::AnyMoment;
                    }
                }
            }
        }
        if has_unsent_mapping && has_now_mapping {
            bound = Bound::AnyMoment;
        }

        // Place bound: mirror of mapping bound for `core/place` events.
        let mut has_unsent_place = false;
        let mut has_now_place = false;
        for p in &self.ix.places.list {
            let Some(p_recv) = p.received else {
                has_unsent_place = true;
                continue;
            };
            if p_recv > self.now {
                bound = bound.min(Bound::Until(p_recv));
                continue;
            }
            if p_recv == self.now {
                has_now_place = true;
            }
            if p.add_allow && b.retirable && b.received.is_some_and(|b_recv| p_recv > b_recv) {
                let matured = self
                    .loosening_from(p_recv, b, p.event.as_str())
                    .is_some_and(|from| from <= self.now);
                if !matured {
                    let min_from = without_approver(p_recv);
                    if min_from > self.now {
                        bound = bound.min(Bound::Until(min_from));
                    } else {
                        bound = Bound::AnyMoment;
                    }
                }
            }
        }
        if has_unsent_place && has_now_place {
            bound = Bound::AnyMoment;
        }

        match bound {
            Bound::Until(t) if t > self.now => Some(t),
            _ => None,
        }
    }

    // ---- matching ----

    pub fn matches(&self, target: &Target, act: &Act, view: View, w: &Waker) -> bool {
        match target {
            Target::Any(matchers) => matchers.iter().any(|m| self.matcher(m, act, view, w)),
            Target::AllExcept(matchers) => {
                let view = view.flipped();
                !matchers.iter().any(|m| self.matcher(m, act, view, w))
            }
        }
    }

    fn matcher(&self, m: &Matcher, act: &Act, view: View, w: &Waker) -> bool {
        match m {
            Matcher::Category(category) => self.in_category(act, category, view, w),
            Matcher::Service(service) => self.in_service(act, service, view, w),
            Matcher::App(app) => act.app == Some(app.as_str()),
            Matcher::Domain(domain) => act.domain.is_some_and(|d| domain_matches(d, domain)),
            Matcher::Section { service, section } => {
                act.section == Some(section.as_str()) && self.in_service(act, service, view, w)
            }
            Matcher::Device(device) => act.device == device,
            Matcher::Local { device, token } => {
                act.device == device && act.local == Some(token.as_str())
            }
        }
    }

    fn in_service(&self, act: &Act, service: &str, view: View, w: &Waker) -> bool {
        let mappings = self.ix.mappings.by_service.get(service);
        let (added, removed) = self.latest_ops(act, &[], mappings, view, w);
        added || (act.service == Some(service) && !removed)
    }

    fn in_category(&self, act: &Act, category: &str, view: View, w: &Waker) -> bool {
        // The services the activity belongs to: its own label, and any a
        // mapping puts its app or its domain under. No other service can
        // hold it, so no other needs checking.
        let ix = self.ix;
        let mut named: Vec<&Vec<String>> = Vec::new();
        if let Some(app) = act.app {
            named.extend(ix.mappings.services_of_app.get(app));
        }
        if let Some(domain) = act.domain {
            // The patterns that match a domain are the domain itself and
            // whatever follows each of its dots.
            let by_domain = &ix.mappings.services_of_domain;
            named.extend(by_domain.get(domain));
            for (dot, _) in domain.match_indices('.') {
                named.extend(by_domain.get(&domain[dot + 1..]));
            }
        }
        let mut services: Vec<&str> = act.service.into_iter().collect();
        for name in named.into_iter().flatten() {
            if !services.contains(&name.as_str()) {
                services.push(name);
            }
        }
        services.retain(|s| self.in_service(act, s, view, w));
        // Categories are paths. An add under `category` or below it puts the
        // activity under it; its own label puts it there if that is under
        // `category`, unless a removal from `category` or a label above it
        // takes it out.
        let by_category = &self.ix.mappings.by_category;
        let below = by_category
            .range(category.to_owned()..)
            .take_while(|(label, _)| label.starts_with(category))
            .filter(|(label, _)| category_covers(category, label));
        for (_, mappings) in below {
            if self.latest_ops(act, &services, Some(mappings), view, w).0 {
                return true;
            }
        }
        if !act
            .category
            .is_some_and(|own| category_covers(category, own))
        {
            return false;
        }
        let above = category
            .match_indices('/')
            .map(|(slash, _)| &category[..slash])
            .chain([category]);
        for label in above {
            let mappings = by_category.get(label);
            if self.latest_ops(act, &services, mappings, view, w).1 {
                return false;
            }
        }
        true
    }

    /// For the mappings of one label, `mappings`: whether, among the members
    /// that identify the activity (its app, its domain, one of `services`,
    /// or a section of one of them), the latest mapping that counts for some
    /// member is an add, and whether it is a removal for some member. An add
    /// puts the activity under the label whatever the own label says; a
    /// removal overrides the own label.
    fn latest_ops(
        &self,
        act: &Act,
        services: &[&str],
        mappings: Option<&Vec<usize>>,
        view: View,
        w: &Waker,
    ) -> (bool, bool) {
        let mut latest: Vec<(&Matcher, (TimeMs, &EventId), MappingOp)> = Vec::new();
        for &i in mappings.into_iter().flatten() {
            let m = &self.ix.mappings.list[i];
            let identifies = match &m.member {
                Matcher::App(app) => act.app == Some(app.as_str()),
                Matcher::Domain(domain) => act.domain.is_some_and(|d| domain_matches(d, domain)),
                Matcher::Service(service) => services.contains(&service.as_str()),
                Matcher::Section { service, section } => {
                    act.section == Some(section.as_str()) && services.contains(&service.as_str())
                }
                _ => false,
            };
            if !identifies {
                continue;
            }
            let Some(order) = self.mapping_counts(m, view, w) else {
                continue;
            };
            match latest
                .iter_mut()
                .find(|(member, _, _)| *member == &m.member)
            {
                Some(slot) if slot.1 >= order => {}
                Some(slot) => *slot = (&m.member, order, m.op),
                None => latest.push((&m.member, order, m.op)),
            }
        }
        let added = latest.iter().any(|(_, _, op)| *op == MappingOp::Add);
        let removed = latest.iter().any(|(_, _, op)| *op == MappingOp::Remove);
        (added, removed)
    }

    /// If the mapping counts now under `view`, its place in time order.
    fn mapping_counts<'m>(
        &self,
        m: &'m MappingRec,
        view: View,
        w: &Waker,
    ) -> Option<(TimeMs, &'m EventId)> {
        // A mapping stamped later than now starts to count when its time
        // comes; the millisecond after, it also outranks an unsent one.
        if let Some(received) = m.received {
            w.note(received);
            w.note(received.plus(1));
        }
        let at = if m.op == view.stricter {
            // Decision F: a capped client's stricter change counts only
            // against rules it could have added itself.
            if !m
                .add_block
                .as_ref()
                .is_some_and(|cap| view.against.within(cap))
            {
                return None;
            }
            if m.received.is_none() {
                w.volatile.set(true);
            }
            m.received.unwrap_or(self.now)
        } else {
            if !m.add_allow {
                return None;
            }
            let received = m.received?;
            let from = self.loosening_from(received, view.against, m.event.as_str())?;
            w.note(from);
            if from > self.now {
                return None;
            }
            received
        };
        (at <= self.now).then_some((at, &m.event))
    }

    /// Evaluates an allow rule's `when` condition against a specific block `b`,
    /// so `core/place` edits that loosen `a` wait out `b`'s retirement terms.
    pub fn allow_when_against(&self, a: &RuleEntry, b: &RuleEntry) -> bool {
        if !a.deps.place {
            return true;
        }
        let mut scratch = RuleCache::default();
        let mut eval = RuleEval::new(self, a, &mut scratch, b);
        eval.cond(&a.rule.when, &mut 0, false, false).0
    }

    /// Evaluates one rule's `Place` condition under `view` (`strict_true` sets
    /// the fail-closed result when sensors are unavailable or stale).
    pub(crate) fn place_holds(
        &self,
        rule: &RuleEntry,
        pc: &PlaceCondition,
        view: View,
        strict_true: bool,
        w: &Waker,
    ) -> bool {
        let active_zones = self.active_place_zones(&pc.name, view, w);
        let mut has_circles = false;
        let mut has_wifis = false;
        for z in &active_zones {
            match z {
                PlaceZone::Circle { .. } => has_circles = true,
                PlaceZone::Wifi { .. } => has_wifis = true,
            }
        }
        if !has_circles && !has_wifis {
            return false;
        }

        let mut wifi_known = false;
        if has_wifis {
            if let Some((_, ssid)) = self.latest_context_at_or_before("network", w) {
                wifi_known = true;
                if active_zones
                    .iter()
                    .any(|z| matches!(z, PlaceZone::Wifi { ssid: s } if s == ssid))
                {
                    return true;
                }
            }
        }

        let mut circle_known = false;
        if has_circles {
            let max_age = ms(pc.effective_max_age_ms());
            let candidates: Vec<&ClientId> = match pc.scope {
                Scope::Local => vec![&self.facts.this_device],
                Scope::Shared => self
                    .facts
                    .clients
                    .iter()
                    .filter(|(_, c)| {
                        if let Some(rev) = c.revoked {
                            w.note(rev);
                            if rev <= self.now {
                                return false;
                            }
                        }
                        c.kind == ClientKind::Device && !c.keeper && c.person == rule.rule.subject
                    })
                    .map(|(id, _)| id)
                    .collect(),
            };
            for device in candidates {
                let Some(fixes) = self.ix.locations.get(device) else {
                    continue;
                };
                if let Some(((next_t, _), _)) = fixes.range((self.now.plus(1), first_id())..).next()
                {
                    w.note(*next_t);
                }
                let Some(((fix_time, _), loc)) = fixes
                    .range(..=(self.now, EventId::new_unchecked("\u{10ffff}")))
                    .next_back()
                else {
                    continue;
                };
                let expires_at = fix_time.plus(max_age).plus(1);
                if self.now.since(*fix_time) <= max_age {
                    if let Some((lat, lon)) = loc.coords() {
                        w.note(expires_at);
                        circle_known = true;
                        if active_zones.iter().any(|z| z.contains_point(lat, lon)) {
                            return true;
                        }
                    }
                }
            }
        }

        if (!has_circles || circle_known) && (!has_wifis || wifi_known) {
            false
        } else {
            strict_true
        }
    }

    fn active_place_zones<'p>(&'p self, name: &str, view: View, w: &Waker) -> Vec<&'p PlaceZone> {
        let Some(indices) = self.ix.places.by_name.get(name) else {
            return Vec::new();
        };
        let mut latest: BTreeMap<PlaceZoneKey, ((TimeMs, &'p EventId), MappingOp, &'p PlaceZone)> =
            BTreeMap::new();
        for &i in indices {
            let p = &self.ix.places.list[i];
            let Some(order) = self.place_counts(p, view, w) else {
                continue;
            };
            let key = p.zone.key();
            match latest.get_mut(&key) {
                Some(slot) if slot.0 >= order => {}
                Some(slot) => *slot = (order, p.op, &p.zone),
                None => {
                    latest.insert(key, (order, p.op, &p.zone));
                }
            }
        }
        latest
            .into_values()
            .filter(|(_, op, _)| *op == MappingOp::Add)
            .map(|(_, _, z)| z)
            .collect()
    }

    fn place_counts<'p>(
        &self,
        p: &'p PlaceRec,
        view: View,
        w: &Waker,
    ) -> Option<(TimeMs, &'p EventId)> {
        if let Some(received) = p.received {
            w.note(received);
            w.note(received.plus(1));
        }
        let at = if p.op == view.stricter {
            if !p
                .add_block
                .as_ref()
                .is_some_and(|cap| view.against.within(cap))
            {
                return None;
            }
            if p.received.is_none() {
                w.volatile.set(true);
            }
            p.received.unwrap_or(self.now)
        } else {
            if !p.add_allow {
                return None;
            }
            let received = p.received?;
            let from = self.loosening_from(received, view.against, p.event.as_str())?;
            w.note(from);
            if from > self.now {
                return None;
            }
            received
        };
        (at <= self.now).then_some((at, &p.event))
    }

    fn latest_context_at_or_before(&self, key: &str, w: &Waker) -> Option<(TimeMs, &str)> {
        let values = self.ix.context.get(key)?;
        if let Some(((next_t, _), _)) = values.range((self.now.plus(1), first_id())..).next() {
            w.note(*next_t);
        }
        values
            .range(..=(self.now, EventId::new_unchecked("\u{10ffff}")))
            .next_back()
            .map(|((t, _), v)| (*t, v.as_str()))
    }

    fn this_platform(&self) -> Option<&str> {
        self.facts.this_platform.as_deref().or_else(|| {
            self.ix
                .device_platforms
                .get(&self.facts.this_device)
                .and_then(|m| m.values().next_back())
                .map(String::as_str)
        })
    }

    /// What the rule's target aggregates count now. Works on a scratch cache,
    /// so it changes nothing kept.
    pub fn explain(&self, r: &RuleEntry) -> Vec<ExplainedAggregate> {
        let mut cache = RuleCache::default();
        RuleEval::new(self, r, &mut cache, r).explain()
    }

    // ---- frames ----

    /// The rule's state now, worked out again only if what is kept has gone stale.
    pub fn frame<'c>(&self, r: &RuleEntry, cache: &'c mut RuleCache) -> &'c Frame {
        let good = cache.frame.as_ref().is_some_and(|frame| frame.good(self));
        let kept = if good { cache.frame.take() } else { None };
        let frame = kept.unwrap_or_else(|| RuleEval::new(self, r, cache, r).frame());
        cache.frame.insert(frame)
    }
}

/// Works out one rule's [`Frame`].
struct RuleEval<'e, 'a, 'c> {
    env: &'e Env<'a>,
    r: &'e RuleEntry,
    /// The block against which `core/place` loosening delays are judged.
    view_against: &'e RuleEntry,
    cache: &'c mut RuleCache,
    w: Waker,
    /// Wakes from matching this device's activities, which outlive the frame.
    memo_w: Waker,
    heard: Option<(i64, bool)>,
    schedule: usize,
}

impl<'e, 'a, 'c> RuleEval<'e, 'a, 'c> {
    fn new(
        env: &'e Env<'a>,
        r: &'e RuleEntry,
        cache: &'c mut RuleCache,
        view_against: &'e RuleEntry,
    ) -> Self {
        let now = env.now;
        let memo = &mut cache.memo;
        let stale = memo.at > now
            || memo.until.is_some_and(|until| until <= now)
            || ((memo.volatile || r.received.is_none()) && memo.at != now);
        if stale {
            *memo = Memo {
                generation: memo.generation + 1,
                at: now,
                ..Memo::default()
            };
        }
        Self {
            env,
            r,
            view_against,
            cache,
            w: Waker::new(now),
            memo_w: Waker::new(now),
            heard: None,
            schedule: 0,
        }
    }

    fn frame(mut self) -> Frame {
        let (env, r) = (self.env, self.r);
        let now = env.now;
        let retired_at = env.retired_at(r, &self.w);
        let received = r.received_at(now);
        // A block applies from the moment this device holds it, whatever its
        // stamp: a relay that stamped it ahead must not put it off. Its
        // `received` only orders it against loosening changes. An allow
        // starts at its stamp.
        let started = r.rule.kind == RuleKind::Block || {
            self.w.note(received);
            received <= now
        };
        let live = started && retired_at.is_none_or(|at| now < at);
        let mut frame = Frame {
            at: now,
            wake: None,
            volatile: r.received.is_none(),
            heard: None,
            retired_at,
            live,
            when: false,
            when_bound: Bound::AnyMoment,
            exit_open: None,
            lifted: false,
            lifted_until: None,
            contributions: Vec::new(),
        };
        if live {
            let block = r.rule.kind == RuleKind::Block;
            if r.unreadable {
                frame.when = true;
                frame.when_bound = Bound::Never;
            } else {
                let (holds, mut when_bound) = self.cond(&r.rule.when, &mut 0, false, block);
                let enforced = block
                    && r.rule.on_silence.policy == SilencePolicy::Enforce
                    && !self.silent_since().is_empty();
                frame.when = holds || enforced;
                if !holds && enforced {
                    when_bound = Bound::AnyMoment;
                }
                frame.when_bound = when_bound;
            }
            if block && !r.unreadable {
                if let Some(exit) = &r.rule.unless {
                    let mut first = 0;
                    walk_aggregates(&r.rule.when, &mut |_| first += 1);
                    let (open, _) = self.cond(&exit.when, &mut first, true, false);
                    frame.exit_open = Some(open);
                    match exit.grants_ms {
                        None => {
                            frame.lifted = open;
                            if open {
                                frame.lifted_until = self.rolling_exit_lifted_until(&exit.when);
                            }
                        }
                        Some(grants) => {
                            for start in env.exit_receipts(r).flatten() {
                                let end = start.plus(ms(grants));
                                self.w.note(start);
                                self.w.note(end);
                                if start <= now && now < end {
                                    frame.lifted = true;
                                    frame.lifted_until = frame.lifted_until.max(Some(end));
                                }
                            }
                        }
                    }
                }
            }
            if !r.unreadable {
                for (index, (aggregate, in_exit)) in
                    aggregates_with_context(&r.rule).into_iter().enumerate()
                {
                    if !is_shared(aggregate) {
                        continue;
                    }
                    let index = u32::try_from(index).unwrap_or(u32::MAX);
                    let (start, end) = self.window(aggregate.window);
                    let value = self.own_value(aggregate, index, in_exit, start, end);
                    frame.contributions.push((index, start, value));
                }
            }
        }
        let memo = &mut self.cache.memo;
        memo.until = [memo.until, self.memo_w.get()].into_iter().flatten().min();
        memo.volatile |= self.memo_w.volatile.get();
        if r.deps.target {
            self.w.note_opt(memo.until);
            frame.volatile |= memo.volatile;
        }
        frame.wake = self.w.get();
        frame.volatile |= self.w.volatile.get();
        frame.heard = self.heard;
        frame
    }

    // ---- conditions ----

    /// Evaluates every branch, without short-circuiting, so aggregates are
    /// numbered consistently and every boundary is reported. Returns whether
    /// the condition holds and how long that truth value is certain to last.
    /// `strict_true` is `true` when returning `true` is the stricter side
    /// (block `when`, flipped across `Not`), and `false` otherwise.
    fn cond(
        &mut self,
        c: &Condition,
        next: &mut u32,
        in_exit: bool,
        strict_true: bool,
    ) -> (bool, Bound) {
        match c {
            Condition::Always => (true, Bound::Never),
            Condition::All(parts) => {
                let mut all = true;
                let mut min_all = Bound::Never;
                let mut max_false = Bound::AnyMoment;
                for p in parts {
                    let (holds, bound) = self.cond(p, next, in_exit, strict_true);
                    min_all = min_all.min(bound);
                    if !holds {
                        all = false;
                        max_false = max_false.max(bound);
                    }
                }
                (all, if all { min_all } else { max_false })
            }
            Condition::Any(parts) => {
                let mut any = false;
                let mut min_all = Bound::Never;
                let mut max_true = Bound::AnyMoment;
                for p in parts {
                    let (holds, bound) = self.cond(p, next, in_exit, strict_true);
                    min_all = min_all.min(bound);
                    if holds {
                        any = true;
                        max_true = max_true.max(bound);
                    }
                }
                (any, if any { max_true } else { min_all })
            }
            Condition::Not(inner) => {
                let (holds, bound) = self.cond(inner, next, in_exit, !strict_true);
                (!holds, bound)
            }
            Condition::Aggregate(aggregate) => {
                let index = *next;
                *next += 1;
                self.aggregate(aggregate, index, in_exit)
            }
            Condition::Schedule(schedule) => self.schedule(schedule),
            Condition::Between { from, to } => {
                self.w.note(*from);
                self.w.note(*to);
                let now = self.env.now;
                if *from <= now && now < *to {
                    (true, Bound::Until(*to))
                } else if now < *from {
                    (false, Bound::Until(*from))
                } else {
                    (false, Bound::Never)
                }
            }
            Condition::Context(context) => {
                (self.context_holds(context, strict_true), Bound::AnyMoment)
            }
            Condition::Device(dev) => match dev {
                DeviceMatch::Client(id) => (*id == self.env.facts.this_device, Bound::Never),
                DeviceMatch::Platform(platform) => match self.env.this_platform() {
                    Some(mine) => {
                        let bound = if self.env.facts.this_platform.is_some() {
                            Bound::Never
                        } else {
                            Bound::AnyMoment
                        };
                        (mine == platform.as_str(), bound)
                    }
                    None => (strict_true, Bound::AnyMoment),
                },
            },
            Condition::Place(pc) => {
                let view = View {
                    against: self.view_against,
                    stricter: if strict_true {
                        MappingOp::Add
                    } else {
                        MappingOp::Remove
                    },
                };
                let holds = self.env.place_holds(self.r, pc, view, strict_true, &self.w);
                (holds, Bound::AnyMoment)
            }
        }
    }

    fn context_holds(&self, context: &ContextIs, strict_true: bool) -> bool {
        let unknown = || {
            if context.fail_closed {
                strict_true
            } else {
                false
            }
        };
        if let Some(max_age_ms) = context.max_age_ms {
            let max_age = ms(max_age_ms);
            let Some((time, value)) = self.env.latest_context_at_or_before(&context.key, &self.w)
            else {
                return unknown();
            };
            if self.env.now.since(time) <= max_age {
                self.w.note(time.plus(max_age).plus(1));
                value == context.is
            } else {
                unknown()
            }
        } else {
            match self
                .env
                .ix
                .context
                .get(context.key.as_str())
                .and_then(|values| values.values().next_back())
            {
                Some(value) => *value == context.is,
                None => unknown(),
            }
        }
    }

    /// Whether the schedule holds now, and how long that answer lasts. What is
    /// kept is good from when it was worked out until the schedule's next boundary.
    fn schedule(&mut self, schedule: &Schedule) -> (bool, Bound) {
        let now = self.env.now;
        let slot = self.schedule;
        self.schedule += 1;
        if let Some((at, next, holds)) = self.cache.schedules.get(slot) {
            if *at <= now && next.is_none_or(|next| now < next) {
                self.w.note_opt(*next);
                return (*holds, next.map_or(Bound::AnyMoment, Bound::Until));
            }
        }
        let mut next: Option<TimeMs> = None;
        let holds = time::schedule_holds(self.r.zone, schedule, now, |t| {
            if t > now && next.is_none_or(|n| t < n) {
                next = Some(t);
            }
        });
        if self.cache.schedules.len() <= slot {
            self.cache
                .schedules
                .resize(slot + 1, (TimeMs(0), Some(TimeMs(0)), false));
        }
        self.cache.schedules[slot] = (now, next, holds);
        self.w.note_opt(next);
        (holds, next.map_or(Bound::AnyMoment, Bound::Until))
    }

    fn aggregate(&mut self, a: &Aggregate, index: u32, in_exit: bool) -> (bool, Bound) {
        let now = self.env.now;
        let (start, end) = self.window(a.window);
        let rolling = match a.window {
            Window::RollingMs(length) => Some(ms(length)),
            _ => None,
        };
        // When each silent device's silence inside the window began, and the
        // value before their silent time was added.
        let mut silent: Vec<TimeMs> = Vec::new();
        let before_silence: f64;
        let value = if let Source::Events { .. } = a.source {
            let v = self.events_value(&a.source, start, end, rolling);
            before_silence = v;
            v
        } else if let Some(length) = rolling {
            let v = self.rolling_value(a, index, in_exit, start, length);
            before_silence = v;
            v
        } else {
            let mut value = self.own_value(a, index, in_exit, start, end);
            if is_shared(a) {
                value += self.contributed(index, start);
                before_silence = value;
                // Silence only adds usage to `when` (making blocks tighter),
                // never to `unless` (which would loosen a block when a device
                // goes silent).
                if !in_exit
                    && a.source == Source::TargetSeconds
                    && self.r.rule.on_silence.policy == SilencePolicy::CountAsUsage
                {
                    for since in self.silent_since() {
                        let from = since.max(start);
                        value += now.since(from).max(0) as f64 / 1000.0;
                        silent.push(from);
                    }
                }
            } else {
                before_silence = value;
            }
            value
        };
        let holds = compare(a.cmp, value, a.value);
        // Silent time grows with the clock: wake at the first millisecond at
        // which the comparison comes out differently. Past the window's end
        // the value starts again, and that end is already reported.
        if let (false, Some(end)) = (silent.is_empty(), end) {
            let after = |wait: i64| {
                let then = now.plus(wait);
                let silence = silent
                    .iter()
                    .map(|from| then.since(*from).max(0) as f64 / 1000.0);
                compare(a.cmp, silence.fold(before_silence, |v, s| v + s), a.value)
            };
            if let Some(wait) = time::first_change(holds, end.since(now), after) {
                self.w.note(now.plus(wait));
            }
        }
        let bound = if holds
            && matches!(a.window, Window::Day | Window::Week | Window::Hour)
            && matches!(a.cmp, Cmp::Over | Cmp::AtLeast)
            && !matches!(a.source, Source::Events { field: Some(_), .. })
            && compare(a.cmp, before_silence, a.value)
        {
            end.map_or(Bound::AnyMoment, Bound::Until)
        } else {
            Bound::AnyMoment
        };
        (holds, bound)
    }

    /// The window an aggregate covers now: `[start, end)`, open-ended for
    /// sessions and rolling windows.
    fn window(&mut self, window: Window) -> (TimeMs, Option<TimeMs>) {
        let now = self.env.now;
        let (zone, resets) = (self.r.zone, self.r.rule.time.day_resets);
        let slot = match window {
            Window::Day => 0,
            Window::Week => 1,
            Window::Hour => 2,
            Window::Session => {
                // An unlock dated ahead of the clock (the clock was set
                // back) starts a new session when the clock reaches it.
                let ahead = (now.plus(1), first_id());
                if let Some((next, _)) = self.env.ix.unlocks.range(ahead..).next() {
                    self.w.note(*next);
                }
                return (self.session_start(), None);
            }
            Window::RollingMs(length) => return (now.minus(ms(length)), None),
        };
        let kept = self.cache.windows[slot].filter(|(at, _, end)| *at <= now && now < *end);
        let (_, start, end) = kept.unwrap_or_else(|| {
            let (start, end) = match window {
                Window::Day => time::day_window(zone, resets, now),
                Window::Week => time::week_window(zone, resets, now),
                _ => time::hour_window(zone, now),
            };
            (now, start, end)
        });
        self.cache.windows[slot] = Some((kept.map_or(now, |(at, _, _)| at), start, end));
        self.w.note(end);
        (start, Some(end))
    }

    /// The latest unlock of this device, or the beginning of time if none is known.
    fn session_start(&self) -> TimeMs {
        let now = self.env.now;
        self.env
            .ix
            .unlocks
            .range(..(now.plus(1), first_id()))
            .next_back()
            .map_or(TimeMs(i64::MIN), |(t, _)| *t)
    }

    /// Whether one of this device's activities matches an aggregate's target
    /// (the aggregate's own `target`, or the rule's when absent), as what was
    /// in front before an open (`from`) or as anything else.
    fn matches_as(
        &mut self,
        index: u32,
        target: Option<&Target>,
        in_exit: bool,
        act: u32,
        from: bool,
    ) -> bool {
        let slot = act as usize;
        let use_rule_memo = target.is_none() && !in_exit;
        let cached = {
            let memo = &mut self.cache.memo;
            let entry = if use_rule_memo {
                &mut memo.rule
            } else {
                memo.extra.entry(index).or_default()
            };
            let by_act = if from {
                &mut entry.by_from
            } else {
                &mut entry.by_act
            };
            if by_act.len() <= slot {
                by_act.resize(slot + 1, 0);
            }
            by_act[slot]
        };
        if cached != 0 {
            return cached == 2;
        }
        let env = self.env;
        let ActOwned {
            app,
            domain,
            service,
            category,
            section,
        } = &env.ix.acts[slot];
        let act = Act {
            device: env.me(),
            app: app.as_deref(),
            domain: domain.as_deref(),
            service: service.as_deref(),
            category: category.as_deref(),
            section: section.as_deref(),
            local: None,
        };
        let base_view = if in_exit {
            View::allow(self.r)
        } else {
            View::block(self.r)
        };
        let view = if from { base_view.flipped() } else { base_view };
        let resolved_target = target.unwrap_or(&self.r.rule.target);
        let matches = env.matches(resolved_target, &act, view, &self.memo_w);
        let memo = &mut self.cache.memo;
        let entry = if use_rule_memo {
            &mut memo.rule
        } else {
            memo.extra.entry(index).or_default()
        };
        let by_act = if from {
            &mut entry.by_from
        } else {
            &mut entry.by_act
        };
        by_act[slot] = if matches { 2 } else { 1 };
        matches
    }

    /// Whether an open moved the front into the aggregate's target: what it
    /// opened matches, and what was in front before it, if known, doesn't.
    /// Matching `from` makes an open count less, so there mappings apply in
    /// the flipped direction (`docs/engine.md`, "Mappings").
    fn opened(
        &mut self,
        index: u32,
        target: Option<&Target>,
        in_exit: bool,
        act: u32,
        from: Option<u32>,
    ) -> bool {
        self.matches_as(index, target, in_exit, act, false)
            && !from.is_some_and(|from| self.matches_as(index, target, in_exit, from, true))
    }

    /// Whether a piece of usage counts toward the aggregate's target: it
    /// matches, and for time in a floating mini viewer, what was in front
    /// meanwhile (`over`) doesn't, since that already counts the same time
    /// (`docs/engine.md`, "Mini viewers").
    fn used(
        &mut self,
        index: u32,
        target: Option<&Target>,
        in_exit: bool,
        act: u32,
        over: Option<u32>,
    ) -> bool {
        self.opened(index, target, in_exit, act, over)
    }

    /// This device's own value of a target aggregate over a calendar or
    /// session window. The running value is kept and catches up on usage and
    /// opens that arrived since; it starts again when the window moves or a
    /// mapping changes which activities match.
    fn own_value(
        &mut self,
        a: &Aggregate,
        index: u32,
        in_exit: bool,
        start: TimeMs,
        end: Option<TimeMs>,
    ) -> f64 {
        let ix = self.env.ix;
        let generation = self.cache.memo.generation;
        let kept = self.cache.running.remove(&index).filter(|running| {
            running.generation == generation
                && running.start == start
                && running.end == end
                && running.seen >= ix.log_base
        });
        let mut running = kept.unwrap_or(Running {
            generation,
            start,
            end,
            seen: usize::MAX,
            ms: 0,
            items: 0,
            count: 0,
        });
        if running.seen == usize::MAX {
            let from = (start.minus(ix.longest_usage_ms), first_id());
            let until = (end.unwrap_or(TimeMs(i64::MAX)), first_id());
            match a.source {
                Source::TargetOpens => {
                    for ((time, _), open) in ix.opens.range((start, first_id())..until) {
                        self.count(&mut running, a, index, in_exit, open.delta(true, *time));
                    }
                }
                _ => {
                    for ((time, _), usage) in ix.usage.range(from..until) {
                        self.count(&mut running, a, index, in_exit, usage.delta(true, *time));
                    }
                }
            }
        } else {
            for delta in &ix.log[running.seen - ix.log_base..] {
                self.count(&mut running, a, index, in_exit, *delta);
            }
        }
        running.seen = ix.log_end();
        let value = match a.source {
            Source::TargetSeconds => running.ms as f64 / 1000.0,
            // An empty sum, as summing no items gives it.
            _ if running.count == 0 => std::iter::empty::<f64>().sum(),
            Source::TargetItems => running.items as f64,
            _ => running.count as f64,
        };
        self.cache.running.insert(index, running);
        value
    }

    /// Adds one usage interval or open to a running value, or takes it out.
    fn count(
        &mut self,
        running: &mut Running,
        a: &Aggregate,
        index: u32,
        in_exit: bool,
        delta: Delta,
    ) {
        let (start, end) = (running.start, running.end);
        let inside = start <= delta.start && end.is_none_or(|end| delta.start < end);
        let sign = if delta.added { 1 } else { -1 };
        let target = a.target.as_ref();
        match (&a.source, delta.usage) {
            (Source::TargetSeconds, Some((usage_end, _))) => {
                let from = delta.start.max(start);
                let to = end.map_or(usage_end, |end| usage_end.min(end));
                if to > from && self.used(index, target, in_exit, delta.act, delta.from) {
                    running.ms = running.ms.saturating_add(sign * to.since(from));
                }
            }
            (Source::TargetItems, Some((_, items))) => {
                if inside && self.used(index, target, in_exit, delta.act, delta.from) {
                    running.items = running.items.wrapping_add_signed(sign * i64::from(items));
                    running.count = running.count.wrapping_add_signed(sign);
                }
            }
            (Source::TargetOpens, None) => {
                if inside && self.opened(index, target, in_exit, delta.act, delta.from) {
                    running.count = running.count.wrapping_add_signed(sign);
                }
            }
            _ => {}
        }
    }

    /// This device's own value of a target aggregate over the last `length`
    /// milliseconds, worked out from the events each time. Reports exactly
    /// when the comparison with the threshold will flip as the window slides.
    fn rolling_value(
        &mut self,
        a: &Aggregate,
        index: u32,
        in_exit: bool,
        start: TimeMs,
        length: i64,
    ) -> f64 {
        let ix = self.env.ix;
        let leaves = |t: TimeMs| t.plus(length).plus(1);
        let target = a.target.as_ref();
        match a.source {
            Source::TargetSeconds => {
                // A rolling window has no end: an interval counts from the
                // window's start (or its own) to its own end.
                let mut intervals: Vec<(i64, i64)> = Vec::new();
                let mut total: i64 = 0;
                let from = (start.minus(ix.longest_usage_ms), first_id());
                for ((time, _), usage) in ix.usage.range(from..) {
                    let begin = (*time).max(start);
                    if usage.end > begin && self.used(index, target, in_exit, usage.act, usage.over)
                    {
                        total = total.saturating_add(usage.end.since(begin));
                        intervals.push((time.0, usage.end.0));
                    }
                }
                let holds = |total: i64| compare(a.cmp, total as f64 / 1000.0, a.value);
                if let Some(at) = crossing(&intervals, start.0, total, holds) {
                    self.w.note(TimeMs(at).plus(length));
                }
                total as f64 / 1000.0
            }
            Source::TargetItems => {
                let mut items = Vec::new();
                for ((time, _), usage) in ix.usage.range((start, first_id())..) {
                    if self.used(index, target, in_exit, usage.act, usage.over) {
                        self.w.note(leaves(*time));
                        items.push(f64::from(usage.items));
                    }
                }
                items.into_iter().sum()
            }
            _ => {
                let mut opens = Vec::new();
                for ((time, _), open) in ix.opens.range((start, first_id())..) {
                    if self.opened(index, target, in_exit, open.act, open.from) {
                        self.w.note(leaves(*time));
                        opens.push(1.0);
                    }
                }
                opens.into_iter().sum()
            }
        }
    }

    /// The sum of other devices' contributions for the window starting at `start`.
    fn contributed(&self, index: u32, start: TimeMs) -> f64 {
        self.contributions(index, start)
            .into_iter()
            .map(|(_, value)| value)
            .sum()
    }

    /// Each other device's contribution for the window starting at `start`.
    fn contributions(&self, index: u32, start: TimeMs) -> Vec<(&'a ClientId, f64)> {
        let env = self.env;
        let subject = &self.r.rule.subject;
        env.ix
            .contributions
            .get(&self.r.rule.id)
            .and_then(|by| by.get(&index))
            .into_iter()
            .flatten()
            .filter(|(sender, _)| {
                *sender != env.me()
                    && env
                        .facts
                        .clients
                        .get(*sender)
                        .is_some_and(|c| c.kind == ClientKind::Device && &c.person == subject)
            })
            .filter_map(|(sender, by_time)| by_time.values().next_back().map(|c| (sender, c)))
            .filter(|(_, c)| c.window_start == start && c.value.is_finite())
            .map(|(sender, c)| (sender, c.value.max(0.0)))
            .collect()
    }

    /// What each aggregate over the target counts now, for
    /// [`crate::Engine::explain`]. It reads the same index and matching as
    /// the values evaluation uses.
    pub fn explain(mut self) -> Vec<ExplainedAggregate> {
        let mut out = Vec::new();
        if self.r.unreadable {
            return out;
        }
        let ix = self.env.ix;
        for (index, (a, in_exit)) in aggregates_with_context(&self.r.rule)
            .into_iter()
            .enumerate()
        {
            let index = u32::try_from(index).unwrap_or(u32::MAX);
            if let Source::Events { .. } = a.source {
                continue;
            }
            let (start, end) = self.window(a.window);
            let mut counted = Vec::new();
            // Summed as evaluation sums them, so the values agree exactly.
            let (mut ms_total, mut whole) = (0i64, 0u64);
            let target = a.target.as_ref();
            match a.source {
                Source::TargetSeconds | Source::TargetItems => {
                    let seconds = a.source == Source::TargetSeconds;
                    let from = (start.minus(ix.longest_usage_ms), first_id());
                    for ((time, id), u) in ix.usage.range(from..) {
                        if end.is_some_and(|end| *time >= end) {
                            break;
                        }
                        let begin = (*time).max(start);
                        let until = end.map_or(u.end, |end| u.end.min(end));
                        let counts = if seconds {
                            until > begin
                        } else {
                            *time >= start && u.items > 0
                        };
                        if counts && self.used(index, target, in_exit, u.act, u.over) {
                            if seconds {
                                ms_total = ms_total.saturating_add(until.since(begin));
                            } else {
                                whole += u64::from(u.items);
                            }
                            counted.push(Counted {
                                event: id.clone(),
                                start: begin,
                                end: until.max(begin),
                                items: u.items,
                            });
                        }
                    }
                }
                _ => {
                    let until =
                        end.map_or((self.env.now.plus(1), first_id()), |end| (end, first_id()));
                    for ((time, id), open) in ix.opens.range((start, first_id())..until) {
                        if self.opened(index, target, in_exit, open.act, open.from) {
                            whole += 1;
                            counted.push(Counted {
                                event: id.clone(),
                                start: *time,
                                end: *time,
                                items: 0,
                            });
                        }
                    }
                }
            }
            let contributions = if is_shared(a) {
                self.contributions(index, start)
                    .into_iter()
                    .map(|(sender, value)| (sender.clone(), value))
                    .collect()
            } else {
                Vec::new()
            };
            let own = if a.source == Source::TargetSeconds {
                ms_total as f64 / 1000.0
            } else {
                whole as f64
            };
            out.push(ExplainedAggregate {
                index,
                source: a.source.clone(),
                limit: a.value,
                window_start: start,
                window_end: end,
                counted,
                own,
                contributions,
            });
        }
        out
    }

    fn sender_matches(
        &self,
        from: Option<&ClientId>,
        from_person: Option<&PersonId>,
        sender: &ClientId,
    ) -> bool {
        if let Some(from) = from {
            from == sender
        } else if let Some(person) = from_person {
            self.env
                .facts
                .clients
                .get(sender)
                .is_some_and(|c| c.kind == ClientKind::Device && &c.person == person)
        } else {
            // Unnamed: any client of the rule's owner or subject, so a
            // third person's app can't satisfy or count towards it.
            self.env
                .facts
                .person(sender)
                .is_some_and(|p| *p == self.r.rule.owner || *p == self.r.rule.subject)
        }
    }

    /// For `core/unlock_answer`, maps each `(rule, request)` to the globally
    /// earliest stamped valid answer from a sender permitted by `(from, from_person)`.
    fn earliest_unlock_answers(
        &self,
        from: Option<&ClientId>,
        from_person: Option<&PersonId>,
    ) -> BTreeMap<(&'a RuleId, &'a EventId), (TimeMs, &'a EventId)> {
        let mut earliest: BTreeMap<(&'a RuleId, &'a EventId), (TimeMs, &'a EventId)> =
            BTreeMap::new();
        let Some(index) = self.env.ix.kinds.get(UNLOCK_ANSWER) else {
            return earliest;
        };
        for (time, id) in &index.stamped {
            let Some(e) = self.env.events.get(id) else {
                continue;
            };
            if !self.sender_matches(from, from_person, &e.sender) {
                continue;
            }
            let crate::store::Parsed::UnlockAnswer(ans) = &e.parsed else {
                continue;
            };
            let Some(req_id) = &ans.request else {
                continue;
            };
            let Some(req) = self.env.ix.unlock_requests.get(req_id) else {
                continue;
            };
            if req.person != self.r.rule.subject
                || req.rule != ans.rule
                || *time < req.received
                || *time > req.expires_at
            {
                continue;
            }
            let key = (&ans.rule, req_id);
            let order = (*time, &e.id);
            match earliest.get(&key) {
                Some(&prev) if prev <= order => {}
                _ => {
                    earliest.insert(key, order);
                }
            }
        }
        earliest
    }

    /// Whether `e` (received at `time`) is a valid `core/unlock_answer` for
    /// this rule under `(from, from_person)` and `earliest`.
    fn unlock_answer_counts(
        &self,
        e: &'a crate::store::Stored,
        time: TimeMs,
        earliest: &BTreeMap<(&'a RuleId, &'a EventId), (TimeMs, &'a EventId)>,
    ) -> bool {
        if e.received.is_none() {
            return false;
        }
        let crate::store::Parsed::UnlockAnswer(ans) = &e.parsed else {
            return false;
        };
        match &ans.request {
            None => true,
            Some(req_id) => earliest
                .get(&(&ans.rule, req_id))
                .is_some_and(|&(t, id)| t == time && id == &e.id),
        }
    }

    /// For a non-`grants_ms` rolling `core/unlock_answer` exit that is
    /// currently lifted, returns when the rolling lift ends (`latest + length + 1`).
    fn rolling_exit_lifted_until(&self, cond: &Condition) -> Option<TimeMs> {
        let parts: Vec<&Condition> = match cond {
            Condition::All(parts) => parts.iter().collect(),
            other => vec![other],
        };
        let mut until: Option<TimeMs> = None;
        for part in parts {
            let Condition::Aggregate(Aggregate {
                source:
                    Source::Events {
                        kind,
                        from,
                        from_person,
                        field: None,
                        matching,
                    },
                window: Window::RollingMs(length),
                cmp: Cmp::AtLeast,
                value,
                ..
            }) = part
            else {
                continue;
            };
            if kind != UNLOCK_ANSWER || (*value - 1.0).abs() > f64::EPSILON {
                continue;
            }
            let length_ms = ms(*length);
            let start = self.env.now.minus(length_ms);
            let Some(index) = self.env.ix.kinds.get(UNLOCK_ANSWER) else {
                continue;
            };
            let earliest = self.earliest_unlock_answers(from.as_ref(), from_person.as_ref());
            let max_end = index
                .stamped
                .range((start, first_id())..(self.env.now.plus(1), first_id()))
                .filter_map(|(time, id)| Some((self.env.events.get(id)?, *time)))
                .filter(|(e, _)| {
                    self.sender_matches(from.as_ref(), from_person.as_ref(), &e.sender)
                })
                .filter(|(e, time)| self.unlock_answer_counts(e, *time, &earliest))
                .filter(|(e, _)| {
                    matching.iter().all(|(key, val)| {
                        e.body.data.get(key).and_then(|v| v.as_str()) == Some(val)
                    })
                })
                .map(|(_, time)| time.plus(length_ms).plus(1))
                .max();
            if let Some(end) = max_end {
                until = Some(until.map_or(end, |prev| prev.min(end)));
            }
        }
        until
    }

    fn events_value(
        &self,
        source: &Source,
        start: TimeMs,
        end: Option<TimeMs>,
        rolling: Option<i64>,
    ) -> f64 {
        let Source::Events {
            kind,
            from,
            from_person,
            field,
            matching,
        } = source
        else {
            return 0.0;
        };
        let env = self.env;
        let Some(index) = env.ix.kinds.get(kind) else {
            return 0.0;
        };
        let now = env.now;
        let until = (end.unwrap_or(TimeMs(i64::MAX)), first_id());
        let stamped = index
            .stamped
            .range((start, first_id())..until)
            .map(|(time, id)| (id, *time));
        let unsent_counts = start <= now && end.is_none_or(|end| now < end);
        let unsent = index
            .unsent
            .iter()
            .filter(|_| unsent_counts)
            .map(|id| (id, now));
        let (zone, resets) = (self.r.zone, self.r.rule.time.day_resets);
        let earliest_answers = (kind.as_str() == UNLOCK_ANSWER)
            .then(|| self.earliest_unlock_answers(from.as_ref(), from_person.as_ref()));
        // Summed in event id order, so the total doesn't depend on how the
        // events are indexed.
        let mut values: Vec<(&EventId, f64)> = stamped
            .chain(unsent)
            .filter_map(|(id, time)| Some((env.events.get(id)?, time)))
            .filter(|(e, _)| self.sender_matches(from.as_ref(), from_person.as_ref(), &e.sender))
            .filter(|(e, _)| {
                kind.as_str() != ATTESTATION || env.facts.is_own_act(e, &self.r.rule.subject)
            })
            .filter(|(e, time)| match &earliest_answers {
                Some(earliest) => self.unlock_answer_counts(e, *time, earliest),
                None => true,
            })
            .filter(|(e, _)| {
                matching.iter().all(|(key, value)| {
                    e.body.data.get(key).and_then(|v| v.as_str()) == Some(value)
                })
            })
            // An attestation that names its day counts only within it. An
            // unsent one counts as now, so it stops counting when the day
            // ends.
            .filter(|(e, time)| {
                if kind.as_str() != ATTESTATION {
                    return true;
                }
                let Some((day, day_end)) = time::stated_day(zone, resets, &e.body.data) else {
                    return true;
                };
                if e.received.is_none() {
                    self.w.note(day);
                    self.w.note(day_end);
                }
                day <= *time && *time < day_end
            })
            .map(|(e, time)| {
                if let Some(length) = rolling {
                    self.w.note(time.plus(length).plus(1));
                }
                let value = match field {
                    Some(field) => e
                        .body
                        .data
                        .get(field)
                        .and_then(|v| v.as_f64())
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0),
                    None => 1.0,
                };
                (&e.id, value)
            })
            .collect();
        values.sort_unstable_by(|a, b| a.0.cmp(b.0));
        values.into_iter().map(|(_, value)| value).sum()
    }

    // ---- silence ----

    /// For each silent device of the rule's subject, when its silence began
    /// (its last heartbeat, or the beginning of time if it never sent one).
    /// Empty if this device hasn't itself heard from the relay within the
    /// rule's silence threshold.
    fn silent_since(&mut self) -> Vec<TimeMs> {
        let env = self.env;
        let now = env.now;
        let after = ms(self.r.rule.on_silence.after_ms);
        let heard = env.heard_within(after);
        self.heard = Some((after, heard));
        if !heard {
            return Vec::new();
        }
        let subject = &self.r.rule.subject;
        env.facts
            .clients
            .iter()
            .filter(|(id, c)| {
                c.kind == ClientKind::Device && !c.keeper && &c.person == subject && *id != env.me()
            })
            .filter_map(|(id, _)| {
                let last = env
                    .ix
                    .heartbeats
                    .get(id)
                    .and_then(|set| set.iter().next_back());
                match last {
                    Some((last, _)) if now.since(*last) <= after => {
                        self.w.note(last.plus(after).plus(1));
                        None
                    }
                    Some((last, _)) => Some(*last),
                    None => Some(TimeMs(i64::MIN)),
                }
            })
            .collect()
    }
}

/// When a rolling sum of seconds crosses its threshold as the window slides.
///
/// `intervals` are the `(start, end)` of the usage that counts, `window` is
/// where the window starts now and `total` the milliseconds inside it. As the
/// window's start moves forward the total can only shrink. Returns the first
/// window start after `window` at which `holds(total)` differs from now, or
/// `None` if it never will.
fn crossing(
    intervals: &[(i64, i64)],
    window: i64,
    total: i64,
    holds: impl Fn(i64) -> bool,
) -> Option<i64> {
    let now_holds = holds(total);
    if holds(0) == now_holds {
        return None;
    }
    // The total shrinks by one millisecond per millisecond for every
    // interval the window's start is inside.
    let mut inside: i128 = 0;
    let mut edges: Vec<(i64, i128)> = Vec::with_capacity(intervals.len() * 2);
    for &(start, end) in intervals {
        if start > window {
            edges.push((start, 1));
        } else {
            inside += 1;
        }
        edges.push((end, -1));
    }
    edges.sort_unstable();
    let total_at = |from: i64, total: i128, inside: i128, at: i64| -> i64 {
        let left = total - inside * (i128::from(at) - i128::from(from));
        i64::try_from(left.max(0)).unwrap_or(i64::MAX)
    };
    let (mut from, mut total) = (window, i128::from(total));
    for (edge, change) in edges {
        if edge > from {
            if holds(total_at(from, total, inside, edge)) != now_holds {
                // It flips somewhere in `(from, edge]`: find the first step.
                let (mut low, mut high) = (from, edge);
                while high - low > 1 {
                    let middle = low + (high - low) / 2;
                    if holds(total_at(from, total, inside, middle)) != now_holds {
                        high = middle;
                    } else {
                        low = middle;
                    }
                }
                return Some(high);
            }
            total -= inside * (i128::from(edge) - i128::from(from));
            from = edge;
        }
        inside += change;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::crossing;

    /// The total at a window start, the slow way.
    fn total(intervals: &[(i64, i64)], window: i64) -> i64 {
        intervals
            .iter()
            .map(|(start, end)| (end - (*start).max(window)).max(0))
            .sum()
    }

    #[test]
    fn crossing_is_the_first_window_start_where_the_answer_differs() {
        let intervals = [(0, 600), (500, 900), (2_000, 2_300), (2_300, 2_301)];
        for threshold in [0, 1, 299, 300, 301, 650, 1_000, 1_600, 5_000] {
            for window in [-50, 0, 10, 550, 899, 900, 1_500, 2_100, 2_301, 3_000] {
                let counted: Vec<_> = intervals
                    .iter()
                    .copied()
                    .filter(|(_, end)| *end > window)
                    .collect();
                let holds = |total: i64| total > threshold;
                let now = holds(total(&counted, window));
                let expected = (window + 1..4_000).find(|w| holds(total(&counted, *w)) != now);
                assert_eq!(
                    crossing(&counted, window, total(&counted, window), holds),
                    expected,
                    "threshold {threshold}, window {window}"
                );
            }
        }
    }
}
