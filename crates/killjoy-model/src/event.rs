//! Core event types: the `data` of a [`Body`] whose type starts with `core/`.
//!
//! A type only ever gains optional fields. A breaking change gets a new name.

use serde::{Deserialize, Serialize};

use crate::{
    Body, ClientId, EventId, Matcher, ModelError, Rule, RuleId, StreamClass, StreamId, TimeMs,
};

macro_rules! core_events {
    ($( $(#[$meta:meta])* $variant:ident($ty:ty) => $name:literal, )*) => {
        /// A core event, parsed from a [`Body`].
        #[derive(Debug, Clone, PartialEq)]
        #[allow(clippy::large_enum_variant)]
        pub enum CoreEvent {
            $( $(#[$meta])* $variant($ty), )*
        }

        impl CoreEvent {
            pub fn type_name(&self) -> &'static str {
                match self { $( Self::$variant(_) => $name, )* }
            }

            pub fn to_body(&self, time: TimeMs) -> Body {
                let data = match self {
                    $( Self::$variant(value) => serde_json::to_value(value), )*
                };
                Body {
                    kind: self.type_name().to_owned(),
                    time,
                    data: data.expect("core event data is plain data and always serializes"),
                }
            }

            /// `Ok(None)` for a type this build doesn't define, including every
            /// `app.*` type.
            pub fn from_body(body: &Body) -> Result<Option<Self>, ModelError> {
                let event = match body.kind.as_str() {
                    $( $name => Self::$variant(serde_json::from_value(body.data.clone()).map_err(|error| {
                        ModelError::Malformed { what: $name, detail: error.to_string() }
                    })?), )*
                    _ => return Ok(None),
                };
                Ok(Some(event))
            }
        }
    };
}

core_events! {
    /// Usage already derived: written by builds before the observation
    /// model, and made on the device for a silent browser's time. The body's
    /// `time` is when it started.
    Usage(Usage) => "core/usage",
    /// What was in front. The body's `time` is when it started.
    Foreground(Foreground) => "core/foreground",
    /// What was on screen in a floating mini viewer, beside what was in
    /// front. The body's `time` is when it started.
    Floating(Floating) => "core/floating",
    /// Whether the person was active, idle or locked out. The body's `time`
    /// is when it started.
    Presence(Presence) => "core/presence",
    Session(Session) => "core/session",
    Notification(Notification) => "core/notification",
    Context(Context) => "core/context",
    Receipt(Receipt) => "core/receipt",
    Report(Report) => "core/report",
    Total(Total) => "core/total",
    Rule(Rule) => "core/rule",
    Retire(Retire) => "core/retire",
    Cancel(Cancel) => "core/cancel",
    Mapping(Mapping) => "core/mapping",
    Place(Place) => "core/place",
    Location(Location) => "core/location",
    Release(Release) => "core/release",
    Contribution(Contribution) => "core/contribution",
    Heartbeat(Heartbeat) => "core/heartbeat",
    Capabilities(Capabilities) => "core/capabilities",
    Attestation(Attestation) => "core/attestation",
    UnlockRequest(UnlockRequest) => "core/unlock_request",
    UnlockAnswer(UnlockAnswer) => "core/unlock_answer",
    Proposal(Proposal) => "core/proposal",
    Snapshot(Snapshot) => "core/snapshot",
    Directory(Directory) => "core/directory",
}

/// The core types a device publishes through a slot, where a newer event
/// replaces the older one. Every other core type is appended and must stand.
const REPLACED_CORE_TYPES: [&str; 7] = [
    "core/total",
    "core/contribution",
    "core/heartbeat",
    "core/capabilities",
    "core/snapshot",
    "core/directory",
    "core/location",
];

/// Whether an event of this type may carry a slot. Rules, retirements,
/// cancellations, mappings, receipts and every other appended core type may
/// not: if they could, their sender could take one back by sending a second
/// event in the same slot, which would lift a block with no delay. Types
/// outside `core/` (an app's own events) may use slots freely; nothing in
/// them can change a rule. A `core/` type this build doesn't know is treated
/// as appended.
pub fn may_have_slot(kind: &str) -> bool {
    !kind.starts_with("core/") || REPLACED_CORE_TYPES.contains(&kind)
}

/// A stretch of active use on the sending device: what
/// [`crate::observe::usage_pieces`] derives from [`Foreground`] and
/// [`Presence`] intervals. Devices don't send it any more; it is the shape
/// usage takes in the local API, in history recorded before the observation
/// model, and in the usage a node attributes to a silent browser.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub seconds: u32,
    /// Platform app id: an Android package name, a desktop app id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Registrable domain, when the app is a browser or the source is DNS.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// The section inside the service, where it can be seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// Window title. Sensitive: `detail` streams only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Items scrolled past, such as short videos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typing: Option<bool>,
    /// Media was playing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<bool>,
}

/// What was in front on the sending device, from the body's `time` for
/// `duration_ms`: one interval of merged heartbeats (`docs/node.md`,
/// "Observation"). Whether the person was using it is recorded separately,
/// in [`Presence`] intervals; usage is derived from both.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Foreground {
    pub duration_ms: u64,
    /// Platform app id: an Android package name, a desktop app id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Registrable domain, when the app is a browser.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The service and category the catalogue gave it when it was recorded.
    /// The account's mappings are applied when it is read, not here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// The section inside the service, where it can be seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// Window title. Sensitive: `detail` streams only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// It was playing sound: a browser tab with audio, for instance.
    #[serde(default, skip_serializing_if = "is_false")]
    pub audible: bool,
    /// A video the person could plainly see was playing in it, with or
    /// without sound (`docs/browser.md`, "Muted video"). Only the browser
    /// extension reports it. Idle time counts while this or `audible` is
    /// set; a reader that doesn't know the field reads it as not playing.
    #[serde(default, skip_serializing_if = "is_false")]
    pub video: bool,
    /// Items scrolled past, such as short videos.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<u32>,
}

impl Foreground {
    /// What was playing, for deciding whether idle time counted.
    pub fn playing(&self) -> crate::observe::Playing {
        crate::observe::Playing::of(self.audible, self.video)
    }
}

/// What was on screen in a floating mini viewer (picture-in-picture, such
/// as a video that keeps playing in a corner), from the body's `time` for
/// `duration_ms`. It is beside what was in front, not in front itself, so
/// these intervals overlap the device's [`Foreground`] intervals.
///
/// Its time counts as use the way a foreground interval's does, with one
/// difference: it doesn't count toward a target that also matches `over`,
/// since what was in front already counts that time
/// (`docs/engine.md`, "Mini viewers"). So an interval names one `over`
/// throughout: a device finishes it and starts another when what is in
/// front changes.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Floating {
    pub duration_ms: u64,
    /// Platform app id of the app in the viewer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Registrable domain, when the viewer shows a site's video.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// The service and category the catalogue gave it when it was recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// What was in front throughout, if anything was: nothing is in front
    /// on a home screen or a desktop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<Front>,
}

