//! Bridges the `killjoy-platform` traits (`Observer`, `Enforcer`, `Platform`) to
//! Kotlin/Swift through a UniFFI callback interface.
//!
//! Callbacks run on a dedicated non-Tokio thread so a platform implementation
//! that queries [`crate::Device`] synchronously from inside a callback never
//! nests a Tokio `block_on` inside a Tokio worker or blocking pool thread.

use std::sync::{mpsc as std_mpsc, Arc, Mutex};
use std::thread;

use killjoy_model::{Action, Capabilities, Matcher, TimeMs};
use killjoy_node::clock::{Clock, SystemClock};
use killjoy_platform::{
    BoxFuture, DeviceState, Directive, DirectiveKind, Enforcer, Observation, ObservationStream,
    Observer, Outcome, Platform, PlatformError,
};
use tokio::sync::{mpsc, oneshot, watch};

use crate::draft::DraftAction;

const OBSERVATION_BUFFER: usize = 256;

/// Capabilities reported by the host platform (e.g. Android).
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PlatformCapabilities {
    pub platform: String,
    pub observe: Vec<String>,
    pub enforce: Vec<String>,
}

/// An enforcement instruction from the node to the host platform.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct PlatformDirective {
    pub rule_id: String,
    pub rule_name: Option<String>,
    pub until: Option<i64>,
    pub kind: PlatformDirectiveKind,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum PlatformDirectiveKind {
    /// Apply an action to a foreground app.
    App { app: String, action: DraftAction },
    /// Hold (`active = true`) or release (`active = false`) a whole-device lock.
    LockOut {
        active: bool,
        allow: Vec<String>,
        screen_off: bool,
    },
    /// Any other device-wide directive.
    Other { action: String, active: bool },
}

/// Result reported by the host platform after attempting a directive.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ApplyOutcome {
    Enforced { detail: Option<String> },
    Unsupported { reason: String },
    Failed { reason: String },
}

/// Implemented by Kotlin (or Swift) to supply capabilities, observation
/// lifecycle hooks, enforcement and UI change notifications.
#[uniffi::export(callback_interface)]
pub trait PlatformCallback: Send + Sync {
    fn capabilities(&self) -> PlatformCapabilities;
    fn start_observing(&self);
    fn stop_observing(&self);
    fn apply(&self, directive: PlatformDirective) -> ApplyOutcome;
    fn on_rules_changed(&self);
    /// The time the operating system has itself fetched from the network,
    /// in milliseconds since the Unix epoch, if it keeps that apart from the
    /// clock a person can set (on Android 13 and later,
    /// `SystemClock.currentNetworkTimeClock()`). `None` where there is no
    /// such clock or it has no reading yet. A device with no account uses
    /// it to make up the time it was off (`docs/node.md`, "Time"). Called
    /// from the node's own threads, like `capabilities`, so it must answer
    /// without calling back into [`crate::Device`].
    fn network_time(&self) -> Option<i64>;
}

/// The device's clocks: the system's, and the time the host says the
/// operating system has from the network, which only the host can read.
pub(crate) struct HostClock {
    system: SystemClock,
    host: Arc<dyn PlatformCallback>,
}

impl HostClock {
    pub fn new(host: Arc<dyn PlatformCallback>) -> Self {
        Self {
            system: SystemClock::new(),
            host,
        }
    }
}

impl Clock for HostClock {
    fn now(&self) -> TimeMs {
        self.system.now()
    }

    fn monotonic_ms(&self) -> i64 {
        self.system.monotonic_ms()
    }

    fn counts_suspend(&self) -> bool {
        self.system.counts_suspend()
    }

    fn boot_id(&self) -> Option<String> {
        self.system.boot_id()
    }

    fn network_time(&self) -> Option<TimeMs> {
        self.host.network_time().map(TimeMs)
    }
}

enum CallbackJob {
    StartObserving,
    StopObserving,
    Apply(PlatformDirective, oneshot::Sender<Outcome>),
    RulesChanged,
}

/// `killjoy_platform::Platform` implementation driven by a [`PlatformCallback`].
pub(crate) struct CallbackPlatform {
    callback: Arc<dyn PlatformCallback>,
    tx: Mutex<Option<mpsc::Sender<Observation>>>,
    jobs: Mutex<Option<std_mpsc::Sender<CallbackJob>>>,
}

impl CallbackPlatform {
    pub fn new(callback: Arc<dyn PlatformCallback>) -> Arc<Self> {
        let (job_tx, job_rx) = std_mpsc::channel::<CallbackJob>();
        let cb = Arc::clone(&callback);
        let _ = thread::Builder::new()
            .name("killjoy-ffi-cb".into())
            .spawn(move || {
                while let Ok(job) = job_rx.recv() {
                    match job {
                        CallbackJob::StartObserving => cb.start_observing(),
                        CallbackJob::StopObserving => cb.stop_observing(),
                        CallbackJob::Apply(directive, reply) => {
                            let outcome = to_outcome(cb.apply(directive));
                            let _ = reply.send(outcome);
                        }
                        CallbackJob::RulesChanged => cb.on_rules_changed(),
                    }
                }
            });
        Arc::new(Self {
            callback,
            tx: Mutex::new(None),
            jobs: Mutex::new(Some(job_tx)),
        })
    }

