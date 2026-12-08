//! What the caller tells the engine besides events.

use std::collections::{BTreeMap, BTreeSet};

use killjoy_model::{
    Action, ClientId, ClientKind, Condition, EventId, PersonId, Release, RetireTerms, Rule,
    RuleCaps, RuleId, RuleKind, RuleTime, Silence, StreamClass, StreamId, Target, TimeMs,
    MODEL_VERSION, RELEASE_DELAY_MS,
};
use serde::{Deserialize, Serialize};

use crate::store::Stored;

/// Facts the engine can't learn from events: who each client is and what its
/// grant allows, what each stream is, and which client is this device.
///
/// The caller builds this from verified grants and the stream directory. A
/// client or stream missing from it is unknown, and its events are ignored,
/// except that a missing entry for this device itself makes every rule apply
/// here (failing closed).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub this_device: ClientId,
    /// Platform name of `this_device` (e.g. `"android"`, `"linux"`, `"windows"`),
    /// used to evaluate `Condition::Device(DeviceMatch::Platform(_))`. When
    /// absent, the engine falls back to `this_device`'s latest `core/heartbeat`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub this_platform: Option<String>,
    pub clients: BTreeMap<ClientId, ClientFacts>,
    pub streams: BTreeMap<StreamId, StreamFacts>,
    /// Devices whose `rules` events this device knows it is missing: their
    /// latest heartbeat says they sent events here that this device doesn't
    /// hold, or that it couldn't decrypt. Each stands for a block on
    /// everything that lifts only when this device catches up
    /// (`docs/security.md`, decision D) or, for a revoked device, when a
    /// release of its missing rules takes effect (`docs/protocol.md`,
    /// "Giving up a revoked device's missing rules").
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub rules_missing: BTreeSet<ClientId>,
    /// On the relay's clock: a rule received from this time on whose subject
    /// isn't its owner counts only once a device of its subject has accepted
    /// it (`docs/security.md`, decision G). Rules received earlier need no
    /// acceptance. The caller sets it to when the account's first version 2
    /// grant was registered, or to the end of time while it has none; the
    /// default, the start of time, exempts nothing.
    #[serde(default = "start_of_time")]
    pub consent_from: TimeMs,
    /// The `core/release` events whose prefix of the released device's rules
    /// log this device holds (`docs/protocol.md`, "Giving up a revoked
    /// device's missing rules"). Checking that takes the rules log's hash,
    /// so the caller does it; the engine judges everything else about a
    /// release from its event and these facts.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub releases_held: BTreeSet<EventId>,
    /// How long after the relay received a release it takes effect:
    /// [`RELEASE_DELAY_MS`] everywhere but in tests that shorten the wait.
    #[serde(default = "release_delay")]
    pub release_delay_ms: i64,
}

fn start_of_time() -> TimeMs {
    TimeMs(i64::MIN)
}

fn release_delay() -> i64 {
    RELEASE_DELAY_MS
}

/// One client. Its kind and person are the same in every grant it holds;
/// its rule rights can change from one grant to the next.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientFacts {
    pub kind: ClientKind,
    pub person: PersonId,
    /// The `rules` part of each grant the client has held, oldest first.
    /// An event is judged by the entry in force when the relay received it,
    /// so a later grant can neither take back what the client added nor
    /// make something count that it had no right to add.
    pub rules: Vec<RulesFrom>,
    /// On the relay's clock: when a valid revocation of the client was
    /// registered. `None` while it isn't revoked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked: Option<TimeMs>,
    /// Whether the client is one of the account's roots.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub root: bool,
    /// Whether the client is a keeper: a `device` client whose keys live only
    /// in an account sign-in bundle and that never runs or reports. Keepers
    /// are invisible to silence checks and device counts (`docs/protocol.md`,
    /// "Keepers").
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub keeper: bool,
}

/// The rule rights a client held from one moment until the next entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesFrom {
    /// On the relay's clock: when the grant was registered, or when the
    /// client stopped holding one (then `rules` is `None`).
    pub from: TimeMs,
    /// `None` if the client may not touch rules.
    pub rules: Option<RuleCaps>,
}

