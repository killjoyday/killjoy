//! The events that count, sorted for evaluation and kept up to date as
//! events arrive.
//!
//! Which events count depends on [`Facts`], so an index belongs to one set of
//! facts and is rebuilt when they change. Everything in it is a set keyed by
//! event id (or sorted by time and then event id), so the order events were
//! applied in can't matter, and an event can be taken out again when a
//! stamped copy replaces it or pruning drops it.

use std::collections::{BTreeMap, BTreeSet};

use killjoy_model::observe::{usage_pieces, Interval, Playing};
use killjoy_model::{
    ClientId, ClientKind, Contribution, EventId, Label, Location, MappingOp, Matcher, PersonId,
    PlaceZone, PresenceState, RuleId, RuleKind, StreamClass, TimeMs, UNLOCK_ANSWER,
};

use crate::facts::Facts;
use crate::store::{end_of, ActOwned, Parsed, ReadRule, Stored};

/// The context keys the engine keeps from this device's foreground and
/// presence intervals: whether the latest foreground interval was audible
/// (`"true"` or `"false"`), and the latest presence state (`"active"`,
/// `"idle"`, `"locked"`). See "Context" in `docs/engine.md`.
pub(crate) const AUDIBLE_KEY: &str = "audible";

/// A `core/rule` event its sender was allowed to add. Several can claim one
/// rule id; evaluation picks the first to arrive.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Cand {
    pub event: EventId,
    /// `None` for a block this device made and hasn't sent yet.
    pub received: Option<TimeMs>,
    pub read: ReadRule,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RetireRec {
    pub event: EventId,
    pub person: PersonId,
    pub can_retire: bool,
    pub received: TimeMs,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct CancelRec {
    pub event: EventId,
    pub sender: ClientId,
    pub person: PersonId,
    /// `None` for a cancellation this device hasn't sent yet.
    pub received: Option<TimeMs>,
}

/// A `core/release` that counts on this device ([`Facts::release_signer`]).
/// It retires the rule standing for what this device is missing from the
/// device it names.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ReleaseRec {
    pub event: EventId,
    /// The released device.
    pub device: ClientId,
    pub signer: PersonId,
    pub received: TimeMs,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ApprovalRec {
    pub event: EventId,
    pub person: PersonId,
    pub received: TimeMs,
}

/// A `core/attestation` of kind `accept` from a device: its sender's person
/// and what its grant allowed when the relay received it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct AcceptRec {
    pub event: EventId,
    pub person: PersonId,
    /// `None` for an acceptance this device hasn't sent yet.
    pub received: Option<TimeMs>,
    /// The sender's rule rights when the relay received it; `None` if it had
    /// none, or held no grant then.
    pub rights: Option<killjoy_model::RuleCaps>,
}

/// Where a rule event stands on its subject's consent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Consent {
    /// Its owner is its subject, or it was received before consent was asked.
    NotNeeded,
    /// Accepted, at this time; `None` for an acceptance this device hasn't
    /// sent, which counts as received now.
    Given(Option<TimeMs>),
    Awaiting,
}

impl Consent {
    /// When a rule received at `received` counts from: the later of that and
    /// its acceptance, with `None` (unsent, so now) for either.
    pub fn counts_from(self, received: Option<TimeMs>) -> Option<TimeMs> {
        match self {
            Self::Given(accepted) => received.zip(accepted).map(|(r, a)| r.max(a)),
            _ => received,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MappingRec {
    pub event: EventId,
    pub op: MappingOp,
    pub member: Matcher,
    pub label: Label,
    /// `None` for a mapping this device hasn't sent yet.
    pub received: Option<TimeMs>,
    /// The sender's `add_block` right, if it has one: a stricter change
    /// counts only against rules whose retirement terms are within its cap.
    pub add_block: Option<killjoy_model::AddBlockCap>,
    pub add_allow: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct PlaceRec {
    pub event: EventId,
    pub op: MappingOp,
    pub name: String,
    pub zone: PlaceZone,
    /// `None` for a place change this device hasn't sent yet.
    pub received: Option<TimeMs>,
    /// The sender's `add_block` right, if it has one: a stricter change
    /// counts only against rules whose retirement terms are within its cap.
    pub add_block: Option<killjoy_model::AddBlockCap>,
    pub add_allow: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ExitRec {
    pub event: EventId,
    pub person: PersonId,
    /// `None` for a receipt this device hasn't sent yet.
    pub received: Option<TimeMs>,
}

/// A stamped `core/unlock_request` from a device in the `rules` stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct UnlockRequestRec {
    pub rule: RuleId,
    pub person: PersonId,
    pub received: TimeMs,
    pub expires_at: TimeMs,
}

/// One of this device's usage intervals. Its start and event id are the key.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct UsageRec {
    pub end: TimeMs,
    pub items: u32,
    /// Index into [`Index::acts`].
    pub act: u32,
    /// For time in a floating mini viewer, what was in front meanwhile, if
    /// anything was. The time doesn't count toward a target that matches
    /// this too: what was in front already counts it.
    pub over: Option<u32>,
}

impl UsageRec {
    /// The change this usage is to aggregates.
    pub fn delta(self, added: bool, start: TimeMs) -> Delta {
        Delta {
            added,
            start,
            usage: Some((self.end, self.items)),
            act: self.act,
            from: self.over,
        }
    }
}

/// One of this device's foreground intervals, or one of what was in a
/// floating mini viewer, and where the usage it stands for sits in
/// [`Index::usage`]: under the same event id, at these starts.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ForegroundRec {
    pub end: TimeMs,
    pub playing: Playing,
    pub items: u32,
    /// Index into [`Index::acts`].
    pub act: u32,
    /// For a floating interval, what was in front meanwhile.
    pub over: Option<u32>,
    pub pieces: Vec<TimeMs>,
}

/// A change to this device's usage or opens, for aggregates that keep a
/// running value to catch up on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Delta {
    pub added: bool,
    pub start: TimeMs,
    /// `None` for an open, which has no length.
    pub usage: Option<(TimeMs, u32)>,
    pub act: u32,
    /// What makes it count for nothing toward a target that matches this
    /// too: for an open, what was in front before it, if that is known; for
    /// usage in a floating mini viewer, what was in front meanwhile.
    pub from: Option<u32>,
}

/// One of this device's opens: what came to the front and what was in
/// front before it, as indexes into [`Index::acts`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct OpenRec {
    pub act: u32,
    pub from: Option<u32>,
}