    /// Sends an observation into the active [`ObservationStream`], if
    /// [`killjoy_node::Node::run`] is currently observing. Returns `Some(obs)` if
    /// no run loop is active, so the caller can feed it directly to the node.
    pub fn push_observation(&self, observation: Observation) -> Option<Observation> {
        let sender = self.tx.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match sender {
            Some(tx) => match tx.try_send(observation) {
                Ok(()) => None,
                Err(mpsc::error::TrySendError::Full(_)) => None,
                Err(mpsc::error::TrySendError::Closed(obs)) => Some(obs),
            },
            None => Some(observation),
        }
    }

    pub fn notify_rules_changed(&self) {
        if let Some(tx) = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
            let _ = tx.send(CallbackJob::RulesChanged);
        }
    }

    fn dispatch(&self, job: CallbackJob) -> bool {
        self.jobs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|tx| tx.send(job).is_ok())
    }
}

impl Observer for CallbackPlatform {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
        Box::pin(async move {
            let (tx, rx) = mpsc::channel(OBSERVATION_BUFFER);
            let (stop_tx, mut stop_rx) = watch::channel(false);
            *self.tx.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
            let _ = self.dispatch(CallbackJob::StartObserving);

            // Clear the sender and notify the host when the node stops observing.
            let jobs = self.jobs.lock().unwrap_or_else(|e| e.into_inner()).clone();
            tokio::spawn(async move {
                let _ = stop_rx.wait_for(|stopped| *stopped).await;
                if let Some(tx) = jobs {
                    let _ = tx.send(CallbackJob::StopObserving);
                }
            });

            Ok(ObservationStream::new(rx, stop_tx))
        })
    }
}

impl Enforcer for CallbackPlatform {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
        let converted = from_directive(directive);
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            if !self.dispatch(CallbackJob::Apply(converted, reply_tx)) {
                return Outcome::failed("platform callback worker stopped");
            }
            match reply_rx.await {
                Ok(outcome) => outcome,
                Err(_) => Outcome::failed("platform callback did not answer"),
            }
        })
    }
}

impl Platform for CallbackPlatform {
    fn capabilities(&self) -> Capabilities {
        let caps = self.callback.capabilities();
        Capabilities {
            platform: caps.platform,
            observe: caps.observe,
            enforce: caps.enforce,
        }
    }
}

pub(crate) fn view_action(action: &Action) -> DraftAction {
    match action {
        Action::Block { close } => DraftAction::Block { close: *close },
        Action::Wait { seconds } => DraftAction::Wait { seconds: *seconds },
        Action::Intent => DraftAction::Intent,
        Action::Inform => DraftAction::Inform,
        Action::LockOut { allow, screen_off } => DraftAction::LockOut {
            allow: allow
                .iter()
                .filter_map(|matcher| match matcher {
                    Matcher::App(app) => Some(app.clone()),
                    _ => None,
                })
                .collect(),
            screen_off: *screen_off,
        },
        other => DraftAction::Other {
            name: other.name().to_owned(),
        },
    }
}

fn from_directive(directive: &Directive) -> PlatformDirective {
    let kind = match &directive.kind {
        DirectiveKind::App { app, action, .. } => PlatformDirectiveKind::App {
            app: app.clone(),
            action: view_action(action),
        },
        DirectiveKind::Device(state) => match state {
            DeviceState::LockOut {
                active,
                allow,
                screen_off,
            } => PlatformDirectiveKind::LockOut {
                active: *active,
                allow: allow
                    .iter()
                    .filter_map(|matcher| match matcher {
                        Matcher::App(app) => Some(app.clone()),
                        _ => None,
                    })
                    .collect(),
                screen_off: *screen_off,
            },
            DeviceState::ScreenOff(active) => PlatformDirectiveKind::Other {
                action: state.action_name().to_owned(),
                active: *active,
            },
            DeviceState::Grayscale(active) => PlatformDirectiveKind::Other {
                action: state.action_name().to_owned(),
                active: *active,
            },
            DeviceState::HoldNotifications(active) => PlatformDirectiveKind::Other {
                action: state.action_name().to_owned(),
                active: *active,
            },
            DeviceState::SlowNetwork { kbps } => PlatformDirectiveKind::Other {
                action: state.action_name().to_owned(),
                active: kbps.is_some(),
            },
            DeviceState::BlockDomains { matchers } => PlatformDirectiveKind::Other {
                action: state.action_name().to_owned(),
                active: !matchers.is_empty(),
            },
        },
    };
    PlatformDirective {
        rule_id: directive.rule.to_string(),
        rule_name: directive.rule_name.clone(),
        until: directive.until.map(|t| t.0),
        kind,
    }
}

fn to_outcome(outcome: ApplyOutcome) -> Outcome {
    match outcome {
        ApplyOutcome::Enforced { detail } => Outcome::Enforced { detail },
        ApplyOutcome::Unsupported { reason } => Outcome::Unsupported { reason },
        ApplyOutcome::Failed { reason } => Outcome::Failed { reason },
    }
}
