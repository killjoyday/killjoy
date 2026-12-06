//! What the caller tells the engine besides events.

use std::collections::BTreeMap;

use mast_model::{ClientId, ClientKind, PersonId, RuleCaps, RuleId, StreamClass, StreamId, TimeMs};
use serde::{Deserialize, Serialize};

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
    pub clients: BTreeMap<ClientId, ClientFacts>,
    pub streams: BTreeMap<StreamId, StreamFacts>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientFacts {
    pub kind: ClientKind,
    pub person: PersonId,
    /// The `rules` part of the client's grant. `None` if it may not touch rules.
    pub rules: Option<RuleCaps>,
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
            clients: BTreeMap::new(),
            streams: BTreeMap::new(),
        }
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
    /// An opaque selection token, matched by [`mast_model::Matcher::Local`].
    pub local: Option<String>,
}

/// A block in force now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActiveBlock {
    pub rule: RuleId,
    pub target: mast_model::Target,
    /// In order of preference; the device uses the first it can enforce.
    pub action: Vec<mast_model::Action>,
    /// The rule needs a newer model version, or names a zone this build
    /// doesn't know, and is applied as a plain block of its target.
    pub unreadable: bool,
}

/// Why an activity is restricted.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Restriction {
    pub rule: RuleId,
    pub action: Vec<mast_model::Action>,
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
    pub contributions: Vec<mast_model::Contribution>,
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
    pub rule: mast_model::Rule,
    /// The `core/rule` event that carried it.
    pub event: mast_model::EventId,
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
}
