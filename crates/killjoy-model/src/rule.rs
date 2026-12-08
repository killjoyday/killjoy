//! The rule model. See section 3 of `docs/spec.md`.
//!
//! Rules are immutable. Nothing in Killjoy compares two rules: whether a change
//! takes effect now or later depends only on the operation and on timestamps.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{ClientId, ModelError, PersonId, RuleId, TimeMs};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum RuleKind {
    Block,
    Allow,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Rule {
    pub id: RuleId,
    pub kind: RuleKind,
    /// Who may retire the rule.
    pub owner: PersonId,
    /// Whose usage it covers.
    pub subject: PersonId,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub target: Target,
    /// When the rule is in force.
    #[serde(default)]
    pub when: Condition,
    /// The exit: while it holds, this rule (and only this rule) is lifted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unless: Option<Exit>,
    /// For blocks: what to do, in order of preference. A device uses the first
    /// action it can enforce. Empty for allows.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub action: Vec<Action>,
    #[serde(default)]
    pub time: RuleTime,
    #[serde(default)]
    pub on_silence: Silence,
    /// The lowest [`crate::MODEL_VERSION`] that can evaluate this rule. An
    /// older client applies the coarsest block for the rule's target.
    #[serde(default = "default_min_version")]
    pub min_version: u32,
    /// For blocks: the terms on which the rule can be retired, which are also
    /// the terms an allow has to wait out to win against it.
    #[serde(default)]
    pub retire: RetireTerms,
}

fn default_min_version() -> u32 {
    1
}

impl Rule {
    /// The lowest [`crate::MODEL_VERSION`] needed to evaluate this rule.
    /// Rules with per-aggregate targets require version 2, and rules using
    /// `from_person` or `core/unlock_answer` require version 3 so older builds
    /// fail closed.
    pub fn required_version(&self) -> u32 {
        let from_when = self.when.required_version();
        let from_unless = self
            .unless
            .as_ref()
            .map_or(1, |e| e.when.required_version());
        from_when.max(from_unless)
    }

    /// Checks the constraints that the type system doesn't.
    pub fn validate(&self) -> Result<(), ModelError> {
        // Ids outside this form are kept for blocks the engine makes itself,
        // such as the one standing for a device's missing rules
        // (`killjoy_engine::missing_rule_id`): no rule event may take one.
        if RuleId::parse(self.id.as_str()).is_err() {
            return Err(ModelError::InvalidRule(format!(
                "{} is not a rule id: `r_` and 26 base32 characters",
                self.id
            )));
        }
        match self.kind {
            RuleKind::Block if self.action.is_empty() => {
                return Err(ModelError::InvalidRule(
                    "a block needs at least one action".into(),
                ));
            }
            RuleKind::Allow if !self.action.is_empty() => {
                return Err(ModelError::InvalidRule("an allow has no action".into()));
            }
            RuleKind::Allow if self.unless.is_some() => {
                return Err(ModelError::InvalidRule("an allow has no exit".into()));
            }
            _ => {}
        }
        if self.time.day_resets >= 24 * 60 {
            return Err(ModelError::InvalidRule(
                "day_resets must be a minute of the day".into(),
            ));
        }
        self.when.validate()?;
        if let Some(exit) = &self.unless {
            exit.validate()?;
        }
        self.retire.validate()?;
        let required = self.required_version();
        if self.min_version < required {
            return Err(ModelError::InvalidRule(format!(
                "rule requires min_version {required} or higher"
            )));
        }
        Ok(())
    }
}

/// What a rule applies to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Target {
    /// Anything matching at least one matcher.
    Any(Vec<Matcher>),
    /// Everything except what matches a matcher.
    AllExcept(Vec<Matcher>),
}

/// One level of an activity's identity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Matcher {
    /// A category and every category under it: `video` covers
    /// `video/short-form` (see [`category_covers`]). A name the catalogue
    /// has since moved is read as its new path ([`current_category`]).
    #[serde(deserialize_with = "deserialize_category")]
    Category(String),
    Service(String),
    /// A platform app id: an Android package name, a desktop app id.
    App(String),
    /// A registrable domain. Matches its subdomains.
    Domain(String),
    /// A section inside a service, such as YouTube Shorts.
    Section {
        service: String,
        section: String,
    },
    /// Activity on one device.
    Device(ClientId),
    /// A selection made on one device that nothing else can read. Needed for
    /// iOS, where picked apps are opaque tokens.
    Local {
        device: ClientId,
        token: String,
    },
}