impl OpenRec {
    /// The change this open is to aggregates.
    pub fn delta(self, added: bool, start: TimeMs) -> Delta {
        Delta {
            added,
            start,
            usage: None,
            act: self.act,
            from: self.from,
        }
    }
}

/// What an event is to the index, once the facts have been checked.
#[derive(Debug, Clone, PartialEq)]
enum Entry {
    Rule(Box<Cand>, RuleId),
    Retire(RuleId, RetireRec),
    Cancel(EventId, CancelRec),
    Release(RuleId, ReleaseRec),
    Mapping(MappingRec),
    Place(PlaceRec),
    Location(ClientId, TimeMs, Location),
    Approval(String, ApprovalRec),
    Accept(String, AcceptRec),
    UnlockRequest(UnlockRequestRec),
    Exit(RuleId, ExitRec),
    Heartbeat(ClientId, TimeMs, String),
    Contribution(ClientId, TimeMs, Contribution),
    Usage {
        start: TimeMs,
        end: TimeMs,
        items: u32,
        act: ActOwned,
    },
    Foreground {
        start: TimeMs,
        end: TimeMs,
        playing: Playing,
        items: u32,
        act: ActOwned,
    },
    Floating {
        start: TimeMs,
        end: TimeMs,
        act: ActOwned,
        over: Option<ActOwned>,
    },
    Presence {
        start: TimeMs,
        end: TimeMs,
        state: PresenceState,
    },
    Open(TimeMs, ActOwned, Option<ActOwned>),
    Unlock(TimeMs),
    Context(String, TimeMs, String),
}

/// What has changed since evaluation last looked, so it knows which rules to
/// work out again.
#[derive(Debug, Default)]
pub(crate) struct Dirty {
    /// A rule, retirement, cancellation, mapping, approval or acceptance changed.
    pub all: bool,
    /// This device's usage, opens or unlocks changed.
    pub target: bool,
    pub context: bool,
    pub heartbeats: bool,
    /// Rules that got a contribution or an exit receipt.
    pub rules: BTreeSet<RuleId>,
    /// Event types, of those `events` sources name, that gained or lost an event.
    pub kinds: BTreeSet<String>,
}

/// Events of one type, for `events` aggregate sources.
#[derive(Debug, Default)]
pub(crate) struct KindIndex {
    /// By the relay's `received` time.
    pub stamped: BTreeSet<(TimeMs, EventId)>,
    /// This device's unsent events, which count as received now.
    pub unsent: BTreeSet<EventId>,
}

#[derive(Debug, Default)]
pub(crate) struct Mappings {
    all: BTreeMap<EventId, MappingRec>,
    /// The mappings in event order, and where to find them by label. Rebuilt
    /// by [`Mappings::refresh`] after a change.
    pub list: Vec<MappingRec>,
    pub by_service: BTreeMap<String, Vec<usize>>,
    pub by_category: BTreeMap<String, Vec<usize>>,
    /// The services some mapping puts an app or a domain under.
    pub services_of_app: BTreeMap<String, Vec<String>>,
    pub services_of_domain: BTreeMap<String, Vec<String>>,
    stale: bool,
}

