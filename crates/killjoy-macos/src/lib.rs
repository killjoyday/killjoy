//! AppKit runs on the main thread of a sibling executable. Only the Rust
//! node decides which app to block. The helper never receives a rule.
use std::{
    path::PathBuf,
    process::Stdio,
    sync::{Arc, Mutex},
    time::Duration,
};

use killjoy_model::{Action, Capabilities};
use killjoy_platform::{
    now_ms, observe_signal, BoxFuture, CapabilityGap, Directive, DirectiveKind, Enforcer,
    Foreground, Observation, ObservationKind, ObservationStream, Observer, Outcome, Platform,
    PlatformError,
};
use serde::Deserialize;
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
    sync::{mpsc, watch},
    time::timeout,
};

#[derive(Default, Deserialize, Clone, PartialEq)]
struct Sample {
    front: Option<App>,
    idle_ms: Option<u64>,
}

#[derive(Deserialize, Clone, PartialEq)]
struct App {
    id: String,
    pid: u32,
}

impl Sample {
    fn idle(&self) -> bool {
        self.idle_ms.is_some_and(|ms| ms >= 60_000)
    }

    fn changes(&self, previous: &Self) -> Vec<ObservationKind> {
        let mut events = Vec::new();
        if self.front != previous.front {
            // The tracker keys by bundle ID. A new instance of the same
            // bundle must still get a fresh enforcement decision.
            if matches!((&previous.front,&self.front), (Some(a),Some(b)) if a.id == b.id) {
                events.push(ObservationKind::Foreground(None));
            }
            events.push(ObservationKind::Foreground(self.front.as_ref().map(|a| {
                Foreground {
                    app: a.id.clone(),
                    pid: Some(a.pid),
                    ..Default::default()
                }
            })));
        }
        if self.idle() != previous.idle() {
            events.push(if self.idle() {
                ObservationKind::Idle
            } else {
                ObservationKind::Active
            });
        }
        events
    }
}

pub struct MacPlatform {
    helper: PathBuf,
    dry_run: bool,
    latest: Arc<Mutex<Sample>>,
}

impl MacPlatform {
    pub fn new(dry_run: bool) -> Result<Self, PlatformError> {
        Ok(Self {
            helper: std::env::current_exe()?.with_file_name("killjoy-macos"),
            dry_run,
            latest: Default::default(),
        })
    }

    fn sample(&self) -> Sample {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
}

impl Observer for MacPlatform {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
        Box::pin(async move {
            let mut child = Command::new(&self.helper)
                .arg("observe")
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()?;
            let stdout = child
                .stdout
                .take()
                .ok_or_else(|| PlatformError::Backend("no observer pipe".into()))?;
            let mut lines = BufReader::new(stdout).lines();
            let (tx, rx) = mpsc::channel(32);
            let (stop, mut stopped) = watch::channel(false);
            let latest = self.latest.clone();
            tokio::spawn(async move {
                // A wedged AppKit run loop must not leave stale capabilities
                // or an idle period in place. The daemon restarts the stream.
                loop {
                    let line = tokio::select! {
                        _ = stopped.changed() => None,
                        result = timeout(Duration::from_secs(5),lines.next_line()) =>
                            result.ok().and_then(Result::ok).flatten(),
                    };
                    let sample = line.and_then(|s| serde_json::from_str::<Sample>(&s).ok());
                    let ended = sample.is_none();
                    let changes = {
                        let mut last = latest.lock().unwrap_or_else(|e| e.into_inner());
                        let next = sample.unwrap_or_default();
                        let changes = next.changes(&last);
                        *last = next;
                        changes
                    };
                    for event in changes {
                        if tx.send(Observation::new(now_ms(), event)).await.is_err() {
                            return;
                        }
                    }
                    if ended {
                        break;
                    }
                }
                let _ = child.kill().await;
            });
            Ok(ObservationStream::new(rx, stop))
        })
    }
}

impl Platform for MacPlatform {
    fn capabilities(&self) -> Capabilities {
        let sample = self.sample();
        let mut caps = Capabilities {
            platform: "macos".into(),
            observe: vec![],
            enforce: vec![],
        };
        if sample.front.is_some() {
            caps.observe.push(observe_signal::FOREGROUND.into());
            if !self.dry_run {
                caps.enforce.push("block".into());
            }
        }
        if sample.idle_ms.is_some() {
            caps.observe.push(observe_signal::IDLE.into());
        }
        caps
    }

    fn capability_gaps(&self) -> Vec<CapabilityGap> {
        let sample = self.sample();
        let mut gaps = Vec::new();
        if sample.front.is_none() {
            gaps.push(CapabilityGap {
                code: "macos_no_foreground".into(),
                detail: "Killjoy can’t see an app in front. Start it in your Mac login session."
                    .into(),
            });
        }
        if sample.idle_ms.is_none() {
            gaps.push(CapabilityGap {
                code: "macos_no_idle".into(),
                detail: "Killjoy can’t read idle time. Time in front counts as use.".into(),
            });
        }
        gaps
    }
}

impl Enforcer for MacPlatform {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let DirectiveKind::App {
                app,
                title: None,
                action: Action::Block { close },
            } = &directive.kind
            else {
                return Outcome::unsupported("Killjoy on Mac can only hide a whole app");
            };
            if self.dry_run {
                return Outcome::unsupported("dry run");
            }
            let Some(front) = self.sample().front.filter(|f| &f.id == app) else {
                return Outcome::failed("the target is no longer in front");
            };
            let mut command = Command::new(&self.helper);
            command
                .arg("hide")
                .arg(front.pid.to_string())
                .arg(app)
                .stdin(Stdio::null())
                .kill_on_drop(true);
            match timeout(Duration::from_secs(3), command.status()).await {
                Ok(Ok(status)) if status.success() => Outcome::enforced_with(if *close {
                    "hid the app without quitting it"
                } else {
                    "hid the app"
                }),
                Ok(Ok(status)) if status.code() == Some(2) => {
                    Outcome::unsupported("macOS can't hide this app")
                }
                _ => Outcome::failed("couldn't confirm the app was hidden"),
            }
        })
    }
}
