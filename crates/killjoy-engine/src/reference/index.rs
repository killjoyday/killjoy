//! Sorting stored events into what evaluation needs, keeping only the ones
//! that count.
//!
//! The index is rebuilt from every stored event on each evaluation, so the
//! answer depends only on the set of events and never on the order they came in.

use std::collections::BTreeMap;

use chrono_tz::Tz;
use killjoy_model::observe::{usage_pieces, Interval, Playing};
use killjoy_model::{
    Action, Body, ClientId, ClientKind, Condition, Contribution, CoreEvent, EventId, Label,
    Location, MappingOp, Matcher, PersonId, PlaceZone, PresenceState, ReceiptKind, RetireTerms,
    Rule, RuleId, RuleKind, RuleTime, SessionKind, Silence, StreamClass, StreamId, Target, TimeMs,
    MODEL_VERSION,
};
use serde_json::Value;

use crate::facts::Facts;
use crate::time::rule_zone;

/// An event as the engine keeps it, with its body parsed once.
#[derive(Debug, Clone)]
pub(crate) struct Stored {
    pub id: EventId,
    pub stream: StreamId,
    pub sender: ClientId,
    pub received: Option<TimeMs>,
    pub body: Body,
    pub parsed: Parsed,
}

#[derive(Debug, Clone)]
pub(crate) enum Parsed {
    /// A `core/rule`, read as far as this build can. `None` if unusable.
    Rule(Option<ReadRule>),
    Core(CoreEvent),
    /// An `app.*` type, a core type this build doesn't define, or a
    /// malformed core body. Only `events` aggregate sources look at these.
    Other,
}

impl Parsed {
    pub fn of(body: &Body) -> Self {
        if body.kind == "core/rule" {
            return Self::Rule(read_rule(&body.data));
        }
        match CoreEvent::from_body(body) {
            Ok(Some(event)) => Self::Core(event),
            _ => Self::Other,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct ReadRule {
    pub rule: Rule,
    pub unreadable: bool,
    pub retirable: bool,
}

/// Reads a rule body. A rule this build understands must parse and validate.
/// A rule for a newer model version is read leniently into a plain block of
/// its target, so it can fail closed.
fn read_rule(data: &Value) -> Option<ReadRule> {
    let min_version = data.get("min_version").and_then(Value::as_u64).unwrap_or(1);
    if min_version <= u64::from(MODEL_VERSION) {
        let mut rule: Rule = serde_json::from_value(data.clone()).ok()?;
        rule.validate().ok()?;
        if let Some(exit) = rule
            .unless
            .as_ref()
            .and_then(|exit| killjoy_model::earlier_earned_exit(exit, &rule.id))
        {
            rule.unless = Some(exit);
        }
        return Some(ReadRule {
            rule,
            unreadable: false,
            retirable: true,
        });
    }
    // An allow we can't read would only loosen things: ignore it.
    if data.get("kind").and_then(Value::as_str) == Some("allow") {
        return None;
    }
    let field = |name: &str| data.get(name).and_then(Value::as_str);
    let id = RuleId::parse(field("id")?).ok()?;
    let owner = PersonId::parse(field("owner")?).ok()?;
    let subject = PersonId::parse(field("subject")?).ok()?;
    // A target we can't read is everything.
    let target = data
        .get("target")
        .and_then(|t| serde_json::from_value(t.clone()).ok())
        .unwrap_or(Target::AllExcept(Vec::new()));
    let (retire, retirable) = match data.get("retire") {
        None => (RetireTerms::default(), true),
        Some(terms) => match serde_json::from_value(terms.clone()) {
            Ok(terms) => (terms, true),
            Err(_) => (RetireTerms::default(), false),
        },
    };
    Some(ReadRule {
        rule: Rule {
            id,
            kind: RuleKind::Block,
            owner,
            subject,
            name: String::new(),
            target,
            when: Condition::Always,
            unless: None,
            action: vec![Action::Block { close: false }],
            time: RuleTime::default(),
            on_silence: Silence::default(),
            min_version: u32::try_from(min_version).unwrap_or(u32::MAX),
            retire,
        },
        unreadable: true,
        retirable,
    })
}

/// A rule that counts.
#[derive(Debug)]
pub(crate) struct RuleEntry {
    /// For an unreadable rule, a plain block of its target.
    pub rule: Rule,
    pub event: EventId,
    /// The relay's `received` time, or now for a block this device made and
    /// hasn't sent yet.
    pub received: TimeMs,
    /// True when this rule event has not been stamped by the relay yet.
    pub unsent: bool,
    pub unreadable: bool,
    /// False when the retirement terms of an unreadable rule couldn't be read.
    pub retirable: bool,
    /// The zone its calendar follows. UTC for unreadable rules, which don't use it.
    pub zone: Tz,
    /// For a rule that needed its subject's acceptance and has it: when the
    /// acceptance was received, or now while this device hasn't sent it.
    /// `received` is then already the later of this and the event's own.
    pub accepted: Option<TimeMs>,
}

impl RuleEntry {
    /// Whether a client capped at `cap` could have added this rule.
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

#[derive(Debug)]
pub(crate) struct RetireEntry<'a> {
    pub event: &'a EventId,
    pub rule: &'a RuleId,
    pub person: &'a PersonId,
    pub can_retire: bool,
    pub received: TimeMs,
}

#[derive(Debug)]
pub(crate) struct CancelEntry<'a> {
    pub retire: &'a EventId,
    pub sender: &'a ClientId,
    pub person: &'a PersonId,
    /// Now, for a cancellation this device hasn't sent yet.
    pub received: TimeMs,
    pub unsent: bool,
}

/// A `core/release` that counts on this device.
#[derive(Debug)]
pub(crate) struct ReleaseEntry<'a> {
    pub event: &'a EventId,
    /// The released device.
    pub device: &'a ClientId,
    pub signer: PersonId,
    pub received: TimeMs,
}

#[derive(Debug)]
pub(crate) struct Approval<'a> {
    pub subject: &'a str,
    pub person: &'a PersonId,
    pub received: TimeMs,
}

