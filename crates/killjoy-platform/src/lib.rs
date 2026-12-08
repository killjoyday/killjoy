//! Boundary between the Killjoy device node and an operating system.
//!
//! Platform crates (`killjoy-linux`, later Windows, macOS and Android bindings)
//! implement [`Observer`], [`Enforcer`] and [`Platform`] behind these types.

use std::future::Future;
use std::pin::Pin;
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
use std::time::{SystemTime, UNIX_EPOCH};

use killjoy_model::{Action, Capabilities, Matcher, Receipt, ReceiptKind, RuleId, TimeMs};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};

pub mod sound;

/// Standard signal names reported in [`Capabilities::observe`].
pub mod observe_signal {
    pub const FOREGROUND: &str = "foreground";
    pub const SECTION: &str = "section";
    pub const SESSION: &str = "session";
    pub const NOTIFICATION: &str = "notification";
    pub const IDLE: &str = "idle";
    pub const ITEMS: &str = "items";
    pub const CONTEXT: &str = "context";
    pub const LOCATION: &str = "location";
}

/// Boxed `Send` future returned by object-safe platform traits.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// Errors returned when starting or interacting with a platform backend.
#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("platform unavailable: {0}")]
    Unavailable(String),
    #[error("platform I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("platform backend error: {0}")]
    Backend(String),
}

/// Current wall-clock time as [`TimeMs`].
#[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
pub fn now_ms() -> TimeMs {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => TimeMs(i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
        Err(_) => TimeMs(0),
    }
}

/// Current wall-clock time as [`TimeMs`] from JavaScript's `Date.now()`.
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
pub fn now_ms() -> TimeMs {
    let ms = js_sys::Date::now();
    if ms.is_finite() && ms >= 0.0 {
        TimeMs(ms as i64)
    } else {
        TimeMs(0)
    }
}

/// A timestamped event reported by an [`Observer`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Observation {
    pub at: TimeMs,
    pub kind: ObservationKind,
}

impl Observation {
    pub fn new(at: TimeMs, kind: ObservationKind) -> Self {
        Self { at, kind }
    }
}

/// A geographic fix reported by a platform's location observer.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct GeoFix {
    pub lat: f64,
    pub lon: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy_m: Option<f64>,
}

/// Activity and session transitions reported by a platform.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ObservationKind {
    /// Foreground window or app changed. `None` means no window is focused.
    Foreground(Option<Foreground>),
    /// A different app took the floating mini viewer (picture-in-picture)
    /// that stays on screen beside what is in front, or with `None` the
    /// viewer went away. Only Android reports it. Time in the viewer counts
    /// as use of that app (`docs/engine.md`, "Mini viewers").
    Floating(Option<Foreground>),
    /// The person became idle.
    Idle,
    /// The person became active again after being idle.
    Active,
    /// The session was locked.
    Locked,
    /// The session was unlocked.
    Unlocked,
    /// A notification arrived from `app`.
    Notification { app: String },
    /// A context key (`network`, `focus_mode`, ...) changed on this device.
    Context { key: String, value: String },
    /// Geographic fix, or `None` when location is unavailable or denied.
    Location(Option<GeoFix>),
}

/// The foreground app or window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Foreground {
    /// Platform app id: Wayland `app_id`, X11 `WM_CLASS` class, Android package, bundle id.
    pub app: String,
    /// Window title, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Registrable domain, when known (supplied by browser integrations).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// Site section (e.g. `"shorts"`, `"reels"`), when the platform itself
    /// observes browser sections (such as the browser extension acting as a
    /// standalone device).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// The process that owns the window, when the platform knows it. The
    /// platform uses it to tell whether the app in front is playing sound
    /// ([`sound::front_is_playing`]); the node ignores it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// The app in front is playing sound, as [`sound`] defines it. A
    /// platform that can't tell always reports `false`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audible: bool,
    /// The active tab is playing a plainly visible video (muted or not), when
    /// reported directly by a browser device platform.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub video: bool,
}

/// Running stream of [`Observation`] values from an [`Observer`].
///
/// Calling [`ObservationStream::stop`] or dropping the stream signals the
/// underlying observer tasks to shut down.
pub struct ObservationStream {
    rx: mpsc::Receiver<Observation>,
    stop: watch::Sender<bool>,
}

impl ObservationStream {
    pub fn new(rx: mpsc::Receiver<Observation>, stop: watch::Sender<bool>) -> Self {
        Self { rx, stop }
    }

