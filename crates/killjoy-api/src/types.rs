//! Request and response bodies for every endpoint in `docs/local-api.md`.
//!
//! Model types from `killjoy-model` (and, for decisions, `killjoy-engine`) are used
//! as they are wherever one exists. Every list response is an object with one
//! named array, so fields can be added later without breaking clients.

use killjoy_model::{
    Approver, Body, Capabilities, ClientId, ClientKind, Decoded, EventId, LinkPurpose, PersonId,
    PlaceZone, Proposal, Rule, RuleCaps, RuleId, StreamClass, StreamId, TimeMs, UnlockDecision,
    Usage,
};
use serde::{Deserialize, Serialize};

use crate::ApiError;

pub use killjoy_engine::{Activity, Restriction};

// ---------------------------------------------------------------------------
// Status and setup

/// `GET /status`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Status {
    /// The node's software version.
    pub version: String,
    /// The rule model version the node understands ([`killjoy_model::MODEL_VERSION`]).
    pub model_version: u32,
    /// This device's client id.
    pub device: ClientId,
    pub device_name: String,
    /// The person this device belongs to: the default owner and subject of new rules.
    pub person: PersonId,
    /// What this device's platform can observe and enforce.
    pub capabilities: Capabilities,
    /// The device's IANA time zone, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zone: Option<String>,
    /// The current time on the relay's clock, as the node estimates it.
    pub now: TimeMs,
    /// Milliseconds to add to the device's clock to get the relay's.
    pub clock_offset_ms: i64,
    /// `None` when the node runs standalone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<AccountStatus>,
    /// Events made here and not yet accepted by the relay.
    pub outbox: u64,
    /// Events made here that the relay refused for good.
    #[serde(default)]
    pub rejected: u64,
    /// Events from the relay dropped since the service started: the sender
    /// held no valid grant, the signature didn't verify, or they couldn't be
    /// decrypted.
    #[serde(default)]
    pub dropped: u64,
    /// The last error talking to the relay, while the relay is failing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_error: Option<String>,
    /// How the node keeps time.
    #[serde(default)]
    pub clock: ClockStatus,
}

/// How the node keeps time. Rules are evaluated at the node's estimate of
/// the relay's clock, which the device's own clock never moves
/// (`docs/node.md`, "Time").
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClockStatus {
    /// How far the device's own clock is ahead of the node's estimate, in
    /// milliseconds: positive when Killjoy's time is behind. For showing a
    /// person only; the device's clock can be set, so nothing trusts it.
    pub ahead_ms: i64,
    /// Whether something corrects the estimate: the account's relay; with
    /// no account the relay this device keeps time with, or with neither
    /// the time the operating system itself has from the network, where the
    /// device has one (Android). When false, time lost while the device was
    /// off stays lost.
    pub corrected: bool,
    /// When a relay's clock, or the system's network time, was last
    /// measured since the node started.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub measured_at: Option<TimeMs>,
    /// With no account, the relay this device asks for the time, if
    /// keeping time with a relay is turned on. Ignored while the device has
    /// an account, which keeps time with the account's relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_relay: Option<String>,
}

/// `POST /clock/relay`: turns keeping time with a relay on (an address) or
/// off (`null`) for a device with no account. Only `GET /v1/time` is asked,
/// without authentication.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTimeRelay {
    pub relay: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountStatus {
    pub account: killjoy_model::AccountId,
    /// The relay's base URL.
    pub relay: String,
    /// Whether the subscription to the relay is open now.
    pub connected: bool,
    /// When this device last heard from the relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heard: Option<TimeMs>,
    /// True once the relay has confirmed this device's grant was revoked and
    /// it was removed from the account. Rules already held keep being enforced.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub revoked: bool,
}

/// `POST /account`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAccount {
    pub relay: String,
    pub signup_token: String,
    pub device_name: String,
}

/// Response to `POST /account`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountCreated {
    pub account: killjoy_model::AccountId,
    pub person: PersonId,
    pub device: ClientId,
}

/// `GET /account/status`: whether this device has a sign-in attached (via a
/// keeper), whether this device can attach one, and any link currently in
/// flight (`docs/accounts.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSignInStatus {
    /// Whether this device belongs to a relay account (false when standalone).
    pub has_account: bool,
    /// Whether this device's person currently has an active keeper (sign-in attached).
    pub signed_in: bool,
    /// The active keeper's client id when `signed_in` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keeper: Option<ClientId>,
    /// Whether this device can attach a sign-in now (has an active non-revoked
    /// account, may issue, and sits at grant chain depth < 3).
    pub can_attach: bool,
    /// Plain-language explanation when `can_attach` is false (naming the
    /// shallowest device to use when blocked by grant chain depth).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attach_blocked_reason: Option<String>,
    /// Configured accounts service base URL (default `https://accounts.killjoy.day`).
    pub accounts_url: String,
    /// State of the current or most recent account link started on this device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<AccountLinkState>,
}

/// `POST /account/link/start`: start a `join` or `attach` link against the
/// accounts service (`docs/accounts.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartAccountLink {
    pub purpose: LinkPurpose,
    /// Optional override for the accounts service URL (defaults to the node's
    /// configured accounts URL, normally `https://accounts.killjoy.day`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accounts_url: Option<String>,
    /// Optional device display name (empty keeps the node's configured name).
    #[serde(default)]
    pub device_name: String,
    /// Optional same-device return target (`https://accounts.killjoy.day/app/return`,
    /// `http://127.0.0.1:<port>/<path>`, `https://app.killjoy.day/<path>`, or `"tab"`).
    /// When absent, the link uses a check code for approving from another device.
    #[serde(default, rename = "return", skip_serializing_if = "Option::is_none")]
    pub return_to: Option<String>,
}

/// `POST /account/link/complete`: delivers the one-time return code received
/// from the accounts page for a waiting same-device link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompleteAccountLink {
    pub id: String,
    pub code: String,
}

/// Response to `POST /account/link/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountLinkStarted {
    pub id: String,
    /// The URL to open in a browser or show as a QR code.
    pub url: String,
    /// The check code (`ABC-DEF`) to compare with the browser page, present
    /// only for other-device links (absent when `return` was set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_code: Option<String>,
    pub purpose: LinkPurpose,
    pub expires_at: TimeMs,
}

/// State of an account link started on this device (`GET /account/link` and
/// `AccountSignInStatus::link`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AccountLinkState {
    Waiting {
        id: String,
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        check_code: Option<String>,
        purpose: LinkPurpose,
        expires_at: TimeMs,
    },
    Done {
        purpose: LinkPurpose,
        account: killjoy_model::AccountId,
        person: PersonId,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        keeper: Option<ClientId>,
    },
    Failed {
        reason: String,
    },
    Cancelled,
}