impl Mappings {
    pub fn refresh(&mut self) {
        if !self.stale {
            return;
        }
        self.stale = false;
        self.list = self.all.values().cloned().collect();
        self.by_service.clear();
        self.by_category.clear();
        self.services_of_app.clear();
        self.services_of_domain.clear();
        for (i, m) in self.list.iter().enumerate() {
            match &m.label {
                Label::Category(name) => self.by_category.entry(name.clone()).or_default().push(i),
                Label::Service(name) => {
                    self.by_service.entry(name.clone()).or_default().push(i);
                    let of = match &m.member {
                        Matcher::App(app) => self.services_of_app.entry(app.clone()),
                        Matcher::Domain(domain) => self.services_of_domain.entry(domain.clone()),
                        _ => continue,
                    };
                    let names = of.or_default();
                    if !names.contains(name) {
                        names.push(name.clone());
                    }
                }
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Places {
    all: BTreeMap<EventId, PlaceRec>,
    pub list: Vec<PlaceRec>,
    pub by_name: BTreeMap<String, Vec<usize>>,
    stale: bool,
}

impl Places {
    pub fn refresh(&mut self) {
        if !self.stale {
            return;
        }
        self.stale = false;
        self.list = self.all.values().cloned().collect();
        self.by_name.clear();
        for (i, p) in self.list.iter().enumerate() {
            self.by_name.entry(p.name.clone()).or_default().push(i);
        }
    }
}

#[derive(Debug)]
pub(crate) struct Index {
    pub facts: Facts,
    pub cands: BTreeMap<RuleId, Vec<Cand>>,
    pub retires: BTreeMap<RuleId, Vec<RetireRec>>,
    /// By the retirement or release they cancel.
    pub cancels: BTreeMap<EventId, Vec<CancelRec>>,
    /// By the rule standing for what they give up ([`crate::missing_rule_id`]).
    pub releases: BTreeMap<RuleId, Vec<ReleaseRec>>,
    /// By what they approve: a retire event's id or an allow's rule id.
    pub approvals: BTreeMap<String, Vec<ApprovalRec>>,
    /// Acceptances by the `core/rule` event they name.
    pub accepts: BTreeMap<String, Vec<AcceptRec>>,
    /// Stamped `core/unlock_request` events by their event id.
    pub unlock_requests: BTreeMap<EventId, UnlockRequestRec>,
    pub mappings: Mappings,
    pub places: Places,
    pub exits: BTreeMap<RuleId, Vec<ExitRec>>,
    /// Heartbeats per device by `received`; the last is the latest.
    pub heartbeats: BTreeMap<ClientId, BTreeSet<(TimeMs, EventId)>>,
    /// Platform reported in each device's heartbeats, by `received`.
    pub device_platforms: BTreeMap<ClientId, BTreeMap<(TimeMs, EventId), String>>,
    /// Geographic fixes per device in `state`, by `received.unwrap_or(body.time)`.
    pub locations: BTreeMap<ClientId, BTreeMap<(TimeMs, EventId), Location>>,
    /// Contributions per rule, aggregate and other device by `received`; the
    /// last is the latest.
    #[allow(clippy::type_complexity)]
    pub contributions: BTreeMap<
        RuleId,
        BTreeMap<u32, BTreeMap<ClientId, BTreeMap<(TimeMs, EventId), Contribution>>>,
    >,
    /// This device's usage by start time: `core/usage` events, and the
    /// pieces derived from foreground intervals.
    pub usage: BTreeMap<(TimeMs, EventId), UsageRec>,
    /// This device's foreground intervals by start.
    pub foreground: BTreeMap<(TimeMs, EventId), ForegroundRec>,
    pub longest_foreground_ms: i64,
    /// This device's presence intervals by start, with their end.
    pub presence: BTreeMap<(TimeMs, EventId), (TimeMs, PresenceState)>,
    pub longest_presence_ms: i64,
    /// The longest usage interval ever indexed, to bound how far before a
    /// window an interval reaching into it can start.
    pub longest_usage_ms: i64,
    /// This device's opens by time, with what they opened and from what.
    pub opens: BTreeMap<(TimeMs, EventId), OpenRec>,
    /// This device's unlocks by its own clock.
    pub unlocks: BTreeSet<(TimeMs, EventId)>,
    /// This device's context values per key by the event's own time; the last
    /// is the latest.
    pub context: BTreeMap<String, BTreeMap<(TimeMs, EventId), String>>,
    /// Only the event types some rule's `events` source names.
    pub kinds: BTreeMap<String, KindIndex>,
    /// Every distinct activity in `usage` and `opens`.
    pub acts: Vec<ActOwned>,
    act_ids: BTreeMap<ActOwned, u32>,
    /// Changes to `usage` and `opens`, oldest first. `log[0]` is change
    /// number `log_base`.
    pub log: Vec<Delta>,
    pub log_base: usize,
    pub dirty: Dirty,
}

/// The smallest event id, for range bounds.
pub(crate) fn first_id() -> EventId {
    EventId::new_unchecked(String::new())
}

/// How many changes the log holds before it is cleared. Running values that
/// fall behind a cleared log are worked out again from the events.
const LOG_LIMIT: usize = 4096;

impl Index {
    pub fn build<'a>(events: impl IntoIterator<Item = &'a Stored>, facts: &Facts) -> Self {
        let mut index = Self {
            facts: facts.clone(),
            cands: BTreeMap::new(),
            retires: BTreeMap::new(),
            cancels: BTreeMap::new(),
            releases: BTreeMap::new(),
            approvals: BTreeMap::new(),
            accepts: BTreeMap::new(),
            unlock_requests: BTreeMap::new(),
            mappings: Mappings::default(),
            places: Places::default(),
            exits: BTreeMap::new(),
            heartbeats: BTreeMap::new(),
            device_platforms: BTreeMap::new(),
            locations: BTreeMap::new(),
            contributions: BTreeMap::new(),
            usage: BTreeMap::new(),
            longest_usage_ms: 0,
            foreground: BTreeMap::new(),
            longest_foreground_ms: 0,
            presence: BTreeMap::new(),
            longest_presence_ms: 0,
            opens: BTreeMap::new(),
            unlocks: BTreeSet::new(),
            context: BTreeMap::new(),
            kinds: BTreeMap::new(),
            acts: Vec::new(),
            act_ids: BTreeMap::new(),
            log: Vec::new(),
            log_base: 0,
            dirty: Dirty::default(),
        };
        for event in events {
            index.update(None, Some(event));
        }
        for (event, rule) in facts.missing_rules() {
            index.cands.entry(rule.id.clone()).or_default().push(Cand {
                event,
                received: Some(crate::facts::MISSING_RECEIVED),
                read: ReadRule {
                    rule,
                    unreadable: true,
                    retirable: false,
                },
            });
        }
        index.log.clear();
        index.dirty = Dirty {
            all: true,
            ..Dirty::default()
        };
        index
    }

    /// Whether a rule event needs its subject's acceptance, and if so,
    /// whether it has one: from a device of the subject whose grant, when the
    /// relay received the acceptance, would have let it add the rule. An
    /// allow's acceptance counts only once stamped. The earliest stamped
    /// acceptance counts; an unsent one only when there is none.
    pub fn consent(&self, cand: &Cand) -> Consent {
        let rule = &cand.read.rule;
        if !self
            .facts
            .needs_consent(&rule.owner, &rule.subject, cand.received, &cand.event)
        {
            return Consent::NotNeeded;
        }
        let accepts = self.accepts.get(cand.event.as_str()).into_iter().flatten();
        let counting = accepts.filter(|a| {
            a.person == rule.subject
                && a.rights
                    .as_ref()
                    .is_some_and(|rights| cand.read.may_be_added_with(rights))
                && (rule.kind == RuleKind::Block || a.received.is_some())
        });
        let mut best = Consent::Awaiting;
        for a in counting {
            best = match (best, a.received) {
                (Consent::Given(Some(t)), Some(r)) => Consent::Given(Some(t.min(r))),
                (Consent::Given(Some(t)), None) => Consent::Given(Some(t)),
                (_, r) => Consent::Given(r),
            };
        }
        best
    }

    /// The number of the next change to `usage` or `opens`.
    pub fn log_end(&self) -> usize {
        self.log_base + self.log.len()
    }

    /// Whether the event can feed an `events` aggregate source: its sender is
    /// known, and the relay has stamped it unless this device made it.
    fn countable(&self, e: &Stored) -> bool {
        self.facts.clients.contains_key(&e.sender)
            && (e.received.is_some() || e.sender == self.facts.this_device)
    }

    /// Starts indexing an event type, from the events held.
    pub fn watch_kind<'a>(&mut self, kind: &str, events: impl IntoIterator<Item = &'a Stored>) {
        if self.kinds.contains_key(kind) {
            return;
        }
        let mut index = KindIndex::default();
        for e in events {
            if e.body.kind == kind && self.countable(e) {
                match e.received {
                    Some(received) => index.stamped.insert((received, e.id.clone())),
                    None => index.unsent.insert(e.id.clone()),
                };
            }
        }
        self.kinds.insert(kind.to_owned(), index);
    }

    /// Replaces `old` with `new`: either may be absent, and if both are
    /// present they are the same event before and after the relay stamped it.
    pub fn update(&mut self, old: Option<&Stored>, new: Option<&Stored>) {
        let countable = |e: &Stored| self.countable(e).then_some((e.id.clone(), e.received));
        let (was, is) = (old.and_then(countable), new.and_then(countable));
        if was != is {
            let kind = old.or(new).map(|e| e.body.kind.as_str()).unwrap_or("");
            if let Some(index) = self.kinds.get_mut(kind) {
                if let Some((id, received)) = was {
                    match received {
                        Some(received) => index.stamped.remove(&(received, id)),
                        None => index.unsent.remove(&id),
                    };
                }
                if let Some((id, received)) = is {
                    match received {
                        Some(received) => index.stamped.insert((received, id)),
                        None => index.unsent.insert(id),
                    };
                }
                self.dirty.kinds.insert(kind.to_owned());
            }
        }

        let before = old.and_then(|e| self.classify(e));
        let after = new.and_then(|e| self.classify(e));
        if before == after {
            return;
        }
        if let (Some(e), Some(entry)) = (old, before) {
            self.remove(&e.id, entry);
        }
        if let (Some(e), Some(entry)) = (new, after) {
            self.add(&e.id, entry);
        }
    }

    /// Decides whether an event counts and as what. This is where the rules
    /// in "Which events count" of `docs/engine.md` are applied.
    fn classify(&self, e: &Stored) -> Option<Entry> {
        let facts = &self.facts;
        let client = facts.clients.get(&e.sender)?;
        let mine = e.sender == facts.this_device;
        // Only this device can hold events the relay hasn't stamped.
        if e.received.is_none() && !mine {
            return None;
        }
        let stream = facts.streams.get(&e.stream);
        let class = stream.map(|s| s.class);
        let own_detail = class == Some(StreamClass::Detail)
            && stream.and_then(|s| s.owner.as_ref()) == Some(&e.sender)
            && client.kind == ClientKind::Device;
        let in_rules = class == Some(StreamClass::Rules);
        let in_state = class == Some(StreamClass::State) && client.kind == ClientKind::Device;
        // What the sender's grant allowed when the relay received the event.
        let caps = client.rules_at(e.received);
        let event = || e.id.clone();
        let person = || client.person.clone();

        Some(match &e.parsed {
            Parsed::Rule(Some(read)) if in_rules => {
                let rule = &read.rule;
                if rule.owner != client.person {
                    return None;
                }
                if !read.may_be_added_with(caps?) {
                    return None;
                }
                // An allow counts only once the relay has stamped it.
                if rule.kind == RuleKind::Allow && e.received.is_none() {
                    return None;
                }
                Entry::Rule(
                    Box::new(Cand {
                        event: event(),
                        received: e.received,
                        read: (**read).clone(),
                    }),
                    rule.id.clone(),
                )
            }
            Parsed::Retire(retire) if in_rules => Entry::Retire(
                retire.rule.clone(),
                RetireRec {
                    event: event(),
                    person: person(),
                    can_retire: caps.is_some_and(|c| c.retire),
                    received: e.received?,
                },
            ),
            Parsed::Cancel(cancel) if in_rules => Entry::Cancel(
                cancel.retire.clone(),
                CancelRec {
                    event: event(),
                    sender: e.sender.clone(),
                    person: person(),
                    received: e.received,
                },
            ),
            Parsed::Release(release) if in_rules => {
                let signer = facts.release_signer(&e.id, &e.sender, e.received, release)?;
                Entry::Release(
                    crate::missing_rule_id(&release.client),
                    ReleaseRec {
                        event: event(),
                        device: release.client.clone(),
                        signer,
                        received: e.received?,
                    },
                )
            }
            Parsed::Mapping(mapping) if in_rules => Entry::Mapping(MappingRec {
                event: event(),
                op: mapping.op,
                member: mapping.member.clone(),
                label: mapping.label.clone(),
                received: e.received,
                add_block: caps.and_then(|c| c.add_block.clone()),
                add_allow: caps.is_some_and(|c| c.add_allow),
            }),
            Parsed::Place(place) if in_rules => Entry::Place(PlaceRec {
                event: event(),
                op: place.op,
                name: place.name.clone(),
                zone: place.zone.clone(),
                received: e.received,
                add_block: caps.and_then(|c| c.add_block.clone()),
                add_allow: caps.is_some_and(|c| c.add_allow),
            }),
            Parsed::Location(location) if in_state => Entry::Location(
                e.sender.clone(),
                e.received.unwrap_or(e.body.time),
                location.clone(),
            ),
            // An approval is the approver's own act: only a device of theirs,
            // in the shared `state` stream, can give it.
            Parsed::Approval { subject } if in_state => Entry::Approval(
                subject.clone()?,
                ApprovalRec {
                    event: event(),
                    person: person(),
                    received: e.received?,
                },
            ),
            // An acceptance is the subject's own act, like an approval, but
            // it goes in the `rules` stream: withholding it would keep a rule
            // from counting, so it has to be in the rules log.
            Parsed::Accept { rule_event } if in_rules && client.kind == ClientKind::Device => {
                Entry::Accept(
                    rule_event.clone()?,
                    AcceptRec {
                        event: event(),
                        person: person(),
                        received: e.received,
                        rights: caps.cloned(),
                    },
                )
            }
            Parsed::UnlockRequest(req) if in_rules && client.kind == ClientKind::Device => {
                Entry::UnlockRequest(UnlockRequestRec {
                    rule: req.rule.clone(),
                    person: person(),
                    received: e.received?,
                    expires_at: req.expires_at,
                })
            }
            Parsed::ExitReceipt { rule } if own_detail => Entry::Exit(
                rule.clone()?,
                ExitRec {
                    event: event(),
                    person: person(),
                    received: e.received,
                },
            ),
            Parsed::Heartbeat { platform } if in_state => {
                Entry::Heartbeat(e.sender.clone(), e.received?, platform.clone())
            }
            Parsed::Contribution(contribution) if in_state && !mine => {
                Entry::Contribution(e.sender.clone(), e.received?, contribution.clone())
            }
            // Other devices' usage reaches this device only as contributions.
            Parsed::Usage {
                seconds,
                items,
                act,
            } if own_detail && mine => Entry::Usage {
                start: e.body.time,
                end: e.body.time.plus(i64::from(*seconds) * TimeMs::SECOND),
                items: *items,
                act: act.clone(),
            },
            Parsed::Foreground {
                duration_ms,
                playing,
                items,
                act,
            } if own_detail && mine => Entry::Foreground {
                start: e.body.time,
                end: end_of(e.body.time, *duration_ms),
                playing: *playing,
                items: *items,
                act: act.clone(),
            },
            Parsed::Floating {
                duration_ms,
                act,
                over,
            } if own_detail && mine => Entry::Floating {
                start: e.body.time,
                end: end_of(e.body.time, *duration_ms),
                act: act.clone(),
                over: over.as_deref().cloned(),
            },
            Parsed::Presence { duration_ms, state } if own_detail && mine => Entry::Presence {
                start: e.body.time,
                end: end_of(e.body.time, *duration_ms),
                state: *state,
            },
            Parsed::Open { act, from } if own_detail && mine => {
                Entry::Open(e.body.time, act.clone(), from.as_deref().cloned())
            }
            Parsed::Unlock if own_detail && mine => Entry::Unlock(e.body.time),
            Parsed::Context(context) if own_detail && mine => {
                Entry::Context(context.key.clone(), e.body.time, context.value.clone())
            }
            _ => return None,
        })
    }

    fn act_id(&mut self, act: ActOwned) -> u32 {
        if let Some(id) = self.act_ids.get(&act) {
            return *id;
        }
        let id = u32::try_from(self.acts.len()).unwrap_or(u32::MAX);
        self.acts.push(act.clone());
        self.act_ids.insert(act, id);
        id
    }

    fn log(&mut self, delta: Delta) {
        if self.log.len() >= LOG_LIMIT {
            self.log_base += self.log.len();
            self.log.clear();
        }
        self.log.push(delta);
        self.dirty.target = true;
    }

    fn add(&mut self, id: &EventId, entry: Entry) {
        match entry {
            Entry::Rule(cand, rule) => {
                self.cands.entry(rule).or_default().push(*cand);
                self.dirty.all = true;
            }
            Entry::Retire(rule, rec) => {
                self.retires.entry(rule).or_default().push(rec);
                self.dirty.all = true;
            }
            Entry::Cancel(retire, rec) => {
                self.cancels.entry(retire).or_default().push(rec);
                self.dirty.all = true;
            }
            Entry::Release(rule, rec) => {
                self.releases.entry(rule).or_default().push(rec);
                self.dirty.all = true;
            }
            Entry::Mapping(rec) => {
                self.mappings.all.insert(id.clone(), rec);
                self.mappings.stale = true;
                self.dirty.all = true;
            }
            Entry::Place(rec) => {
                self.places.all.insert(id.clone(), rec);
                self.places.stale = true;
                self.dirty.all = true;
            }
            Entry::Location(sender, time, location) => {
                self.locations
                    .entry(sender)
                    .or_default()
                    .insert((time, id.clone()), location);
                self.dirty.context = true;
            }
            Entry::Approval(subject, rec) => {
                self.approvals.entry(subject).or_default().push(rec);
                self.dirty.all = true;
            }
            Entry::Accept(rule_event, rec) => {
                self.accepts.entry(rule_event).or_default().push(rec);
                self.dirty.all = true;
            }
            Entry::UnlockRequest(rec) => {
                self.unlock_requests.insert(id.clone(), rec);
                self.dirty.kinds.insert(UNLOCK_ANSWER.to_owned());
            }
            Entry::Exit(rule, rec) => {
                self.exits.entry(rule.clone()).or_default().push(rec);
                self.dirty.rules.insert(rule);
            }
            Entry::Heartbeat(sender, received, platform) => {
                self.heartbeats
                    .entry(sender.clone())
                    .or_default()
                    .insert((received, id.clone()));
                if !platform.is_empty() {
                    self.device_platforms
                        .entry(sender)
                        .or_default()
                        .insert((received, id.clone()), platform);
                }
                self.dirty.heartbeats = true;
            }
            Entry::Contribution(sender, received, contribution) => {
                self.dirty.rules.insert(contribution.rule.clone());
                self.contributions
                    .entry(contribution.rule.clone())
                    .or_default()
                    .entry(contribution.aggregate)
                    .or_default()
                    .entry(sender)
                    .or_default()
                    .insert((received, id.clone()), contribution);
            }
            Entry::Usage {
                start,
                end,
                items,
                act,
            } => {
                let act = self.act_id(act);
                self.longest_usage_ms = self.longest_usage_ms.max(end.since(start));
                let usage = UsageRec {
                    end,
                    items,
                    act,
                    over: None,
                };
                self.usage.insert((start, id.clone()), usage);
                self.log(usage.delta(true, start));
            }
            Entry::Foreground {
                start,
                end,
                playing,
                items,
                act,
            } => {
                let act = self.act_id(act);
                self.longest_foreground_ms = self.longest_foreground_ms.max(end.since(start));
                let key = (start, id.clone());
                self.foreground.insert(
                    key.clone(),
                    ForegroundRec {
                        end,
                        playing,
                        items,
                        act,
                        over: None,
                        pieces: Vec::new(),
                    },
                );
                self.context
                    .entry(AUDIBLE_KEY.to_owned())
                    .or_default()
                    .insert(key.clone(), (playing == Playing::Sound).to_string());
                self.dirty.context = true;
                self.derive(&key);
            }
            // Kept with the foreground intervals, since its usage is derived
            // from presence the same way. It says nothing about what is in
            // front, so it leaves the `audible` context alone, and it plays
            // nothing: idle time in front of a mini viewer doesn't count.
            Entry::Floating {
                start,
                end,
                act,
                over,
            } => {
                let act = self.act_id(act);
                let over = over.map(|over| self.act_id(over));
                self.longest_foreground_ms = self.longest_foreground_ms.max(end.since(start));
                let key = (start, id.clone());
                self.foreground.insert(
                    key.clone(),
                    ForegroundRec {
                        end,
                        playing: Playing::Nothing,
                        items: 0,
                        act,
                        over,
                        pieces: Vec::new(),
                    },
                );
                self.derive(&key);
            }
            Entry::Presence { start, end, state } => {
                self.longest_presence_ms = self.longest_presence_ms.max(end.since(start));
                self.presence.insert((start, id.clone()), (end, state));
                for key in self.foreground_over(start, end) {
                    self.derive(&key);
                }
            }
            Entry::Open(time, act, from) => {
                let open = OpenRec {
                    act: self.act_id(act),
                    from: from.map(|from| self.act_id(from)),
                };
                self.opens.insert((time, id.clone()), open);
                self.log(open.delta(true, time));
            }
            Entry::Unlock(time) => {
                self.unlocks.insert((time, id.clone()));
                self.dirty.target = true;
            }
            Entry::Context(key, time, value) => {
                self.context
                    .entry(key)
                    .or_default()
                    .insert((time, id.clone()), value);
                self.dirty.context = true;
            }
        }
    }

    fn remove(&mut self, id: &EventId, entry: Entry) {
        fn drop_from<K: Ord, R>(map: &mut BTreeMap<K, Vec<R>>, key: &K, is: impl Fn(&R) -> bool) {
            if let Some(list) = map.get_mut(key) {
                list.retain(|r| !is(r));
                if list.is_empty() {
                    map.remove(key);
                }
            }
        }
        match entry {
            Entry::Rule(_, rule) => {
                drop_from(&mut self.cands, &rule, |c| &c.event == id);
                self.dirty.all = true;
            }
            Entry::Retire(rule, _) => {
                drop_from(&mut self.retires, &rule, |r| &r.event == id);
                self.dirty.all = true;
            }
            Entry::Cancel(retire, _) => {
                drop_from(&mut self.cancels, &retire, |c| &c.event == id);
                self.dirty.all = true;
            }
            Entry::Release(rule, _) => {
                drop_from(&mut self.releases, &rule, |r| &r.event == id);
                self.dirty.all = true;
            }
            Entry::Mapping(_) => {
                self.mappings.all.remove(id);
                self.mappings.stale = true;
                self.dirty.all = true;
            }
            Entry::Place(_) => {
                self.places.all.remove(id);
                self.places.stale = true;
                self.dirty.all = true;
            }
            Entry::Location(sender, time, _) => {
                if let Some(map) = self.locations.get_mut(&sender) {
                    map.remove(&(time, id.clone()));
                    if map.is_empty() {
                        self.locations.remove(&sender);
                    }
                }
                self.dirty.context = true;
            }
            Entry::Approval(subject, _) => {
                drop_from(&mut self.approvals, &subject, |a| &a.event == id);
                self.dirty.all = true;
            }
            Entry::Accept(rule_event, _) => {
                drop_from(&mut self.accepts, &rule_event, |a| &a.event == id);
                self.dirty.all = true;
            }
            Entry::UnlockRequest(_) => {
                self.unlock_requests.remove(id);
                self.dirty.kinds.insert(UNLOCK_ANSWER.to_owned());
            }
            Entry::Exit(rule, _) => {
                drop_from(&mut self.exits, &rule, |x| &x.event == id);
                self.dirty.rules.insert(rule);
            }
            Entry::Heartbeat(sender, received, _) => {
                if let Some(set) = self.heartbeats.get_mut(&sender) {
                    set.remove(&(received, id.clone()));
                    if set.is_empty() {
                        self.heartbeats.remove(&sender);
                    }
                }
                if let Some(map) = self.device_platforms.get_mut(&sender) {
                    map.remove(&(received, id.clone()));
                    if map.is_empty() {
                        self.device_platforms.remove(&sender);
                    }
                }
                self.dirty.heartbeats = true;
            }
            Entry::Contribution(sender, received, contribution) => {
                if let Some(set) = self
                    .contributions
                    .get_mut(&contribution.rule)
                    .and_then(|by| by.get_mut(&contribution.aggregate))
                    .and_then(|by| by.get_mut(&sender))
                {
                    set.remove(&(received, id.clone()));
                }
                self.dirty.rules.insert(contribution.rule);
            }
            Entry::Usage {
                start,
                end,
                items,
                act,
            } => {
                let act = self.act_id(act);
                self.usage.remove(&(start, id.clone()));
                let usage = UsageRec {
                    end,
                    items,
                    act,
                    over: None,
                };
                self.log(usage.delta(false, start));
            }
            Entry::Floating { start, .. } => {
                if let Some(rec) = self.foreground.remove(&(start, id.clone())) {
                    for piece in rec.pieces {
                        self.drop_piece(piece, id);
                    }
                }
            }
            Entry::Foreground { start, .. } => {
                let key = (start, id.clone());
                if let Some(rec) = self.foreground.remove(&key) {
                    for piece in rec.pieces {
                        self.drop_piece(piece, id);
                    }
                }
                if let Some(values) = self.context.get_mut(AUDIBLE_KEY) {
                    values.remove(&key);
                }
                self.dirty.context = true;
            }
            Entry::Presence { start, end, .. } => {
                self.presence.remove(&(start, id.clone()));
                for key in self.foreground_over(start, end) {
                    self.derive(&key);
                }
            }
            Entry::Open(time, act, from) => {
                let open = OpenRec {
                    act: self.act_id(act),
                    from: from.map(|from| self.act_id(from)),
                };
                self.opens.remove(&(time, id.clone()));
                self.log(open.delta(false, time));
            }
            Entry::Unlock(time) => {
                self.unlocks.remove(&(time, id.clone()));
                self.dirty.target = true;
            }
            Entry::Context(key, time, _) => {
                if let Some(values) = self.context.get_mut(&key) {
                    values.remove(&(time, id.clone()));
                }
                self.dirty.context = true;
            }
        }
    }
    /// The foreground intervals that overlap `[start, end)`.
    fn foreground_over(&self, start: TimeMs, end: TimeMs) -> Vec<(TimeMs, EventId)> {
        if end <= start {
            return Vec::new();
        }
        let from = (start.minus(self.longest_foreground_ms), first_id());
        self.foreground
            .range(from..(end, first_id()))
            .filter(|(_, rec)| rec.end > start)
            .map(|(key, _)| key.clone())
            .collect()
    }

    /// The presence intervals that overlap `[start, end)`.
    pub fn presence_over(&self, start: TimeMs, end: TimeMs) -> Vec<Interval<PresenceState>> {
        if end <= start {
            return Vec::new();
        }
        let from = (start.minus(self.longest_presence_ms), first_id());
        self.presence
            .range(from..(end, first_id()))
            .filter(|(_, (to, _))| *to > start)
            .map(|((from, _), (to, state))| Interval {
                start: *from,
                end: *to,
                data: *state,
            })
            .collect()
    }

    /// Works out again the usage one foreground interval stands for, with
    /// the shared rule in `killjoy_model::observe`, and puts it in `usage`.
    fn derive(&mut self, key: &(TimeMs, EventId)) {
        let Some(rec) = self.foreground.get(key) else {
            return;
        };
        let (start, id) = key;
        let presence = self.presence_over(*start, rec.end);
        let pieces = usage_pieces(*start, rec.end, rec.playing, rec.items, &presence);
        let (act, over) = (rec.act, rec.over);
        let old: Vec<(TimeMs, TimeMs, u32)> = rec
            .pieces
            .iter()
            .filter_map(|p| {
                self.usage
                    .get(&(*p, id.clone()))
                    .map(|u| (*p, u.end, u.items))
            })
            .collect();
        let new: Vec<(TimeMs, TimeMs, u32)> =
            pieces.iter().map(|p| (p.start, p.end, p.items)).collect();
        if old == new {
            return;
        }
        for (piece, _, _) in old {
            self.drop_piece(piece, id);
        }
        for (from, to, items) in &new {
            self.longest_usage_ms = self.longest_usage_ms.max(to.since(*from));
            let usage = UsageRec {
                end: *to,
                items: *items,
                act,
                over,
            };
            self.usage.insert((*from, id.clone()), usage);
            self.log(usage.delta(true, *from));
        }
        if let Some(rec) = self.foreground.get_mut(key) {
            rec.pieces = new.iter().map(|(from, _, _)| *from).collect();
        }
    }

    fn drop_piece(&mut self, start: TimeMs, id: &EventId) {
        if let Some(u) = self.usage.remove(&(start, id.clone())) {
            self.log(u.delta(false, start));
        }
    }
}