impl ClientFacts {
    /// A client that has held the same rule rights all along.
    pub fn new(kind: ClientKind, person: PersonId, rules: Option<RuleCaps>) -> Self {
        Self {
            kind,
            person,
            rules: vec![RulesFrom {
                from: TimeMs(i64::MIN),
                rules,
            }],
            revoked: None,
            root: false,
            keeper: false,
        }
    }

    /// The rule rights for an event the relay received at `received`: those
    /// of the latest entry from no later than it. An event this device
    /// hasn't sent yet (`None`) is judged by the latest entry, since that is
    /// the grant it will be sent under.
    pub fn rules_at(&self, received: Option<TimeMs>) -> Option<&RuleCaps> {
        let entry = match received {
            None => self.rules.last(),
            Some(at) => self.rules.iter().rev().find(|entry| entry.from <= at),
        };
        entry.and_then(|entry| entry.rules.as_ref())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamFacts {
    pub class: StreamClass,
    /// The device a `detail` stream belongs to, or the client an `ext` stream
    /// belongs to. `None` for the shared streams.
    pub owner: Option<ClientId>,
}

impl Facts {
    pub fn new(this_device: ClientId) -> Self {
        Self {
            this_device,
            this_platform: None,
            clients: BTreeMap::new(),
            streams: BTreeMap::new(),
            rules_missing: BTreeSet::new(),
            consent_from: start_of_time(),
            releases_held: BTreeSet::new(),
            release_delay_ms: RELEASE_DELAY_MS,
        }
    }

    /// Whether a `core/release` counts on this device, and if it does, the
    /// person who signed it. It counts if:
    ///
    /// - the relay has received it (a release loosens, so it never counts
    ///   unsent) and this device holds the prefix it names
    ///   ([`Facts::releases_held`]);
    /// - its sender is a device that held a grant when the relay received it;
    /// - the device it names is a device, revoked no later than that;
    /// - it covers this device: its signer is the released device's person
    ///   or a root, who release for every device, or this device's person,
    ///   who releases for their own devices.
    pub fn release_signer(
        &self,
        event: &EventId,
        sender: &ClientId,
        received: Option<TimeMs>,
        release: &Release,
    ) -> Option<PersonId> {
        let received = received?;
        if !self.releases_held.contains(event) {
            return None;
        }
        let signer = self.clients.get(sender)?;
        if signer.kind != ClientKind::Device || signer.rules_at(Some(received)).is_none() {
            return None;
        }
        let device = self.clients.get(&release.client)?;
        if device.kind != ClientKind::Device || device.revoked.is_none_or(|at| at > received) {
            return None;
        }
        let here = self.person(&self.this_device) == Some(&signer.person);
        (signer.person == device.person || signer.root || here).then(|| signer.person.clone())
    }

    /// Whether a `core/cancel` from `canceller`, received at `received`
    /// (`None` while unsent), cancels on this device a release that `signer`
    /// signed for `device`. The signer's person can cancel it everywhere.
    /// The released device's person and a root can cancel it everywhere but
    /// on the signer's person's own devices: otherwise they could keep
    /// another person's devices blocked for good, cancelling every release
    /// that person makes for them.
    pub fn cancels_release(
        &self,
        canceller: &ClientId,
        received: Option<TimeMs>,
        signer: &PersonId,
        device: &ClientId,
    ) -> bool {
        let Some(c) = self.clients.get(canceller) else {
            return false;
        };
        if c.kind != ClientKind::Device || c.rules_at(received).is_none() {
            return false;
        }
        if &c.person == signer {
            return true;
        }
        let signers_device = self.person(&self.this_device) == Some(signer);
        !signers_device && (c.root || self.person(device) == Some(&c.person))
    }

    /// Whether an attestation is an act of `person` that an `events` source
    /// may count: from a device of theirs, in the `rules` stream, or in the
    /// `state` stream where uses of a way through went before they moved to
    /// `rules`. An app's or agent's word can't stand in for a person's own
    /// act, such as using a way through (`docs/security.md`, second review,
    /// finding 2).
    pub(crate) fn is_own_act(&self, e: &Stored, person: &PersonId) -> bool {
        let shared = matches!(
            self.streams.get(&e.stream).map(|s| s.class),
            Some(StreamClass::Rules | StreamClass::State)
        );
        shared
            && self
                .clients
                .get(&e.sender)
                .is_some_and(|c| c.kind == ClientKind::Device && c.person == *person)
    }

    /// Whether a rule about `subject` owned by `owner`, received at
    /// `received` (`None` while unsent), needs its subject's acceptance.
    pub(crate) fn needs_consent(
        &self,
        owner: &PersonId,
        subject: &PersonId,
        received: Option<TimeMs>,
        event: &EventId,
    ) -> bool {
        owner != subject
            && event.as_str() != MISSING_EVENT
            && received.is_none_or(|at| at >= self.consent_from)
    }

    /// The rules that stand for what this device is missing from each device
    /// in [`Facts::rules_missing`] that it knows. What it is missing could be
    /// any rule, so each is read as an unreadable one would be when nothing
    /// of it can be read: a block on everything, applying on this device
    /// whoever it was about, with no exit and no retirement terms: only a
    /// `core/release` that counts here retires it. Its `received` is the
    /// earliest time there is, so no allow or mapping removal is older than
    /// it or can ever win against it.
    pub(crate) fn missing_rules(&self) -> Vec<(EventId, Rule)> {
        self.rules_missing
            .iter()
            .filter_map(|sender| {
                let owner = self.person(sender)?.clone();
                let subject = self
                    .person(&self.this_device)
                    .cloned()
                    .unwrap_or_else(|| owner.clone());
                let rule = Rule {
                    id: missing_rule_id(sender),
                    kind: RuleKind::Block,
                    owner,
                    subject,
                    name: format!("Rules from {sender} this device is missing"),
                    target: Target::AllExcept(Vec::new()),
                    when: Condition::Always,
                    unless: None,
                    action: vec![Action::Block { close: false }],
                    time: RuleTime::default(),
                    on_silence: Silence::default(),
                    min_version: MODEL_VERSION,
                    retire: RetireTerms::default(),
                };
                Some((EventId::new_unchecked(MISSING_EVENT), rule))
            })
            .collect()
    }

    pub(crate) fn person(&self, client: &ClientId) -> Option<&PersonId> {
        self.clients.get(client).map(|c| &c.person)
    }

    /// Whether rules covering `subject` apply on this device.
    pub(crate) fn is_here(&self, subject: &PersonId) -> bool {
        self.person(&self.this_device)
            .is_none_or(|me| me == subject)
    }
}

/// The id of the rule that stands for what this device is missing from
/// `device` ([`Facts::missing_rules`]): `m_` and the client id's base32
/// part. A release of `device` retires it.
///
/// It is outside the form of a rule id (`r_`), which `Rule::validate`
/// requires of every rule event, so no rule an event carries can share it:
/// not in the engines' tables, and not in anything else that looks rules up
/// by id (`docs/engine.md`, "Rules the engine makes").
pub fn missing_rule_id(device: &ClientId) -> RuleId {
    let base32 = device
        .as_str()
        .strip_prefix("c_")
        .unwrap_or(device.as_str());
    RuleId::new_unchecked(format!("m_{base32}"))
}

/// The event id given to a rule from [`Facts::missing_rules`], which no
/// event carries.
pub(crate) const MISSING_EVENT: &str = "00000000000000000000000000";

/// When a rule from [`Facts::missing_rules`] counts as received.
pub(crate) const MISSING_RECEIVED: TimeMs = TimeMs(i64::MIN);

/// The moment an evaluation is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Now {
    /// The current time on the relay's clock: the device's clock corrected by
    /// the offset it measured at its last sync.
    pub time: TimeMs,
    /// The device's IANA time zone, such as `Europe/Lisbon`. Rules that follow
    /// the device's zone fail closed if this isn't a known zone.
    pub zone: String,
    /// When this device last heard from the relay. `None` if it never has.
    pub last_heard: Option<TimeMs>,
}

/// Something that might be used on this device: an app, a site, a section.
/// Fill in every level the platform knows.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Activity {
    pub app: Option<String>,
    pub domain: Option<String>,
    pub service: Option<String>,
    pub category: Option<String>,
    pub section: Option<String>,
    /// An opaque selection token, matched by [`killjoy_model::Matcher::Local`].
    pub local: Option<String>,
}