/// A `core/attestation` of kind `accept` from a device, in the `rules` stream.
#[derive(Debug)]
pub(crate) struct Acceptance<'a> {
    /// The `core/rule` event it names.
    pub rule_event: &'a str,
    pub person: &'a PersonId,
    /// `None` for an acceptance this device hasn't sent yet.
    pub received: Option<TimeMs>,
    /// The sender's rule rights when the relay received it.
    pub rights: Option<&'a killjoy_model::RuleCaps>,
}

#[derive(Debug)]
pub(crate) struct MappingEntry<'a> {
    pub event: &'a EventId,
    pub op: MappingOp,
    pub member: &'a Matcher,
    pub label: &'a Label,
    /// `None` for a mapping this device hasn't sent yet.
    pub received: Option<TimeMs>,
    /// The sender's `add_block` right, if it has one: a stricter change
    /// counts only against rules whose retirement terms are within its cap.
    pub add_block: Option<killjoy_model::AddBlockCap>,
    pub add_allow: bool,
}

#[derive(Debug)]
pub(crate) struct PlaceEntry<'a> {
    pub event: &'a EventId,
    pub op: MappingOp,
    pub name: &'a str,
    pub zone: &'a PlaceZone,
    pub received: Option<TimeMs>,
    pub add_block: Option<killjoy_model::AddBlockCap>,
    pub add_allow: bool,
}

#[derive(Debug)]
pub(crate) struct ExitReceipt<'a> {
    pub rule: &'a RuleId,
    pub person: &'a PersonId,
    /// `None` for a receipt this device hasn't sent yet.
    pub received: Option<TimeMs>,
}

/// One activity's identity, borrowed from an event or an [`crate::Activity`].
#[derive(Debug, Clone, Copy)]
pub(crate) struct Act<'a> {
    pub device: &'a ClientId,
    pub app: Option<&'a str>,
    pub domain: Option<&'a str>,
    pub service: Option<&'a str>,
    pub category: Option<&'a str>,
    pub section: Option<&'a str>,
    pub local: Option<&'a str>,
}