    /// Waits for the next observation, or returns `None` once the observer has stopped.
    pub async fn next(&mut self) -> Option<Observation> {
        self.rx.recv().await
    }

    /// Returns a queued observation without waiting, if one is ready.
    pub fn try_next(&mut self) -> Result<Observation, mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }

    /// Signals the observer to stop and closes the channel.
    pub fn stop(mut self) {
        let _ = self.stop.send(true);
        self.rx.close();
    }
}

impl Drop for ObservationStream {
    fn drop(&mut self) {
        let _ = self.stop.send(true);
        self.rx.close();
    }
}

/// Produces a stream of platform [`Observation`] events until stopped.
pub trait Observer: Send + Sync {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>>;
}

/// An enforcement instruction sent by the node to an [`Enforcer`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Directive {
    /// The rule that produced this directive.
    pub rule: RuleId,
    /// Human-readable rule name, when the rule defines one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule_name: Option<String>,
    /// When the rule is expected to stop restricting, if nothing else
    /// changes: for telling the person how long it lasts. `None` when it
    /// lasts until further notice.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<TimeMs>,
    pub kind: DirectiveKind,
}

impl Directive {
    pub fn app(rule: RuleId, app: impl Into<String>, action: Action) -> Self {
        Self {
            rule,
            rule_name: None,
            until: None,
            kind: DirectiveKind::App {
                app: app.into(),
                title: None,
                action,
            },
        }
    }

    pub fn device(rule: RuleId, state: DeviceState) -> Self {
        Self {
            rule,
            rule_name: None,
            until: None,
            kind: DirectiveKind::Device(state),
        }
    }

    pub fn with_rule_name(mut self, name: impl Into<String>) -> Self {
        let name = name.into();
        self.rule_name = if name.is_empty() { None } else { Some(name) };
        self
    }

    pub fn with_until(mut self, until: Option<TimeMs>) -> Self {
        self.until = until;
        self
    }

    pub fn with_title(mut self, title: impl Into<String>) -> Self {
        if let DirectiveKind::App {
            title: ref mut slot,
            ..
        } = self.kind
        {
            let title = title.into();
            *slot = if title.is_empty() { None } else { Some(title) };
        }
        self
    }

    /// Human-readable rule label: `rule_name` when present, otherwise the rule id.
    pub fn rule_label(&self) -> &str {
        self.rule_name
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| self.rule.as_str())
    }

    /// Action name matching [`Action::name`] (or `"screen_off"` for standalone display control).
    pub fn action_name(&self) -> &'static str {
        match &self.kind {
            DirectiveKind::App { action, .. } => action.name(),
            DirectiveKind::Device(state) => state.action_name(),
        }
    }

    /// Target app id when this is an app-targeted directive.
    pub fn target_app(&self) -> Option<&str> {
        match &self.kind {
            DirectiveKind::App { app, .. } => Some(app.as_str()),
            DirectiveKind::Device(_) => None,
        }
    }

    /// Builds a `core/receipt` representing the [`Outcome`] of applying this directive.
    pub fn to_receipt(&self, outcome: &Outcome) -> Receipt {
        let (kind, detail) = match outcome {
            Outcome::Enforced { detail } => (ReceiptKind::Enforced, detail.clone()),
            Outcome::Unsupported { reason } => (ReceiptKind::Unenforced, Some(reason.clone())),
            Outcome::Failed { reason } => {
                (ReceiptKind::Unenforced, Some(format!("failed: {reason}")))
            }
        };
        Receipt {
            kind,
            rule: Some(self.rule.clone()),
            action: Some(self.action_name().to_owned()),
            app: self.target_app().map(str::to_owned),
            detail,
        }
    }
}

/// What a [`Directive`] targets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectiveKind {
    /// Apply one [`Action`] to an app or specific window.
    App {
        app: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        action: Action,
    },
    /// Hold or release a device-wide state.
    Device(DeviceState),
}