/// What a rule's aggregates over its target count on this device now: see
/// [`crate::Engine::explain`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Explanation {
    pub rule: RuleId,
    /// One per aggregate over the rule's target (seconds, opens or items),
    /// numbered as contributions number them.
    pub aggregates: Vec<ExplainedAggregate>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExplainedAggregate {
    pub index: u32,
    pub source: killjoy_model::Source,
    /// The aggregate's threshold.
    pub limit: f64,
    pub window_start: TimeMs,
    /// `None` for session and rolling windows, which run to now.
    pub window_end: Option<TimeMs>,
    /// This device's usage or opens that count, clipped to the window, with
    /// the event each comes from: a `core/foreground` interval (one piece of
    /// it, when presence cut it), a `core/usage` or a `core/session`.
    pub counted: Vec<Counted>,
    /// This device's own value: seconds, items or opens.
    pub own: f64,
    /// For a shared aggregate, what each of the subject's other devices
    /// contributes for this window.
    pub contributions: Vec<(ClientId, f64)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Counted {
    pub event: EventId,
    pub start: TimeMs,
    pub end: TimeMs,
    #[serde(default)]
    pub items: u32,
}

/// A block in force now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveBlock {
    pub rule: RuleId,
    pub target: killjoy_model::Target,
    /// In order of preference; the device uses the first it can enforce.
    pub action: Vec<killjoy_model::Action>,
    /// The rule needs a newer model version, or names a zone this build
    /// doesn't know, and is applied as a plain block of its target.
    pub unreadable: bool,
    /// Earliest relay-clock time this block could stop being in force (or be
    /// loosened by an allow or mapping) on its own terms, or `None` if that
    /// could happen at any moment. Never later than the actual end in any
    /// continuation with no new events.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holds_until: Option<TimeMs>,
}