impl Floating {
    /// What was in the viewer.
    pub fn front(&self) -> Front {
        Front {
            app: self.app.clone(),
            domain: self.domain.clone(),
            service: self.service.clone(),
            category: self.category.clone(),
            section: self.section.clone(),
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

/// Whether the person was there, from the body's `time` for `duration_ms`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Presence {
    pub duration_ms: u64,
    pub state: PresenceState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    /// Input within the platform's idle threshold.
    Active,
    /// No input for a while, with the session unlocked.
    Idle,
    /// The session was locked or the screen was off.
    Locked,
}

impl PresenceState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Idle => "idle",
            Self::Locked => "locked",
        }
    }
}

/// An unlock, or something coming to the front (an open).
///
/// An open says what came to the front and, in `from`, what was in front
/// just before it. A limit on opens of a target counts an open that the
/// target matches and whose `from` it doesn't: the moment the front moves
/// into the target from outside it (`docs/engine.md`, "Aggregates"). So
/// moving between two pages of one site, or from a site's home page to one
/// of its sections, is an open of the section but not of the site, and
/// moving between sites in a browser is not an open of the browser. An open
/// without `from` (nothing was in front, or a device recorded it before
/// `from` existed) counts for every target it matches.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub kind: SessionKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    /// Registrable domain, when the app is a browser showing a site.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// The section inside the service, where it can be seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// For an open: what was in front just before it, if anything was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<Front>,
    #[serde(default)]
    pub cause: SessionCause,
}

/// What was in front: an app, and the site and section it showed, with the
/// labels the catalogue gave it when it was recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Front {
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

