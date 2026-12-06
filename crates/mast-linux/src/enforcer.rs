//! Enforcement engine for Linux directives, with an inspectable dry-run mode.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use mast_model::{Action, Matcher};
use mast_platform::{DeviceState, Directive, DirectiveKind, Outcome, PlatformError};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::detect::{BackendKind, SessionProbe};
use crate::hyprland::{self, HyprlandClient};
use crate::{idle_lock, notify, process, wlroots, x11};

/// Grace period after requesting a window close before escalating to process termination.
const CLOSE_GRACE: Duration = Duration::from_millis(350);
/// Grace period between `SIGTERM` and `SIGKILL`.
const KILL_GRACE: Duration = Duration::from_millis(300);
/// Sweep interval while device lockout is active.
const LOCKOUT_SWEEP_INTERVAL: Duration = Duration::from_millis(500);

/// An enforcement action recorded in dry-run mode instead of mutating the live desktop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DryRunAction {
    Notify {
        summary: String,
        body: String,
    },
    CloseWindow {
        backend: String,
        app: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        command: String,
        escalate_kill: bool,
    },
    SetDpms {
        backend: String,
        command: String,
        off: bool,
    },
    SetGrayscale {
        backend: String,
        command: String,
        enabled: bool,
    },
    StartLockOut {
        allow: Vec<Matcher>,
        screen_off: bool,
    },
    StopLockOut,
    LockSession,
}

/// Thread-safe log of operations recorded in dry-run mode.
#[derive(Debug, Clone, Default)]
pub struct DryRunLog {
    entries: Arc<Mutex<Vec<DryRunAction>>>,
}

impl DryRunLog {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&self, action: DryRunAction) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.push(action);
        }
    }

    pub fn snapshot(&self) -> Vec<DryRunAction> {
        self.entries.lock().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn clear(&self) {
        if let Ok(mut guard) = self.entries.lock() {
            guard.clear();
        }
    }
}

/// Returns `true` if a window's `(app, title)` matches a directive target.
pub fn matches_window(
    window_app: &str,
    window_title: &str,
    target_app: &str,
    target_title: Option<&str>,
) -> bool {
    if window_app != target_app {
        return false;
    }
    match target_title {
        Some(expected) => window_title == expected,
        None => true,
    }
}

/// Returns `true` if `app` is permitted during a `LockOut` allowlist sweep.
///
/// Only explicit `Matcher::App` matchers can allow an app at the platform boundary;
/// all other matchers (categories, services, domains) fail closed until resolved
/// to app ids by the node.
pub fn is_allowlisted(app: &str, allow: &[Matcher]) -> bool {
    allow
        .iter()
        .any(|m| matches!(m, Matcher::App(allowed) if allowed == app))
}

/// Returns `true` if the chosen backend can close windows.
pub fn can_close_windows(backend: &BackendKind, probe: &SessionProbe) -> bool {
    match backend {
        BackendKind::Hyprland { .. } | BackendKind::X11 { .. } => true,
        BackendKind::Wlroots { .. } => probe.wayland.wlr_foreign_toplevel,
        BackendKind::UnsupportedWayland { .. } | BackendKind::None => false,
    }
}

/// Applies Mast enforcement directives on Linux.
pub struct LinuxEnforcer {
    backend: BackendKind,
    probe: SessionProbe,
    dry_run: Option<DryRunLog>,
    lockout_stop: Mutex<Option<watch::Sender<bool>>>,
    notices: notify::NoticeLimiter,
}

impl LinuxEnforcer {
    pub fn new(backend: BackendKind, probe: SessionProbe) -> Self {
        Self {
            backend,
            probe,
            dry_run: None,
            lockout_stop: Mutex::new(None),
            notices: notify::NoticeLimiter::default(),
        }
    }

    pub fn new_dry_run(backend: BackendKind, probe: SessionProbe, log: DryRunLog) -> Self {
        Self {
            backend,
            probe,
            dry_run: Some(log),
            lockout_stop: Mutex::new(None),
            notices: notify::NoticeLimiter::default(),
        }
    }

