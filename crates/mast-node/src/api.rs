//! The plain types the node's operations take and return. They serialise to
//! the JSON shapes of `docs/local-api.md`, so the Linux service and the
//! Android bindings can pass them through as they are.

use mast_model::{
    Action, Capabilities, ClientId, ClientKind, EventId, Label, MappingOp, Matcher, PersonId,
    RetireTerms, Rule, RuleId, RuleTime, Source, StreamClass, StreamId, Target, TimeMs,
};
use serde::{Deserialize, Serialize};

/// `GET /status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// This build's version.
    pub version: String,
    /// The rule model version this build understands.
    pub model_version: u32,
    pub device: ClientId,
    pub device_name: String,
    /// The platform and what it can observe and enforce.
    pub platform: Capabilities,
    /// `standalone` or `relay`.
    pub mode: Mode,
    /// `None` when standalone.
    pub account: Option<AccountStatus>,
    /// Whether the subscription to the relay is open now. Always true standalone.
    pub connected: bool,
    /// When this device last heard from the relay.
    pub last_heard: Option<TimeMs>,
    /// The relay's clock minus this device's, as last measured.
    pub clock_offset_ms: Option<i64>,
    /// The node's estimate of the relay's time now.
    pub now: TimeMs,
    /// Events waiting to be sent.
    pub outbox: usize,
    /// Events the relay refused for good.
    pub rejected: usize,
    /// Incoming events dropped because their sender held no valid grant, the
    /// signature didn't verify or they couldn't be decrypted, since start.
    pub dropped: u64,
    /// The last error talking to the relay, if the last attempt failed.
    pub relay_error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// No account: a loopback stands in for the relay.
    Standalone,
    Relay,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountStatus {
    pub account: mast_model::AccountId,
    pub person: PersonId,
    pub relay: String,
}

/// `POST /account`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAccount {
    pub relay: String,
    #[serde(default)]
    pub signup_token: Option<String>,
    #[serde(default)]
    pub device_name: Option<String>,
}

/// `POST /pairing/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartPairing {
    pub relay: String,
    #[serde(default)]
    pub device_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingStarted {
    /// 16 characters to show, for the existing device to type in.
    pub code: String,
}

/// `GET /pairing`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingStatus {
    pub state: PairingState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PairingState {
    /// No pairing was started.
    None,
    Waiting,
    Done,
    Failed,
}

/// `POST /pairing/accept`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptPairing {
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Admitted {
    pub client: ClientId,
    pub name: String,
}

/// One entry of `GET /devices`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub client: ClientId,
    pub kind: ClientKind,
    pub name: String,
    pub person: PersonId,
    pub this_device: bool,
    /// Whether the client holds a valid grant now.
    pub valid: bool,
    /// The relay's `received` time of its latest heartbeat.
    pub last_heartbeat: Option<TimeMs>,
    pub capabilities: Option<Capabilities>,
}

/// `GET /usage/summary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSummaryQuery {
    pub from: TimeMs,
    pub to: TimeMs,
    pub group_by: GroupBy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupBy {
    Category,
    Service,
    App,
    Device,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageGroup {
    /// The category, service, app or device id. `None` for use with no such label.
    pub key: Option<String>,
    pub seconds: u64,
}

/// `GET /usage/detail`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageDetailQuery {
    pub from: Option<TimeMs>,
    pub to: Option<TimeMs>,
    pub device: Option<ClientId>,
    pub app: Option<String>,
    pub service: Option<String>,
    pub category: Option<String>,
    pub limit: Option<usize>,
}

/// One foreground interval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageInterval {
    pub event: EventId,
    pub device: ClientId,
    /// When it started, by the device's clock.
    pub time: TimeMs,
    pub seconds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
}

/// `GET /events`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsQuery {
    #[serde(default, rename = "type")]
    pub kind: Option<String>,
    pub stream_class: Option<StreamClass>,
    pub sender: Option<ClientId>,
    pub from: Option<TimeMs>,
    pub to: Option<TimeMs>,
    pub limit: Option<usize>,
    #[serde(default)]
    pub order: Order,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    #[default]
    Oldest,
    Newest,
}

/// A stored event, decoded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventView {
    pub id: EventId,
    pub stream: StreamId,
    /// `None` for a stream this device can't place.
    pub stream_class: Option<StreamClass>,
    pub sender: ClientId,
    /// `None` until the relay has accepted it.
    pub seq: Option<u64>,
    pub received: Option<TimeMs>,
    #[serde(rename = "type")]
    pub kind: String,
    pub time: TimeMs,
    pub data: serde_json::Value,
    /// False for events from `ext` streams, which can't change a rule.
    pub trusted: bool,
}

/// `POST /events`: an `app.*` event for this device's `ext` stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddEvent {
    #[serde(rename = "type")]
    pub kind: String,
    /// Defaults to now.
    #[serde(default)]
    pub time: Option<TimeMs>,
    #[serde(default)]
    pub data: serde_json::Value,
}