#[derive(Debug)]
pub(crate) struct UsageEntry<'a> {
    pub sender: &'a ClientId,
    pub start: TimeMs,
    pub end: TimeMs,
    pub items: u32,
    pub act: Act<'a>,
    /// For time in a floating mini viewer, what was in front meanwhile.
    pub over: Option<Act<'a>>,
}

/// One of this device's foreground intervals, or one of what was in a
/// floating mini viewer.
#[derive(Debug)]
pub(crate) struct ForegroundEntry<'a> {
    pub sender: &'a ClientId,
    pub start: TimeMs,
    pub end: TimeMs,
    pub playing: Playing,
    pub items: u32,
    pub act: Act<'a>,
    /// For a floating interval, what was in front meanwhile.
    pub over: Option<Act<'a>>,
}

#[derive(Debug)]
pub(crate) struct OpenEntry<'a> {
    pub sender: &'a ClientId,
    pub time: TimeMs,
    /// What came to the front.
    pub act: Act<'a>,
    /// What was in front before it, if known.
    pub from: Option<Act<'a>>,
}

/// An event that may feed an `events` aggregate source.
#[derive(Debug)]
pub(crate) struct Countable<'a> {
    pub id: &'a EventId,
    pub sender: &'a ClientId,
    pub kind: &'a str,
    /// The relay's time, or now for this device's unsent events.
    pub time: TimeMs,
    /// Whether it is this device's and not yet sent, so `time` moves with
    /// the clock.
    pub unsent: bool,
    pub data: &'a Value,
    /// The person whose own act this is, if it is one: a device's event in
    /// the `rules` or `state` stream. Only such attestations count.
    pub act_of: Option<&'a PersonId>,
    /// Parsed unlock answer, when `kind == "core/unlock_answer"`.
    pub unlock_answer: Option<&'a killjoy_model::UnlockAnswer>,
}

#[derive(Debug)]
pub(crate) struct UnlockRequestEntry<'a> {
    pub rule: &'a RuleId,
    pub person: &'a PersonId,
    pub received: TimeMs,
    pub expires_at: TimeMs,
}

/// Sort key for "latest": received time, with unsent events at now, then id.
type Order<'a> = (TimeMs, &'a EventId);

#[derive(Debug, Default)]
pub(crate) struct Index<'a> {
    pub rules: BTreeMap<RuleId, RuleEntry>,
    pub retires: Vec<RetireEntry<'a>>,
    pub cancels: Vec<CancelEntry<'a>>,
    pub releases: Vec<ReleaseEntry<'a>>,
    pub approvals: Vec<Approval<'a>>,
    pub accepts: Vec<Acceptance<'a>>,
    /// Stamped `core/unlock_request` events by their event id.
    pub unlock_requests: BTreeMap<&'a EventId, UnlockRequestEntry<'a>>,
    /// Every rule event its sender could add, before acceptance is looked
    /// at, with the relay's `received` (`None` while unsent).
    candidates: Vec<(RuleEntry, Option<TimeMs>)>,
    /// Rule events waiting for their subject's acceptance whose rule id no
    /// rule that counts holds, by rule id and event id.
    pub awaiting: Vec<RuleEntry>,
    pub mappings: Vec<MappingEntry<'a>>,
    pub places: Vec<PlaceEntry<'a>>,
    pub exits: Vec<ExitReceipt<'a>>,
    /// Latest heartbeat `received` per device.
    pub heartbeats: BTreeMap<&'a ClientId, TimeMs>,
    /// Platform reported in each device's heartbeats, by `received`.
    pub device_platforms: BTreeMap<&'a ClientId, BTreeMap<(TimeMs, &'a EventId), &'a str>>,
    /// Geographic fixes per device in `state`, by `received.unwrap_or(body.time)`.
    pub locations: BTreeMap<&'a ClientId, BTreeMap<(TimeMs, &'a EventId), &'a Location>>,
    /// Latest contribution per other device, rule and aggregate.
    pub contributions: BTreeMap<(&'a ClientId, &'a RuleId, u32), (Order<'a>, &'a Contribution)>,
    /// This device's usage: `core/usage` events, then what its foreground
    /// intervals stand for once the presence intervals are known.
    pub usage: Vec<UsageEntry<'a>>,
    pub foreground: Vec<ForegroundEntry<'a>>,
    pub presence: Vec<Interval<PresenceState>>,
    pub opens: Vec<OpenEntry<'a>>,
    /// This device's unlock times, by its own clock.
    pub unlocks: Vec<TimeMs>,
    /// Context values per key on this device, by the event's own time.
    pub context: BTreeMap<&'a str, BTreeMap<(TimeMs, &'a EventId), &'a str>>,
    pub countable: Vec<Countable<'a>>,
    /// Per rule id, whether an unsent event claims it and when the relay
    /// received each of the others that do.
    pub claims: BTreeMap<RuleId, (bool, Vec<TimeMs>)>,
}