    pub fn stop_lockout_loop(&self) {
        if let Ok(mut guard) = self.lockout_stop.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(true);
            }
        }
    }

    pub async fn apply_directive(&self, directive: &Directive) -> Outcome {
        match &directive.kind {
            DirectiveKind::App { app, title, action } => {
                self.apply_app_action(directive, app, title.as_deref(), action)
                    .await
            }
            DirectiveKind::Device(state) => self.apply_device_state(state).await,
        }
    }

    async fn apply_app_action(
        &self,
        directive: &Directive,
        app: &str,
        title: Option<&str>,
        action: &Action,
    ) -> Outcome {
        match action {
            Action::Inform => self.apply_inform(directive, app).await,
            Action::Block { close } => self.apply_block(directive, app, title, *close).await,
            Action::Wait { .. } => Outcome::unsupported(
                "wait requires an on-screen prompt GUI, which is not built in mast-linux",
            ),
            Action::Intent => Outcome::unsupported(
                "intent requires an on-screen prompt GUI, which is not built in mast-linux",
            ),
            Action::Task { .. } => Outcome::unsupported(
                "task requires an on-screen prompt GUI, which is not built in mast-linux",
            ),
            Action::HideSection => {
                Outcome::unsupported("hiding sections inside apps is not supported on Linux")
            }
            Action::HoldNotifications => Outcome::unsupported(
                "holding notifications is not supported across Linux notification daemons",
            ),
            Action::SlowNetwork { .. } => Outcome::unsupported(
                "slow_network requires root privileges (nftables/tc); see mast-linux README",
            ),
            Action::Grayscale => self.apply_grayscale(true).await,
            Action::LockOut { allow, screen_off } => {
                self.apply_lock_out(true, allow, *screen_off).await
            }
        }
    }

    async fn apply_device_state(&self, state: &DeviceState) -> Outcome {
        match state {
            DeviceState::LockOut {
                active,
                allow,
                screen_off,
            } => self.apply_lock_out(*active, allow, *screen_off).await,
            DeviceState::ScreenOff(off) => self.apply_screen_off(*off).await,
            DeviceState::Grayscale(enabled) => self.apply_grayscale(*enabled).await,
            DeviceState::HoldNotifications(_) => Outcome::unsupported(
                "holding notifications is not supported across Linux notification daemons",
            ),
            DeviceState::SlowNetwork { .. } => Outcome::unsupported(
                "slow_network requires root privileges (nftables/tc); see mast-linux README",
            ),
        }
    }

    /// Tells the person why something happened, at most once a minute per
    /// rule and app. Returns a note for the receipt when it didn't go out.
    async fn notice(
        &self,
        directive: &Directive,
        app: &str,
        summary: String,
        body: String,
    ) -> Option<String> {
        if !self.probe.notifications_available {
            return None;
        }
        if !self.notices.allow(directive.rule.as_str(), app) {
            return Some("notice skipped: one was shown within the last minute".into());
        }
        if let Some(log) = &self.dry_run {
            log.push(DryRunAction::Notify { summary, body });
            return None;
        }
        match notify::send_notification(&summary, &body).await {
            Ok(_) => None,
            Err(err) => Some(format!("notification failed: {err}")),
        }
    }

    async fn apply_inform(&self, directive: &Directive, app: &str) -> Outcome {
        if !self.probe.notifications_available {
            return Outcome::unsupported("no org.freedesktop.Notifications daemon available");
        }
        let (summary, body) = notify::format_inform_notification(
            directive.rule_label(),
            app,
            directive.until,
            mast_platform::now_ms(),
        );
        if !self.notices.allow(directive.rule.as_str(), app) {
            return Outcome::enforced_with("notice shown within the last minute");
        }
        if let Some(log) = &self.dry_run {
            log.push(DryRunAction::Notify { summary, body });
            return Outcome::enforced_with("dry-run desktop notification");
        }
        match notify::send_notification(&summary, &body).await {
            Ok(_) => Outcome::enforced_with("sent desktop notification"),
            Err(err) => Outcome::failed(err.to_string()),
        }
    }

    async fn apply_block(
        &self,
        directive: &Directive,
        app: &str,
        title: Option<&str>,
        close: bool,
    ) -> Outcome {
        if !can_close_windows(&self.backend, &self.probe) {
            return match &self.backend {
                BackendKind::UnsupportedWayland { desktop } => {
                    Outcome::unsupported(desktop.reason())
                }
                BackendKind::Wlroots { .. } => Outcome::unsupported(
                    "compositor does not advertise zwlr_foreign_toplevel_manager_v1 \
                     (ext_foreign_toplevel_list_v1 is read-only)",
                ),
                _ => Outcome::unsupported("no supported display backend available for blocking"),
            };
        }

        let (summary, body) = notify::format_block_notification(
            directive.rule_label(),
            app,
            directive.until,
            mast_platform::now_ms(),
        );

        if let Some(log) = &self.dry_run {
            let cmd = match &self.backend {
                BackendKind::Hyprland { .. } => {
                    format!("dispatch hl.dsp.window.close (match class={app})")
                }
                BackendKind::Wlroots { .. } => {
                    format!("zwlr_foreign_toplevel_handle_v1.close (match app_id={app})")
                }
                BackendKind::X11 { .. } => {
                    format!("_NET_CLOSE_WINDOW (match WM_CLASS={app})")
                }
                _ => "unsupported".into(),
            };
            log.push(DryRunAction::CloseWindow {
                backend: self.backend.name().into(),
                app: app.to_owned(),
                title: title.map(str::to_owned),
                command: cmd,
                escalate_kill: close,
            });
            let mut detail = format!("dry-run block for {app} (close={close})");
            if let Some(note) = self.notice(directive, app, summary, body).await {
                detail.push_str("; ");
                detail.push_str(&note);
            }
            return Outcome::enforced_with(detail);
        }

        let result = match &self.backend {
            BackendKind::Hyprland {
                instance_signature,
                runtime_dir,
            } => {
                let client = HyprlandClient::new(runtime_dir.clone(), instance_signature.clone());
                block_hyprland(&client, app, title, close).await
            }
            BackendKind::Wlroots { .. } => block_wlroots(app, title, close).await,
            BackendKind::X11 { display } => block_x11(display, app, title, close).await,
            _ => unreachable!("checked by can_close_windows"),
        };

        // Tell the person why the window went away, once the close is done.
        let notif_note = self.notice(directive, app, summary, body).await;

        match result {
            Ok(mut detail) => {
                if let Some(note) = notif_note {
                    detail.push_str("; ");
                    detail.push_str(&note);
                }
                Outcome::enforced_with(detail)
            }
            Err(err) => Outcome::failed(err.to_string()),
        }
    }

    async fn apply_screen_off(&self, off: bool) -> Outcome {
        match &self.backend {
            BackendKind::Hyprland {
                instance_signature,
                runtime_dir,
            } => {
                let cmd = hyprland::dpms_command(off);
                if let Some(log) = &self.dry_run {
                    log.push(DryRunAction::SetDpms {
                        backend: "hyprland".into(),
                        command: cmd.into(),
                        off,
                    });
                    return Outcome::enforced_with(format!("dry-run {cmd}"));
                }
                let client = HyprlandClient::new(runtime_dir.clone(), instance_signature.clone());
                match client.set_dpms(off).await {
                    Ok(()) => Outcome::enforced_with(cmd),
                    Err(err) => Outcome::failed(err.to_string()),
                }
            }
            BackendKind::Wlroots { .. } => {
                if !self.probe.wayland.wlr_output_power {
                    return Outcome::unsupported(
                        "compositor does not advertise zwlr_output_power_manager_v1 for DPMS",
                    );
                }
                let cmd = if off {
                    "zwlr_output_power_v1.set_mode(Off)"
                } else {
                    "zwlr_output_power_v1.set_mode(On)"
                };
                if let Some(log) = &self.dry_run {
                    log.push(DryRunAction::SetDpms {
                        backend: "wlroots".into(),
                        command: cmd.into(),
                        off,
                    });
                    return Outcome::enforced_with(format!("dry-run {cmd}"));
                }
                match tokio::task::spawn_blocking(move || wlroots::set_dpms(off)).await {
                    Ok(Ok(outputs)) => {
                        Outcome::enforced_with(format!("{cmd} on {outputs} output(s)"))
                    }
                    Ok(Err(err)) => Outcome::failed(err.to_string()),
                    Err(err) => Outcome::failed(format!("dpms task failed: {err}")),
                }
            }
            BackendKind::X11 { display } => {
                let cmd = if off {
                    "DPMSForceLevel(Off)"
                } else {
                    "DPMSForceLevel(On)"
                };
                if let Some(log) = &self.dry_run {
                    log.push(DryRunAction::SetDpms {
                        backend: "x11".into(),
                        command: cmd.into(),
                        off,
                    });
                    return Outcome::enforced_with(format!("dry-run {cmd}"));
                }
                let display = display.clone();
                match tokio::task::spawn_blocking(move || x11::set_dpms(&display, off)).await {
                    Ok(Ok(())) => Outcome::enforced_with(cmd),
                    Ok(Err(PlatformError::Unavailable(msg))) => Outcome::unsupported(msg),
                    Ok(Err(err)) => Outcome::failed(err.to_string()),
                    Err(err) => Outcome::failed(format!("dpms task failed: {err}")),
                }
            }
            BackendKind::UnsupportedWayland { desktop } => Outcome::unsupported(format!(
                "DPMS control is not exposed by {}",
                desktop.display_name()
            )),
            BackendKind::None => Outcome::unsupported("no display server detected for DPMS"),
        }
    }

    async fn apply_grayscale(&self, enabled: bool) -> Outcome {
        match &self.backend {
            BackendKind::Hyprland {
                instance_signature,
                runtime_dir,
            } => {
                let path = hyprland::grayscale_shader_path(runtime_dir);
                let cmd = if enabled {
                    hyprland::grayscale_shader_command(Some(&path))
                } else {
                    hyprland::grayscale_shader_command(None)
                };
                if let Some(log) = &self.dry_run {
                    log.push(DryRunAction::SetGrayscale {
                        backend: "hyprland".into(),
                        command: cmd.clone(),
                        enabled,
                    });
                    return Outcome::enforced_with(format!("dry-run {cmd}"));
                }
                let client = HyprlandClient::new(runtime_dir.clone(), instance_signature.clone());
                match client.set_grayscale(enabled).await {
                    Ok(()) => Outcome::enforced_with(cmd),
                    Err(err) => Outcome::failed(err.to_string()),
                }
            }
            other => Outcome::unsupported(format!(
                "grayscale screen shader is only supported on Hyprland (backend: {})",
                other.name()
            )),
        }
    }

    async fn apply_lock_out(&self, active: bool, allow: &[Matcher], screen_off: bool) -> Outcome {
        if !active {
            self.stop_lockout_loop();
            if let Some(log) = &self.dry_run {
                log.push(DryRunAction::StopLockOut);
            }
            return Outcome::enforced_with("lockout lifted");
        }

        if !can_close_windows(&self.backend, &self.probe) {
            return Outcome::unsupported(format!(
                "lock_out requires window closing, which is unsupported on backend {}",
                self.backend.name()
            ));
        }
        if !self.probe.logind_available {
            return Outcome::unsupported(
                "lock_out requires systemd-logind D-Bus session locking, which is unavailable",
            );
        }

        self.stop_lockout_loop();

        if let Some(log) = &self.dry_run {
            log.push(DryRunAction::StartLockOut {
                allow: allow.to_vec(),
                screen_off,
            });
            log.push(DryRunAction::LockSession);
            if screen_off {
                let _ = self.apply_screen_off(true).await;
            }
            return Outcome::enforced_with("dry-run lockout active");
        }

        let sweep_closed = sweep_disallowed_windows(&self.backend, allow).await;
        let (stop_tx, mut stop_rx) = watch::channel(false);
        if let Ok(mut guard) = self.lockout_stop.lock() {
            *guard = Some(stop_tx);
        }

        let backend_clone = self.backend.clone();
        let allow_clone = allow.to_vec();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(LOCKOUT_SWEEP_INTERVAL);
            loop {
                tokio::select! {
                    biased;
                    _ = stop_rx.changed() => {
                        if *stop_rx.borrow() {
                            break;
                        }
                    }
                    _ = interval.tick() => {
                        let _ = sweep_disallowed_windows(&backend_clone, &allow_clone).await;
                    }
                }
            }
        });

        if let Err(err) = idle_lock::lock_session().await {
            return Outcome::failed(format!("failed to lock session via logind: {err}"));
        }

        let mut detail = format!(
            "locked session via logind; initial sweep closed {} window(s)",
            sweep_closed.unwrap_or(0)
        );
        if screen_off {
            match self.apply_screen_off(true).await {
                Outcome::Enforced { .. } => detail.push_str("; screen turned off"),
                Outcome::Unsupported { reason } => {
                    detail.push_str(&format!("; screen_off unsupported: {reason}"));
                }
                Outcome::Failed { reason } => {
                    detail.push_str(&format!("; screen_off failed: {reason}"));
                }
            }
        }

        Outcome::enforced_with(detail)
    }
}