/// Response to `POST /account/link/cancel`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountLinkCancelled {
    pub id: String,
}

/// Response to `POST /account/detach`: the keeper client(s) revoked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountDetached {
    pub revoked: Vec<ClientId>,
}

/// `POST /pairing/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartPairing {
    pub relay: String,
    pub device_name: String,
}

/// Response to `POST /pairing/start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingStarted {
    /// The code to show, for typing into `POST /pairing/accept` on a device
    /// already on the account.
    pub code: String,
    /// When the relay forgets the pairing.
    pub expires_at: TimeMs,
}

/// `POST /pairing/join`: on a new person's first device, joins an account
/// with the invitation code a root showed (`POST /persons/invite`). The
/// device makes its person key, answers the invitation and waits for the
/// root to admit it; [`PairingState`] says how it went.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinAsPerson {
    pub relay: String,
    pub code: String,
    pub device_name: String,
}

/// `POST /persons/admit`: on the root that made an invitation, admits the
/// new person's device that answered it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdmitPerson {
    pub code: String,
}

/// `GET /pairing`: the state of the pairing this device started.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PairingState {
    Waiting {
        code: String,
        expires_at: TimeMs,
    },
    Done {
        account: killjoy_model::AccountId,
        person: PersonId,
    },
    Failed {
        reason: String,
    },
}

/// `POST /pairing/cancel`: the waiting pairing this device stopped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingCancelled {
    /// The code of the pairing or invitation that was waiting.
    pub code: String,
    /// Whether the relay's mailbox was closed, so no device can answer it
    /// now. `false` when the relay couldn't be reached: an answer may still
    /// be registered there until the code expires, though this device will
    /// never take it up.
    pub withdrawn: bool,
}

/// `POST /pairing/inspect`: inspect a waiting pairing request before admitting it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InspectPairing {
    pub code: String,
}

/// Response to `POST /pairing/inspect`: what the waiting client claims to be.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingPreview {
    pub client: ClientId,
    pub name: String,
    pub kind: ClientKind,
}

/// Grant limits requested when admitting an `app` or `agent` client.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantSpec {
    /// Stream classes the client may read: `summary`, `rules`, `state`, `detail`, `ext`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<StreamClass>,
    /// Stream classes the client may append to (`ext` and/or `rules`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write: Vec<StreamClass>,
    /// Rule capabilities (`add_block` with cap; `add_allow` and `retire` default false).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<RuleCaps>,
    /// When the grant expires, in milliseconds since the Unix epoch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<TimeMs>,
}

/// Summary of what a client's grant allows, shown in `GET /devices` and
/// `POST /pairing/accept`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantSummary {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub read: Vec<StreamClass>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub write: Vec<StreamClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<RuleCaps>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub issue: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<TimeMs>,
}

const STREAM_CLASS_ORDER: [StreamClass; 5] = [
    StreamClass::Summary,
    StreamClass::Rules,
    StreamClass::Detail,
    StreamClass::State,
    StreamClass::Ext,
];

fn canonical_classes(classes: &[StreamClass]) -> Vec<StreamClass> {
    STREAM_CLASS_ORDER
        .iter()
        .copied()
        .filter(|c| classes.contains(c))
        .collect()
}

/// What a person calls a kind of data: `daily totals` for `summary`.
pub fn stream_class_words(class: StreamClass) -> &'static str {
    match class {
        StreamClass::Summary => "daily totals",
        StreamClass::Rules => "rules",
        StreamClass::Detail => "detailed usage",
        StreamClass::State => "device status",
        StreamClass::Ext => "app and agent events",
    }
}

fn join_words(items: &[String], word: &str) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [head @ .., last] => format!("{} {word} {last}", head.join(", ")),
    }
}

fn duration_words_ms(ms: u64) -> String {
    let total = ms.saturating_add(500) / 1000;
    if total == 0 {
        return "no time".into();
    }
    const UNITS: [(u64, &str); 5] = [
        (7 * 86_400, "week"),
        (86_400, "day"),
        (3_600, "hour"),
        (60, "minute"),
        (1, "second"),
    ];
    let mut out = Vec::new();
    let mut rest = total;
    for (size, word) in UNITS {
        if size == 7 * 86_400 && total % size != 0 {
            continue;
        }
        if rest >= size {
            let n = rest / size;
            out.push(format!("{n} {word}{}", if n == 1 { "" } else { "s" }));
            rest -= n * size;
            if out.len() == 2 {
                break;
            }
        } else if out.len() == 1 {
            break;
        }
    }
    out.join(" ")
}

impl GrantSummary {
    /// Normalizes a limited-client [`GrantSpec`] into the effective
    /// [`GrantSummary`] the node will issue (always writable on `ext`, and on
    /// `rules` whenever any rule capability is enabled).
    pub fn from_spec(spec: &GrantSpec) -> Self {
        let read = canonical_classes(&spec.read);
        let mut write = spec.write.clone();
        if !write.contains(&StreamClass::Ext) {
            write.push(StreamClass::Ext);
        }
        let has_rule_caps = spec
            .rules
            .as_ref()
            .is_some_and(|r| r.add_block.is_some() || r.add_allow || r.retire);
        if has_rule_caps && !write.contains(&StreamClass::Rules) {
            write.push(StreamClass::Rules);
        }
        let write = canonical_classes(&write);
        let rules = has_rule_caps.then(|| spec.rules.clone()).flatten();
        Self {
            read,
            write,
            rules,
            issue: false,
            expires_at: spec.expires_at,
        }
    }