impl Front {
    /// The same labels as a [`Usage`] of no length, for code that reads
    /// labels from one.
    pub fn as_usage(&self) -> Usage {
        Usage {
            app: self.app.clone(),
            domain: self.domain.clone(),
            service: self.service.clone(),
            category: self.category.clone(),
            section: self.section.clone(),
            ..Usage::default()
        }
    }
}

impl Session {
    /// An unlock, which names nothing.
    pub fn unlock() -> Self {
        Self {
            kind: SessionKind::Unlock,
            app: None,
            domain: None,
            service: None,
            category: None,
            section: None,
            from: None,
            cause: SessionCause::Unknown,
        }
    }

    /// An open of `front`, from what was in front before it.
    pub fn open(front: Front, from: Option<Front>, cause: SessionCause) -> Self {
        Self {
            kind: SessionKind::Open,
            app: front.app,
            domain: front.domain,
            service: front.service,
            category: front.category,
            section: front.section,
            from,
            cause,
        }
    }

    /// What came to the front, for an open.
    pub fn front(&self) -> Front {
        Front {
            app: self.app.clone(),
            domain: self.domain.clone(),
            service: self.service.clone(),
            category: self.category.clone(),
            section: self.section.clone(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionKind {
    /// The device was unlocked or woken.
    Unlock,
    /// An app or site came to the foreground.
    Open,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionCause {
    Notification,
    Link,
    Launcher,
    #[default]
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Notification {
    pub app: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
}

/// The context key now has this value on the sending device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Context {
    pub key: String,
    pub value: String,
}

/// Something enforcement did or saw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub kind: ReceiptKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<RuleId>,
    /// The action's name, as in [`crate::Action::name`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptKind {
    /// An action was applied.
    Enforced,
    /// The person tried to use something that was blocked.
    Attempt,
    /// An exit lifted a rule.
    ExitUsed,
    /// The device could enforce none of the rule's actions.
    Unenforced,
    /// The service, its permissions or the clock were interfered with.
    Tamper,
}

/// Something the person said.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Report {
    /// `intent`, `rating`.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

/// One device's total for one of the subject's days. Replaced through its slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Total {
    /// `YYYY-MM-DD` in the device's zone, with the day starting at 04:00.
    pub day: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub service: Option<String>,
    pub seconds: u32,
}

/// Asks for a rule to be retired. Takes effect on the rule's own terms,
/// counted from the relay's `received` time of this event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Retire {
    pub rule: RuleId,
}

/// Cancels a pending retirement, or a pending [`Release`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cancel {
    /// The id of the `core/retire` or `core/release` event. The field keeps
    /// its first name so that builds from before releases read a release's
    /// cancellation as one naming a retirement they don't hold, and ignore it.
    pub retire: EventId,
}

/// Gives up the `rules` events a revoked device sent that this account's
/// devices don't hold (`docs/protocol.md`, "Giving up a revoked device's
/// missing rules"). It takes effect [`RELEASE_DELAY_MS`] after the relay
/// received it, on the devices it covers that hold `rules`, and from then on
/// stands for that device's rules log there. It never makes a device drop an
/// event it holds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// The revoked device.
    pub client: ClientId,
    /// The prefix of `client`'s rules log the signer held: every event of
    /// `client`'s that a rules log counts, in `seq` order.
    pub rules: RulesLog,
}

/// How long after the relay received a [`Release`] it takes effect.
pub const RELEASE_DELAY_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Puts a member under a label, or takes it out. Adding is instant. A removal
/// counts against each block after that block's delay, like an allow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Mapping {
    // AI app directories want every tool parameter to name its type, and the
    // connector's `change_mapping` takes these fields as its parameters.
    #[cfg_attr(feature = "schema", schemars(extend("type" = "string")))]
    pub op: MappingOp,
    /// An app, a domain (and its subdomains), a service, or a section of a
    /// service. When several mappings name one activity, the most specific
    /// member wins for labelling ([`Matcher::specificity`]).
    #[cfg_attr(feature = "schema", schemars(extend("type" = "object")))]
    pub member: Matcher,
    #[cfg_attr(feature = "schema", schemars(extend("type" = "object")))]
    pub label: Label,
}