impl Drop for LinuxEnforcer {
    fn drop(&mut self) {
        self.stop_lockout_loop();
    }
}

async fn block_hyprland(
    client: &HyprlandClient,
    app: &str,
    title: Option<&str>,
    close: bool,
) -> Result<String, PlatformError> {
    let windows = client.clients().await?;
    let targets: Vec<_> = windows
        .into_iter()
        .filter(|w| matches_window(&w.class, &w.title, app, title))
        .collect();

    if targets.is_empty() {
        return Ok(format!("no open Hyprland window matched app={app}"));
    }

    let mut closed_count = 0usize;
    let mut killed_pids = Vec::new();

    for win in &targets {
        client.close_window(&win.address).await?;
        closed_count += 1;
    }

    if close {
        for win in &targets {
            if let Some(pid) = win.pid_u32() {
                if !killed_pids.contains(&pid) {
                    let _ = process::terminate_pid(pid, KILL_GRACE).await;
                    killed_pids.push(pid);
                }
            }
        }
    } else {
        tokio::time::sleep(CLOSE_GRACE).await;
        if let Ok(remaining) = client.clients().await {
            for win in &targets {
                let still_open = remaining.iter().any(|r| r.address == win.address);
                if still_open {
                    if let Some(pid) = win.pid_u32() {
                        if !killed_pids.contains(&pid) {
                            let _ = process::terminate_pid(pid, KILL_GRACE).await;
                            killed_pids.push(pid);
                        }
                    }
                }
            }
        }
    }

    if killed_pids.is_empty() {
        Ok(format!(
            "closed {closed_count} Hyprland window(s) for {app}"
        ))
    } else {
        Ok(format!(
            "closed {closed_count} Hyprland window(s) and signaled {} pid(s) for {app}",
            killed_pids.len()
        ))
    }
}