    /// Plain-language reading of what this grant allows, excluding expiry
    /// (which callers format in the local time zone). Shared with the
    /// dashboard and verified by `tests/web_types.rs`.
    pub fn describe_capabilities(&self, kind: ClientKind) -> String {
        if kind == ClientKind::Device && self.issue {
            return "Full device access.".into();
        }
        let mut sentences = Vec::new();

        let read_classes = canonical_classes(&self.read);
        if read_classes.is_empty() {
            sentences.push("Can\u{2019}t read your data.".into());
        } else {
            let names: Vec<String> = read_classes
                .into_iter()
                .map(|c| stream_class_words(c).to_owned())
                .collect();
            sentences.push(format!("Can read {}.", join_words(&names, "and")));
        }

        let can_ext = self.write.contains(&StreamClass::Ext);
        let rules = self.rules.as_ref();
        let add_block = rules.and_then(|r| r.add_block.as_ref());
        let add_allow = rules.is_some_and(|r| r.add_allow);
        let retire = rules.is_some_and(|r| r.retire);
        let has_any_rule_right = add_block.is_some() || add_allow || retire;

        if !has_any_rule_right {
            if can_ext {
                sentences.push("Can add its own events and propose changes.".into());
            } else {
                sentences.push("Can\u{2019}t add events.".into());
            }
            sentences.push("Can\u{2019}t change rules directly.".into());
        } else {
            let mut can = Vec::new();
            if can_ext {
                can.push("add its own events".into());
                can.push("propose changes".into());
            }
            if let Some(block) = add_block {
                let text = match block.max_retire_ms {
                    Some(0) => "add blocks with no retirement delay".into(),
                    Some(ms) => format!("add blocks (up to {} to retire)", duration_words_ms(ms)),
                    None => "add blocks with any retirement delay".into(),
                };
                can.push(text);
            }
            if add_allow {
                can.push("add allows".into());
            }
            if retire {
                can.push("start removing rules".into());
            }
            sentences.push(format!("Can {}.", join_words(&can, "and")));

            let mut cant = Vec::new();
            if add_block.is_none() {
                cant.push("add blocks".into());
            }
            if !add_allow {
                cant.push(if add_block.is_none() {
                    "allows".into()
                } else {
                    "add allows".into()
                });
            }
            if !retire {
                cant.push("start removing rules".into());
            }
            if !cant.is_empty() {
                sentences.push(format!("Can\u{2019}t {}.", join_words(&cant, "or")));
            }
        }

        sentences.join(" ")
    }
}

/// `POST /pairing/accept`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptPairing {
    pub code: String,
    /// Client kind to admit (defaults to `device` when absent; must match the
    /// pairing request's claimed kind).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ClientKind>,
    /// Limited grant options when admitting an `app` or `agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<GrantSpec>,
}

/// Response to `POST /pairing/accept`: the client that was admitted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingAccepted {
    pub device: ClientId,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<ClientKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<GrantSummary>,
}

/// `GET /devices`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Devices {
    pub devices: Vec<DeviceInfo>,
}

/// One client of the account. Despite the endpoint's name this includes apps
/// and agents, told apart by `kind`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub id: ClientId,
    pub kind: ClientKind,
    pub name: String,
    pub person: PersonId,
    /// This is the device serving the API.
    pub this_device: bool,
    /// It holds a grant that is valid now: false once it has been revoked or
    /// its grant has expired.
    pub valid: bool,
    /// The `received` time of its latest heartbeat.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_heartbeat: Option<TimeMs>,
    /// Its latest `core/capabilities`, if it has published any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Capabilities>,
    /// Summary of what this client's grant allows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grant: Option<GrantSummary>,
}

/// Response to `POST /devices/{id}/revoke`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRevoked {
    pub device: ClientId,
    /// When the revocation took effect, on the relay's clock.
    pub revoked_at: TimeMs,
}

/// `GET /releases`: the devices whose `rules` events this device knows it
/// is missing, which block everything here, and every release of a revoked
/// device's missing rules (`docs/protocol.md`, "Giving up a revoked device's
/// missing rules").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Releases {
    pub missing: Vec<MissingRules>,
    pub releases: Vec<ReleaseInfo>,
}

/// A device whose `rules` events this device knows it is missing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingRules {
    pub device: ClientId,
    /// From the directories; empty if nobody named it.
    pub name: String,
    pub person: PersonId,
    /// It has been revoked. Only a revoked device's missing rules can be
    /// given up.
    pub revoked: bool,
    /// It asked the relay to delete events it may not have, so what it is
    /// missing can't be read back (`docs/protocol.md`, "Pruning"). Otherwise
    /// its latest heartbeat counts `rules` events this device doesn't hold.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pruned: bool,
    /// Some of its `rules` events reached this client, but it holds no key
    /// for the stream epoch they were sealed to, so it can't read them. It
    /// asks for the key again at every refresh.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
    /// Everything is blocked here because of it now.
    pub blocking: bool,
    /// When a release of it lifts the block here, if one is pending or has
    /// done so already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released_at: Option<TimeMs>,
}

/// One `core/release`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    /// The `core/release` event, for cancelling.
    pub event: EventId,
    /// The device whose missing rules it gives up.
    pub device: ClientId,
    pub device_name: String,
    /// The client that made it, and its name.
    pub by: ClientId,
    pub by_name: String,
    /// When the relay received it; absent while unsent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested: Option<TimeMs>,
    /// When it takes effect; absent while unsent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<TimeMs>,
    /// This device holds the rules it names and it covers this device, so
    /// it lifts the block here unless it is cancelled.
    pub counts_here: bool,
    /// A cancellation that counts here was received before it took effect.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub cancelled: bool,
    /// It hasn't taken effect, and a cancellation from this device would
    /// count on some device.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_cancel: bool,
}

/// Response to `POST /devices/{id}/release`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseStarted {
    /// The `core/release` event.
    pub event: EventId,
    pub device: ClientId,
    /// When the device's revocation took effect, made now if it wasn't
    /// revoked before.
    pub revoked_at: TimeMs,
    /// When it takes effect, if the relay has received it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<TimeMs>,
}

// ---------------------------------------------------------------------------
// Usage and events

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupBy {
    #[default]
    Category,
    Service,
    /// The app id, or the site for time in a browser.
    App,
    /// The site; time outside a browser has none.
    Domain,
    /// The section of a service, as `service/section` (`youtube/shorts`);
    /// time outside a known section has none.
    Section,
    Device,
}

impl GroupBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Category => "category",
            Self::Service => "service",
            Self::App => "app",
            Self::Domain => "domain",
            Self::Section => "section",
            Self::Device => "device",
        }
    }

    /// The key a stretch of use falls under. `device` is its device's id.
    pub fn key(self, usage: &Usage, device: &ClientId) -> Option<String> {
        match self {
            Self::Category => usage.category.clone(),
            Self::Service => usage.service.clone(),
            Self::App => usage.app.clone().or_else(|| usage.domain.clone()),
            Self::Domain => usage.domain.clone(),
            Self::Section => usage
                .section
                .as_ref()
                .map(|section| format!("{}/{section}", usage.service.as_deref().unwrap_or("?"))),
            Self::Device => Some(device.to_string()),
        }
    }
}