/// A device-wide enforcement state to hold (`active = true`) or lift (`active = false`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceState {
    /// Lock out everything except apps matching `allow`.
    LockOut {
        active: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        allow: Vec<Matcher>,
        #[serde(default)]
        screen_off: bool,
    },
    /// Turn displays off (`true`) or back on (`false`).
    ScreenOff(bool),
    /// Enable (`true`) or disable (`false`) grayscale rendering.
    Grayscale(bool),
    /// Hold (`true`) or release (`false`) desktop notifications.
    HoldNotifications(bool),
    /// Throttle network to `Some(kbps)`, or remove throttling with `None`.
    SlowNetwork {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        kbps: Option<u32>,
    },
    /// Block network traffic to domains matching `matchers`.
    BlockDomains {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        matchers: Vec<Matcher>,
    },
}

impl DeviceState {
    pub fn action_name(&self) -> &'static str {
        match self {
            Self::LockOut { .. } => "lock_out",
            Self::ScreenOff(_) => "screen_off",
            Self::Grayscale(_) => "grayscale",
            Self::HoldNotifications(_) => "hold_notifications",
            Self::SlowNetwork { .. } => "slow_network",
            Self::BlockDomains { .. } => "block",
        }
    }
}

/// One restriction in force, before blocks are merged, handed to a platform
/// that can hold restrictions on its own (such as the Linux guard).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Standing {
    pub rule: RuleId,
    pub state: DeviceState,
    /// Relay-clock time until which it is certain to last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holds_until: Option<TimeMs>,
}

/// What a platform's [`Enforcer::hold`] call enforced and observed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HoldReport {
    pub outcomes: Vec<(RuleId, Outcome)>,
    /// Things the platform saw that should become `tamper` receipts:
    /// `(id, at, detail)`. Once recorded, the node passes the highest
    /// non-zero id to [`Enforcer::tamper_recorded`].
    pub tamper: Vec<(u64, TimeMs, String)>,
}

/// Result of applying a [`Directive`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Outcome {
    /// The directive was carried out.
    Enforced {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// The platform cannot enforce this directive.
    Unsupported { reason: String },
    /// Enforcement was attempted but failed.
    Failed { reason: String },
}

impl Outcome {
    pub fn enforced() -> Self {
        Self::Enforced { detail: None }
    }

    pub fn enforced_with(detail: impl Into<String>) -> Self {
        Self::Enforced {
            detail: Some(detail.into()),
        }
    }

    pub fn unsupported(reason: impl Into<String>) -> Self {
        Self::Unsupported {
            reason: reason.into(),
        }
    }

    pub fn failed(reason: impl Into<String>) -> Self {
        Self::Failed {
            reason: reason.into(),
        }
    }

    pub fn is_enforced(&self) -> bool {
        matches!(self, Self::Enforced { .. })
    }
}

/// Explains why a platform capability is degraded or missing (for example,
/// a required compositor extension is not installed or has been disabled),
/// so silence policies and diagnostics can act on it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CapabilityGap {
    /// Machine-readable reason code (e.g. `"gnome_extension_not_installed"`,
    /// `"gnome_extension_disabled"`).
    pub code: String,
    /// Human-readable explanation.
    pub detail: String,
}

/// Applies enforcement directives on the host OS.
pub trait Enforcer: Send + Sync {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome>;

    /// Tells a platform that can hold restrictions independently (such as the
    /// Linux guard) the complete set of restrictions in force at `now`.
    /// Default body does nothing.
    fn hold<'a>(&'a self, now: TimeMs, standing: &'a [Standing]) -> BoxFuture<'a, HoldReport> {
        let _ = (now, standing);
        Box::pin(async { HoldReport::default() })
    }

    /// Acknowledges tamper records returned by [`Enforcer::hold`] up through
    /// `through`, once the node has stored them as `core/receipt` events.
    /// Default body does nothing.
    fn tamper_recorded(&self, through: u64) -> BoxFuture<'_, ()> {
        let _ = through;
        Box::pin(async {})
    }
}

/// A complete platform backend combining observation, enforcement and capability reporting.
pub trait Platform: Observer + Enforcer {
    fn capabilities(&self) -> Capabilities;

    /// Reports any active capability gaps (such as a missing or disabled
    /// desktop integration) that silence policies or diagnostics can act on.
    fn capability_gaps(&self) -> Vec<CapabilityGap> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_rule() -> RuleId {
        RuleId::parse("r_abcdefghijklmnopqrstuvwxyz").unwrap()
    }