async fn block_wlroots(
    app: &str,
    title: Option<&str>,
    close: bool,
) -> Result<String, PlatformError> {
    let app_owned = app.to_owned();
    let title_owned = title.map(str::to_owned);
    let closed = tokio::task::spawn_blocking(move || {
        wlroots::close_matching_windows(&app_owned, title_owned.as_deref())
    })
    .await
    .map_err(|e| PlatformError::Backend(format!("wlroots close task failed: {e}")))??;

    if closed == 0 {
        return Ok(format!("no open wlroots window matched app={app}"));
    }
    if close {
        Ok(format!(
            "sent close to {closed} wlroots window(s) for {app} \
             (wlroots foreign-toplevel does not expose PIDs for kill escalation)"
        ))
    } else {
        Ok(format!(
            "sent close to {closed} wlroots window(s) for {app}"
        ))
    }
}

async fn block_x11(
    display: &str,
    app: &str,
    title: Option<&str>,
    close: bool,
) -> Result<String, PlatformError> {
    let disp = display.to_owned();
    let windows = tokio::task::spawn_blocking(move || x11::list_windows(&disp))
        .await
        .map_err(|e| PlatformError::Backend(format!("X11 list task failed: {e}")))??;

    let targets: Vec<_> = windows
        .into_iter()
        .filter(|w| matches_window(&w.app, &w.title, app, title))
        .collect();

    if targets.is_empty() {
        return Ok(format!("no open X11 window matched app={app}"));
    }

    for win in &targets {
        let disp = display.to_owned();
        let id = win.id;
        tokio::task::spawn_blocking(move || x11::send_close_window(&disp, id))
            .await
            .map_err(|e| PlatformError::Backend(format!("X11 close task failed: {e}")))??;
    }

    let mut killed_pids = Vec::new();
    if close {
        for win in &targets {
            if let Some(pid) = win.pid {
                if !killed_pids.contains(&pid) {
                    let _ = process::terminate_pid(pid, KILL_GRACE).await;
                    killed_pids.push(pid);
                }
            }
        }
    } else {
        tokio::time::sleep(CLOSE_GRACE).await;
        let disp = display.to_owned();
        if let Ok(Ok(remaining)) =
            tokio::task::spawn_blocking(move || x11::list_windows(&disp)).await
        {
            for win in &targets {
                if remaining.iter().any(|r| r.id == win.id) {
                    if let Some(pid) = win.pid {
                        if !killed_pids.contains(&pid) {
                            let _ = process::terminate_pid(pid, KILL_GRACE).await;
                            killed_pids.push(pid);
                        }
                    }
                }
            }
        }
    }

    if killed_pids.is_empty() {
        Ok(format!("closed {} X11 window(s) for {app}", targets.len()))
    } else {
        Ok(format!(
            "closed {} X11 window(s) and signaled {} pid(s) for {app}",
            targets.len(),
            killed_pids.len()
        ))
    }
}