/// `GET /usage/summary`. Covers the parts of `core/usage` intervals that fall
/// in `[from, to)`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSummaryQuery {
    pub from: TimeMs,
    pub to: TimeMs,
    #[serde(default)]
    pub group_by: GroupBy,
    /// Only time the person was active: usage intersected with the
    /// periods presence says `active`, leaving out idle time with sound
    /// and time no presence covers.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageSummary {
    pub from: TimeMs,
    pub to: TimeMs,
    pub group_by: GroupBy,
    /// Largest first.
    pub groups: Vec<UsageGroup>,
    pub total_seconds: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageGroup {
    /// The category, service, app id or device id. `None` for intervals
    /// without that label.
    pub key: Option<String>,
    /// A display name, for devices.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub seconds: u64,
}

/// `GET /usage/detail`. Filters are exact matches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageDetailQuery {
    pub from: TimeMs,
    pub to: TimeMs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<ClientId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// At most this many intervals, the latest ones. Default 1000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// Only time the person was active, as in `UsageSummaryQuery::active`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub active: bool,
    /// Join stretches of the same activity on one device that touch, such
    /// as an interval split at the hour or by a restart with no gap. A
    /// joined stretch names its first event and carries the items of all.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flood: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageDetail {
    /// Oldest first.
    pub intervals: Vec<Interval>,
}

/// One stretch of use, clipped to the query's window: a piece of a
/// `core/foreground` interval that counted (see `docs/engine.md`, "Usage
/// from observation"), of a `core/floating` interval (a mini viewer), or a
/// `core/usage` event recorded before devices recorded intervals. `start`, `end` and `usage.seconds` describe the part
/// inside the window; `usage.items` are there only on the piece that starts
/// the interval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Interval {
    /// The `core/foreground` or `core/usage` event it comes from.
    pub event: EventId,
    pub device: ClientId,
    /// When it started, by the device's clock.
    pub start: TimeMs,
    pub end: TimeMs,
    /// Why it counted. Absent for a `core/usage` event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<killjoy_model::observe::Basis>,
    #[serde(flatten)]
    pub usage: Usage,
    /// Set when this was a floating mini viewer with something in front:
    /// what was in front, whose own stretch covers the same time. A sum
    /// leaves this stretch out where it would count that time twice: from a
    /// device's total, and from a group that `over` falls in too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<killjoy_model::Front>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Order {
    #[default]
    Asc,
    Desc,
}

/// `GET /events`. `from` and `to` bound the body `time`, `[from, to)`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventsQuery {
    /// An exact type, or a prefix ending in `*` such as `app.focus/*`.
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stream_class: Option<StreamClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<ClientId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<TimeMs>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<TimeMs>,
    /// Default 100, at most 1000. With `order=asc` the earliest matching
    /// events are returned, with `desc` the latest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
    /// By body `time`, then event id. Default `asc`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<Order>,
}

impl EventsQuery {
    pub const DEFAULT_LIMIT: u32 = 100;
    pub const MAX_LIMIT: u32 = 1000;

    /// The limit to apply: the default when absent, capped at the maximum.
    pub fn effective_limit(&self) -> usize {
        self.limit
            .unwrap_or(Self::DEFAULT_LIMIT)
            .min(Self::MAX_LIMIT) as usize
    }

    /// Whether a stored event passes every filter except the limit.
    pub fn matches(&self, event: &StoredEvent) -> bool {
        self.kind
            .as_deref()
            .is_none_or(|pattern| type_matches(pattern, &event.body.kind))
            && self.stream_class.is_none_or(|c| c == event.stream_class)
            && self.sender.as_ref().is_none_or(|s| *s == event.sender)
            && self.from.is_none_or(|from| event.body.time >= from)
            && self.to.is_none_or(|to| event.body.time < to)
    }
}

/// Whether an event type matches a filter: equal, or starting with the
/// filter's text before a trailing `*`.
pub fn type_matches(pattern: &str, kind: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => kind.starts_with(prefix),
        None => pattern == kind,
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Events {
    pub events: Vec<StoredEvent>,
}

/// A stored event, decoded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StoredEvent {
    pub id: EventId,
    pub stream: StreamId,
    pub stream_class: StreamClass,
    pub sender: ClientId,
    /// `None` for an event this device made and the relay hasn't accepted yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received: Option<TimeMs>,
    /// `type`, `time` and `data`.
    #[serde(flatten)]
    pub body: Body,
    /// False for events from `ext` streams, which apps and agents write and
    /// which can't change a rule.
    pub trusted: bool,
}

impl StoredEvent {
    pub fn new(event: Decoded, stream_class: StreamClass) -> Self {
        Self {
            id: event.id,
            stream: event.stream,
            stream_class,
            sender: event.sender,
            seq: event.seq,
            received: event.received,
            body: event.body,
            trusted: stream_class != StreamClass::Ext,
        }
    }
}

/// `POST /events`: an event for this client's `ext` stream.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewEvent {
    #[serde(rename = "type")]
    pub kind: String,
    /// When it happened. Defaults to now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time: Option<TimeMs>,
    #[serde(default)]
    pub data: serde_json::Value,
}

impl NewEvent {
    /// Checks what the API accepts: an `app.<name>/<event>` type, or a
    /// `core/proposal` whose data is a valid proposal. Nothing else from
    /// `core/` may be added here.
    pub fn check(&self) -> Result<(), ApiError> {
        if self.kind == "core/proposal" {
            let proposal: Proposal = serde_json::from_value(self.data.clone())
                .map_err(|e| ApiError::bad_request(format!("malformed core/proposal: {e}")))?;
            if proposal.is_empty() {
                return Err(ApiError::bad_request(
                    "a proposal needs a rule to add, one to retire, or a mapping",
                ));
            }
            if let Some(rule) = &proposal.add {
                rule.validate()
                    .map_err(|e| ApiError::bad_request(e.to_string()))?;
            }
            if let Some(mapping) = &proposal.mapping {
                mapping
                    .validate()
                    .map_err(|e| ApiError::bad_request(e.to_string()))?;
            }
            return Ok(());
        }
        let valid = self
            .kind
            .strip_prefix("app.")
            .and_then(|rest| rest.split_once('/'))
            .is_some_and(|(app, name)| {
                let ok = |s: &str| {
                    !s.is_empty()
                        && s.bytes().all(|b| {
                            b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b)
                        })
                };
                ok(app) && ok(name)
            });
        if !valid {
            return Err(ApiError::bad_request(format!(
                "{:?} is not an app.<name>/<event> type or core/proposal",
                self.kind
            )));
        }
        Ok(())
    }
}

/// The response to a request that recorded one event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Recorded {
    pub event: EventId,
}

// ---------------------------------------------------------------------------
// Watch

