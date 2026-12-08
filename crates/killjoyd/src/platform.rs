//! The platform `killjoyd` gives the node: the Linux desktop (or a scripted
//! stand-in for tests), wrapped so that observing survives the desktop not
//! being ready yet and every directive is logged.

use std::io::{BufRead, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use killjoy_model::{Action, Capabilities, TimeMs};
use killjoy_platform::{
    BoxFuture, Directive, Enforcer, HoldReport, Observation, ObservationKind, ObservationStream,
    Observer, Outcome, Platform, PlatformError, Standing,
};
use tokio::sync::{mpsc, watch};

/// How long to wait before trying to observe the desktop again.
const RETRY_MIN: Duration = Duration::from_secs(2);
const RETRY_MAX: Duration = Duration::from_secs(60);

/// Wraps a platform for the service.
///
/// - `start` never fails: if the desktop can't be observed yet (the service
///   started before the compositor, or the compositor restarted), it logs why
///   and keeps trying, and the node carries on syncing and serving the API
///   meanwhile.
/// - Every directive and its outcome is logged.
pub struct Supervised {
    inner: Arc<dyn Platform>,
}

impl Supervised {
    pub fn new(inner: Arc<dyn Platform>) -> Self {
        Self { inner }
    }
}

impl Observer for Supervised {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
        let inner = self.inner.clone();
        Box::pin(async move {
            let (tx, rx) = mpsc::channel(64);
            let (stop_tx, mut stop) = watch::channel(false);
            tokio::spawn(async move {
                let mut wait = RETRY_MIN;
                loop {
                    match inner.start().await {
                        Ok(mut stream) => {
                            tracing::info!("observing the desktop");
                            wait = RETRY_MIN;
                            loop {
                                tokio::select! {
                                    _ = stop.changed() => {
                                        stream.stop();
                                        return;
                                    }
                                    observation = stream.next() => match observation {
                                        Some(observation) => {
                                            tracing::trace!(?observation, "observed");
                                            if tx.send(observation).await.is_err() {
                                                return;
                                            }
                                        }
                                        None => {
                                            tracing::warn!("the desktop stopped reporting; starting again");
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        Err(error) => {
                            tracing::warn!(
                                "can't observe the desktop ({error}); trying again in {} s",
                                wait.as_secs()
                            );
                        }
                    }
                    tokio::select! {
                        _ = stop.changed() => return,
                        _ = tokio::time::sleep(wait) => {}
                    }
                    wait = (wait * 2).min(RETRY_MAX);
                }
            });
            Ok(ObservationStream::new(rx, stop_tx))
        })
    }
}

impl Enforcer for Supervised {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let outcome = self.inner.apply(directive).await;
            let rule = directive.rule_label();
            let action = directive.action_name();
            let app = directive.target_app().unwrap_or("the device");
            match &outcome {
                Outcome::Enforced { detail } => tracing::info!(
                    rule,
                    action,
                    app,
                    detail = detail.as_deref().unwrap_or(""),
                    "enforced"
                ),
                Outcome::Unsupported { reason } => {
                    tracing::info!(rule, action, app, reason, "can't enforce")
                }
                Outcome::Failed { reason } => {
                    tracing::warn!(rule, action, app, reason, "enforcing failed")
                }
            }
            outcome
        })
    }

    fn hold<'a>(&'a self, now: TimeMs, standing: &'a [Standing]) -> BoxFuture<'a, HoldReport> {
        Box::pin(async move {
            let report = self.inner.hold(now, standing).await;
            for (rule, outcome) in &report.outcomes {
                if let Outcome::Failed { reason } = outcome {
                    tracing::warn!(%rule, reason, "guard hold failed");
                }
            }
            for (_, _, detail) in &report.tamper {
                tracing::warn!(detail, "guard tamper record");
            }
            report
        })
    }

    fn tamper_recorded(&self, through: u64) -> BoxFuture<'_, ()> {
        self.inner.tamper_recorded(through)
    }
}

impl Platform for Supervised {
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    fn capability_gaps(&self) -> Vec<killjoy_platform::CapabilityGap> {
        self.inner.capability_gaps()
    }
}

/// A platform for tests, driven through files in a directory:
///
/// - `observations.jsonl`: appended to by the test, one
///   [`ObservationKind`] per line, such as `{"foreground":{"app":"foot"}}`
///   or `"idle"`. Each is observed at the time it is read.
/// - `directives.jsonl`: every directive, one JSON object per line, as
///   `{"directive": …, "outcome": …}`.
/// - `capabilities.json`, if present when the service starts: what the
///   platform reports it can do. By default it observes the foreground and
///   can inform, block, lock out and turn grayscale on.
pub struct Scripted {
    dir: PathBuf,
    capabilities: Capabilities,
    directives: Mutex<()>,
}

impl Scripted {
    pub fn new(dir: PathBuf) -> anyhow::Result<Self> {
        std::fs::create_dir_all(&dir)?;
        let capabilities = match std::fs::read(dir.join("capabilities.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(_) => Capabilities {
                platform: "scripted".into(),
                observe: vec!["foreground".into()],
                enforce: [
                    Action::Inform,
                    Action::Block { close: false },
                    Action::LockOut {
                        allow: Vec::new(),
                        screen_off: false,
                    },
                    Action::Grayscale,
                ]
                .iter()
                .map(|a| a.name().to_owned())
                .collect(),
            },
        };
        Ok(Self {
            dir,
            capabilities,
            directives: Mutex::new(()),
        })
    }
}

impl Observer for Scripted {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
        let path = self.dir.join("observations.jsonl");
        Box::pin(async move {
            let (tx, rx) = mpsc::channel(64);
            let (stop_tx, mut stop) = watch::channel(false);
            // Observations already in the file were for an earlier run.
            let mut offset = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            tokio::spawn(async move {
                loop {
                    for kind in read_new_lines(&path, &mut offset) {
                        let observation = Observation::new(killjoy_platform::now_ms(), kind);
                        if tx.send(observation).await.is_err() {
                            return;
                        }
                    }
                    tokio::select! {
                        _ = stop.changed() => return,
                        _ = tokio::time::sleep(Duration::from_millis(100)) => {}
                    }
                }
            });
            Ok(ObservationStream::new(rx, stop_tx))
        })
    }
}