impl<'a> Index<'a> {
    pub fn build(
        events: impl IntoIterator<Item = &'a Stored>,
        facts: &'a Facts,
        now: TimeMs,
        device_zone: Option<Tz>,
    ) -> Self {
        let mut index = Self::default();
        for event in events {
            index.add(event, facts, now, device_zone);
        }

        // Usage is derived from this device's foreground and presence
        // intervals by the rule every reader shares.
        for f in &index.foreground {
            for piece in usage_pieces(f.start, f.end, f.playing, f.items, &index.presence) {
                index.usage.push(UsageEntry {
                    sender: f.sender,
                    start: piece.start,
                    end: piece.end,
                    items: piece.items,
                    act: f.act,
                    over: f.over,
                });
            }
        }
        // What this device is missing from a device stands for a block on
        // everything that nothing can lift (decision D), received before
        // anything else, so it wins its rule id.
        for (event, rule) in facts.missing_rules() {
            let received = crate::facts::MISSING_RECEIVED;
            index
                .claims
                .entry(rule.id.clone())
                .or_default()
                .1
                .push(received);
            index.rules.insert(
                rule.id.clone(),
                RuleEntry {
                    rule,
                    event,
                    received,
                    unsent: false,
                    unreadable: true,
                    retirable: false,
                    zone: Tz::UTC,
                    accepted: None,
                },
            );
        }
        index.settle_consent(facts, now);
        index
    }