/// `GET /watch?type`: one message of the server-sent event stream. The SSE
/// `event` field is the message's `kind`; the `data` field is this, as JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchMessage {
    /// An event was stored: made here, or received from the relay.
    Event { event: StoredEvent },
    /// What the device enforces on the activity in front changed.
    Decision {
        activity: Activity,
        decision: Decision,
    },
    /// The rule set or a rule's state changed. Fetch `GET /rules` again.
    Rules,
}

impl WatchMessage {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Event { .. } => "event",
            Self::Decision { .. } => "decision",
            Self::Rules => "rules",
        }
    }
}

/// `GET /watch` query. The type filter applies to `event` messages only;
/// `decision` and `rules` notices are always sent.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchQuery {
    /// As in [`EventsQuery::kind`].
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

impl WatchQuery {
    pub fn passes(&self, message: &WatchMessage) -> bool {
        match (message, &self.kind) {
            (WatchMessage::Event { event }, Some(pattern)) => {
                type_matches(pattern, &event.body.kind)
            }
            _ => true,
        }
    }
}

// ---------------------------------------------------------------------------
// Rules

/// `GET /rules`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rules {
    /// Every rule the node knows that counts (see `docs/engine.md`, "Which
    /// events count"), retired ones included, ordered by rule id.
    pub rules: Vec<RuleState>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleState {
    pub rule: Rule,
    /// The `core/rule` event that carries it.
    pub event: EventId,
    /// The client that added this rule, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender: Option<ClientId>,
    /// When the relay accepted it. `None` while unsent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received: Option<TimeMs>,
    /// A block: it applies now (its `when` holds, it isn't lifted and it isn't
    /// retired). An allow: it stands (it isn't retired), whatever it wins against.
    pub in_force: bool,
    /// When a block currently in force is expected to stop applying if nothing
    /// else changes (end of schedule, window reset, one-off end, or pending
    /// retirement). Absent when not in force or until further notice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_force_until: Option<TimeMs>,
    /// When a block that is not currently in force next starts applying (for
    /// example the next window of a schedule or a future one-off).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_start: Option<TimeMs>,
    /// Current progress toward the rule's first aggregate condition, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<RuleProgress>,
    /// The exit holds now, so the block doesn't apply.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lifted: bool,
    /// When a granted exit's lift ends. Absent if the lift lasts only as long
    /// as the exit condition holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifted_until: Option<TimeMs>,
    /// Pending retirements, earliest effective first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retiring: Vec<Retirement>,
    /// When the rule stopped applying for good.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired: Option<TimeMs>,
    /// Allows only: the blocks this allow currently wins against.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wins_against: Vec<RuleId>,
    /// The rule needs a newer model or an unknown zone and is applied as a
    /// plain block of its target.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreadable: bool,
    /// Its subject isn't its owner and no device of the subject has accepted
    /// it, so it doesn't count yet. Compare `rule.subject` with the device's
    /// person to tell whether it waits for you or for them.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub awaiting_acceptance: bool,
    /// For a rule that needed its subject's acceptance and has it: when the
    /// acceptance was received (now, while this device hasn't sent it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accepted: Option<TimeMs>,
    /// A block's way through, if its `unless` is one a way through builds,
    /// and where it stands. Absent for a retired rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub way_through: Option<WayState>,
}

// ---------------------------------------------------------------------------
// Ways through

/// A way through a block: something the person does that opens it for a
/// while. It is chosen when the rule is made and is part of the rule's
/// `unless` (`docs/node.md`, "Ways through"). Each use is a
/// `core/attestation` the rule counts, so a cap holds on every device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WayThrough {
    pub how: WayHow,
    /// How long the rule stays open each time.
    pub opens_minutes: u32,
    /// The most times it can be used in each day or week. Earned time is
    /// once a day and has none here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<WayCap>,
}

/// How a way through is used.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WayHow {
    /// Asking. With no wait it is a pass, and has a cap; with a wait the rule
    /// opens that long after the relay took the ask.
    Ask { wait_minutes: u32 },
    /// Scanning the NFC tag with this id on the device that made the rule.
    /// Only the Android app reads tags.
    Tag { id: String },
    /// Using any of `apps` or `categories` for `minutes` in the rule's day,
    /// on the device that claims it, earns one opening that day.
    Earn {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        apps: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        categories: Vec<String>,
        minutes: u32,
    },
    /// Someone else — a named agent/app client or another person's device —
    /// approves an unlock request after checking `condition`.
    Approval {
        approver: killjoy_model::Approver,
        /// Plain-text condition for the approver to check (stored in `unless.label`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        condition: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct WayCap {
    pub count: u32,
    pub per: WayPer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum WayPer {
    Day,
    Week,
}

/// Where a rule's way through stands. The engine decides whether the rule
/// opens; these are the numbers behind that, for a person to read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WayState {
    pub way: WayThrough,
    /// Uses counted against the cap in its current day or week, including
    /// any this device hasn't sent. Absent with no cap.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<u32>,
    /// When a waiting ask opens the rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opens_at: Option<TimeMs>,
    /// Earned time only: seconds of what earns it in the rule's day so far,
    /// on this device. Absent where the reader isn't a device of the rule's
    /// subject, such as the web app.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub earned_seconds: Option<u32>,
    /// What, if anything, waits on the relay before the rule can open.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_for_relay: Option<RelayWait>,
    /// Earned time only: a claim reached the relay in the current day after
    /// the day it was earned for had ended, so it opened nothing. Time
    /// earned today can still be claimed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub arrived_late: bool,
    /// Approval way through only: the currently open (or pending-sync) request
    /// for this rule, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_request: Option<UnlockRequestView>,
    /// Approval way through only: the most recent answer (grant or decline) on
    /// this rule, so the block screen can show a decline note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_answer: Option<UnlockAnswerSummary>,
    /// Approval way through only: whether the named approver still holds a
    /// valid grant (or, for a person, at least one valid device).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver_valid: Option<bool>,
    /// Approval way through only: earliest time another request can be sent
    /// after a recent decline or expiry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<TimeMs>,
}

/// What a way through waits on the relay for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayWait {
    /// The ask hasn't reached the relay, so its wait hasn't begun.
    Ask,
    /// The use, or the receipt that records the rule opening, hasn't reached
    /// the relay, and the rule opens only once it has.
    Use,
}

/// `POST /rules/{id}/way`: what the caller means to do, which must be what
/// the rule's way through is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct UseWay {
    #[serde(rename = "use")]
    pub use_: WayUse,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WayUse {
    /// Use a pass: an ask with no wait.
    Pass,
    /// Ask, and wait for the rule to open.
    Ask,
    /// Claim earned time.
    Claim,
}