/// Complete lines added to `path` since `offset`, parsed; bad lines are
/// logged and skipped.
fn read_new_lines(path: &std::path::Path, offset: &mut u64) -> Vec<ObservationKind> {
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    if file.seek(SeekFrom::Start(*offset)).is_err() {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut reader = std::io::BufReader::new(file);
    let mut line = String::new();
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if !line.ends_with('\n') {
            // Half-written: read it again next time.
            break;
        }
        *offset += line.len() as u64;
        match serde_json::from_str(line.trim()) {
            Ok(kind) => out.push(kind),
            Err(error) => tracing::warn!("bad observation {:?}: {error}", line.trim()),
        }
        line.clear();
    }
    out
}

impl Enforcer for Scripted {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let outcome = if self
                .capabilities
                .enforce
                .iter()
                .any(|name| name == directive.action_name())
            {
                Outcome::enforced_with("scripted")
            } else {
                Outcome::unsupported("the scripted platform can't do that")
            };
            let line = serde_json::json!({ "directive": directive, "outcome": outcome });
            let _guard = self.directives.lock();
            let written = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.dir.join("directives.jsonl"))
                .and_then(|mut file| writeln!(file, "{line}"));
            if let Err(error) = written {
                return Outcome::failed(format!("writing directives.jsonl: {error}"));
            }
            outcome
        })
    }
}

impl Platform for Scripted {
    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }
}

#[cfg(test)]
mod tests {
    use killjoy_model::RuleId;

    use super::*;

    #[tokio::test]
    async fn the_scripted_platform_reads_and_writes_its_files() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("observations.jsonl"), "\"idle\"\n").unwrap();
        let platform = Scripted::new(dir.path().to_owned()).unwrap();
        let mut stream = platform.start().await.unwrap();
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(dir.path().join("observations.jsonl"))
            .unwrap();
        writeln!(file, "{{\"foreground\":{{\"app\":\"foot\"}}}}").unwrap();
        write!(file, "\"act").unwrap();
        let first = stream.next().await.unwrap();
        assert!(
            matches!(first.kind, ObservationKind::Foreground(Some(ref fg)) if fg.app == "foot")
        );
        writeln!(file, "ive\"").unwrap();
        assert_eq!(stream.next().await.unwrap().kind, ObservationKind::Active);
        stream.stop();

        let rule = RuleId::new_unchecked("r_aaaaaaaaaaaaaaaaaaaaaaaaaa");
        let block = Directive::app(rule.clone(), "foot", Action::Block { close: true });
        assert!(platform.apply(&block).await.is_enforced());
        let wait = Directive::app(rule, "foot", Action::Wait { seconds: 5 });
        assert!(!platform.apply(&wait).await.is_enforced());
        let written = std::fs::read_to_string(dir.path().join("directives.jsonl")).unwrap();
        assert_eq!(written.lines().count(), 2);
    }

    /// A platform whose first start fails, as when the service starts
    /// before the compositor.
    struct LateDesktop {
        starts: Mutex<u32>,
        tx: Mutex<Option<mpsc::Sender<Observation>>>,
    }

    impl Observer for LateDesktop {
        fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
            Box::pin(async move {
                let mut starts = self.starts.lock().unwrap();
                *starts += 1;
                if *starts == 1 {
                    return Err(PlatformError::Unavailable("no compositor yet".into()));
                }
                let (tx, rx) = mpsc::channel(4);
                tx.try_send(Observation::new(
                    killjoy_model::TimeMs(1),
                    ObservationKind::Idle,
                ))
                .unwrap();
                *self.tx.lock().unwrap() = Some(tx);
                Ok(ObservationStream::new(rx, watch::channel(false).0))
            })
        }
    }

    impl Enforcer for LateDesktop {
        fn apply<'a>(&'a self, _: &'a Directive) -> BoxFuture<'a, Outcome> {
            Box::pin(async { Outcome::enforced() })
        }
    }

    impl Platform for LateDesktop {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                platform: "late".into(),
                observe: Vec::new(),
                enforce: Vec::new(),
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn observing_is_retried_until_the_desktop_is_there() {
        let late = Arc::new(LateDesktop {
            starts: Mutex::new(0),
            tx: Mutex::new(None),
        });
        let supervised = Supervised::new(late.clone());
        let mut stream = supervised.start().await.unwrap();
        let observation = stream.next().await.unwrap();
        assert_eq!(observation.kind, ObservationKind::Idle);
        assert_eq!(*late.starts.lock().unwrap(), 2);
    }
}
