//! The engine as it was before indexing, caching and pruning: it keeps every
//! event and works each answer out again from all of them.
//!
//! It is the yardstick the fast engine is judged by. Property tests feed both
//! the same history and require the same answers, and the benchmark times it
//! as "before". It is compiled only with the `reference` feature, which tests
//! and benches turn on. A change of meaning has to be made here and in the
//! fast engine together.

mod eval;
mod index;

use std::collections::{BTreeMap, BTreeSet};

use killjoy_model::{Body, ClientId, Contribution, Decoded, EventId, RuleId, RuleKind, TimeMs};
use serde::{Deserialize, Serialize};

use crate::eval::Bound;

use crate::facts::{
    ActiveBlock, Activity, Decision, Evaluation, Facts, Now, Restriction, RuleState,
};
use crate::{EngineError, SNAPSHOT_VERSION};

use eval::{aggregates_with_context, is_shared, Ctx, View};
use index::{Act, Index, Parsed, Stored};

/// The events the engine knows, plus one piece of memory: when it last saw
/// each rule's exit condition false (see [`Evaluation::exits_used`]).
#[derive(Debug, Clone, Default)]
pub struct Engine {
    events: BTreeMap<EventId, Stored>,
    exit_closed_seen: BTreeMap<RuleId, TimeMs>,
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
        self.events.insert(
            event.id.clone(),
            Stored {
                id: event.id.clone(),
                stream: event.stream.clone(),
                sender: event.sender.clone(),
                received: event.received,
                parsed: Parsed::of(&event.body),
                body: event.body.clone(),
            },
        );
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
        self.events.insert(
            event.id.clone(),
            Stored {
                id: event.id.clone(),
                stream: event.stream.clone(),
                sender: event.sender.clone(),
                received: event.received,
                parsed: Parsed::of(&event.body),
                body: event.body.clone(),
            },
        );
        true
    }

    /// The number of events held.
    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    fn context<'a>(&'a self, facts: &'a Facts, now: &Now) -> Ctx<'a> {
        let zone = eval::device_zone(&now.zone);
        let index = Index::build(self.events.values(), facts, now.time, zone);
        Ctx::new(facts, now.time, now.last_heard, index)
    }

    /// Works out what is in force now. Also remembers which exit conditions
    /// it saw closed, which is why it takes `&mut self`.
    pub fn evaluate(&mut self, facts: &Facts, now: &Now) -> Evaluation {
        let mut out = Evaluation::default();
        let mut closed_seen = Vec::new();
        {
            let ctx = self.context(facts, now);
            let rules: Vec<_> = ctx
                .ix
                .rules
                .values()
                .filter(|r| ctx.applies_here(r))
                .collect();
            let mut contested_bound = Bound::Never;
            let mut unsent_contested = BTreeSet::new();
            for (rule_id, (has_unsent, times)) in &ctx.ix.claims {
                if !*has_unsent || times.is_empty() {
                    continue;
                }
                unsent_contested.insert(rule_id.clone());
                for &t in times {
                    if t > now.time {
                        contested_bound = contested_bound.min(Bound::Until(t));
                    } else if t == now.time {
                        contested_bound = Bound::AnyMoment;
                    }
                }
            }
            let allows: Vec<(&index::RuleEntry, bool, Bound)> = rules
                .iter()
                .copied()
                .filter(|r| {
                    r.rule.kind == RuleKind::Allow
                        && ctx.retired_at(r).is_none_or(|at| now.time < at)
                })
                .map(|a| {
                    if ctx.live(a) {
                        let (when, bound) =
                            ctx.cond_bound(a, a, &a.rule.when, &mut 0, false, false);
                        (a, when, bound)
                    } else {
                        (a, false, Bound::AnyMoment)
                    }
                })
                .collect();
            for r in &rules {
                if !ctx.live(r) {
                    continue;
                }
                if r.rule.kind == RuleKind::Block {
                    let (when, when_bound) = ctx.when_holds_and_bound(r);
                    if when && !ctx.lifted(r) {
                        let b_contested = r.unsent && unsent_contested.contains(&r.rule.id);
                        let holds_until =
                            ctx.holds_until(r, when_bound, b_contested, contested_bound, &allows);
                        out.blocks.push(ActiveBlock {
                            rule: r.rule.id.clone(),
                            target: r.rule.target.clone(),
                            action: r.rule.action.clone(),
                            unreadable: r.unreadable,
                            holds_until,
                        });
                    }
                }
                if r.rule.kind == RuleKind::Block && !r.unreadable {
                    if let Some(exit_open) = ctx.exit_holds(r) {
                        let granted = r.rule.unless.as_ref().and_then(|u| u.grants_ms).is_some();
                        if granted && !exit_open {
                            closed_seen.push(r.rule.id.clone());
                        } else if granted
                            && ctx.when_holds(r)
                            && !ctx.lifted(r)
                            && self.exit_armed(&ctx, r)
                        {
                            out.exits_used.push(r.rule.id.clone());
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
                        let (start, end) = ctx.window(r, aggregate.window);
                        out.contributions.push(Contribution {
                            rule: r.rule.id.clone(),
                            aggregate: index,
                            window_start: start,
                            value: ctx.own_value(r, aggregate, in_exit, start, end, None),
                        });
                    }
                }
            }
            // An allow's own condition has boundaries too.
            for a in rules.iter().filter(|r| r.rule.kind == RuleKind::Allow) {
                ctx.allow_in_force(a);
            }
            ctx.note_future_mappings();
            // Report when allows and mapping removals mature against blocks,
            // whichever activity they end up mattering for.
            for b in rules.iter().filter(|r| r.rule.kind == RuleKind::Block) {
                for a in rules.iter().filter(|r| r.rule.kind == RuleKind::Allow) {
                    if ctx.live(a) {
                        ctx.allow_wins(a, b);
                    }
                }
                ctx.note_mapping_maturity(b);
            }
            ctx.note_contested_ids();
            out.next_change = ctx.next_change();
        }
        for rule in closed_seen {
            self.exit_closed_seen.insert(rule, now.time);
        }
        out
    }

    /// An exit may fire if no receipt is pending for the rule and the
    /// condition has been seen closed since the latest receipt.
    fn exit_armed(&self, ctx: &Ctx, r: &index::RuleEntry) -> bool {
        let mut latest: Option<TimeMs> = None;
        for received in ctx.exit_receipts(r) {
            match received {
                None => return false,
                Some(t) => latest = latest.max(Some(t)),
            }
        }
        match latest {
            None => true,
            Some(t) => self
                .exit_closed_seen
                .get(&r.rule.id)
                .is_some_and(|seen| *seen > t),
        }
    }

    /// Whether one activity on this device may be used now, and if not,
    /// which blocks restrict it with which actions.
    pub fn decide(&self, facts: &Facts, now: &Now, activity: &Activity) -> Decision {
        let ctx = self.context(facts, now);
        let act = Act {
            device: &facts.this_device,
            app: activity.app.as_deref(),
            domain: activity.domain.as_deref(),
            service: activity.service.as_deref(),
            category: activity.category.as_deref(),
            section: activity.section.as_deref(),
            local: activity.local.as_deref(),
        };
        let allows: Vec<_> = ctx
            .ix
            .rules
            .values()
            .filter(|r| ctx.allow_in_force(r))
            .collect();
        let restrictions = ctx
            .ix
            .rules
            .values()
            .filter(|b| ctx.block_in_force(b) && ctx.matches(&b.rule.target, &act, View::block(b)))
            .filter(|b| {
                !allows.iter().any(|a| {
                    ctx.matches(&a.rule.target, &act, View::allow(b))
                        && ctx.allow_wins(a, b)
                        && ctx.allow_when_against(a, b)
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
        let ctx = self.context(facts, now);
        let blocks: Vec<_> = ctx
            .ix
            .rules
            .values()
            .filter(|r| r.rule.kind == RuleKind::Block && ctx.live(r))
            .collect();
        let mut states: Vec<RuleState> = ctx
            .ix
            .rules
            .values()
            .map(|r| {
                let retired_at = ctx.retired_at(r);
                let block = r.rule.kind == RuleKind::Block;
                let lifted = block && ctx.live(r) && ctx.lifted(r);
                RuleState {
                    rule: r.rule.clone(),
                    event: r.event.clone(),
                    received: r.received,
                    unreadable: r.unreadable,
                    applies_here: ctx.applies_here(r),
                    in_force: if block {
                        ctx.live(r) && ctx.when_holds(r) && !lifted
                    } else {
                        ctx.allow_in_force(r)
                    },
                    lifted,
                    lifted_until: if lifted { ctx.lifted_until(r) } else { None },
                    retiring_at: retired_at.filter(|at| *at > now.time),
                    retired: retired_at.is_some_and(|at| at <= now.time),
                    wins_against: if block || !ctx.live(r) {
                        Vec::new()
                    } else {
                        blocks
                            .iter()
                            .filter(|b| ctx.allow_wins(r, b))
                            .map(|b| b.rule.id.clone())
                            .collect()
                    },
                    awaiting_acceptance: false,
                    accepted: r.accepted,
                }
            })
            .collect();
        // Rules waiting for their subject's acceptance count nowhere; only
        // whether their owner is retiring them is worth saying.
        states.extend(ctx.ix.awaiting.iter().map(|r| {
            let retired_at = ctx.retired_at(r);
            RuleState {
                rule: r.rule.clone(),
                event: r.event.clone(),
                received: r.received,
                unreadable: r.unreadable,
                applies_here: ctx.applies_here(r),
                in_force: false,
                lifted: false,
                lifted_until: None,
                retiring_at: retired_at.filter(|at| *at > now.time),
                retired: retired_at.is_some_and(|at| at <= now.time),
                wins_against: Vec::new(),
                awaiting_acceptance: true,
                accepted: None,
            }
        }));
        states.sort_by(|a, b| a.rule.id.cmp(&b.rule.id));
        states
    }

    /// The engine's whole state, for a `core/snapshot` or local storage.
    pub fn snapshot(&self) -> serde_json::Value {
        let state = SnapshotState {
            version: SNAPSHOT_VERSION,
            events: self
                .events
                .values()
                .map(|e| SnapshotEvent {
                    id: e.id.clone(),
                    stream: e.stream.clone(),
                    sender: e.sender.clone(),
                    received: e.received,
                    body: e.body.clone(),
                })
                .collect(),
            exit_closed_seen: self.exit_closed_seen.clone(),
        };
        serde_json::to_value(state).unwrap_or(serde_json::Value::Null)
    }

    /// Rebuilds an engine from [`Engine::snapshot`] output.
    pub fn restore(state: &serde_json::Value) -> Result<Self, EngineError> {
        let state: SnapshotState = serde_json::from_value(state.clone())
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

#[derive(Serialize, Deserialize)]
struct SnapshotState {
    version: u32,
    events: Vec<SnapshotEvent>,
    #[serde(default)]
    exit_closed_seen: BTreeMap<RuleId, TimeMs>,
}

#[derive(Serialize, Deserialize)]
struct SnapshotEvent {
    id: EventId,
    stream: killjoy_model::StreamId,
    sender: ClientId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    received: Option<TimeMs>,
    body: Body,
}