async fn sweep_disallowed_windows(
    backend: &BackendKind,
    allow: &[Matcher],
) -> Result<usize, PlatformError> {
    match backend {
        BackendKind::Hyprland {
            instance_signature,
            runtime_dir,
        } => {
            let client = HyprlandClient::new(runtime_dir.clone(), instance_signature.clone());
            let windows = client.clients().await?;
            let mut count = 0usize;
            for win in windows {
                if !is_allowlisted(&win.class, allow) {
                    let _ = client.close_window(&win.address).await;
                    count += 1;
                }
            }
            Ok(count)
        }
        BackendKind::Wlroots { .. } => {
            let allow_owned = allow.to_vec();
            tokio::task::spawn_blocking(move || {
                wlroots::close_where(|app, _| !is_allowlisted(app, &allow_owned))
            })
            .await
            .map_err(|e| PlatformError::Backend(format!("wlroots sweep failed: {e}")))?
        }
        BackendKind::X11 { display } => {
            let disp = display.clone();
            let allow_owned = allow.to_vec();
            tokio::task::spawn_blocking(move || {
                let windows = x11::list_windows(&disp)?;
                let mut count = 0usize;
                for win in windows {
                    if !is_allowlisted(&win.app, &allow_owned) {
                        let _ = x11::send_close_window(&disp, win.id);
                        count += 1;
                    }
                }
                Ok(count)
            })
            .await
            .map_err(|e| PlatformError::Backend(format!("X11 sweep failed: {e}")))?
        }
        _ => Ok(0),
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use mast_model::RuleId;

    use super::*;
    use crate::detect::{UnsupportedDesktop, WaylandProtocols};

    fn rule_id() -> RuleId {
        RuleId::parse("r_abcdefghijklmnopqrstuvwxyz").unwrap()
    }

    fn hypr_backend() -> BackendKind {
        BackendKind::Hyprland {
            instance_signature: "test_sig".into(),
            runtime_dir: PathBuf::from("/run/user/1000"),
        }
    }

    fn full_probe() -> SessionProbe {
        SessionProbe {
            wayland: WaylandProtocols {
                wlr_foreign_toplevel: true,
                ext_foreign_toplevel_list: true,
                ext_idle_notify: true,
                wlr_output_power: true,
            },
            logind_available: true,
            notifications_available: true,
        }
    }

    #[test]
    fn allowlist_matches_exact_app_only() {
        let allow = vec![
            Matcher::App("org.gnome.Calculator".into()),
            Matcher::Category("utilities".into()),
        ];
        assert!(is_allowlisted("org.gnome.Calculator", &allow));
        assert!(!is_allowlisted("firefox", &allow));
        assert!(!is_allowlisted("utilities", &allow));
    }

    #[test]
    fn window_matching_checks_app_and_optional_title() {
        assert!(matches_window("foot", "shell", "foot", None));
        assert!(matches_window(
            "foot",
            "mast-test",
            "foot",
            Some("mast-test")
        ));
        assert!(!matches_window("foot", "other", "foot", Some("mast-test")));
        assert!(!matches_window(
            "alacritty",
            "mast-test",
            "foot",
            Some("mast-test")
        ));
    }

    #[tokio::test]
    async fn dry_run_hyprland_enforces_block_lockout_screen_off_grayscale_inform() {
        let log = DryRunLog::new();
        let enforcer = LinuxEnforcer::new_dry_run(hypr_backend(), full_probe(), log.clone());

        let block = Directive::app(rule_id(), "firefox", Action::Block { close: true })
            .with_rule_name("Video limit")
            .with_title("YouTube");
        assert!(enforcer.apply_directive(&block).await.is_enforced());

        let grayscale_on = Directive::device(rule_id(), DeviceState::Grayscale(true));
        assert!(enforcer.apply_directive(&grayscale_on).await.is_enforced());

        let grayscale_off = Directive::device(rule_id(), DeviceState::Grayscale(false));
        assert!(enforcer.apply_directive(&grayscale_off).await.is_enforced());

        let screen_off = Directive::device(rule_id(), DeviceState::ScreenOff(true));
        assert!(enforcer.apply_directive(&screen_off).await.is_enforced());

        let lockout = Directive::device(
            rule_id(),
            DeviceState::LockOut {
                active: true,
                allow: vec![Matcher::App("dialer".into())],
                screen_off: true,
            },
        );
        assert!(enforcer.apply_directive(&lockout).await.is_enforced());

        let unlock = Directive::device(
            rule_id(),
            DeviceState::LockOut {
                active: false,
                allow: vec![],
                screen_off: false,
            },
        );
        assert!(enforcer.apply_directive(&unlock).await.is_enforced());

        let recorded = log.snapshot();
        assert!(recorded.iter().any(|a| matches!(
            a,
            DryRunAction::CloseWindow { app, title: Some(t), escalate_kill: true, .. }
                if app == "firefox" && t == "YouTube"
        )));
        assert!(recorded.iter().any(|a| matches!(
            a,
            DryRunAction::Notify { summary, body }
                if summary == "firefox is blocked" && body.contains("\"Video limit\"")
        )));
        assert!(recorded.iter().any(|a| matches!(
            a,
            DryRunAction::SetGrayscale { enabled: true, command, .. }
                if command == "eval hl.config({ decoration = { screen_shader = '/run/user/1000/mast/grayscale.glsl' } })"
        )));
        assert!(recorded.iter().any(|a| matches!(
            a,
            DryRunAction::SetGrayscale { enabled: false, command, .. }
                if command == "eval hl.config({ decoration = { screen_shader = '' } })"
        )));
        assert!(recorded.iter().any(|a| matches!(
            a,
            DryRunAction::SetDpms { command, off: true, .. }
                if command == "dispatch hl.dsp.dpms({ action = 'off' })"
        )));
        assert!(recorded
            .iter()
            .any(|a| matches!(a, DryRunAction::LockSession)));
        assert!(recorded.iter().any(|a| matches!(
            a,
            DryRunAction::StartLockOut {
                screen_off: true,
                ..
            }
        )));
        assert!(recorded
            .iter()
            .any(|a| matches!(a, DryRunAction::StopLockOut)));
    }

    #[tokio::test]
    async fn a_reopened_app_is_closed_each_time_but_notified_once_a_minute() {
        let log = DryRunLog::new();
        let enforcer = LinuxEnforcer::new_dry_run(hypr_backend(), full_probe(), log.clone());
        let until = mast_platform::now_ms().plus(30 * mast_model::TimeMs::MINUTE);
        let block = Directive::app(rule_id(), "foot", Action::Block { close: false })
            .with_rule_name("No terminals")
            .with_until(Some(until));
        for _ in 0..3 {
            assert!(enforcer.apply_directive(&block).await.is_enforced());
        }
        let recorded = log.snapshot();
        let closes = recorded
            .iter()
            .filter(|a| matches!(a, DryRunAction::CloseWindow { .. }))
            .count();
        let notices: Vec<_> = recorded
            .iter()
            .filter_map(|a| match a {
                DryRunAction::Notify { body, .. } => Some(body.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(closes, 3);
        assert_eq!(notices.len(), 1, "{notices:?}");
        assert!(notices[0].contains("No terminals") && notices[0].contains("until "));
    }

    #[tokio::test]
    async fn reports_unsupported_actions_honestly() {
        let log = DryRunLog::new();
        let enforcer = LinuxEnforcer::new_dry_run(hypr_backend(), full_probe(), log);

        for action in [
            Action::Wait { seconds: 10 },
            Action::Intent,
            Action::Task {
                kind: "math".into(),
            },
            Action::HideSection,
            Action::HoldNotifications,
            Action::SlowNetwork { kbps: 64 },
        ] {
            let dir = Directive::app(rule_id(), "firefox", action);
            assert!(
                matches!(
                    enforcer.apply_directive(&dir).await,
                    Outcome::Unsupported { .. }
                ),
                "expected Unsupported for {}",
                dir.action_name()
            );
        }
    }

    #[tokio::test]
    async fn gnome_wayland_reports_block_lockout_grayscale_dpms_unsupported() {
        let log = DryRunLog::new();
        let enforcer = LinuxEnforcer::new_dry_run(
            BackendKind::UnsupportedWayland {
                desktop: UnsupportedDesktop::Gnome,
            },
            SessionProbe {
                wayland: WaylandProtocols::default(),
                logind_available: true,
                notifications_available: true,
            },
            log,
        );

        let block = Directive::app(rule_id(), "firefox", Action::Block { close: false });
        assert!(matches!(
            enforcer.apply_directive(&block).await,
            Outcome::Unsupported { .. }
        ));

        let lockout = Directive::device(
            rule_id(),
            DeviceState::LockOut {
                active: true,
                allow: vec![],
                screen_off: false,
            },
        );
        assert!(matches!(
            enforcer.apply_directive(&lockout).await,
            Outcome::Unsupported { .. }
        ));

        let gray = Directive::device(rule_id(), DeviceState::Grayscale(true));
        assert!(matches!(
            enforcer.apply_directive(&gray).await,
            Outcome::Unsupported { .. }
        ));

        let inform = Directive::app(rule_id(), "firefox", Action::Inform);
        assert!(enforcer.apply_directive(&inform).await.is_enforced());
    }

    #[tokio::test]
    async fn wlroots_and_x11_dry_run_behave_honestly() {
        let log = DryRunLog::new();
        let wlroots_ro = LinuxEnforcer::new_dry_run(
            BackendKind::Wlroots {
                wayland_display: "wayland-0".into(),
            },
            SessionProbe {
                wayland: WaylandProtocols {
                    wlr_foreign_toplevel: false,
                    ext_foreign_toplevel_list: true,
                    ext_idle_notify: true,
                    wlr_output_power: false,
                },
                logind_available: true,
                notifications_available: false,
            },
            log.clone(),
        );
        assert!(matches!(
            wlroots_ro
                .apply_directive(&Directive::app(
                    rule_id(),
                    "firefox",
                    Action::Block { close: false }
                ))
                .await,
            Outcome::Unsupported { .. }
        ));
        assert!(matches!(
            wlroots_ro
                .apply_directive(&Directive::device(rule_id(), DeviceState::ScreenOff(true)))
                .await,
            Outcome::Unsupported { .. }
        ));
        assert!(matches!(
            wlroots_ro
                .apply_directive(&Directive::app(rule_id(), "firefox", Action::Inform))
                .await,
            Outcome::Unsupported { .. }
        ));

        let x11_log = DryRunLog::new();
        let x11_enforcer = LinuxEnforcer::new_dry_run(
            BackendKind::X11 {
                display: ":0".into(),
            },
            SessionProbe {
                wayland: WaylandProtocols::default(),
                logind_available: true,
                notifications_available: true,
            },
            x11_log.clone(),
        );
        assert!(x11_enforcer
            .apply_directive(&Directive::app(
                rule_id(),
                "Firefox",
                Action::Block { close: true }
            ))
            .await
            .is_enforced());
        assert!(x11_enforcer
            .apply_directive(&Directive::device(rule_id(), DeviceState::ScreenOff(true)))
            .await
            .is_enforced());
        assert!(matches!(
            x11_enforcer
                .apply_directive(&Directive::device(rule_id(), DeviceState::Grayscale(true)))
                .await,
            Outcome::Unsupported { .. }
        ));
        let recorded = x11_log.snapshot();
        assert!(recorded.iter().any(|a| matches!(
            a,
            DryRunAction::SetDpms { backend, command, off: true }
                if backend == "x11" && command == "DPMSForceLevel(Off)"
        )));
    }
}