impl Mapping {
    /// Checks that the member is something a mapping can name (an app, a
    /// domain, a service or a section of one) and that no name is empty.
    /// Devices make and propose only valid mappings; one that isn't names
    /// nothing, so the engine ignores it.
    pub fn validate(&self) -> Result<(), crate::ModelError> {
        let bad = |why: &str| Err(crate::ModelError::InvalidMapping(why.to_owned()));
        let names = match &self.member {
            Matcher::App(name) | Matcher::Domain(name) | Matcher::Service(name) => {
                vec![name.as_str()]
            }
            Matcher::Section { service, section } => vec![service.as_str(), section.as_str()],
            _ => return bad("the member must be an app, a domain, a service or a section"),
        };
        let (Label::Category(label) | Label::Service(label)) = &self.label;
        if names
            .iter()
            .chain([&label.as_str()])
            .any(|n| n.trim().is_empty())
        {
            return bad("a name is empty");
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum MappingOp {
    Add,
    Remove,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum Label {
    #[serde(deserialize_with = "crate::rule::deserialize_category")]
    Category(String),
    Service(String),
}

/// Wire type name of [`Place`].
pub const PLACE_EVENT: &str = "core/place";
/// Wire type name of [`Location`].
pub const LOCATION_EVENT: &str = "core/location";
/// Default maximum age (15 minutes) for a location fix before place
/// conditions treat it as unknown and fail closed.
pub const DEFAULT_LOCATION_MAX_AGE_MS: u64 = 15 * 60 * 1000;
/// Maximum allowed radius for a circular place zone (100 km).
pub const MAX_PLACE_RADIUS_M: f64 = 100_000.0;

/// Adds or removes a zone from a named place (`docs/protocol.md`, "Places").
/// Goes in the account's `rules` stream and is counted in [`RULES_LOG_TYPES`].
/// Like [`Mapping`], a change that makes a block stricter counts at once, while
/// a change that makes a block looser waits out that block's retirement terms.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Place {
    // AI app directories want every tool parameter to name its type, and
    // `change_place` takes these fields as its parameters.
    #[cfg_attr(feature = "schema", schemars(extend("type" = "string")))]
    pub op: MappingOp,
    /// Name of the place, such as `"Home"` or `"Office"`.
    pub name: String,
    #[cfg_attr(feature = "schema", schemars(extend("type" = "object")))]
    pub zone: PlaceZone,
}

impl Place {
    /// Checks that the place name and zone parameters are valid.
    pub fn validate(&self) -> Result<(), crate::ModelError> {
        let bad = |why: &str| Err(crate::ModelError::InvalidPlace(why.to_owned()));
        if self.name.trim().is_empty() || self.name != self.name.trim() {
            return bad("place name must be non-empty with no leading or trailing whitespace");
        }
        self.zone.validate()
    }
}

/// One geographic circle or Wi-Fi network belonging to a named [`Place`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PlaceZone {
    /// A geographic circle centred at (`lat`, `lon`) with radius `radius_m` metres.
    Circle { lat: f64, lon: f64, radius_m: f64 },
    /// A Wi-Fi network name (SSID).
    Wifi { ssid: String },
}

/// Canonical, hashable/orderable identity for a [`PlaceZone`], used to match
/// `Add` and `Remove` events for the same zone.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PlaceZoneKey {
    Circle {
        lat_bits: u64,
        lon_bits: u64,
        radius_bits: u64,
    },
    Wifi(String),
}

fn norm_f64_bits(v: f64) -> u64 {
    if v == 0.0 {
        0.0_f64.to_bits()
    } else {
        v.to_bits()
    }
}

impl PlaceZone {
    pub fn validate(&self) -> Result<(), crate::ModelError> {
        let bad = |why: &str| Err(crate::ModelError::InvalidPlace(why.to_owned()));
        match self {
            Self::Circle { lat, lon, radius_m } => {
                if !lat.is_finite() || !(-90.0..=90.0).contains(lat) {
                    return bad("latitude must be between -90 and 90");
                }
                if !lon.is_finite() || !(-180.0..=180.0).contains(lon) {
                    return bad("longitude must be between -180 and 180");
                }
                if !radius_m.is_finite() || *radius_m <= 0.0 || *radius_m > MAX_PLACE_RADIUS_M {
                    return bad("radius_m must be greater than 0 and at most 100000 metres");
                }
                Ok(())
            }
            Self::Wifi { ssid } => {
                if ssid.trim().is_empty() {
                    return bad("Wi-Fi SSID must not be empty");
                }
                Ok(())
            }
        }
    }