    fn add(&mut self, e: &'a Stored, facts: &'a Facts, now: TimeMs, device_zone: Option<Tz>) {
        let Some(client) = facts.clients.get(&e.sender) else {
            return;
        };
        let mine = e.sender == facts.this_device;
        // Only this device can hold events the relay hasn't stamped.
        if e.received.is_none() && !mine {
            return;
        }
        let stream = facts.streams.get(&e.stream);
        let class = stream.map(|s| s.class);
        let own_detail = class == Some(StreamClass::Detail)
            && stream.and_then(|s| s.owner.as_ref()) == Some(&e.sender)
            && client.kind == ClientKind::Device;
        let in_rules = class == Some(StreamClass::Rules);
        let in_state = class == Some(StreamClass::State) && client.kind == ClientKind::Device;
        let at_now = e.received.unwrap_or(now);

        let unlock_answer = match &e.parsed {
            Parsed::Core(CoreEvent::UnlockAnswer(ans)) => Some(ans),
            _ => None,
        };
        self.countable.push(Countable {
            id: &e.id,
            sender: &e.sender,
            kind: &e.body.kind,
            time: at_now,
            unsent: e.received.is_none(),
            data: &e.body.data,
            act_of: (client.kind == ClientKind::Device
                && matches!(class, Some(StreamClass::Rules | StreamClass::State)))
            .then_some(&client.person),
            unlock_answer,
        });

        let event = match &e.parsed {
            Parsed::Rule(Some(read)) if in_rules => {
                self.add_rule(e, read, client, now, device_zone);
                return;
            }
            Parsed::Core(event) => event,
            _ => return,
        };
        // What the sender's grant allowed when the relay received the event.
        let caps = client.rules_at(e.received);
        match event {
            CoreEvent::Retire(retire) if in_rules => {
                if let Some(received) = e.received {
                    self.retires.push(RetireEntry {
                        event: &e.id,
                        rule: &retire.rule,
                        person: &client.person,
                        can_retire: caps.is_some_and(|c| c.retire),
                        received,
                    });
                }
            }
            CoreEvent::Release(release) if in_rules => {
                if let Some(signer) = facts.release_signer(&e.id, &e.sender, e.received, release) {
                    if let Some(received) = e.received {
                        self.releases.push(ReleaseEntry {
                            event: &e.id,
                            device: &release.client,
                            signer,
                            received,
                        });
                    }
                }
            }
            CoreEvent::Cancel(cancel) if in_rules => self.cancels.push(CancelEntry {
                retire: &cancel.retire,
                sender: &e.sender,
                person: &client.person,
                received: at_now,
                unsent: e.received.is_none(),
            }),
            CoreEvent::Mapping(mapping) if in_rules => self.mappings.push(MappingEntry {
                event: &e.id,
                op: mapping.op,
                member: &mapping.member,
                label: &mapping.label,
                received: e.received,
                add_block: caps.and_then(|c| c.add_block.clone()),
                add_allow: caps.is_some_and(|c| c.add_allow),
            }),
            CoreEvent::Place(place) if in_rules && place.validate().is_ok() => {
                self.places.push(PlaceEntry {
                    event: &e.id,
                    op: place.op,
                    name: &place.name,
                    zone: &place.zone,
                    received: e.received,
                    add_block: caps.and_then(|c| c.add_block.clone()),
                    add_allow: caps.is_some_and(|c| c.add_allow),
                });
            }
            CoreEvent::Location(location) if in_state => {
                self.locations
                    .entry(&e.sender)
                    .or_default()
                    .insert((e.received.unwrap_or(e.body.time), &e.id), location);
            }
            CoreEvent::Attestation(attestation) if in_state && attestation.kind == "approval" => {
                if let (Some(subject), Some(received)) = (&attestation.subject, e.received) {
                    self.approvals.push(Approval {
                        subject,
                        person: &client.person,
                        received,
                    });
                }
            }
            CoreEvent::Attestation(attestation)
                if in_rules
                    && client.kind == ClientKind::Device
                    && attestation.kind == killjoy_model::Attestation::ACCEPT =>
            {
                if let Some(rule_event) = &attestation.subject {
                    self.accepts.push(Acceptance {
                        rule_event,
                        person: &client.person,
                        received: e.received,
                        rights: caps,
                    });
                }
            }
            CoreEvent::UnlockRequest(req) if in_rules && client.kind == ClientKind::Device => {
                if let Some(received) = e.received {
                    self.unlock_requests.insert(
                        &e.id,
                        UnlockRequestEntry {
                            rule: &req.rule,
                            person: &client.person,
                            received,
                            expires_at: req.expires_at,
                        },
                    );
                }
            }
            CoreEvent::Receipt(receipt) if own_detail && receipt.kind == ReceiptKind::ExitUsed => {
                if let Some(rule) = &receipt.rule {
                    self.exits.push(ExitReceipt {
                        rule,
                        person: &client.person,
                        received: e.received,
                    });
                }
            }
            CoreEvent::Heartbeat(hb) if in_state => {
                if let Some(received) = e.received {
                    let latest = self.heartbeats.entry(&e.sender).or_insert(received);
                    *latest = (*latest).max(received);
                    if !hb.platform.is_empty() {
                        self.device_platforms
                            .entry(&e.sender)
                            .or_default()
                            .insert((received, &e.id), &hb.platform);
                    }
                }
            }
            CoreEvent::Contribution(contribution) if in_state && !mine => {
                let order = (at_now, &e.id);
                let key = (&e.sender, &contribution.rule, contribution.aggregate);
                match self.contributions.get(&key) {
                    Some((existing, _)) if *existing >= order => {}
                    _ => {
                        self.contributions.insert(key, (order, contribution));
                    }
                }
            }
            CoreEvent::Usage(usage) if own_detail => {
                let seconds = i64::from(usage.seconds) * TimeMs::SECOND;
                self.usage.push(UsageEntry {
                    sender: &e.sender,
                    start: e.body.time,
                    end: e.body.time.plus(seconds),
                    items: usage.items.unwrap_or(0),
                    act: Act {
                        device: &e.sender,
                        app: usage.app.as_deref(),
                        domain: usage.domain.as_deref(),
                        service: usage.service.as_deref(),
                        category: usage.category.as_deref(),
                        section: usage.section.as_deref(),
                        local: None,
                    },
                    over: None,
                });
            }
            CoreEvent::Foreground(f) if own_detail && mine => {
                let end = e
                    .body
                    .time
                    .plus(i64::try_from(f.duration_ms).unwrap_or(i64::MAX));
                self.foreground.push(ForegroundEntry {
                    sender: &e.sender,
                    start: e.body.time,
                    end,
                    playing: f.playing(),
                    items: f.items.unwrap_or(0),
                    act: Act {
                        device: &e.sender,
                        app: f.app.as_deref(),
                        domain: f.domain.as_deref(),
                        service: f.service.as_deref(),
                        category: f.category.as_deref(),
                        section: f.section.as_deref(),
                        local: None,
                    },
                    over: None,
                });
                self.set_context(
                    "audible",
                    (e.body.time, &e.id),
                    if f.audible { "true" } else { "false" },
                );
            }
            // A mini viewer plays nothing as far as idle time goes, and
            // says nothing about what is in front.
            CoreEvent::Floating(f) if own_detail && mine => {
                let end = e
                    .body
                    .time
                    .plus(i64::try_from(f.duration_ms).unwrap_or(i64::MAX));
                self.foreground.push(ForegroundEntry {
                    sender: &e.sender,
                    start: e.body.time,
                    end,
                    playing: Playing::Nothing,
                    items: 0,
                    act: Act {
                        device: &e.sender,
                        app: f.app.as_deref(),
                        domain: f.domain.as_deref(),
                        service: f.service.as_deref(),
                        category: f.category.as_deref(),
                        section: f.section.as_deref(),
                        local: None,
                    },
                    over: f.over.as_ref().map(|over| Act {
                        device: &e.sender,
                        app: over.app.as_deref(),
                        domain: over.domain.as_deref(),
                        service: over.service.as_deref(),
                        category: over.category.as_deref(),
                        section: over.section.as_deref(),
                        local: None,
                    }),
                });
            }
            CoreEvent::Presence(p) if own_detail && mine => {
                let end = e
                    .body
                    .time
                    .plus(i64::try_from(p.duration_ms).unwrap_or(i64::MAX));
                self.presence.push(Interval {
                    start: e.body.time,
                    end,
                    data: p.state,
                });
            }
            CoreEvent::Session(session) if own_detail => match session.kind {
                SessionKind::Open => self.opens.push(OpenEntry {
                    sender: &e.sender,
                    time: e.body.time,
                    act: Act {
                        device: &e.sender,
                        app: session.app.as_deref(),
                        domain: session.domain.as_deref(),
                        service: session.service.as_deref(),
                        category: session.category.as_deref(),
                        section: session.section.as_deref(),
                        local: None,
                    },
                    from: session.from.as_ref().map(|from| Act {
                        device: &e.sender,
                        app: from.app.as_deref(),
                        domain: from.domain.as_deref(),
                        service: from.service.as_deref(),
                        category: from.category.as_deref(),
                        section: from.section.as_deref(),
                        local: None,
                    }),
                }),
                SessionKind::Unlock if mine => self.unlocks.push(e.body.time),
                SessionKind::Unlock => {}
            },
            CoreEvent::Context(context) if own_detail && mine => {
                self.set_context(&context.key, (e.body.time, &e.id), &context.value);
            }
            _ => {}
        }
    }