impl Matcher {
    /// How specific this matcher is as a mapping member, for choosing among
    /// several mappings that name one activity: higher is more specific.
    /// A section is the most specific, then a domain (when an activity has
    /// one its app is a browser, which says less), then an app, then a
    /// service; within a kind the longer name is, so `m.youtube.com` beats
    /// `youtube.com`. `None` for matchers that can't be mapping members.
    pub fn specificity(&self) -> Option<(u8, usize)> {
        match self {
            Matcher::Section { service, section } => Some((4, service.len() + section.len())),
            Matcher::Domain(name) => Some((3, name.len())),
            Matcher::App(name) => Some((2, name.len())),
            Matcher::Service(name) => Some((1, name.len())),
            Matcher::Category(_) | Matcher::Device(_) | Matcher::Local { .. } => None,
        }
    }
}

/// Whether the category `label` is `parent` or under it. Categories are
/// paths: `video/short-form` is under `video`, and a rule on `video` covers
/// it. `videos` is not under `video`.
///
/// A label recorded under a name the catalogue has since moved counts as
/// its new path, so events from before the move stay under the rules that
/// covered them.
pub fn category_covers(parent: &str, label: &str) -> bool {
    current_category(label)
        .strip_prefix(parent)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// Categories the catalogue has moved, by their old name. Rules and
/// mappings written with an old name are read with the new one, so they
/// keep covering what they did: a rule made on a phone before messaging
/// apps moved under `social` would otherwise cover nothing, and a block
/// would quietly stop holding.
const MOVED_CATEGORIES: &[(&str, &str)] = &[("messaging", "social/messaging")];

/// A category's path today: `social/messaging` for `messaging`, which
/// version 1 of the catalogue had at the top of the tree.
pub fn current_category(name: &str) -> &str {
    MOVED_CATEGORIES
        .iter()
        .find(|(old, _)| *old == name)
        .map_or(name, |(_, new)| new)
}

pub(crate) fn deserialize_category<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<String, D::Error> {
    let name = String::deserialize(deserializer)?;
    Ok(current_category(&name).to_owned())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    #[default]
    Always,
    All(Vec<Condition>),
    Any(Vec<Condition>),
    Not(Box<Condition>),
    Aggregate(Aggregate),
    Schedule(Schedule),
    /// A one-off window, such as "lock me for two hours now". `from` is
    /// inclusive and `to` exclusive, on the relay's clock.
    Between {
        from: TimeMs,
        to: TimeMs,
    },
    Context(ContextIs),
    /// Holds on a matching device or platform. Requires `min_version >= 4`.
    Device(DeviceMatch),
    /// Holds while inside an active zone of a named place (`core/place`).
    /// Requires `min_version >= 4`.
    Place(PlaceCondition),
}

impl Condition {
    pub(crate) fn required_version(&self) -> u32 {
        match self {
            Self::All(parts) | Self::Any(parts) => {
                parts.iter().map(Self::required_version).max().unwrap_or(1)
            }
            Self::Not(inner) => inner.required_version(),
            Self::Aggregate(aggregate) => match &aggregate.source {
                Source::Events {
                    kind, from_person, ..
                } if from_person.is_some() || kind == crate::UNLOCK_ANSWER => 3,
                _ if aggregate.target.is_some() => 2,
                _ => 1,
            },
            Self::Device(_) | Self::Place(_) => 4,
            Self::Context(ctx) if ctx.fail_closed || ctx.max_age_ms.is_some() => 4,
            _ => 1,
        }
    }

    fn validate(&self) -> Result<(), ModelError> {
        match self {
            Self::All(parts) | Self::Any(parts) => parts.iter().try_for_each(Self::validate),
            Self::Not(inner) => inner.validate(),
            Self::Aggregate(aggregate) => {
                if !aggregate.value.is_finite() {
                    return Err(ModelError::InvalidRule(
                        "an aggregate threshold must be finite".into(),
                    ));
                }
                if aggregate.target.is_some() && matches!(aggregate.source, Source::Events { .. }) {
                    return Err(ModelError::InvalidRule(
                        "an events aggregate cannot set target".into(),
                    ));
                }
                if let Source::Events {
                    from: Some(_),
                    from_person: Some(_),
                    ..
                } = &aggregate.source
                {
                    return Err(ModelError::InvalidRule(
                        "an events source cannot set both from and from_person".into(),
                    ));
                }
                Ok(())
            }
            Self::Schedule(schedule) => schedule.validate(),
            Self::Between { from, to } if to <= from => Err(ModelError::InvalidRule(
                "a between window must end after it starts".into(),
            )),
            Self::Context(ctx) => ctx.validate(),
            Self::Device(dev) => dev.validate(),
            Self::Place(place) => place.validate(),
            _ => Ok(()),
        }
    }
}

/// A sum or count of matching events over a window, compared with a threshold.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Aggregate {
    pub source: Source,
    /// Optional target to measure instead of the rule's own `target`. Valid
    /// only for `target_seconds`, `target_opens` and `target_items`; requires
    /// `min_version >= 2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    pub window: Window,
    #[serde(default)]
    pub scope: Scope,
    pub cmp: Cmp,
    pub value: f64,
}