    pub fn key(&self) -> PlaceZoneKey {
        match self {
            Self::Circle { lat, lon, radius_m } => PlaceZoneKey::Circle {
                lat_bits: norm_f64_bits(*lat),
                lon_bits: norm_f64_bits(*lon),
                radius_bits: norm_f64_bits(*radius_m),
            },
            Self::Wifi { ssid } => PlaceZoneKey::Wifi(ssid.clone()),
        }
    }

    /// Whether a geographic point (`lat`, `lon`) falls within this circle.
    /// Returns `false` for non-circle zones.
    pub fn contains_point(&self, lat: f64, lon: f64) -> bool {
        match self {
            Self::Circle {
                lat: clat,
                lon: clon,
                radius_m,
            } => haversine_m(lat, lon, *clat, *clon) <= *radius_m,
            Self::Wifi { .. } => false,
        }
    }
}

/// Great-circle distance in metres between two WGS-84 latitude/longitude pairs
/// (mean Earth radius 6,371,000 m).
pub fn haversine_m(lat1: f64, lon1: f64, lat2: f64, lon2: f64) -> f64 {
    const EARTH_RADIUS_M: f64 = 6_371_000.0;
    let dlat = (lat2 - lat1).to_radians();
    let dlon = (lon2 - lon1).to_radians();
    let a = (dlat / 2.0).sin().powi(2)
        + lat1.to_radians().cos() * lat2.to_radians().cos() * (dlon / 2.0).sin().powi(2);
    let c = 2.0 * a.clamp(0.0, 1.0).sqrt().asin();
    EARTH_RADIUS_M * c
}

/// The sending device's latest geographic fix. Replaced through its slot in the
/// `state` stream so at most one encrypted fix per device is ever kept (no
/// location history). Absent `lat`/`lon` signals that location is unavailable
/// (permission revoked or GPS off), so place rules fail closed.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Location {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lat: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lon: Option<f64>,
    /// Horizontal accuracy radius in metres, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy_m: Option<f64>,
}

impl Location {
    pub fn fix(lat: f64, lon: f64, accuracy_m: Option<f64>) -> Self {
        Self {
            lat: Some(lat),
            lon: Some(lon),
            accuracy_m,
        }
    }

    pub fn unavailable() -> Self {
        Self::default()
    }

    /// Validated coordinates if both `lat` and `lon` are present and in range.
    pub fn coords(&self) -> Option<(f64, f64)> {
        let (lat, lon) = (self.lat?, self.lon?);
        if lat.is_finite()
            && (-90.0..=90.0).contains(&lat)
            && lon.is_finite()
            && (-180.0..=180.0).contains(&lon)
        {
            Some((lat, lon))
        } else {
            None
        }
    }
}

/// One device's contribution to one shared aggregate for the current window.
/// Replaced through its slot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Contribution {
    pub rule: RuleId,
    /// Which of the rule's aggregates this is for, counting from 0 in
    /// depth-first order through `when` and then `unless`.
    #[serde(default)]
    pub aggregate: u32,
    /// When the window this value covers started.
    pub window_start: TimeMs,
    pub value: f64,
}

/// "This device's service is running." Replaced through its slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heartbeat {
    /// The [`crate::MODEL_VERSION`] of the sender.
    pub version: u32,
    /// The sender's own clock, to compare with the relay's `received`.
    pub clock: TimeMs,
    pub platform: String,
    /// The events this device has sent to the `rules` stream, so a device
    /// that holds fewer knows it is missing some. See [`RulesLog`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<RulesLog>,
    /// Stream epochs this device may read but holds no key for: listed,
    /// announced by a device that could, and never wrapped to it (or the
    /// wrap was wrong). A device that holds one of them wraps it to this
    /// device (`docs/protocol.md`, "Stream keys").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub wants_keys: Vec<WantedKey>,
}

/// A stream epoch a device asks for the key of in its heartbeat.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct WantedKey {
    pub stream: StreamId,
    pub epoch: u32,
}

/// How many `core/rule`, `core/retire`, `core/cancel`, `core/mapping`,
/// `core/attestation` and `core/release` events a device has sent to the `rules` stream and the relay accepted,
/// and a running hash of their ids and `received` times in the order of
/// their `seq`: `h0` is 32 zero bytes,
/// `h(n) = SHA-256("killjoy/rules-log/v1\n" || h(n-1) || id(n) || "\n" || received(n))`
/// with `received` in decimal, and `hash` is `b64(h(count))`. A device that
/// holds fewer of the sender's events, or other ones, treats that sender's
/// rules as unreadable until it catches up (`docs/protocol.md`, "Rules log").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RulesLog {
    pub count: u64,
    pub hash: String,
}