/// What `GET /watch` streams.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchEvent {
    /// An event was stored, from this device or another.
    Event { event: EventView },
    /// The decision about what is in front changed.
    Decision { decision: DecisionView },
    /// A rule was added, retired or changed state.
    Rules { at: TimeMs },
}

/// `GET /decide`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecideQuery {
    pub app: Option<String>,
    pub domain: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DecisionView {
    pub app: Option<String>,
    pub domain: Option<String>,
    pub service: Option<String>,
    pub category: Option<String>,
    pub allowed: bool,
    /// Every block that restricts it, with its actions in order of preference.
    pub restrictions: Vec<RestrictionView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RestrictionView {
    pub rule: RuleId,
    pub name: String,
    pub action: Vec<Action>,
    /// The first action this device can enforce, if any.
    pub enforced_with: Option<Action>,
}

/// One entry of `GET /rules`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleView {
    pub rule: Rule,
    /// The `core/rule` event that carried it.
    pub event: EventId,
    /// When the relay received it. `None` for a rule this device made that
    /// hasn't reached the relay yet; an allow doesn't count until it has.
    pub received: Option<TimeMs>,
    /// The rule needs a newer build and is applied as a plain block.
    pub unreadable: bool,
    /// The rule covers this device's person.
    pub applies_here: bool,
    pub in_force: bool,
    pub lifted: bool,
    pub lifted_until: Option<TimeMs>,
    pub retiring_at: Option<TimeMs>,
    pub retired: bool,
    /// For allows: the blocks it wins against now.
    pub wins_against: Vec<RuleId>,
    /// Retirement requests for this rule, for cancelling.
    pub retirements: Vec<RetirementView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetirementView {
    /// The `core/retire` event; pass it to cancel.
    pub event: EventId,
    /// `None` until the relay has accepted it.
    pub received: Option<TimeMs>,
}

/// `POST /rules`: a rule without `id`, `owner` and `subject`, which default to
/// a new id and this device's person. Any other field of [`Rule`] may be set.
pub type NewRule = serde_json::Value;

/// `POST /rules/from-template`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "template", content = "params", rename_all = "snake_case")]
pub enum TemplateRequest {
    /// No more than `limit_seconds` of the target per day across devices.
    DailyLimit {
        target: Target,
        limit_seconds: u32,
        /// Defaults to `[block]`.
        #[serde(default)]
        action: Option<Vec<Action>>,
        #[serde(flatten)]
        terms: TemplateTerms,
    },
    /// Lock the device apart from `allow` between two minutes of the day.
    Bedtime {
        #[serde(default)]
        days: Vec<u8>,
        start: u16,
        end: u16,
        #[serde(default)]
        allow: Vec<Matcher>,
        #[serde(flatten)]
        terms: TemplateTerms,
    },
    /// Block the target for `minutes` from now (or from `from`).
    FocusSession {
        target: Target,
        #[serde(default)]
        from: Option<TimeMs>,
        minutes: u32,
        #[serde(flatten)]
        terms: TemplateTerms,
    },
    /// Block the target once opened `opens` times within `within_ms`.
    BreakTheLoop {
        target: Target,
        opens: u32,
        within_ms: u64,
        #[serde(default)]
        action: Option<Vec<Action>>,
        #[serde(flatten)]
        terms: TemplateTerms,
    },
    /// A daily limit that lifts for `grants_ms` once `earned` reaches `at_least`.
    EarnIt {
        target: Target,
        limit_seconds: u32,
        earned: Source,
        at_least: f64,
        grants_ms: u64,
        #[serde(flatten)]
        terms: TemplateTerms,
    },
    /// Lock the device apart from `allow` for `minutes` from now.
    LockNow {
        minutes: u32,
        #[serde(default)]
        allow: Vec<Matcher>,
        #[serde(flatten)]
        terms: TemplateTerms,
    },
}

/// What every template may also set.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TemplateTerms {
    /// Retirement terms. Daily limit, bedtime, break the loop and earn it
    /// default to a 24-hour delay; focus session and lock now can't be retired
    /// before they end in any case.
    #[serde(default)]
    pub retire: Option<RetireTerms>,
    /// The rule's calendar. Defaults to the device's zone with days starting at 04:00.
    #[serde(default)]
    pub time: Option<RuleTime>,
    #[serde(default)]
    pub name: Option<String>,
}

/// What `POST /rules/{id}/retire` returns.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retirement {
    /// The `core/retire` event, for cancelling.
    pub event: EventId,
    pub rule: RuleId,
    /// When the rule stops applying, counted from now. The relay's `received`
    /// time is what counts, so it can be a little later. `None` if it also
    /// needs an approval.
    pub takes_effect_at: Option<TimeMs>,
}

/// `POST /mappings`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MappingChange {
    pub op: MappingOp,
    pub member: Matcher,
    pub label: Label,
}

/// `POST /attestations`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AddAttestation {
    pub kind: String,
    #[serde(default)]
    pub subject: Option<String>,
    #[serde(default)]
    pub value: Option<f64>,
}