/// What an aggregate adds up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Source {
    /// Seconds of foreground use of the rule's target.
    TargetSeconds,
    /// Times the rule's target was opened.
    TargetOpens,
    /// Items scrolled past in the rule's target.
    TargetItems,
    /// Other events: the count of matching events, or the sum of one numeric
    /// field of their data.
    Events {
        /// The event type, such as `app.strava/run` or `core/attestation`.
        #[serde(rename = "type")]
        kind: String,
        /// Only events signed by this client count. Mutually exclusive with `from_person`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from: Option<ClientId>,
        /// Only events signed by a `device` client of this person count.
        /// Mutually exclusive with `from`; requires `min_version >= 3`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        from_person: Option<PersonId>,
        /// Sum this field of `data`. Counts events when absent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        field: Option<String>,
        /// Only events whose `data` has these string values count.
        #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
        matching: std::collections::BTreeMap<String, String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Window {
    /// Since the rule's last day reset.
    Day,
    /// Since the rule's last Monday day reset.
    Week,
    /// Since the top of the hour.
    Hour,
    /// The current unbroken session on this device. Always local.
    Session,
    /// The last N milliseconds.
    RollingMs(u64),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    /// Summed across the subject's devices through `core/contribution` events.
    #[default]
    Shared,
    /// Evaluated on each device from its own events only.
    Local,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Cmp {
    Over,
    AtLeast,
    Under,
}

/// Times of day on some days, in the rule's time zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Schedule {
    /// ISO weekdays, 1 for Monday to 7 for Sunday. Empty means every day. A
    /// window that crosses midnight belongs to the day it starts on.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<u8>,
    /// Minute of the day the window starts, inclusive.
    pub start: u16,
    /// Minute of the day the window ends, exclusive. If it isn't after
    /// `start`, the window crosses midnight.
    pub end: u16,
}

impl Schedule {
    fn validate(&self) -> Result<(), ModelError> {
        if self.start >= 24 * 60 || self.end >= 24 * 60 {
            return Err(ModelError::InvalidRule(
                "schedule times must be minutes of the day".into(),
            ));
        }
        if self.days.iter().any(|day| !(1..=7).contains(day)) {
            return Err(ModelError::InvalidRule(
                "schedule days must be 1 to 7".into(),
            ));
        }
        Ok(())
    }
}

fn is_false_bool(v: &bool) -> bool {
    !*v
}

/// Holds while the latest `core/context` value for `key` on this device equals `is`.
/// Well-known keys: `location`, `network`, `calendar`, `focus_mode`, `session_cause`, `audible`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ContextIs {
    pub key: String,
    pub is: String,
    /// When `true`, an absent or stale reading fails closed according to rule
    /// polarity (holds in a block's `when`, does not hold in `unless` or an
    /// allow's `when`, flipping across `not`). Requires `min_version >= 4`.
    #[serde(default, skip_serializing_if = "is_false_bool")]
    pub fail_closed: bool,
    /// Optional freshness window in milliseconds. Readings older than this are
    /// treated as unknown. Requires `min_version >= 4`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_ms: Option<u64>,
}

