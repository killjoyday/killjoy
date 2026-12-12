//! [`WindowsPlatform`]: the observer and enforcer the node is given.

use std::sync::mpsc as std_mpsc;
use std::time::{Duration, Instant};

use killjoy_model::Capabilities;
use killjoy_platform::{
    now_ms, BoxFuture, Directive, Enforcer, ObservationStream, Observer, Outcome, Platform,
    PlatformError,
};
use tokio::sync::{mpsc, watch};

use crate::identity::WindowFacts;
use crate::idle::DEFAULT_IDLE_TIMEOUT_MS;
use crate::notice::{NoticeLimiter, NoticeText};
use crate::plan::{self, DryRunLog, Step, Support};
use crate::sys::ui::{Command, LockOut, UiThread};
use crate::sys::win::{self, Hwnd};

const OBSERVATION_BUFFER: usize = 64;
/// A foreground notification can arrive before a new window is visible
/// to the desktop window manager. The node sends one block per activation.
const APPEAR_GRACE: Duration = Duration::from_millis(750);
/// How long a window gets to close before it is minimised instead. Programs
/// that ask "save changes?" never close on their own.
const CLOSE_GRACE: Duration = Duration::from_millis(1500);
/// How long a window gets to minimise before the block counts as failed.
const MINIMISE_GRACE: Duration = Duration::from_millis(1000);
const POLL: Duration = Duration::from_millis(50);

/// Windows implementation of [`Observer`], [`Enforcer`] and [`Platform`].
pub struct WindowsPlatform {
    support: Support,
    /// `None` when the UI thread couldn't be started; then nothing is supported.
    ui: Option<UiThread>,
    dry_run: Option<DryRunLog>,
    notices: NoticeLimiter,
    idle_timeout_ms: u32,
}

impl WindowsPlatform {
    /// Finds out what this process can do and starts the UI thread.
    pub fn detect() -> Self {
        let ui = UiThread::spawn().ok();
        let support = Support {
            interactive: ui.is_some() && win::is_interactive(),
            magnification: ui.as_ref().is_some_and(UiThread::magnification),
        };
        Self {
            support,
            ui,
            dry_run: None,
            notices: NoticeLimiter::default(),
            idle_timeout_ms: DEFAULT_IDLE_TIMEOUT_MS,
        }
    }

    /// Makes this platform record what it would do instead of doing it.
    /// Observing is unaffected.
    pub fn into_dry_run(mut self) -> (Self, DryRunLog) {
        let log = DryRunLog::new();
        self.dry_run = Some(log.clone());
        (self, log)
    }

    /// Sets how long without input counts as idle (at least a second).
    pub fn with_idle_timeout_ms(mut self, timeout_ms: u32) -> Self {
        self.idle_timeout_ms = timeout_ms.max(1_000);
        self
    }

    pub fn support(&self) -> Support {
        self.support
    }

    /// One line on where this process is running and what that allows.
    pub fn summary(&self) -> String {
        match (self.support.interactive, self.support.magnification) {
            (false, _) => "not in the signed-in desktop session: nothing can be observed or \
                           enforced from here"
                .to_owned(),
            (true, true) => "Windows desktop session".to_owned(),
            (true, false) => {
                "Windows desktop session (no Magnification API: no grayscale)".to_owned()
            }
        }
    }

    /// Turns true when Windows asks this process to stop: `taskkill`
    /// without `/F`, [`crate::ask_service_to_stop`], or the session ending.
    pub fn shutdown_requested(&self) -> watch::Receiver<bool> {
        match &self.ui {
            Some(ui) => ui.shutdown_requested(),
            // Never turns true.
            None => watch::channel(false).1,
        }
    }

    /// Marks this process as the running service, so that
    /// [`crate::ask_service_to_stop`] finds it.
    pub fn mark_as_service(&self) {
        if let Some(ui) = &self.ui {
            ui.mark_as_service();
        }
    }

    /// What Windows reports about every window a person could be using,
    /// with the app id each resolves to. For the probe and for recording
    /// test data.
    pub fn list_windows(&self) -> Vec<(WindowFacts, bool)> {
        let front = win::foreground_window();
        win::app_windows()
            .into_iter()
            .map(|hwnd| (win::window_facts(hwnd), Some(hwnd) == front))
            .collect()
    }