impl WayUse {
    /// The use that a way through takes. `None` for a tag, which only the
    /// Android app can scan.
    pub fn of(how: &WayHow) -> Option<Self> {
        match how {
            WayHow::Ask { wait_minutes: 0 } => Some(Self::Pass),
            WayHow::Ask { .. } => Some(Self::Ask),
            WayHow::Earn { .. } => Some(Self::Claim),
            WayHow::Tag { .. } | WayHow::Approval { .. } => None,
        }
    }
}

/// Response to `POST /rules/{id}/way`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WayUsed {
    /// The `core/attestation` that records the use.
    pub event: EventId,
    /// The way through after the use.
    pub way: WayState,
}

// ---------------------------------------------------------------------------
// Unlock grants

/// Default lifetime of a `core/unlock_request` (1 hour).
pub const DEFAULT_UNLOCK_REQUEST_TTL_MS: u64 = 60 * 60 * 1000;
/// Shortest allowed lifetime of a `core/unlock_request` (1 minute).
pub const MIN_UNLOCK_REQUEST_TTL_MS: u64 = 60 * 1000;
/// Longest allowed lifetime of a `core/unlock_request` (24 hours).
pub const MAX_UNLOCK_REQUEST_TTL_MS: u64 = 24 * 60 * 60 * 1000;
/// Cooldown after a decline or expiry before the requester may send another
/// unlock request on the same rule (5 minutes).
pub const UNLOCK_REQUEST_COOLDOWN_MS: i64 = 5 * 60 * 1000;

/// Lifecycle state of a `core/unlock_request`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UnlockRequestStatus {
    /// Recorded locally and not yet stamped by the relay.
    PendingSync,
    /// Stamped by the relay, unanswered, and not yet expired.
    Open,
    /// Answered with `grant` by a permitted approver before expiry.
    Granted,
    /// Answered with `decline` by a permitted approver before expiry.
    Declined,
    /// Passed `expires_at` without a valid answer.
    Expired,
}

/// Summary of the valid `core/unlock_answer` that resolved a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockAnswerSummary {
    pub event: EventId,
    pub by: ClientId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by_name: Option<String>,
    pub decision: UnlockDecision,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received: Option<TimeMs>,
}

/// One `core/unlock_request` as shown to the requester or an approver.
/// Carries no usage data so an approver with `read: [rules]` sees only what
/// is needed to decide.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockRequestView {
    pub event: EventId,
    pub rule: RuleId,
    pub rule_name: String,
    /// Plain-text summary of what the rule blocks.
    pub target_summary: String,
    pub requester: PersonId,
    pub requester_device: ClientId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requester_device_name: Option<String>,
    pub approver: Approver,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approver_name: Option<String>,
    /// Whether the named approver still holds a valid grant (or, for a person,
    /// at least one valid device).
    pub approver_valid: bool,
    /// The plain-text condition from the rule's `unless.label`, set when the
    /// rule was created.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// How long a grant opens the rule.
    pub opens_minutes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<WayCap>,
    /// Valid grants counted against `cap` in the current day or week.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub used: Option<u32>,
    /// Optional note the requester attached to this request.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When the request was created (body `time`).
    pub requested_at: TimeMs,
    /// When the relay accepted the request. `None` while unsent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received: Option<TimeMs>,
    /// When the request stops accepting answers.
    pub expires_at: TimeMs,
    pub status: UnlockRequestStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<UnlockAnswerSummary>,
    /// True when the reader is an allowed approver for this rule and the
    /// request is currently `Open`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub can_answer: bool,
}

/// `POST /rules/{id}/unlock-requests`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestUnlock {
    /// Optional short message for the approver (at most 500 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// How long the request stays open, in milliseconds (1 min to 24 h;
    /// defaults to 1 hour).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_in_ms: Option<u64>,
}

/// Response to `POST /rules/{id}/unlock-requests`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockRequestCreated {
    /// The `core/unlock_request` event.
    pub event: EventId,
    pub expires_at: TimeMs,
    /// The rule's way through after the request.
    pub way: WayState,
}

/// `GET /unlock-requests`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockRequestsQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<UnlockRequestStatus>,
    /// Only requests this client/person is permitted to answer.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub for_me: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<RuleId>,
}

/// Response to `GET /unlock-requests`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockRequests {
    pub requests: Vec<UnlockRequestView>,
}

/// `POST /unlock-requests/{event}/answer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerUnlock {
    pub decision: UnlockDecision,
    /// Optional short note for the requester (at most 500 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Response to `POST /unlock-requests/{event}/answer`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlockAnswered {
    /// The `core/unlock_answer` event.
    pub event: EventId,
    /// The `core/unlock_request` event it answered.
    pub request: EventId,
    pub decision: UnlockDecision,
    /// Estimated time the rule's temporary lift ends if `decision` was `Grant`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifted_until: Option<TimeMs>,
}

/// Current progress toward a rule's first aggregate condition in its current window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleProgress {
    /// Current total in the aggregate's unit (seconds, opens, items, or event value).
    pub value: f64,
    /// The aggregate's threshold (`Aggregate::value`).
    pub limit: f64,
    /// True when the aggregate combines contributions across devices.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub shared: bool,
    /// Per-device breakdown for shared aggregates, largest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub by_device: Vec<DeviceContribution>,
}

/// `GET /rules/{id}/explain`: what each of a rule's aggregates over its
/// target counts now, down to the intervals, so a count can be checked and
/// worked out again by hand. Aggregates over events aren't explained.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleExplanation {
    pub rule: RuleId,
    /// The time it was worked out at.
    pub at: TimeMs,
    pub aggregates: Vec<AggregateExplanation>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AggregateExplanation {
    /// Which aggregate of the rule, counting every aggregate in its
    /// condition in order from 0.
    pub index: u32,
    pub source: killjoy_model::Source,
    /// The threshold.
    pub limit: f64,
    pub window_start: TimeMs,
    /// Absent for session and rolling windows, which run to now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_end: Option<TimeMs>,
    /// The total: `own` plus every contribution.
    pub value: f64,
    /// This device's value: seconds, items or opens.
    pub own: f64,
    /// For a shared aggregate, the subject's other devices' latest
    /// contributions for this window.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contributions: Vec<DeviceContribution>,
    /// What makes up `own`, oldest first.
    pub counted: Vec<CountedPiece>,
    /// Matching pieces from other devices whose `detail` stream this client
    /// holds (for shared aggregates), oldest first. May differ from
    /// `contributions` if another device has an unsynced interval or its
    /// `detail` stream is not readable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other_counted: Vec<CountedPiece>,
}