impl ContextIs {
    pub fn new(key: impl Into<String>, is: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            is: is.into(),
            fail_closed: false,
            max_age_ms: None,
        }
    }

    pub fn strict(key: impl Into<String>, is: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            is: is.into(),
            fail_closed: true,
            max_age_ms: None,
        }
    }

    fn validate(&self) -> Result<(), ModelError> {
        if self.key.trim().is_empty() {
            return Err(ModelError::InvalidRule(
                "context key must not be empty".into(),
            ));
        }
        if self.max_age_ms == Some(0) {
            return Err(ModelError::InvalidRule(
                "context max_age_ms must be greater than zero".into(),
            ));
        }
        Ok(())
    }
}

/// Matches the device evaluating the rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum DeviceMatch {
    /// A specific device (`ClientId`).
    Client(ClientId),
    /// Any device reporting this platform (e.g. `"android"`, `"linux"`, `"windows"`, `"macos"`, `"ios"`).
    Platform(String),
}

impl DeviceMatch {
    fn validate(&self) -> Result<(), ModelError> {
        match self {
            Self::Client(_) => Ok(()),
            Self::Platform(p) if !p.trim().is_empty() && p == p.trim() => Ok(()),
            Self::Platform(_) => Err(ModelError::InvalidRule(
                "device platform must be non-empty with no surrounding whitespace".into(),
            )),
        }
    }
}

fn default_local_scope() -> Scope {
    Scope::Local
}

fn is_local_scope(scope: &Scope) -> bool {
    *scope == Scope::Local
}

/// Holds while inside at least one active zone of a named [`crate::Place`].
/// Always fails closed when location or network state is unavailable or stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PlaceCondition {
    /// Place name matching [`crate::Place::name`].
    pub name: String,
    /// `local` (default) uses only this device's sensors; `shared` also uses
    /// fresh `core/location` fixes from any valid device of `rule.subject`.
    #[serde(
        default = "default_local_scope",
        skip_serializing_if = "is_local_scope"
    )]
    pub scope: Scope,
    /// Maximum age of a location fix in milliseconds before it is treated as
    /// unknown. Defaults to [`crate::DEFAULT_LOCATION_MAX_AGE_MS`] (15 min).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_ms: Option<u64>,
}

impl PlaceCondition {
    pub fn local(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            scope: Scope::Local,
            max_age_ms: None,
        }
    }

    pub fn shared(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            scope: Scope::Shared,
            max_age_ms: None,
        }
    }

    pub fn effective_max_age_ms(&self) -> u64 {
        self.max_age_ms
            .unwrap_or(crate::DEFAULT_LOCATION_MAX_AGE_MS)
    }

    fn validate(&self) -> Result<(), ModelError> {
        if self.name.trim().is_empty() || self.name != self.name.trim() {
            return Err(ModelError::InvalidRule(
                "place name must be non-empty with no surrounding whitespace".into(),
            ));
        }
        if self.max_age_ms == Some(0) {
            return Err(ModelError::InvalidRule(
                "place max_age_ms must be greater than zero".into(),
            ));
        }
        Ok(())
    }
}

/// Who may approve an unlock request for an approval exit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Approver {
    /// A specific client (AI agent, app, or payment service).
    Client { client: ClientId },
    /// Any valid `device` client of this person (such as a partner).
    Person { person: PersonId },
}