    async fn carry_out(&self, step: &Step) -> Result<String, String> {
        let Some(ui) = &self.ui else {
            return Err("the UI thread is not running".to_owned());
        };
        match step {
            Step::Notice {
                rule,
                app,
                heading,
                body,
            } => {
                if !self.notices.allow(rule, app) {
                    return Ok("notice skipped: one was shown within the last minute".to_owned());
                }
                ui.send(Command::Notice(NoticeText {
                    heading: heading.clone(),
                    body: body.clone(),
                }));
                Ok("showed a notice".to_owned())
            }
            Step::BlockWindows { app, title, close } => {
                let (app, title, close) = (app.clone(), title.clone(), *close);
                tokio::task::spawn_blocking(move || block_windows(&app, title.as_deref(), close))
                    .await
                    .map_err(|e| format!("the blocking task failed: {e}"))?
            }
            Step::LockOut {
                allow,
                heading,
                body,
            } => {
                ui.send(Command::LockOut(Some(LockOut {
                    allow: allow.clone(),
                    notice: NoticeText {
                        heading: heading.clone(),
                        body: body.clone(),
                    },
                })));
                Ok(format!(
                    "keeping windows minimised except {} allowed app(s)",
                    allow.len()
                ))
            }
            Step::EndLockOut => {
                ui.send(Command::LockOut(None));
                Ok("lock-out lifted".to_owned())
            }
            Step::LockWorkstation => {
                win::lock_workstation()?;
                Ok("locked the workstation".to_owned())
            }
            Step::ScreenPower { off } => {
                if ui.screen_power(*off) {
                    Ok(format!("displays {}", if *off { "off" } else { "on" }))
                } else {
                    Err("couldn't ask for the display power change".to_owned())
                }
            }
            Step::Grayscale { on } => {
                let (reply, answer) = std_mpsc::channel();
                ui.send(Command::Grayscale(*on, reply));
                let applied = tokio::task::spawn_blocking(move || {
                    answer.recv_timeout(Duration::from_secs(5)).unwrap_or(false)
                })
                .await
                .unwrap_or(false);
                if applied {
                    Ok(format!("grey screen {}", if *on { "on" } else { "off" }))
                } else {
                    Err("Windows refused the colour effect".to_owned())
                }
            }
        }
    }
}

/// Polls `done` until it is true or `grace` has passed.
fn wait_until(grace: Duration, done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + grace;
    loop {
        if done() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(POLL);
    }
}

/// Closes or minimises every window of `app` (only the one titled `title`
/// when given). Blocking: waits for the windows to go.
fn block_windows(app: &str, title: Option<&str>, close: bool) -> Result<String, String> {
    let mut targets = Vec::new();
    if !wait_until(APPEAR_GRACE, || {
        targets.extend(win::app_windows().into_iter().filter(|&hwnd| {
            let facts = win::window_facts(hwnd);
            !facts.is_system_surface()
                && plan::matches_window(&facts.app_id(), &facts.title, app, title)
        }));
        !targets.is_empty()
    }) {
        return Err(format!("no window of {app} was found"));
    }

    let (mut closed, mut minimised, mut refused, mut stuck) = (0, 0, 0, 0);
    if close {
        for &hwnd in &targets {
            win::request_close(hwnd);
        }
    }
    for &hwnd in &targets {
        if close && wait_until(CLOSE_GRACE, || !win::exists(hwnd)) {
            closed += 1;
            continue;
        }
        if close {
            refused += 1;
        }
        if !win::is_minimised(hwnd) {
            win::minimise(hwnd);
        }
        if wait_until(MINIMISE_GRACE, || {
            !win::exists(hwnd) || win::is_minimised(hwnd)
        }) {
            minimised += 1;
        } else {
            stuck += 1;
        }
    }

    let mut parts = Vec::new();
    if closed > 0 {
        parts.push(format!("closed {closed} window(s)"));
    }
    if minimised > 0 {
        parts.push(if refused > 0 {
            format!("minimised {minimised} window(s) that didn't close")
        } else {
            format!("minimised {minimised} window(s)")
        });
    }
    if stuck > 0 {
        // Windows ignores requests from an ordinary program to a window of
        // one running as administrator.
        return Err(format!(
            "{stuck} window(s) of {app} didn't respond (a program running as administrator \
             can't be controlled by one that isn't){}{}",
            if parts.is_empty() { "" } else { "; " },
            parts.join(", ")
        ));
    }
    Ok(parts.join(", "))
}

impl Observer for WindowsPlatform {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
        Box::pin(async move {
            let Some(ui) = self.ui.as_ref().filter(|_| self.support.interactive) else {
                return Err(PlatformError::Unavailable(self.summary()));
            };
            let (tx, rx) = mpsc::channel(OBSERVATION_BUFFER);
            let (stop_tx, stop) = watch::channel(false);
            let started = ui.send(Command::Observe {
                tx,
                stop,
                idle_timeout_ms: self.idle_timeout_ms,
            });
            if !started {
                return Err(PlatformError::Backend(
                    "the UI thread has stopped".to_owned(),
                ));
            }
            Ok(ObservationStream::new(rx, stop_tx))
        })
    }
}

impl Enforcer for WindowsPlatform {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
        Box::pin(async move {
            let steps = match plan::plan(directive, &self.support, now_ms()) {
                Ok(steps) => steps,
                Err(outcome) => return outcome,
            };
            if let Some(log) = &self.dry_run {
                for step in &steps {
                    log.push(step.clone());
                }
                return Outcome::enforced_with(format!(
                    "dry run: {} step(s) recorded",
                    steps.len()
                ));
            }
            let mut done = Vec::new();
            for step in &steps {
                match self.carry_out(step).await {
                    Ok(detail) => done.push(detail),
                    Err(reason) => return Outcome::failed(reason),
                }
            }
            Outcome::enforced_with(done.join("; "))
        })
    }
}

impl Platform for WindowsPlatform {
    fn capabilities(&self) -> Capabilities {
        plan::capabilities(&self.support)
    }
}