/// One piece of use or one open that a rule counts, clipped to the window.
/// Seconds are `end - start`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountedPiece {
    /// The `core/foreground`, `core/usage` or `core/session` event.
    pub event: EventId,
    /// Which device recorded this piece, present on `other_counted` entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<ClientId>,
    pub start: TimeMs,
    pub end: TimeMs,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub items: u32,
    /// Why a piece of a `core/foreground` interval counted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis: Option<killjoy_model::observe::Basis>,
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

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// One device's contribution to a shared aggregate in its current window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeviceContribution {
    pub device: ClientId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub this_device: bool,
    pub value: f64,
}

/// A pending `core/retire`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retirement {
    /// The `core/retire` event, for `POST /retirements/{event}/cancel`.
    pub event: EventId,
    /// When the relay accepted it. `None` while unsent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested: Option<TimeMs>,
    /// When it takes effect. `None` while it waits for the relay's time or
    /// for an approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<TimeMs>,
    /// The rule names an approver and no approval has arrived yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub needs_approval: bool,
}

/// The top-level fields of a [`Rule`], which are all a [`NewRule`] may have.
const RULE_FIELDS: [&str; 13] = [
    "id",
    "kind",
    "owner",
    "subject",
    "name",
    "target",
    "when",
    "unless",
    "action",
    "time",
    "on_silence",
    "min_version",
    "retire",
];

/// `POST /rules`: a [`Rule`] whose `id`, `owner` and `subject` may be left
/// out. Kept as a JSON object until the backend fills those in.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct NewRule(pub serde_json::Map<String, serde_json::Value>);

impl NewRule {
    pub fn from_value(value: serde_json::Value) -> Result<Self, ApiError> {
        match value {
            serde_json::Value::Object(map) => Ok(Self(map)),
            _ => Err(ApiError::bad_request("a rule is a JSON object")),
        }
    }

    pub fn from_rule(rule: &Rule) -> Self {
        match serde_json::to_value(rule) {
            Ok(serde_json::Value::Object(map)) => Self(map),
            // A Rule is a struct and always serializes to an object.
            _ => Self::default(),
        }
    }

    pub fn get(&self, field: &str) -> Option<&serde_json::Value> {
        self.0.get(field)
    }

    /// Fills in the defaults, parses and validates the rule. A field a
    /// [`Rule`] doesn't have is refused rather than dropped: a misnamed exit
    /// would otherwise leave a rule that blocks with no way through, which
    /// isn't what the person agreed to.
    pub fn into_rule(mut self, id: RuleId, person: &PersonId) -> Result<Rule, ApiError> {
        if let Some(field) = self.0.keys().find(|k| !RULE_FIELDS.contains(&k.as_str())) {
            return Err(ApiError::bad_request(format!(
                "a rule has no field `{field}`; its fields are {}",
                RULE_FIELDS.join(", ")
            )));
        }
        let explicit_version = self.0.contains_key("min_version");
        let fill = |value: &str| serde_json::Value::String(value.to_owned());
        self.0.entry("id").or_insert_with(|| fill(id.as_str()));
        self.0
            .entry("owner")
            .or_insert_with(|| fill(person.as_str()));
        self.0
            .entry("subject")
            .or_insert_with(|| fill(person.as_str()));
        let mut rule: Rule = serde_json::from_value(serde_json::Value::Object(self.0))
            .map_err(|e| ApiError::bad_request(format!("malformed rule: {e}")))?;
        if !explicit_version {
            rule.min_version = rule.min_version.max(rule.required_version());
        }
        rule.validate()
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        Ok(rule)
    }
}

/// Response to `POST /rules` and `POST /rules/from-template`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RuleAdded {
    /// The rule as recorded, with every default filled in.
    pub rule: Rule,
    /// The `core/rule` event.
    pub event: EventId,
}

/// Response to `POST /rules/{id}/accept`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleAccepted {
    /// The `core/attestation` of kind `accept`.
    pub event: EventId,
    /// The `core/rule` event it accepts.
    pub rule_event: EventId,
}

/// Response to `POST /rules/{id}/retire`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetireStarted {
    /// The `core/retire` event, for cancelling.
    pub event: EventId,
    /// When the rule stops applying, by the node's estimate of the relay's
    /// clock. `None` if it also waits for an approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<TimeMs>,
    pub needs_approval: bool,
}

// ---------------------------------------------------------------------------
// Decide

/// `GET /decide`. At least one of `app` and `domain`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DecideQuery {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
}

impl DecideQuery {
    pub fn check(&self) -> Result<(), ApiError> {
        if self.app.is_none() && self.domain.is_none() {
            return Err(ApiError::bad_request("give an app or a domain"));
        }
        Ok(())
    }
}

/// Response to `GET /decide`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Decision {
    /// No block restricts the activity.
    pub allowed: bool,
    /// The activity as the node resolved it: the app or domain asked about,
    /// with the service, category and section the catalogue and the
    /// account's mappings give it.
    pub activity: Activity,
    /// Every block that restricts it, ordered by rule id. The device enforces
    /// the first action of each that it can.
    pub restrictions: Vec<Restriction>,
}

impl Decision {
    pub fn new(activity: Activity, decision: killjoy_engine::Decision) -> Self {
        Self {
            allowed: decision.is_allowed(),
            activity,
            restrictions: decision.restrictions,
        }
    }
}

// ---------------------------------------------------------------------------
// Proposals

/// `GET /proposals`: open `core/proposal` events awaiting confirmation.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Proposals {
    pub proposals: Vec<ProposalItem>,
}

/// One open proposal in the inbox.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalItem {
    /// The `core/proposal` event id.
    pub event: EventId,
    /// The client that proposed this change.
    pub sender: ClientId,
    /// The sender's display name, when known from grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    /// The sender's client kind, when known from grants.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_kind: Option<ClientKind>,
    /// When the proposal was created (body `time`).
    pub time: TimeMs,
    /// When the relay accepted it. `None` while unsent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received: Option<TimeMs>,
    /// The proposed rule addition, retirement, mapping, and reason.
    #[serde(flatten)]
    pub proposal: Proposal,
    /// For a proposal with a `mapping`: what it would do, worked out when
    /// the inbox is read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapping_effect: Option<MappingEffect>,
}