/// The event types a [`RulesLog`] counts. Attestations are among them
/// because an acceptance ([`Attestation::accept`]) is one: a relay that held
/// it back would keep a rule from counting, which is the looser side. So are
/// releases, which loosen once they take effect, and places, whose zones
/// govern `place` conditions.
pub const RULES_LOG_TYPES: [&str; 7] = [
    "core/rule",
    "core/retire",
    "core/cancel",
    "core/mapping",
    "core/place",
    "core/attestation",
    "core/release",
];

/// What a device can observe and enforce. Replaced through its slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub platform: String,
    /// Signals it can log: `foreground`, `section`, `session`, `notification`, `idle`, `items`.
    #[serde(default)]
    pub observe: Vec<String>,
    /// Action names it can enforce, as in [`crate::Action::name`].
    #[serde(default)]
    pub enforce: Vec<String>,
}

/// A signed statement that something happened.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Attestation {
    /// `scan`, `task`, `approval`, `payment`, or anything a rule names.
    pub kind: String,
    /// What it is about: a key name, a rule id, a `core/retire` event id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub subject: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// The start of the rule-day it speaks for, set on a claim of earned
    /// time. An attestation that carries it counts only while its `received`
    /// time falls within that day of the rule it is counted against, so a
    /// claim that reaches the relay after the day it was earned for opens
    /// nothing. Claims from builds that predate it carry none and count
    /// whenever they arrive.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub day: Option<TimeMs>,
}

impl Attestation {
    /// The `kind` of an acceptance.
    pub const ACCEPT: &'static str = "accept";
    /// A use of a way through that opens by asking: a pass, or an ask that
    /// opens after a wait. `subject` is the rule's id.
    pub const PASS: &'static str = "pass";
    /// A scan of the NFC tag that opens a rule. `subject` is the tag's id.
    pub const SCAN: &'static str = "scan";
    /// A claim of earned time. `subject` is the rule's id and `detail` says
    /// what earned it.
    pub const EARNED: &'static str = "earned";
    /// The kinds a way through counts. A device records them only through the
    /// calls that check them (`Node::use_way`, `Node::scan_tag`), never
    /// through the generic attestation path.
    pub const WAYS_THROUGH: [&'static str; 3] = [Self::PASS, Self::SCAN, Self::EARNED];

    /// The subject's acceptance of a rule about them whose owner is someone
    /// else, naming the `core/rule` event that carries it. It goes in the
    /// `rules` stream, and only a device of the subject can give it
    /// (`docs/protocol.md`, "Accepting a rule about you").
    pub fn accept(rule_event: &EventId) -> Self {
        Self {
            kind: Self::ACCEPT.to_owned(),
            subject: Some(rule_event.as_str().to_owned()),
            value: None,
            detail: None,
            day: None,
        }
    }
}

/// Wire type name of [`UnlockRequest`].
pub const UNLOCK_REQUEST: &str = "core/unlock_request";
/// Wire type name of [`UnlockAnswer`].
pub const UNLOCK_ANSWER: &str = "core/unlock_answer";
/// Maximum character length of a note on an unlock request or answer.
pub const MAX_UNLOCK_NOTE_CHARS: usize = 500;

/// A bound person's request for a temporary unlock of a block whose exit
/// names an approver (`docs/protocol.md`, "Unlock grants"). Goes in the
/// account's `rules` stream (outside `RULES_LOG_TYPES`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UnlockRequest {
    pub rule: RuleId,
    /// Optional short message for the approver (plain text, at most 500 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// When the request stops being open to answer (ms since Unix epoch).
    pub expires_at: TimeMs,
}

/// Whether an approver granted or declined an unlock request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum UnlockDecision {
    Grant,
    Decline,
}

impl UnlockDecision {
    pub const GRANT: &'static str = "grant";
    pub const DECLINE: &'static str = "decline";

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Grant => Self::GRANT,
            Self::Decline => Self::DECLINE,
        }
    }
}