    /// Records a context value for `key` at `order`.
    fn set_context(&mut self, key: &'a str, order: Order<'a>, value: &'a str) {
        self.context.entry(key).or_default().insert(order, value);
    }

    /// Admits a `core/rule` from the `rules` stream if its sender may add it.
    fn add_rule(
        &mut self,
        e: &'a Stored,
        read: &ReadRule,
        client: &crate::facts::ClientFacts,
        now: TimeMs,
        device_zone: Option<Tz>,
    ) {
        let rule = &read.rule;
        if rule.owner != client.person {
            return;
        }
        let Some(caps) = client.rules_at(e.received) else {
            return;
        };
        match rule.kind {
            RuleKind::Block => {
                let Some(cap) = &caps.add_block else {
                    return;
                };
                if let Some(max) = cap.max_retire_ms {
                    let terms = &rule.retire;
                    if !read.retirable
                        || terms.delay_ms > max
                        || terms.not_before.is_some()
                        || terms.approver.is_some()
                    {
                        return;
                    }
                }
            }
            // An allow counts only once the relay has stamped it.
            RuleKind::Allow if !caps.add_allow || e.received.is_none() => return,
            RuleKind::Allow => {}
        }

        let mut entry = RuleEntry {
            rule: rule.clone(),
            event: e.id.clone(),
            received: e.received.unwrap_or(now),
            unsent: e.received.is_none(),
            unreadable: read.unreadable,
            retirable: read.retirable,
            zone: Tz::UTC,
            accepted: None,
        };
        if !entry.unreadable {
            match rule_zone(&rule.time, device_zone) {
                Some(zone) => entry.zone = zone,
                // A zone we can't resolve fails closed like an unreadable rule.
                None if rule.kind == RuleKind::Allow => return,
                None => {
                    entry.unreadable = true;
                    entry.rule.when = Condition::Always;
                    entry.rule.unless = None;
                    entry.rule.action = vec![Action::Block { close: false }];
                }
            }
        }

        self.candidates.push((entry, e.received));
    }

