//! A platform for tests and the end-to-end binary: observations are pushed by
//! hand, and directives are recorded instead of carried out.

use std::sync::{Arc, Mutex};

use mast_model::{Action, Capabilities, TimeMs};
use mast_platform::{
    BoxFuture, Directive, Enforcer, Foreground, Observation, ObservationKind, ObservationStream,
    Observer, Outcome, Platform, PlatformError,
};
use tokio::sync::{mpsc, watch};

/// A fake [`Platform`].
pub struct FakePlatform {
    capabilities: Mutex<Capabilities>,
    tx: Mutex<mpsc::Sender<Observation>>,
    rx: Mutex<Option<mpsc::Receiver<Observation>>>,
    directives: Mutex<Vec<Directive>>,
}

impl FakePlatform {
    /// A platform that observes the foreground and can enforce `enforce`
    /// (action names, as in [`Action::name`]).
    pub fn new(enforce: &[&str]) -> Arc<Self> {
        let (tx, rx) = mpsc::channel(256);
        Arc::new(Self {
            capabilities: Mutex::new(Capabilities {
                platform: "fake".into(),
                observe: vec!["foreground".into(), "session".into()],
                enforce: enforce.iter().map(|s| s.to_string()).collect(),
            }),
            tx: Mutex::new(tx),
            rx: Mutex::new(Some(rx)),
            directives: Mutex::new(Vec::new()),
        })
    }

    /// Replaces the capabilities this fake reports, for testing dynamic
    /// capability updates.
    pub fn set_capabilities(&self, capabilities: Capabilities) {
        if let Ok(mut caps) = self.capabilities.lock() {
            *caps = capabilities;
        }
    }

    /// A platform that can do everything.
    pub fn capable() -> Arc<Self> {
        let all = [
            Action::Inform,
            Action::Block { close: false },
            Action::LockOut {
                allow: Vec::new(),
                screen_off: false,
            },
            Action::Grayscale,
            Action::HoldNotifications,
        ];
        let names: Vec<&str> = all.iter().map(Action::name).collect();
        Self::new(&names)
    }

    /// Queues an observation for a running node.
    pub fn push(&self, observation: Observation) {
        if let Ok(tx) = self.tx.lock() {
            let _ = tx.try_send(observation);
        }
    }

    /// An observation of `app` coming to the front at `at`.
    pub fn foreground(at: TimeMs, app: &str) -> Observation {
        Observation::new(
            at,
            ObservationKind::Foreground(Some(Foreground {
                app: app.into(),
                title: None,
                domain: None,
            })),
        )
    }

    /// Every directive received so far.
    pub fn directives(&self) -> Vec<Directive> {
        self.directives
            .lock()
            .map(|d| d.clone())
            .unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut d) = self.directives.lock() {
            d.clear();
        }
    }
}

impl Observer for FakePlatform {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
        Box::pin(async move {
            let rx = match self.rx.lock().ok().and_then(|mut rx| rx.take()) {
                Some(rx) => rx,
                None => {
                    let (tx, rx) = mpsc::channel(256);
                    if let Ok(mut slot) = self.tx.lock() {
                        *slot = tx;
                    }
                    rx
                }
            };
            let (stop, _) = watch::channel(false);
            Ok(ObservationStream::new(rx, stop))
        })
    }
}

impl Enforcer for FakePlatform {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            if let Ok(mut d) = self.directives.lock() {
                d.push(directive.clone());
            }
            let supported = self
                .capabilities
                .lock()
                .map(|caps| {
                    caps.enforce
                        .iter()
                        .any(|name| name == directive.action_name())
                })
                .unwrap_or(false);
            if supported {
                Outcome::enforced()
            } else {
                Outcome::unsupported("the fake platform can't do that")
            }
        })
    }
}

impl Platform for FakePlatform {
    fn capabilities(&self) -> Capabilities {
        self.capabilities
            .lock()
            .map(|caps| caps.clone())
            .unwrap_or(Capabilities {
                platform: "fake".into(),
                observe: Vec::new(),
                enforce: Vec::new(),
            })
    }
}