/// Builds the [`Exit`] for an approval way through (`docs/protocol.md`,
/// "Unlock grants"): lifted for `opens_ms` from a valid `core/unlock_answer`
/// (`decision: "grant"`) from `approver`, with an optional day/week cap.
pub fn approval_exit(
    rule: &RuleId,
    approver: &Approver,
    opens_ms: u64,
    cap: Option<(u32, Window)>,
    condition: Option<String>,
) -> Exit {
    let (from, from_person) = match approver {
        Approver::Client { client } => (Some(client.clone()), None),
        Approver::Person { person } => (None, Some(person.clone())),
    };
    let source = Source::Events {
        kind: crate::UNLOCK_ANSWER.to_owned(),
        from,
        from_person,
        field: None,
        matching: BTreeMap::from([
            ("rule".to_owned(), rule.to_string()),
            (
                "decision".to_owned(),
                crate::UnlockDecision::GRANT.to_owned(),
            ),
        ]),
    };
    let trigger = Condition::Aggregate(Aggregate {
        source: source.clone(),
        target: None,
        window: Window::RollingMs(opens_ms),
        scope: Scope::Local,
        cmp: Cmp::AtLeast,
        value: 1.0,
    });
    let when = match cap {
        None => trigger,
        Some((count, window)) => Condition::All(vec![
            trigger,
            Condition::Aggregate(Aggregate {
                source,
                target: None,
                window,
                scope: Scope::Local,
                cmp: Cmp::Under,
                value: f64::from(count) + 1.0,
            }),
        ]),
    };
    let label = condition
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty());
    Exit {
        when,
        grants_ms: None,
        label,
        url: None,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Exit {
    pub when: Condition,
    /// How long the rule stays lifted once the condition first holds. When
    /// absent, the rule is lifted for exactly as long as the condition holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grants_ms: Option<u64>,
    /// Optional short label a block screen can show for a custom exit, such
    /// as `"Pay $5 to unlock for 15m"`. Display only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional `https://` URL a block screen can offer to initiate a custom
    /// exit (such as a payment checkout or habit tracker). Display only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

impl Exit {
    fn validate(&self) -> Result<(), ModelError> {
        self.when.validate()?;
        if let Some(url) = &self.url {
            let valid = url.strip_prefix("https://").is_some_and(|rest| {
                !rest.is_empty()
                    && !rest.starts_with('/')
                    && !url.chars().any(|c| c.is_whitespace() || c.is_control())
            });
            if !valid {
                return Err(ModelError::InvalidRule(
                    "exit url must be an https:// URL with no whitespace".into(),
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "do", rename_all = "snake_case")]
pub enum Action {
    /// Show a notice or running timer.
    Inform,
    /// Make the person wait before the target opens.
    Wait {
        seconds: u32,
    },
    /// Ask the person why they are opening the target.
    Intent,
    /// Make the person do a task first. `kind` names it: `math`, `typing`.
    Task {
        kind: String,
    },
    Grayscale,
    SlowNetwork {
        kbps: u32,
    },
    /// Hide the targeted section and leave the rest of the app usable.
    HideSection,
    HoldNotifications,
    /// Keep the target from being used.
    Block {
        /// Also close the app, so its state is lost.
        #[serde(default)]
        close: bool,
    },
    /// Lock the whole device apart from an allowlist.
    LockOut {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allow: Vec<Matcher>,
        #[serde(default)]
        screen_off: bool,
    },
}

impl Action {
    /// The name devices use in `core/capabilities` and `core/receipt`.
    pub fn name(&self) -> &'static str {
        match self {
            Self::Inform => "inform",
            Self::Wait { .. } => "wait",
            Self::Intent => "intent",
            Self::Task { .. } => "task",
            Self::Grayscale => "grayscale",
            Self::SlowNetwork { .. } => "slow_network",
            Self::HideSection => "hide_section",
            Self::HoldNotifications => "hold_notifications",
            Self::Block { .. } => "block",
            Self::LockOut { .. } => "lock_out",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RuleTime {
    #[serde(default)]
    pub zone: Zone,
    /// Minute of the day at which the rule's day starts. Defaults to 04:00.
    #[serde(default = "default_day_resets")]
    pub day_resets: u16,
}

fn default_day_resets() -> u16 {
    4 * 60
}

impl Default for RuleTime {
    fn default() -> Self {
        Self {
            zone: Zone::default(),
            day_resets: default_day_resets(),
        }
    }
}

/// `"device"`, or an IANA zone name such as `"Europe/Lisbon"`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "String", into = "String")]
pub enum Zone {
    /// Follows the zone of the device evaluating the rule.
    #[default]
    Device,
    Fixed(String),
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for Zone {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        std::borrow::Cow::Borrowed("Zone")
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        String::json_schema(generator)
    }
}

impl From<String> for Zone {
    fn from(value: String) -> Self {
        if value == "device" {
            Self::Device
        } else {
            Self::Fixed(value)
        }
    }
}

impl From<Zone> for String {
    fn from(value: Zone) -> Self {
        match value {
            Zone::Device => "device".into(),
            Zone::Fixed(name) => name,
        }
    }
}

/// What a silent device costs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Silence {
    #[serde(default)]
    pub policy: SilencePolicy,
    /// How long without a heartbeat before a device counts as silent.
    #[serde(default = "default_silence_after")]
    pub after_ms: u64,
}

fn default_silence_after() -> u64 {
    15 * 60 * 1000
}

impl Default for Silence {
    fn default() -> Self {
        Self {
            policy: SilencePolicy::default(),
            after_ms: default_silence_after(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SilencePolicy {
    #[default]
    Ignore,
    /// A silent device's silent time counts as use of the target.
    CountAsUsage,
    /// The rule is in force on every other device while a device is silent.
    Enforce,
}

/// Whether `kind` is a valid `app.<name>/<event>` type.
pub fn is_app_event_type(kind: &str) -> bool {
    kind.strip_prefix("app.")
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(app, name)| {
            let ok = |s: &str| {
                !s.is_empty()
                    && s.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b)
                    })
            };
            ok(app) && ok(name)
        })
}

/// A signed `app.*` event that retires a block immediately as an alternative
/// to waiting out `delay_ms`, `not_before`, or `approver` — for example, a
/// buyout receipt from a payment app.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RetireEvent {
    /// An `app.<name>/<event>` type, such as `app.pay/buyout`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Only events signed by this client count.
    pub from: ClientId,
    /// Only events whose `data` has these string values count (for example
    /// `{"rule": "r_…"}`).
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub matching: std::collections::BTreeMap<String, String>,
}

impl RetireEvent {
    pub fn validate(&self) -> Result<(), ModelError> {
        if !is_app_event_type(&self.kind) {
            return Err(ModelError::InvalidRule(format!(
                "retire.or_event.type {:?} must be an app.<name>/<event> type",
                self.kind
            )));
        }
        if ClientId::parse(self.from.as_str()).is_err() {
            return Err(ModelError::InvalidRule(format!(
                "retire.or_event.from {:?} is not a client id",
                self.from
            )));
        }
        Ok(())
    }
}

/// The terms on which a block can be retired. All primary fields that are set
/// (`delay_ms`, `not_before`, `approver`) must be met; when `or_event` is set,
/// a matching event received at or after the rule retires the block at its
/// `received` time as an alternative.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct RetireTerms {
    /// How long after a retirement request the rule stops applying.
    #[serde(default)]
    pub delay_ms: u64,
    /// The rule can't stop applying before this time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_before: Option<TimeMs>,
    /// A `core/attestation` of kind `approval` naming the retirement, signed
    /// by a client of this person, is also required.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver: Option<PersonId>,
    /// An alternative event buyout that retires the block immediately when
    /// received by the relay (at or after the rule's own `received` time).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub or_event: Option<RetireEvent>,
}

impl RetireTerms {
    fn validate(&self) -> Result<(), ModelError> {
        if let Some(ev) = &self.or_event {
            ev.validate()?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn categories_are_paths() {
        assert!(category_covers("video", "video"));
        assert!(category_covers("video", "video/short-form"));
        assert!(category_covers(
            "video/short-form",
            "video/short-form/clips"
        ));
        assert!(!category_covers("video", "videos"));
        assert!(!category_covers("video/short-form", "video"));
    }

    /// Messaging was at the top of version 1 of the catalogue, and the
    /// Android app offered it as a kind. A rule or a recorded label from
    /// then still means the messaging apps.
    #[test]
    fn a_category_that_moved_is_read_as_its_new_path() {
        let matcher: Matcher = serde_json::from_str(r#"{"category":"messaging"}"#).unwrap();
        assert_eq!(matcher, Matcher::Category("social/messaging".into()));
        let label: crate::Label = serde_json::from_str(r#"{"category":"messaging"}"#).unwrap();
        assert_eq!(label, crate::Label::Category("social/messaging".into()));
        assert!(category_covers("social/messaging", "messaging"));
        assert!(category_covers("social", "messaging"));
        assert!(!category_covers("messaging", "social/messaging"));
        let other: Matcher = serde_json::from_str(r#"{"category":"video"}"#).unwrap();
        assert_eq!(other, Matcher::Category("video".into()));
    }

    #[test]
    fn sections_beat_domains_which_beat_apps_which_beat_services() {
        let section = Matcher::Section {
            service: "youtube".into(),
            section: "shorts".into(),
        };
        let app = Matcher::App("com.google.android.youtube".into());
        let sub = Matcher::Domain("m.youtube.com".into());
        let domain = Matcher::Domain("youtube.com".into());
        let service = Matcher::Service("youtube".into());
        assert!(section.specificity() > sub.specificity());
        assert!(sub.specificity() > domain.specificity());
        assert!(domain.specificity() > app.specificity());
        assert!(app.specificity() > service.specificity());
        assert_eq!(Matcher::Category("video".into()).specificity(), None);
    }

    fn video_budget() -> serde_json::Value {
        serde_json::json!({
            "id": "r_abcdefghijklmnopqrstuvwxyz",
            "kind": "block",
            "owner": "p_abcdefghijklmnopqrstuvwxyz",
            "subject": "p_abcdefghijklmnopqrstuvwxyz",
            "name": "Video budget",
            "target": { "any": [{ "category": "video" }] },
            "when": { "aggregate": { "source": "target_seconds", "window": "day", "scope": "shared", "cmp": "over", "value": 2700.0 } },
            "unless": {
                "when": { "aggregate": {
                    "source": { "events": { "type": "app.focus/session", "field": "minutes" } },
                    "window": "day", "cmp": "at_least", "value": 30.0
                } },
                "grants_ms": 1_800_000
            },
            "action": [{ "do": "slow_network", "kbps": 150 }, { "do": "block" }],
            "time": { "zone": "Europe/Lisbon", "day_resets": 240 },
            "on_silence": { "policy": "count_as_usage" },
            "retire": { "delay_ms": 86_400_000 }
        })
    }

    #[test]
    fn rule_round_trips() {
        let rule: Rule = serde_json::from_value(video_budget()).unwrap();
        rule.validate().unwrap();
        assert_eq!(rule.time.zone, Zone::Fixed("Europe/Lisbon".into()));
        assert_eq!(rule.min_version, 1);
        assert_eq!(rule.on_silence.after_ms, 15 * 60 * 1000);
        assert_eq!(rule.action[1], Action::Block { close: false });
        let again: Rule = serde_json::from_value(serde_json::to_value(&rule).unwrap()).unwrap();
        assert_eq!(rule, again);
    }

    #[test]
    fn minimal_rule_gets_defaults() {
        let rule: Rule = serde_json::from_value(serde_json::json!({
            "id": "r_abcdefghijklmnopqrstuvwxyz", "kind": "allow",
            "owner": "p_abcdefghijklmnopqrstuvwxyz", "subject": "p_abcdefghijklmnopqrstuvwxyz",
            "target": { "any": [{ "app": "com.android.dialer" }] }
        }))
        .unwrap();
        rule.validate().unwrap();
        assert_eq!(rule.when, Condition::Always);
        assert_eq!(rule.time.zone, Zone::Device);
        assert_eq!(rule.time.day_resets, 240);
    }

    #[test]
    fn validation_catches_shape_errors() {
        let mut block: Rule = serde_json::from_value(video_budget()).unwrap();
        block.action.clear();
        assert!(block.validate().is_err());

        let mut bad_schedule: Rule = serde_json::from_value(video_budget()).unwrap();
        bad_schedule.when = Condition::Schedule(Schedule {
            days: vec![8],
            start: 0,
            end: 60,
        });
        assert!(bad_schedule.validate().is_err());
    }

    #[test]
    fn retire_or_event_exit_metadata_and_aggregate_target_validate() {
        let mut rule: Rule = serde_json::from_value(video_budget()).unwrap();
        rule.retire.or_event = Some(RetireEvent {
            kind: "app.pay/buyout".into(),
            from: ClientId::parse("c_22223333444455556666777722").unwrap(),
            matching: [("rule".into(), rule.id.to_string())].into(),
        });
        if let Some(exit) = &mut rule.unless {
            exit.label = Some("Pay $5 to unlock".into());
            exit.url = Some("https://pay.example/unlock".into());
        }
        rule.validate().unwrap();
        let json = serde_json::to_value(&rule).unwrap();
        assert_eq!(serde_json::from_value::<Rule>(json).unwrap(), rule);

        // Non-app buyout type is rejected.
        let mut bad_buyout = rule.clone();
        bad_buyout.retire.or_event.as_mut().unwrap().kind = "core/attestation".into();
        assert!(bad_buyout.validate().is_err());

        // Non-https exit URL is rejected.
        let mut bad_url = rule.clone();
        bad_url.unless.as_mut().unwrap().url = Some("javascript:alert(1)".into());
        assert!(bad_url.validate().is_err());

        // Per-aggregate target requires min_version >= 2 and cannot be on Events.
        let mut cross = rule.clone();
        cross.unless = Some(Exit {
            when: Condition::Aggregate(Aggregate {
                source: Source::TargetSeconds,
                target: Some(Target::Any(vec![Matcher::Category("reading".into())])),
                window: Window::Day,
                scope: Scope::Shared,
                cmp: Cmp::AtLeast,
                value: 1800.0,
            }),
            grants_ms: None,
            label: None,
            url: None,
        });
        assert_eq!(cross.required_version(), 2);
        assert!(cross.validate().is_err(), "min_version 1 must be rejected");
        cross.min_version = 2;
        cross.validate().unwrap();

        let mut bad_events_target = cross;
        bad_events_target.unless.as_mut().unwrap().when = Condition::Aggregate(Aggregate {
            source: Source::Events {
                kind: "app.focus/session".into(),
                from: None,
                from_person: None,
                field: None,
                matching: Default::default(),
            },
            target: Some(Target::Any(vec![Matcher::Category("reading".into())])),
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: 1.0,
        });
        assert!(bad_events_target.validate().is_err());

        // `from_person` and `core/unlock_answer` require min_version >= 3, and
        // `from` + `from_person` together are rejected.
        let mut person_exit = rule.clone();
        person_exit.unless = Some(Exit {
            when: Condition::Aggregate(Aggregate {
                source: Source::Events {
                    kind: crate::UNLOCK_ANSWER.into(),
                    from: None,
                    from_person: Some(PersonId::new_unchecked("p_bbbbbbbbbbbbbbbbbbbbbbbbbb")),
                    field: None,
                    matching: [
                        ("rule".into(), person_exit.id.to_string()),
                        ("decision".into(), "grant".into()),
                    ]
                    .into(),
                },
                target: None,
                window: Window::RollingMs(1_800_000),
                scope: Scope::Local,
                cmp: Cmp::AtLeast,
                value: 1.0,
            }),
            grants_ms: None,
            label: Some("500 new words".into()),
            url: None,
        });
        assert_eq!(person_exit.required_version(), 3);
        assert!(person_exit.validate().is_err());
        person_exit.min_version = 3;
        person_exit.validate().unwrap();

        let mut both_from = person_exit.clone();
        if let Condition::Aggregate(agg) = &mut both_from.unless.as_mut().unwrap().when {
            if let Source::Events { from, .. } = &mut agg.source {
                *from = Some(ClientId::new_unchecked("c_cccccccccccccccccccccccccc"));
            }
        }
        assert!(both_from.validate().is_err());

        // Model v4 conditions: Device, Place, and strict/fresh ContextIs.
        let mut dev_rule = rule.clone();
        dev_rule.when = Condition::Device(DeviceMatch::Platform("android".into()));
        assert_eq!(dev_rule.required_version(), 4);
        assert!(dev_rule.validate().is_err());
        dev_rule.min_version = 4;
        dev_rule.validate().unwrap();

        let mut place_rule = rule.clone();
        place_rule.when = Condition::Place(PlaceCondition::shared("Office"));
        assert_eq!(place_rule.required_version(), 4);
        assert!(place_rule.validate().is_err());
        place_rule.min_version = 4;
        place_rule.validate().unwrap();

        let mut strict_ctx = rule.clone();
        strict_ctx.when = Condition::Context(ContextIs::strict("network", "HomeWiFi"));
        assert_eq!(strict_ctx.required_version(), 4);
        assert!(strict_ctx.validate().is_err());
        strict_ctx.min_version = 4;
        strict_ctx.validate().unwrap();

        // Plain ContextIs stays v1 and omits default fields on the wire.
        let v1_ctx = serde_json::to_value(ContextIs::new("location", "home")).unwrap();
        assert_eq!(
            v1_ctx,
            serde_json::json!({ "key": "location", "is": "home" })
        );
    }
}