    /// Decides which rule events count, once every acceptance is known. A
    /// rule whose subject isn't its owner, received from `consent_from` on,
    /// counts only with an acceptance from a device of the subject whose
    /// grant, when the relay received it, would have let it add the rule
    /// (and, for an allow, that the relay has stamped). It then counts from
    /// the later of its own time and the earliest such acceptance's.
    fn settle_consent(&mut self, facts: &Facts, now: TimeMs) {
        let mut awaiting = Vec::new();
        for (mut entry, received) in std::mem::take(&mut self.candidates) {
            let rule = &entry.rule;
            if facts.needs_consent(&rule.owner, &rule.subject, received, &entry.event) {
                let block = rule.kind == RuleKind::Block;
                let counting: Vec<Option<TimeMs>> = self
                    .accepts
                    .iter()
                    .filter(|a| {
                        a.rule_event == entry.event.as_str()
                            && a.person == &rule.subject
                            && a.rights.is_some_and(|rights| {
                                if block {
                                    rights
                                        .add_block
                                        .as_ref()
                                        .is_some_and(|cap| entry.within(cap))
                                } else {
                                    rights.add_allow && a.received.is_some()
                                }
                            })
                    })
                    .map(|a| a.received)
                    .collect();
                if counting.is_empty() {
                    awaiting.push(entry);
                    continue;
                }
                // The earliest stamped acceptance; an unsent one only if
                // there is no other.
                let accepted = counting.iter().flatten().min().copied();
                entry.accepted = Some(accepted.unwrap_or(now));
                match (received, accepted) {
                    (Some(r), Some(a)) => entry.received = r.max(a),
                    _ => {
                        entry.received = now;
                        entry.unsent = true;
                    }
                }
            }
            let claims = self.claims.entry(entry.rule.id.clone()).or_default();
            if entry.unsent {
                claims.0 = true;
            } else {
                claims.1.push(entry.received);
            }
            // Rule ids are unique; if two events claim one, the first to
            // count wins.
            match self.rules.get(&entry.rule.id) {
                Some(existing)
                    if (existing.received, &existing.event) <= (entry.received, &entry.event) => {}
                _ => {
                    self.rules.insert(entry.rule.id.clone(), entry);
                }
            }
        }
        awaiting.retain(|entry| !self.rules.contains_key(&entry.rule.id));
        awaiting.sort_by(|a, b| (&a.rule.id, &a.event).cmp(&(&b.rule.id, &b.event)));
        self.awaiting = awaiting;
    }
}