/// Why an activity is restricted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Restriction {
    pub rule: RuleId,
    pub action: Vec<killjoy_model::Action>,
}

/// The answer for one activity: allowed if no restriction applies.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    /// Every block that restricts the activity, ordered by rule id.
    pub restrictions: Vec<Restriction>,
}

impl Decision {
    pub fn is_allowed(&self) -> bool {
        self.restrictions.is_empty()
    }
}

/// Everything an evaluation produces.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Evaluation {
    /// The blocks in force now that cover this device's person, ordered by
    /// rule id. Allows aren't applied here: they work per activity, through
    /// [`crate::Engine::decide`].
    pub blocks: Vec<ActiveBlock>,
    /// This device's contributions to shared aggregates, to publish as
    /// `core/contribution` events.
    pub contributions: Vec<killjoy_model::Contribution>,
    /// Rules whose exit this device just saw open. For each, publish a
    /// `core/receipt` of kind `exit_used` naming the rule and apply it to the
    /// engine at once. The rule is lifted from the receipt's `received` time.
    pub exits_used: Vec<RuleId>,
    /// The earliest time after now at which an answer could change without a
    /// new event. `None` if nothing is pending.
    pub next_change: Option<TimeMs>,
}

/// One rule as [`crate::Engine::rules`] reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleState {
    /// The rule as the engine reads it. For an unreadable rule, the plain
    /// block of its target that is applied in its place.
    pub rule: killjoy_model::Rule,
    /// The `core/rule` event that carried it.
    pub event: killjoy_model::EventId,
    /// When the rule started: the relay's `received` time, or now for a block
    /// this device made and hasn't sent yet.
    pub received: TimeMs,
    /// See [`ActiveBlock::unreadable`].
    pub unreadable: bool,
    /// Whether the rule covers this device's person.
    pub applies_here: bool,
    /// For a block: in force now, ignoring allows. For an allow: in force now.
    pub in_force: bool,
    /// For a block: lifted by its exit now.
    pub lifted: bool,
    /// For a block lifted by a granted exit: when that lift ends.
    pub lifted_until: Option<TimeMs>,
    /// When a pending retirement takes effect, if one counts and that is
    /// still in the future.
    pub retiring_at: Option<TimeMs>,
    /// A retirement has taken effect.
    pub retired: bool,
    /// For an allow: the live blocks it currently wins against, for activity
    /// both match.
    pub wins_against: Vec<RuleId>,
    /// The rule's subject isn't its owner and no device of the subject has
    /// accepted it, so it doesn't count: it is in force nowhere and claims
    /// no rule id. `received` is then the rule event's own.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_acceptance: bool,
    /// For a rule that needed its subject's acceptance and has it: when the
    /// acceptance that counts was received, or now while this device hasn't
    /// sent it. `received` is then the later of this and the rule event's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<TimeMs>,
}
