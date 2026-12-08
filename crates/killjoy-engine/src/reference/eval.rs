//! Rule evaluation over an [`Index`] at one moment.
//!
//! Every comparison against the clock also reports the instant at which its
//! answer would flip, through [`Ctx::wake`]. The earliest such instant is the
//! evaluation's `next_change`.

use std::cell::Cell;
use std::collections::BTreeMap;

use chrono_tz::Tz;
use killjoy_model::{
    category_covers, Aggregate, ClientId, ClientKind, Cmp, Condition, ContextIs, DeviceMatch,
    EventId, Label, MappingOp, Matcher, PersonId, PlaceCondition, PlaceZone, PlaceZoneKey, Rule,
    RuleId, RuleKind, Scope, SilencePolicy, Source, Target, TimeMs, Window,
};

use super::index::{Act, Index, MappingEntry, PlaceEntry, RuleEntry, UsageEntry};
use crate::eval::Bound;
use crate::facts::Facts;
use crate::time;

pub(crate) struct Ctx<'a> {
    pub facts: &'a Facts,
    pub now: TimeMs,
    pub last_heard: Option<TimeMs>,
    pub ix: Index<'a>,
    wake: Cell<Option<TimeMs>>,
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
pub(crate) fn walk_aggregates<'c>(condition: &'c Condition, visit: &mut impl FnMut(&'c Aggregate)) {
    match condition {
        Condition::All(parts) | Condition::Any(parts) => {
            parts.iter().for_each(|p| walk_aggregates(p, visit));
        }
        Condition::Not(inner) => walk_aggregates(inner, visit),
        Condition::Aggregate(aggregate) => visit(aggregate),
        _ => {}
    }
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
pub(crate) fn is_shared(aggregate: &Aggregate) -> bool {
    aggregate.scope == Scope::Shared
        && matches!(aggregate.window, Window::Day | Window::Week | Window::Hour)
        && !matches!(aggregate.source, Source::Events { .. })
}

impl<'a> Ctx<'a> {
    pub fn new(facts: &'a Facts, now: TimeMs, last_heard: Option<TimeMs>, ix: Index<'a>) -> Self {
        Self {
            facts,
            now,
            last_heard,
            ix,
            wake: Cell::new(None),
        }
    }

    pub fn next_change(&self) -> Option<TimeMs> {
        self.wake.get()
    }

    /// An unsent rule counts as received now, so which event wins a
    /// contested rule id changes as the clock passes the others' times.
    pub fn note_contested_ids(&self) {
        for (unsent, times) in self.ix.claims.values() {
            for t in times.iter().filter(|_| *unsent) {
                self.wake(*t);
                self.wake(t.plus(1));
            }
        }
    }

    /// Notes that an answer may change at `t`.
    fn wake(&self, t: TimeMs) {
        if t > self.now && self.wake.get().is_none_or(|w| t < w) {
            self.wake.set(Some(t));
        }
    }

    fn me(&self) -> &'a killjoy_model::ClientId {
        &self.facts.this_device
    }

    pub fn applies_here(&self, r: &RuleEntry) -> bool {
        self.facts.is_here(&r.rule.subject)
    }

    // ---- lifecycle ----

    /// When a loosening change received at `received` starts to count
    /// against block `b`: at once if it is no newer than the block, otherwise
    /// once it has stood for the block's retirement terms. `subject` is what an
    /// approval must name. `None` while it can't count yet for want of approval.
    pub fn loosening_from(&self, received: TimeMs, b: &RuleEntry, subject: &str) -> Option<TimeMs> {
        if received <= b.received {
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
            .iter()
            .filter(|a| a.subject == subject && a.person == person)
            .map(|a| a.received)
            .min()
    }

    /// Earliest stamped buyout event matching `r.rule.retire.or_event`
    /// received at or after `r.received`.
    fn buyout_at(&self, r: &RuleEntry) -> Option<TimeMs> {
        if r.rule.kind != RuleKind::Block || !r.retirable || r.unsent {
            return None;
        }
        let ev = r.rule.retire.or_event.as_ref()?;
        self.ix
            .countable
            .iter()
            .filter(|e| {
                !e.unsent
                    && e.kind == ev.kind
                    && e.sender == &ev.from
                    && e.time >= r.received
                    && ev
                        .matching
                        .iter()
                        .all(|(key, value)| e.data.get(key).and_then(|v| v.as_str()) == Some(value))
            })
            .map(|e| e.time)
            .min()
    }

    /// When the rule stops applying, if a retirement that counts exists.
    pub fn retired_at(&self, r: &RuleEntry) -> Option<TimeMs> {
        if r.event.as_str() == crate::facts::MISSING_EVENT {
            return self.released_at(r);
        }
        let owner = &r.rule.owner;
        let retire_at =
            self.ix
                .retires
                .iter()
                .filter(|x| x.rule == &r.rule.id && x.person == owner && x.can_retire)
                .filter_map(|x| {
                    let effect = match r.rule.kind {
                        RuleKind::Allow => Some(x.received),
                        RuleKind::Block => self.on_terms(x.received, r, x.event.as_str()),
                    }?;
                    let mut cancels = self.ix.cancels.iter().filter(|c| {
                        c.retire == x.event && c.person == owner && c.received < effect
                    });
                    let cancelled = cancels.clone().next().is_some();
                    if cancelled && cancels.all(|c| c.unsent) {
                        // Only unsent cancels hold it: the retirement takes
                        // effect when its time comes.
                        self.wake(effect);
                    }
                    (!cancelled).then_some(effect)
                })
                .min();
        let at = [retire_at, self.buyout_at(r)].into_iter().flatten().min();
        if let Some(at) = at {
            self.wake(at);
        }
        at
    }

    /// When a rule standing for what this device is missing from a device
    /// stops applying: the earliest release of that device counting here,
    /// once its delay has passed, that no cancellation counting here and
    /// received before then stopped.
    fn released_at(&self, r: &RuleEntry) -> Option<TimeMs> {
        let at = self
            .ix
            .releases
            .iter()
            .filter(|x| crate::facts::missing_rule_id(x.device) == r.rule.id)
            .filter_map(|x| {
                let effect = x.received.plus(self.facts.release_delay_ms);
                let mut cancels = self.ix.cancels.iter().filter(|c| {
                    c.retire == x.event
                        && c.received < effect
                        && self.facts.cancels_release(
                            c.sender,
                            (!c.unsent).then_some(c.received),
                            &x.signer,
                            x.device,
                        )
                });
                let cancelled = cancels.clone().next().is_some();
                if cancelled && cancels.all(|c| c.unsent) {
                    self.wake(effect);
                }
                (!cancelled).then_some(effect)
            })
            .min();
        if let Some(at) = at {
            self.wake(at);
        }
        at
    }

    /// Started and not retired. A block starts when this device holds it,
    /// whatever its stamp; an allow at its stamp.
    pub fn live(&self, r: &RuleEntry) -> bool {
        let started = r.rule.kind == RuleKind::Block || {
            self.wake(r.received);
            r.received <= self.now
        };
        started && self.retired_at(r).is_none_or(|at| self.now < at)
    }

    pub fn when_holds(&self, r: &RuleEntry) -> bool {
        self.when_holds_and_bound(r).0
    }

    pub fn when_holds_and_bound(&self, r: &RuleEntry) -> (bool, Bound) {
        if r.unreadable {
            return (true, Bound::Never);
        }
        let strict_true = r.rule.kind == RuleKind::Block;
        let (holds, mut bound) = self.cond_bound(r, r, &r.rule.when, &mut 0, false, strict_true);
        let enforced = r.rule.kind == RuleKind::Block
            && r.rule.on_silence.policy == SilencePolicy::Enforce
            && !self.silent_since(r).is_empty();
        if !holds && enforced {
            bound = Bound::AnyMoment;
        }
        (holds || enforced, bound)
    }

    /// Whether the exit condition holds now. `None` if the rule has no exit.
    pub fn exit_holds(&self, r: &RuleEntry) -> Option<bool> {
        let exit = r.rule.unless.as_ref()?;
        let mut first = 0;
        walk_aggregates(&r.rule.when, &mut |_| first += 1);
        Some(self.cond_bound(r, r, &exit.when, &mut first, true, false).0)
    }

    pub fn lifted(&self, r: &RuleEntry) -> bool {
        let Some(exit) = &r.rule.unless else {
            return false;
        };
        match exit.grants_ms {
            None => self.exit_holds(r).unwrap_or(false),
            Some(grants) => self.exit_receipts(r).any(|received| {
                let Some(start) = received else {
                    return false;
                };
                let end = start.plus(ms(grants));
                self.wake(start);
                self.wake(end);
                start <= self.now && self.now < end
            }),
        }
    }

    /// When a granted exit (or rolling `core/unlock_answer` exit) that lifts
    /// the rule now ends. `None` if the rule isn't lifted that way at the moment.
    pub fn lifted_until(&self, r: &RuleEntry) -> Option<TimeMs> {
        let exit = r.rule.unless.as_ref()?;
        match exit.grants_ms {
            Some(grants) => self
                .exit_receipts(r)
                .flatten()
                .map(|start| (start, start.plus(ms(grants))))
                .filter(|(start, end)| *start <= self.now && self.now < *end)
                .map(|(_, end)| end)
                .max(),
            None => self.rolling_exit_lifted_until(r, &exit.when),
        }
    }

    fn rolling_exit_lifted_until(&self, r: &RuleEntry, cond: &Condition) -> Option<TimeMs> {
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
            if kind != killjoy_model::UNLOCK_ANSWER || (*value - 1.0).abs() > f64::EPSILON {
                continue;
            }
            let length_ms = ms(*length);
            let start = self.now.minus(length_ms);
            let earliest = self.earliest_unlock_answers(r, from.as_ref(), from_person.as_ref());
            let max_end = self
                .ix
                .countable
                .iter()
                .filter(|e| {
                    e.kind == killjoy_model::UNLOCK_ANSWER
                        && self.may_count(r, from.as_ref(), from_person.as_ref(), e.sender)
                        && self.unlock_answer_counts(e, &earliest)
                        && start <= e.time
                        && e.time <= self.now
                        && matching
                            .iter()
                            .all(|(key, val)| e.data.get(key).and_then(|v| v.as_str()) == Some(val))
                })
                .map(|e| e.time.plus(length_ms).plus(1))
                .max();
            if let Some(end) = max_end {
                until = Some(until.map_or(end, |prev| prev.min(end)));
            }
        }
        until
    }

    /// `received` of each `exit_used` receipt for the rule from a device of its subject.
    pub fn exit_receipts<'s>(
        &'s self,
        r: &'s RuleEntry,
    ) -> impl Iterator<Item = Option<TimeMs>> + 's {
        self.ix
            .exits
            .iter()
            .filter(move |x| x.rule == &r.rule.id && x.person == &r.rule.subject)
            .map(|x| x.received)
    }

    pub fn block_in_force(&self, r: &RuleEntry) -> bool {
        r.rule.kind == RuleKind::Block
            && self.applies_here(r)
            && self.live(r)
            && self.when_holds(r)
            && !self.lifted(r)
    }

    pub fn allow_in_force(&self, r: &RuleEntry) -> bool {
        r.rule.kind == RuleKind::Allow
            && self.applies_here(r)
            && self.live(r)
            && self.cond_bound(r, r, &r.rule.when, &mut 0, false, false).0
    }

    pub fn allow_when_against(&self, a: &RuleEntry, b: &RuleEntry) -> bool {
        if !has_place(&a.rule.when) {
            return true;
        }
        self.cond_bound(a, b, &a.rule.when, &mut 0, false, false).0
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
        allows: &[(&RuleEntry, bool, Bound)],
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

        if b.retirable {
            bound = bound.min(Bound::Until(without_approver(self.now)));
            for x in self
                .ix
                .retires
                .iter()
                .filter(|x| x.rule == &b.rule.id && x.person == &b.rule.owner && x.can_retire)
            {
                let min_eff = without_approver(x.received);
                let cancelled = self.ix.cancels.iter().any(|c| {
                    c.retire == x.event
                        && c.person == &b.rule.owner
                        && !c.unsent
                        && c.received < min_eff
                });
                if !cancelled {
                    bound = bound.min(Bound::Until(min_eff));
                }
            }
        }

        for &(a, a_when, a_bound) in allows {
            if a.received > self.now {
                bound = bound.min(Bound::Until(a.received));
                continue;
            }
            if self.allow_wins(a, b) {
                if !a_when || has_place(&a.rule.when) {
                    bound = bound.min(a_bound);
                }
            } else if b.retirable {
                let min_from = without_approver(a.received);
                if min_from > self.now {
                    bound = bound.min(Bound::Until(min_from));
                } else {
                    bound = Bound::AnyMoment;
                }
            }
        }

        let mut has_unsent_mapping = false;
        let mut has_now_mapping = false;
        for m in &self.ix.mappings {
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
            if m.add_allow && b.retirable && !b.unsent && m_recv > b.received {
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

        let mut has_unsent_place = false;
        let mut has_now_place = false;
        for p in &self.ix.places {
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
            if p.add_allow && b.retirable && !b.unsent && p_recv > b.received {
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

    /// Whether allow `a` beats block `b`. Both are assumed to match.
    pub fn allow_wins(&self, a: &RuleEntry, b: &RuleEntry) -> bool {
        self.loosening_from(a.received, b, a.rule.id.as_str())
            .is_some_and(|from| {
                self.wake(from);
                from <= self.now
            })
    }

    // ---- conditions ----

    /// Evaluates every branch, without short-circuiting, so aggregates are
    /// numbered consistently and every boundary is reported. Returns whether
    /// the condition holds and how long that truth value is certain to last.
    pub fn cond_bound(
        &self,
        r: &RuleEntry,
        view_against: &RuleEntry,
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
                    let (holds, bound) =
                        self.cond_bound(r, view_against, p, next, in_exit, strict_true);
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
                    let (holds, bound) =
                        self.cond_bound(r, view_against, p, next, in_exit, strict_true);
                    min_all = min_all.min(bound);
                    if holds {
                        any = true;
                        max_true = max_true.max(bound);
                    }
                }
                (any, if any { max_true } else { min_all })
            }
            Condition::Not(inner) => {
                let (holds, bound) =
                    self.cond_bound(r, view_against, inner, next, in_exit, !strict_true);
                (!holds, bound)
            }
            Condition::Aggregate(aggregate) => {
                let index = *next;
                *next += 1;
                self.aggregate(r, aggregate, index, in_exit)
            }
            Condition::Schedule(schedule) => {
                let mut next_b: Option<TimeMs> = None;
                let holds = time::schedule_holds(r.zone, schedule, self.now, |t| {
                    self.wake(t);
                    if t > self.now && next_b.is_none_or(|n| t < n) {
                        next_b = Some(t);
                    }
                });
                (holds, next_b.map_or(Bound::AnyMoment, Bound::Until))
            }
            Condition::Between { from, to } => {
                self.wake(*from);
                self.wake(*to);
                if *from <= self.now && self.now < *to {
                    (true, Bound::Until(*to))
                } else if self.now < *from {
                    (false, Bound::Until(*from))
                } else {
                    (false, Bound::Never)
                }
            }
            Condition::Context(context) => {
                (self.context_holds(context, strict_true), Bound::AnyMoment)
            }
            Condition::Device(dev) => match dev {
                DeviceMatch::Client(id) => (*id == self.facts.this_device, Bound::Never),
                DeviceMatch::Platform(platform) => match self.this_platform() {
                    Some(mine) => {
                        let bound = if self.facts.this_platform.is_some() {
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
                    against: view_against,
                    stricter: if strict_true {
                        MappingOp::Add
                    } else {
                        MappingOp::Remove
                    },
                };
                (self.place_holds(r, pc, view, strict_true), Bound::AnyMoment)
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
            let Some((time, value)) = self.latest_context_at_or_before(&context.key) else {
                return unknown();
            };
            if self.now.since(time) <= max_age {
                self.wake(time.plus(max_age).plus(1));
                value == context.is
            } else {
                unknown()
            }
        } else {
            match self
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

    fn latest_context_at_or_before(&self, key: &str) -> Option<(TimeMs, &str)> {
        let values = self.ix.context.get(key)?;
        let mut best: Option<((TimeMs, &EventId), &str)> = None;
        for (&(t, id), &v) in values {
            if t > self.now {
                self.wake(t);
                continue;
            }
            if best.is_none_or(|(b, _)| (t, id) > b) {
                best = Some(((t, id), v));
            }
        }
        best.map(|((t, _), v)| (t, v))
    }

    fn this_platform(&self) -> Option<&str> {
        self.facts.this_platform.as_deref().or_else(|| {
            self.ix
                .device_platforms
                .get(&self.facts.this_device)
                .and_then(|m| m.values().next_back())
                .copied()
        })
    }

    fn place_holds(
        &self,
        r: &RuleEntry,
        pc: &PlaceCondition,
        view: View,
        strict_true: bool,
    ) -> bool {
        let active_zones = self.active_place_zones(&pc.name, view);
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
            if let Some((_, ssid)) = self.latest_context_at_or_before("network") {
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
                            self.wake(rev);
                            if rev <= self.now {
                                return false;
                            }
                        }
                        c.kind == ClientKind::Device && !c.keeper && c.person == r.rule.subject
                    })
                    .map(|(id, _)| id)
                    .collect(),
            };
            for device in candidates {
                let Some(fixes) = self.ix.locations.get(device) else {
                    continue;
                };
                let mut best: Option<((TimeMs, &EventId), &killjoy_model::Location)> = None;
                for (&(t, id), &loc) in fixes {
                    if t > self.now {
                        self.wake(t);
                        continue;
                    }
                    if best.is_none_or(|(b, _)| (t, id) > b) {
                        best = Some(((t, id), loc));
                    }
                }
                let Some(((fix_time, _), loc)) = best else {
                    continue;
                };
                if self.now.since(fix_time) <= max_age {
                    if let Some((lat, lon)) = loc.coords() {
                        self.wake(fix_time.plus(max_age).plus(1));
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

    fn active_place_zones(&self, name: &str, view: View) -> Vec<&'a PlaceZone> {
        let mut latest: BTreeMap<PlaceZoneKey, ((TimeMs, &'a EventId), MappingOp, &'a PlaceZone)> =
            BTreeMap::new();
        for p in &self.ix.places {
            if p.name != name {
                continue;
            }
            let Some(order) = self.place_counts(p, view) else {
                continue;
            };
            let key = p.zone.key();
            match latest.get_mut(&key) {
                Some(slot) if slot.0 >= order => {}
                Some(slot) => *slot = (order, p.op, p.zone),
                None => {
                    latest.insert(key, (order, p.op, p.zone));
                }
            }
        }
        latest
            .into_values()
            .filter(|(_, op, _)| *op == MappingOp::Add)
            .map(|(_, _, z)| z)
            .collect()
    }

    fn place_counts(&self, p: &PlaceEntry<'a>, view: View) -> Option<(TimeMs, &'a EventId)> {
        let at = if p.op == view.stricter {
            if !p
                .add_block
                .as_ref()
                .is_some_and(|cap| view.against.within(cap))
            {
                return None;
            }
            p.received.unwrap_or(self.now)
        } else {
            if !p.add_allow {
                return None;
            }
            let received = p.received?;
            let from = self.loosening_from(received, view.against, p.event.as_str())?;
            self.wake(from);
            if from > self.now {
                return None;
            }
            received
        };
        (at <= self.now).then_some((at, p.event))
    }

    fn aggregate(&self, r: &RuleEntry, a: &Aggregate, index: u32, in_exit: bool) -> (bool, Bound) {
        let compare = |value: f64| match a.cmp {
            Cmp::Over => value > a.value,
            Cmp::AtLeast => value >= a.value,
            Cmp::Under => value < a.value,
        };
        let (value, before_silence, silent) = self.aggregate_value(r, a, index, in_exit);
        let holds = compare(value);
        let (_, end) = self.window(r, a.window);
        // Silent time grows with the clock: wake at the first millisecond at
        // which the comparison comes out differently, if that is before the
        // window ends.
        if let (false, Some(end)) = (silent.is_empty(), end) {
            let after = |wait: i64| {
                let then = self.now.plus(wait);
                let silence = silent
                    .iter()
                    .map(|from| then.since(*from).max(0) as f64 / 1000.0);
                compare(silence.fold(before_silence, |v, s| v + s))
            };
            if let Some(wait) = time::first_change(holds, end.since(self.now), after) {
                self.wake(self.now.plus(wait));
            }
        }
        let bound = if holds
            && matches!(a.window, Window::Day | Window::Week | Window::Hour)
            && matches!(a.cmp, Cmp::Over | Cmp::AtLeast)
            && !matches!(a.source, Source::Events { field: Some(_), .. })
            && compare(before_silence)
        {
            end.map_or(Bound::AnyMoment, Bound::Until)
        } else {
            Bound::AnyMoment
        };
        (holds, bound)
    }

    /// The window an aggregate covers now: `[start, end)`, open-ended for
    /// sessions and rolling windows.
    pub fn window(&self, r: &RuleEntry, window: Window) -> (TimeMs, Option<TimeMs>) {
        let resets = r.rule.time.day_resets;
        let (start, end) = match window {
            Window::Day => time::day_window(r.zone, resets, self.now),
            Window::Week => time::week_window(r.zone, resets, self.now),
            Window::Hour => time::hour_window(r.zone, self.now),
            Window::Session => {
                // An unlock dated ahead of the clock (the clock was set
                // back) starts a new session when the clock reaches it.
                let ahead = self.ix.unlocks.iter().copied().filter(|t| *t > self.now);
                if let Some(next) = ahead.min() {
                    self.wake(next);
                }
                return (self.session_start(), None);
            }
            Window::RollingMs(length) => return (self.now.minus(ms(length)), None),
        };
        self.wake(end);
        (start, Some(end))
    }

    /// The latest unlock of this device, or the beginning of time if none is known.
    fn session_start(&self) -> TimeMs {
        self.ix
            .unlocks
            .iter()
            .copied()
            .filter(|t| *t <= self.now)
            .max()
            .unwrap_or(TimeMs(i64::MIN))
    }

    /// The aggregate's value now, its value before silent devices' time was
    /// added, and when each silent device's silence inside the window began.
    pub fn aggregate_value(
        &self,
        r: &RuleEntry,
        a: &Aggregate,
        index: u32,
        in_exit: bool,
    ) -> (f64, f64, Vec<TimeMs>) {
        let (start, end) = self.window(r, a.window);
        let rolling = match a.window {
            Window::RollingMs(length) => Some(ms(length)),
            _ => None,
        };
        if let Source::Events { .. } = a.source {
            let value = self.events_value(r, &a.source, start, end, rolling);
            return (value, value, Vec::new());
        }
        let mut value = self.own_value(r, a, in_exit, start, end, rolling);
        let mut silent = Vec::new();
        if is_shared(a) {
            value += self.contributed(r, index, start);
        }
        let before_silence = value;
        if !in_exit
            && is_shared(a)
            && a.source == Source::TargetSeconds
            && r.rule.on_silence.policy == SilencePolicy::CountAsUsage
        {
            for since in self.silent_since(r) {
                let from = since.max(start);
                value += self.now.since(from).max(0) as f64 / 1000.0;
                silent.push(from);
            }
        }
        (value, before_silence, silent)
    }

    /// Whether a piece of usage counts toward `target`: it matches, and for
    /// time in a floating mini viewer, what was in front meanwhile doesn't,
    /// since that already counts the same time.
    fn used(&self, target: &Target, u: &UsageEntry, view: View) -> bool {
        self.matches(target, &u.act, view)
            && !u
                .over
                .as_ref()
                .is_some_and(|over| self.matches(target, over, view.flipped()))
    }

    /// This device's own value of a target aggregate.
    pub fn own_value(
        &self,
        r: &RuleEntry,
        a: &Aggregate,
        in_exit: bool,
        start: TimeMs,
        end: Option<TimeMs>,
        rolling: Option<i64>,
    ) -> f64 {
        let view = if in_exit {
            View::allow(r)
        } else {
            View::block(r)
        };
        let target = a.target.as_ref().unwrap_or(&r.rule.target);
        let me = self.me();
        let inside = |t: TimeMs| start <= t && end.is_none_or(|e| t < e);
        // A rolling window is `[now - length, now]`, so an instant `t` in it
        // drops out just after `t + length`.
        let leaves = |t: TimeMs| {
            if let Some(length) = rolling {
                self.wake(t.plus(length).plus(1));
            }
        };
        match &a.source {
            Source::TargetSeconds => {
                let mut total_ms: i64 = 0;
                for u in self.ix.usage.iter().filter(|u| u.sender == me) {
                    let from = u.start.max(start);
                    let to = end.map_or(u.end, |e| u.end.min(e));
                    if to > from && self.used(target, u, view) {
                        total_ms = total_ms.saturating_add(to.since(from));
                        leaves(u.start);
                        leaves(u.end);
                    }
                }
                total_ms as f64 / 1000.0
            }
            Source::TargetItems => self
                .ix
                .usage
                .iter()
                .filter(|u| u.sender == me && inside(u.start))
                .filter(|u| self.used(target, u, view))
                .map(|u| {
                    leaves(u.start);
                    f64::from(u.items)
                })
                .sum(),
            Source::TargetOpens => {
                self.ix
                    .opens
                    .iter()
                    .filter(|o| o.sender == me && inside(o.time))
                    // An open counts when it moves the front into the target:
                    // what it opened matches, and what was in front before
                    // doesn't. Matching what was before makes the open count
                    // less, so there mappings are judged as for an allow.
                    .filter(|o| {
                        self.matches(target, &o.act, view)
                            && !o
                                .from
                                .as_ref()
                                .is_some_and(|from| self.matches(target, from, view.flipped()))
                    })
                    .map(|o| {
                        leaves(o.time);
                        1.0
                    })
                    .sum()
            }
            Source::Events { .. } => 0.0,
        }
    }

    /// Whether an event from `sender` feeds an `events` source of rule `r`:
    /// the named client if `from` is set, any valid device of `from_person` if
    /// set, otherwise any client of the rule's owner or subject.
    fn may_count(
        &self,
        r: &RuleEntry,
        from: Option<&ClientId>,
        from_person: Option<&PersonId>,
        sender: &ClientId,
    ) -> bool {
        if let Some(from) = from {
            from == sender
        } else if let Some(person) = from_person {
            self.facts
                .clients
                .get(sender)
                .is_some_and(|c| c.kind == ClientKind::Device && &c.person == person)
        } else {
            self.facts
                .person(sender)
                .is_some_and(|p| *p == r.rule.owner || *p == r.rule.subject)
        }
    }

    fn earliest_unlock_answers(
        &self,
        r: &RuleEntry,
        from: Option<&ClientId>,
        from_person: Option<&PersonId>,
    ) -> std::collections::BTreeMap<(&'a RuleId, &'a EventId), (TimeMs, &'a EventId)> {
        let mut earliest: std::collections::BTreeMap<
            (&'a RuleId, &'a EventId),
            (TimeMs, &'a EventId),
        > = std::collections::BTreeMap::new();
        for e in &self.ix.countable {
            if e.kind != killjoy_model::UNLOCK_ANSWER
                || e.unsent
                || !self.may_count(r, from, from_person, e.sender)
            {
                continue;
            }
            let Some(ans) = e.unlock_answer else {
                continue;
            };
            let Some(req_id) = &ans.request else {
                continue;
            };
            let Some(req) = self.ix.unlock_requests.get(req_id) else {
                continue;
            };
            if *req.person != r.rule.subject
                || *req.rule != ans.rule
                || e.time < req.received
                || e.time > req.expires_at
            {
                continue;
            }
            let key = (&ans.rule, req_id);
            let order = (e.time, e.id);
            match earliest.get(&key) {
                Some(&prev) if prev <= order => {}
                _ => {
                    earliest.insert(key, order);
                }
            }
        }
        earliest
    }

    fn unlock_answer_counts(
        &self,
        e: &super::index::Countable<'a>,
        earliest: &std::collections::BTreeMap<(&'a RuleId, &'a EventId), (TimeMs, &'a EventId)>,
    ) -> bool {
        if e.unsent {
            return false;
        }
        let Some(ans) = e.unlock_answer else {
            return false;
        };
        match &ans.request {
            None => true,
            Some(req_id) => earliest
                .get(&(&ans.rule, req_id))
                .is_some_and(|&(t, id)| t == e.time && id == e.id),
        }
    }

    /// The sum of other devices' contributions for the window starting at `start`.
    fn contributed(&self, r: &RuleEntry, index: u32, start: TimeMs) -> f64 {
        self.ix
            .contributions
            .iter()
            .filter(|((sender, rule, i), _)| {
                *rule == &r.rule.id
                    && *i == index
                    && *sender != self.me()
                    && self
                        .facts
                        .clients
                        .get(*sender)
                        .is_some_and(|c| c.kind == ClientKind::Device && c.person == r.rule.subject)
            })
            .map(|(_, (_, c))| c)
            .filter(|c| c.window_start == start && c.value.is_finite())
            .map(|c| c.value.max(0.0))
            .sum()
    }

    fn events_value(
        &self,
        r: &RuleEntry,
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
        let earliest_answers = (kind == killjoy_model::UNLOCK_ANSWER)
            .then(|| self.earliest_unlock_answers(r, from.as_ref(), from_person.as_ref()));
        self.ix
            .countable
            .iter()
            .filter(|e| {
                e.kind == kind && self.may_count(r, from.as_ref(), from_person.as_ref(), e.sender)
            })
            // An attestation is a person's own act: only theirs counts.
            .filter(|e| e.kind != "core/attestation" || e.act_of == Some(&r.rule.subject))
            .filter(|e| match &earliest_answers {
                Some(earliest) => self.unlock_answer_counts(e, earliest),
                None => true,
            })
            .filter(|e| start <= e.time && end.is_none_or(|end| e.time < end))
            .filter(|e| {
                matching
                    .iter()
                    .all(|(key, value)| e.data.get(key).and_then(|v| v.as_str()) == Some(value))
            })
            // An attestation that names its day counts only within it; an
            // unsent one, counted as now, stops when the day ends.
            .filter(|e| {
                if e.kind != "core/attestation" {
                    return true;
                }
                let Some((day, day_end)) = time::stated_day(r.zone, r.rule.time.day_resets, e.data)
                else {
                    return true;
                };
                if e.unsent {
                    self.wake(day);
                    self.wake(day_end);
                }
                day <= e.time && e.time < day_end
            })
            .map(|e| {
                if let Some(length) = rolling {
                    self.wake(e.time.plus(length).plus(1));
                }
                match field {
                    Some(field) => e
                        .data
                        .get(field)
                        .and_then(|v| v.as_f64())
                        .filter(|v| v.is_finite())
                        .unwrap_or(0.0),
                    None => 1.0,
                }
            })
            .sum()
    }

    // ---- silence ----

    /// For each silent device of the rule's subject, when its silence began
    /// (its last heartbeat, or the beginning of time if it never sent one).
    /// Empty if this device hasn't itself heard from the relay within the
    /// rule's silence threshold.
    pub fn silent_since(&self, r: &RuleEntry) -> Vec<TimeMs> {
        let after = ms(r.rule.on_silence.after_ms);
        let Some(heard) = self.last_heard else {
            return Vec::new();
        };
        if self.now.since(heard) > after {
            return Vec::new();
        }
        self.wake(heard.plus(after).plus(1));
        self.facts
            .clients
            .iter()
            .filter(|(id, c)| {
                c.kind == ClientKind::Device
                    && !c.keeper
                    && c.person == r.rule.subject
                    && *id != self.me()
            })
            .filter_map(|(id, _)| match self.ix.heartbeats.get(id) {
                Some(&last) if self.now.since(last) <= after => {
                    self.wake(last.plus(after).plus(1));
                    None
                }
                Some(&last) => Some(last),
                None => Some(TimeMs(i64::MIN)),
            })
            .collect()
    }

    // ---- matching ----

    pub fn matches(&self, target: &Target, act: &Act, view: View) -> bool {
        match target {
            Target::Any(matchers) => matchers.iter().any(|m| self.matcher(m, act, view)),
            Target::AllExcept(matchers) => {
                let view = view.flipped();
                !matchers.iter().any(|m| self.matcher(m, act, view))
            }
        }
    }

    fn matcher(&self, m: &Matcher, act: &Act, view: View) -> bool {
        match m {
            Matcher::Category(category) => self.in_category(act, category, view),
            Matcher::Service(service) => self.in_service(act, service, view),
            Matcher::App(app) => act.app == Some(app.as_str()),
            Matcher::Domain(domain) => act.domain.is_some_and(|d| domain_matches(d, domain)),
            Matcher::Section { service, section } => {
                act.section == Some(section.as_str()) && self.in_service(act, service, view)
            }
            Matcher::Device(device) => act.device == device,
            Matcher::Local { device, token } => {
                act.device == device && act.local == Some(token.as_str())
            }
        }
    }

    fn in_service(&self, act: &Act, service: &str, view: View) -> bool {
        let label = Label::Service(service.to_owned());
        let (added, removed) = self.latest_ops(act, &[], &label, view);
        added || (act.service == Some(service) && !removed)
    }

    fn in_category(&self, act: &Act, category: &str, view: View) -> bool {
        // The services the activity belongs to: its own label, and any a
        // mapping names that it is in.
        let mut services: Vec<&str> = act.service.into_iter().collect();
        for m in &self.ix.mappings {
            if let Label::Service(s) = m.label {
                if !services.contains(&s.as_str()) {
                    services.push(s);
                }
            }
        }
        services.retain(|s| self.in_service(act, s, view));
        // Categories are paths: an add to `category` or a label under it
        // counts; the own label counts if under `category`, unless a removal
        // from `category` or a label above it takes it out.
        let mut labels: Vec<&String> = Vec::new();
        for m in &self.ix.mappings {
            if let Label::Category(c) = m.label {
                if !labels.contains(&c) {
                    labels.push(c);
                }
            }
        }
        let category_label = |c: &str| Label::Category(c.to_owned());
        let added = labels
            .iter()
            .filter(|c| category_covers(category, c))
            .any(|c| self.latest_ops(act, &services, &category_label(c), view).0);
        if added {
            return true;
        }
        let own = act
            .category
            .is_some_and(|own| category_covers(category, own));
        let removed = labels
            .iter()
            .filter(|c| category_covers(c, category))
            .any(|c| self.latest_ops(act, &services, &category_label(c), view).1);
        own && !removed
    }

    /// For `label`: among the members that identify the activity (its app,
    /// its domain, one of `services`, or a section of one of them), whether
    /// the latest mapping that counts for some member is an add, and whether
    /// it is a removal for some member.
    fn latest_ops(&self, act: &Act, services: &[&str], label: &Label, view: View) -> (bool, bool) {
        let mut latest: Vec<(&Matcher, (TimeMs, &killjoy_model::EventId), MappingOp)> = Vec::new();
        for m in self.ix.mappings.iter().filter(|m| m.label == label) {
            let identifies = match m.member {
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
            let Some(order) = self.mapping_counts(m, view) else {
                continue;
            };
            match latest.iter_mut().find(|(member, _, _)| *member == m.member) {
                Some(slot) if slot.1 >= order => {}
                Some(slot) => *slot = (m.member, order, m.op),
                None => latest.push((m.member, order, m.op)),
            }
        }
        let added = latest.iter().any(|(_, _, op)| *op == MappingOp::Add);
        let removed = latest.iter().any(|(_, _, op)| *op == MappingOp::Remove);
        (added, removed)
    }

    /// If the mapping counts now under `view`, its place in time order.
    fn mapping_counts(
        &self,
        m: &'a MappingEntry,
        view: View,
    ) -> Option<(TimeMs, &'a killjoy_model::EventId)> {
        let at = if m.op == view.stricter {
            if !m
                .add_block
                .as_ref()
                .is_some_and(|cap| view.against.within(cap))
            {
                return None;
            }
            m.received.unwrap_or(self.now)
        } else {
            if !m.add_allow {
                return None;
            }
            let received = m.received?;
            let from = self.loosening_from(received, view.against, m.event.as_str())?;
            self.wake(from);
            if from > self.now {
                return None;
            }
            received
        };
        (at <= self.now).then_some((at, m.event))
    }

    /// Reports when mappings and places the relay stamped later than now start
    /// to count; the millisecond after, they also outrank an unsent one.
    pub fn note_future_mappings(&self) {
        for received in self.ix.mappings.iter().filter_map(|m| m.received) {
            self.wake(received);
            self.wake(received.plus(1));
        }
        for received in self.ix.places.iter().filter_map(|p| p.received) {
            self.wake(received);
            self.wake(received.plus(1));
        }
    }

    /// Reports when each loosening mapping or place change would start to count against `b`.
    pub fn note_mapping_maturity(&self, b: &RuleEntry) {
        for m in &self.ix.mappings {
            if let Some(received) = m.received {
                if let Some(from) = self.loosening_from(received, b, m.event.as_str()) {
                    self.wake(from);
                }
            }
        }
        for p in &self.ix.places {
            if let Some(received) = p.received {
                if let Some(from) = self.loosening_from(received, b, p.event.as_str()) {
                    self.wake(from);
                }
            }
        }
    }
}

fn has_place(c: &Condition) -> bool {
    match c {
        Condition::Place(_) => true,
        Condition::All(parts) | Condition::Any(parts) => parts.iter().any(has_place),
        Condition::Not(inner) => has_place(inner),
        _ => false,
    }
}

pub(crate) fn device_zone(name: &str) -> Option<Tz> {
    time::parse_zone(name)
}