    #[test]
    fn observation_round_trips_json() {
        let obs = Observation::new(
            TimeMs(1_796_500_000_000),
            ObservationKind::Foreground(Some(Foreground {
                app: "firefox".into(),
                title: Some("Killjoy".into()),
                ..Foreground::default()
            })),
        );
        let json = serde_json::to_string(&obs).unwrap();
        let back: Observation = serde_json::from_str(&json).unwrap();
        assert_eq!(obs, back);

        let idle = Observation::new(TimeMs(1_796_500_001_000), ObservationKind::Idle);
        let back_idle: Observation =
            serde_json::from_str(&serde_json::to_string(&idle).unwrap()).unwrap();
        assert_eq!(idle, back_idle);
    }

    #[test]
    fn directive_maps_outcome_to_receipt() {
        let directive = Directive::app(test_rule(), "firefox", Action::Block { close: true })
            .with_rule_name("Evening block");
        assert_eq!(directive.rule_label(), "Evening block");
        assert_eq!(directive.action_name(), "block");

        let enforced = directive.to_receipt(&Outcome::enforced_with("closed window"));
        assert_eq!(enforced.kind, ReceiptKind::Enforced);
        assert_eq!(enforced.rule, Some(test_rule()));
        assert_eq!(enforced.action.as_deref(), Some("block"));
        assert_eq!(enforced.app.as_deref(), Some("firefox"));
        assert_eq!(enforced.detail.as_deref(), Some("closed window"));

        let unsupported = directive.to_receipt(&Outcome::unsupported("no GUI"));
        assert_eq!(unsupported.kind, ReceiptKind::Unenforced);
        assert_eq!(unsupported.detail.as_deref(), Some("no GUI"));

        let failed = directive.to_receipt(&Outcome::failed("ipc refused"));
        assert_eq!(failed.kind, ReceiptKind::Unenforced);
        assert_eq!(failed.detail.as_deref(), Some("failed: ipc refused"));
    }

    #[test]
    fn device_state_action_names_match_model() {
        assert_eq!(
            DeviceState::LockOut {
                active: true,
                allow: vec![],
                screen_off: false,
            }
            .action_name(),
            Action::LockOut {
                allow: vec![],
                screen_off: false,
            }
            .name()
        );
        assert_eq!(
            DeviceState::Grayscale(true).action_name(),
            Action::Grayscale.name()
        );
        assert_eq!(
            DeviceState::HoldNotifications(true).action_name(),
            Action::HoldNotifications.name()
        );
        assert_eq!(
            DeviceState::SlowNetwork { kbps: Some(64) }.action_name(),
            Action::SlowNetwork { kbps: 64 }.name()
        );
        assert_eq!(
            DeviceState::BlockDomains {
                matchers: vec![Matcher::Domain("example.com".into())],
            }
            .action_name(),
            Action::Block { close: false }.name()
        );
    }

    #[test]
    fn standing_and_hold_report_round_trip_json() {
        let standing = Standing {
            rule: test_rule(),
            state: DeviceState::BlockDomains {
                matchers: vec![Matcher::Domain("youtube.com".into())],
            },
            holds_until: Some(TimeMs(1_796_500_000_000)),
        };
        let json = serde_json::to_string(&standing).unwrap();
        let back: Standing = serde_json::from_str(&json).unwrap();
        assert_eq!(standing, back);

        let report = HoldReport {
            outcomes: vec![(test_rule(), Outcome::enforced_with("network"))],
            tamper: vec![(
                1,
                TimeMs(1_796_500_000_000),
                "guard: ruleset_changed".into(),
            )],
        };
        let back_report: HoldReport =
            serde_json::from_str(&serde_json::to_string(&report).unwrap()).unwrap();
        assert_eq!(report, back_report);
    }

    #[tokio::test]
    async fn observation_stream_delivers_and_signals_stop() {
        let (tx, rx) = mpsc::channel(4);
        let (stop_tx, stop_rx) = watch::channel(false);
        let mut stream = ObservationStream::new(rx, stop_tx);

        tx.send(Observation::new(TimeMs(10), ObservationKind::Unlocked))
            .await
            .unwrap();
        assert_eq!(
            stream.next().await,
            Some(Observation::new(TimeMs(10), ObservationKind::Unlocked))
        );
        assert!(!*stop_rx.borrow());

        stream.stop();
        assert!(*stop_rx.borrow());
        assert!(tx.is_closed());
    }

    #[test]
    fn traits_are_object_safe() {
        fn _takes_platform(_: &dyn Platform) {}
        fn _takes_observer(_: &dyn Observer) {}
        fn _takes_enforcer(_: &dyn Enforcer) {}
    }
}