/// What a proposed mapping would do if a device accepted it now. The device
/// makes the mapping itself, so it counts as the device's own: an add at
/// once against every block it makes stricter, a removal (or an add to what
/// a block on everything excepts) after each block's own retirement terms.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MappingEffect {
    /// The member's service as people see it now, for an app or a domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    /// The member's category as people see it now, for an app or a domain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Blocks it would bring the member under, from acceptance.
    #[serde(default)]
    pub brings_under: Vec<NamedRule>,
    /// Blocks it would take the member out of, each once its retirement
    /// terms have passed. A block that needs someone's approval to retire,
    /// or can't be retired, isn't listed: nothing takes the member out of it.
    #[serde(default)]
    pub takes_out_of: Vec<NamedRule>,
}

/// A rule named in a view, with its name to show.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamedRule {
    pub id: RuleId,
    pub name: String,
    /// The delay its retirement takes, which is also how long a loosening
    /// change waits before it counts against it.
    pub delay_ms: u64,
}

/// Response to `POST /proposals/{event}/accept`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProposalAccepted {
    /// The `core/proposal` event that was accepted.
    pub proposal: EventId,
    /// The `core/attestation` event recording the acceptance.
    pub event: EventId,
    /// The rule added, if the proposal included `add`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<RuleAdded>,
    /// The retirement started, if the proposal included `retire`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired: Option<RetireStarted>,
    /// The `core/mapping` event this device made, if the proposal included
    /// `mapping`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapped: Option<Recorded>,
    /// The `core/place` event this device made, if the proposal included `place`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub placed: Option<Recorded>,
}

/// Optional body for `POST /proposals/{event}/decline`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeclineProposal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

// ---------------------------------------------------------------------------
// Places and live device context

/// One zone belonging to a named [`PlaceView`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PlaceZoneView {
    pub zone: PlaceZone,
    /// Whether this device currently matches this zone.
    pub matched: bool,
    /// Relay timestamp (or local time while unsent) when this zone was added.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added_at: Option<TimeMs>,
    /// If a removal is waiting out a block's retirement delay, the latest relay
    /// time it finishes taking effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removing_at: Option<TimeMs>,
}

/// One named place with its active zones and live match status.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PlaceView {
    pub name: String,
    pub zones: Vec<PlaceZoneView>,
    /// Whether this device (or, if none local, any fresh fix) matches any active zone.
    pub inside: bool,
    /// How many live rules reference this place.
    pub rule_count: usize,
}

/// `GET /places`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Places {
    pub places: Vec<PlaceView>,
}

/// One current context entry on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ContextEntryView {
    pub key: String,
    pub value: String,
    pub observed_at: TimeMs,
}

/// One device's latest known geographic fix.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LocationFixView {
    pub device: ClientId,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device_name: String,
    pub this_device: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy_m: Option<f64>,
    pub observed_at: TimeMs,
}

/// `GET /context`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ContextResponse {
    pub entries: Vec<ContextEntryView>,
    pub locations: Vec<LocationFixView>,
    pub inside_places: Vec<String>,
    /// True when at least one live rule for this device uses a `Place`
    /// condition with geographic circles (platforms use this to decide whether
    /// to keep location sensors active).
    pub needs_location: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use killjoy_model::AddBlockCap;

    fn full_rule() -> serde_json::Value {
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
            "action": [{ "do": "block" }],
            "time": { "zone": "Europe/Lisbon", "day_resets": 240 },
            "on_silence": { "policy": "count_as_usage" },
            "min_version": 1,
            "retire": { "delay_ms": 86_400_000 }
        })
    }

    fn ids() -> (RuleId, PersonId) {
        (
            serde_json::from_value(serde_json::json!("r_bcdefghijklmnopqrstuvwxyza")).unwrap(),
            serde_json::from_value(serde_json::json!("p_abcdefghijklmnopqrstuvwxyz")).unwrap(),
        )
    }

    #[test]
    fn rule_fields_are_every_field_a_rule_has() {
        let (id, person) = ids();
        let rule = NewRule::from_value(full_rule())
            .unwrap()
            .into_rule(id, &person)
            .unwrap();
        let mut written: Vec<String> = NewRule::from_rule(&rule).0.keys().cloned().collect();
        let mut listed: Vec<String> = RULE_FIELDS.iter().map(|f| f.to_string()).collect();
        written.sort();
        listed.sort();
        assert_eq!(written, listed);
    }

    #[test]
    fn new_rule_with_an_unknown_field_is_refused() {
        let (id, person) = ids();
        let mut value = full_rule();
        value["way_through"] =
            serde_json::json!({ "approval": { "condition": "after my reading" } });
        let err = NewRule::from_value(value)
            .unwrap()
            .into_rule(id, &person)
            .unwrap_err();
        assert!(err.message.contains("`way_through`"), "{}", err.message);
    }

    #[test]
    fn grant_summary_from_spec_normalizes_write_and_order() {
        let spec = GrantSpec {
            read: vec![StreamClass::Rules, StreamClass::Summary, StreamClass::Rules],
            write: vec![],
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: Some(86_400_000),
                }),
                add_allow: false,
                retire: false,
            }),
            expires_at: Some(TimeMs(1_800_000_000_000)),
        };
        let summary = GrantSummary::from_spec(&spec);
        assert_eq!(summary.read, vec![StreamClass::Summary, StreamClass::Rules]);
        assert_eq!(summary.write, vec![StreamClass::Rules, StreamClass::Ext]);
        assert!(!summary.issue);
        assert_eq!(summary.expires_at, Some(TimeMs(1_800_000_000_000)));
    }

    #[test]
    fn grant_summary_describes_clients_in_plain_words() {
        let full = GrantSummary {
            read: STREAM_CLASS_ORDER.to_vec(),
            write: STREAM_CLASS_ORDER.to_vec(),
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: None,
                }),
                add_allow: true,
                retire: true,
            }),
            issue: true,
            expires_at: None,
        };
        assert_eq!(
            full.describe_capabilities(ClientKind::Device),
            "Full device access."
        );

        let app = GrantSummary::from_spec(&GrantSpec::default());
        assert_eq!(
            app.describe_capabilities(ClientKind::App),
            "Can\u{2019}t read your data. Can add its own events and propose changes. Can\u{2019}t change rules directly."
        );

        let coach = GrantSummary::from_spec(&GrantSpec {
            read: vec![StreamClass::Summary, StreamClass::Rules],
            write: vec![],
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: Some(86_400_000),
                }),
                add_allow: false,
                retire: false,
            }),
            expires_at: None,
        });
        assert_eq!(
            coach.describe_capabilities(ClientKind::Agent),
            "Can read daily totals and rules. Can add its own events, propose changes and add blocks (up to 1 day to retire). Can\u{2019}t add allows or start removing rules."
        );
    }
}