/// A named approver's signed answer to an unlock request (`docs/protocol.md`,
/// "Unlock grants"). Goes in the approver's own `ext` stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct UnlockAnswer {
    pub rule: RuleId,
    /// The `core/unlock_request` event being answered. Optional on the wire
    /// to leave room for unsolicited grants (e.g. paid exits), and required
    /// by the node/SDK/MCP answer APIs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request: Option<EventId>,
    pub decision: UnlockDecision,
    /// Optional short explanation for the requester (plain text, at most 500 chars).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// A change an agent suggests. It does nothing until a device acts on it:
/// adding a rule, retiring one, putting something under a label or taking
/// it out, or any of these together. An accepted mapping is the accepting
/// device's own `core/mapping`, counting from when it is received.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Proposal {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<Rule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retire: Option<RuleId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mapping: Option<Mapping>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}

impl Proposal {
    /// Whether it asks for anything.
    pub fn is_empty(&self) -> bool {
        self.add.is_none()
            && self.retire.is_none()
            && self.mapping.is_none()
            && self.place.is_none()
    }
}

/// The engine's state up to `upto`, so a new device needn't replay history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Snapshot {
    pub upto: u64,
    /// The engine defines the shape.
    pub state: serde_json::Value,
}

/// The streams whose ids can't be derived, plus any keepers for the sender's
/// person. Replaced through its slot.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Directory {
    pub streams: Vec<DirectoryEntry>,
    /// Client ids of keepers for the sender's person (active and revoked),
    /// kept in the encrypted directory so the relay can't tell a keeper from
    /// a real device (`docs/protocol.md`, "Keepers").
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keepers: Vec<ClientId>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryEntry {
    pub stream: StreamId,
    pub class: StreamClass,
    /// The client the stream belongs to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<ClientId>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_round_trips_through_a_body() {
        let event = CoreEvent::Usage(Usage {
            seconds: 300,
            app: Some("com.google.android.youtube".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            section: Some("shorts".into()),
            ..Usage::default()
        });
        let body = event.to_body(TimeMs(1_796_500_000_000));
        assert_eq!(body.kind, "core/usage");
        assert_eq!(body.data["seconds"], 300);
        assert!(body.data.get("title").is_none());
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(event));
    }

    #[test]
    fn foreground_and_presence_round_trip_through_a_body() {
        let event = CoreEvent::Foreground(Foreground {
            duration_ms: 90_500,
            app: Some("firefox".into()),
            domain: Some("youtube.com".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            audible: true,
            ..Foreground::default()
        });
        let body = event.to_body(TimeMs(1_796_500_000_000));
        assert_eq!(body.kind, "core/foreground");
        assert_eq!(body.data["audible"], true);
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(event));
        let quiet = CoreEvent::Foreground(Foreground::default()).to_body(TimeMs(0));
        assert!(quiet.data.get("audible").is_none());
        assert!(quiet.data.get("video").is_none());
        let muted = CoreEvent::Foreground(Foreground {
            video: true,
            ..Foreground::default()
        });
        let body = muted.to_body(TimeMs(0));
        assert_eq!(body.data["video"], true);
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(muted));

        let presence = CoreEvent::Presence(Presence {
            duration_ms: 60_000,
            state: PresenceState::Idle,
        });
        let body = presence.to_body(TimeMs(0));
        assert_eq!(body.data["state"], "idle");
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(presence));
    }

    #[test]
    fn a_floating_interval_round_trips_with_what_it_was_over() {
        let event = CoreEvent::Floating(Floating {
            duration_ms: 600_000,
            app: Some("com.google.android.youtube".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            over: Some(Front {
                app: Some("com.android.chrome".into()),
                ..Front::default()
            }),
            ..Floating::default()
        });
        let body = event.to_body(TimeMs(1_796_500_000_000));
        assert_eq!(body.kind, "core/floating");
        assert_eq!(body.data["over"]["app"], "com.android.chrome");
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(event));
        // Over a home screen there is nothing to name.
        let alone = CoreEvent::Floating(Floating::default()).to_body(TimeMs(0));
        assert!(alone.data.get("over").is_none());
    }

    #[test]
    fn only_replaced_types_may_have_a_slot() {
        for kind in [
            "core/heartbeat",
            "core/contribution",
            "core/total",
            "core/location",
        ] {
            assert!(may_have_slot(kind), "{kind}");
        }
        for kind in [
            "core/rule",
            "core/retire",
            "core/cancel",
            "core/mapping",
            "core/place",
            "core/release",
            "core/receipt",
            "core/foreground",
            "core/floating",
            "core/presence",
            "core/attestation",
            "core/unlock_request",
            "core/unlock_answer",
            "core/something-newer",
        ] {
            assert!(!may_have_slot(kind), "{kind}");
        }
        assert!(RULES_LOG_TYPES.contains(&PLACE_EVENT));
        assert!(!RULES_LOG_TYPES.contains(&LOCATION_EVENT));
        assert!(!RULES_LOG_TYPES.contains(&UNLOCK_REQUEST));
        assert!(!RULES_LOG_TYPES.contains(&UNLOCK_ANSWER));
        assert!(may_have_slot("app.strava/run"));
    }

    #[test]
    fn place_and_location_round_trip_and_haversine() {
        let place = CoreEvent::Place(Place {
            op: MappingOp::Add,
            name: "Office".into(),
            zone: PlaceZone::Circle {
                lat: -33.8688,
                lon: 151.2093,
                radius_m: 150.0,
            },
        });
        let body = place.to_body(TimeMs(1_796_500_000_000));
        assert_eq!(body.kind, PLACE_EVENT);
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(place));

        let loc = CoreEvent::Location(Location::fix(-33.8688, 151.2093, Some(12.5)));
        let body = loc.to_body(TimeMs(1_796_500_000_000));
        assert_eq!(body.kind, LOCATION_EVENT);
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(loc));

        let unavail = CoreEvent::Location(Location::unavailable());
        let body = unavail.to_body(TimeMs(1_796_500_000_000));
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(unavail));

        // 0.001 deg latitude is ~111.2 m.
        let d = haversine_m(-33.8688, 151.2093, -33.8698, 151.2093);
        assert!((110.0..=112.5).contains(&d), "distance was {d}");
    }

    #[test]
    fn unlock_request_and_answer_round_trip() {
        let req = CoreEvent::UnlockRequest(UnlockRequest {
            rule: RuleId::new_unchecked("r_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            note: Some("Finished 500 words".into()),
            expires_at: TimeMs(1_796_503_600_000),
        });
        let body = req.to_body(TimeMs(1_796_500_000_000));
        assert_eq!(body.kind, UNLOCK_REQUEST);
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(req));

        let ans = CoreEvent::UnlockAnswer(UnlockAnswer {
            rule: RuleId::new_unchecked("r_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            request: Some(EventId::new_unchecked("01JEF3K8Q2ZZZZZZZZZZZZZZZZ")),
            decision: UnlockDecision::Grant,
            note: Some("Verified in Notion".into()),
        });
        let body = ans.to_body(TimeMs(1_796_500_100_000));
        assert_eq!(body.kind, UNLOCK_ANSWER);
        assert_eq!(body.data["decision"], "grant");
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(ans));
    }

    #[test]
    fn a_release_names_a_device_and_the_prefix_of_its_rules_log() {
        let release = CoreEvent::Release(Release {
            client: ClientId::new_unchecked("c_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            rules: RulesLog {
                count: 3,
                hash: "AAAA".into(),
            },
        });
        let body = release.to_body(TimeMs(0));
        assert_eq!(body.kind, "core/release");
        assert_eq!(
            body.data,
            serde_json::json!({
                "client": "c_aaaaaaaaaaaaaaaaaaaaaaaaaa",
                "rules": { "count": 3, "hash": "AAAA" }
            })
        );
        assert_eq!(CoreEvent::from_body(&body).unwrap(), Some(release));
        assert!(RULES_LOG_TYPES.contains(&"core/release"));
        let mut malformed = body;
        malformed.data = serde_json::json!({ "client": "c_aaaaaaaaaaaaaaaaaaaaaaaaaa" });
        assert!(CoreEvent::from_body(&malformed).is_err());
    }

    #[test]
    fn unknown_types_are_not_errors() {
        let body = Body {
            kind: "app.strava/run".into(),
            time: TimeMs(0),
            data: serde_json::json!({ "km": 5 }),
        };
        assert_eq!(CoreEvent::from_body(&body).unwrap(), None);
    }

    #[test]
    fn malformed_core_data_is_an_error() {
        let body = Body {
            kind: "core/usage".into(),
            time: TimeMs(0),
            data: serde_json::json!({ "seconds": "many" }),
        };
        assert!(CoreEvent::from_body(&body).is_err());
    }
}
