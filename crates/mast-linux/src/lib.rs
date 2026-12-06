//! Linux implementation of `mast-platform`.
//!
//! Selects the desktop backend at runtime:
//! - Hyprland IPC (`.socket.sock` / `.socket2.sock`)
//! - wlroots Wayland compositors (`zwlr_foreign_toplevel_manager_v1`, `zwlr_output_power_manager_v1`)
//! - X11 EWMH (`_NET_ACTIVE_WINDOW`, `WM_CLASS`, `_NET_WM_NAME`, `_NET_CLOSE_WINDOW`, DPMS)
//! - Honest capability reporting for GNOME and KDE on Wayland where foreground tracking is unavailable
//! - Idle and lock state via Wayland `ext-idle-notify-v1` and systemd-logind D-Bus

pub mod detect;
pub mod enforcer;
mod fd_wait;
pub mod hyprland;
pub mod idle_lock;
pub mod notify;
pub mod process;
pub mod wlroots;
pub mod x11;

use mast_model::{Action, Capabilities};
use mast_platform::{
    observe_signal, BoxFuture, Directive, Enforcer, ObservationStream, Observer, Outcome, Platform,
    PlatformError,
};
use tokio::sync::{mpsc, watch};

pub use detect::{BackendKind, EnvSnapshot, SessionProbe, UnsupportedDesktop, WaylandProtocols};
pub use enforcer::{DryRunAction, DryRunLog, LinuxEnforcer};
use hyprland::HyprlandClient;

const OBSERVATION_BUFFER: usize = 64;

/// Computes honest [`Capabilities`] matching what `backend` and `probe` actually support.
pub fn compute_capabilities(backend: &BackendKind, probe: &SessionProbe) -> Capabilities {
    let mut observe = Vec::new();

    let can_observe_foreground = match backend {
        BackendKind::Hyprland { .. } | BackendKind::X11 { .. } => true,
        BackendKind::Wlroots { .. } => probe.wayland.wlr_foreign_toplevel,
        BackendKind::UnsupportedWayland { .. } | BackendKind::None => false,
    };
    if can_observe_foreground {
        observe.push(observe_signal::FOREGROUND.to_owned());
    }
    if probe.wayland.ext_idle_notify || probe.logind_available {
        observe.push(observe_signal::IDLE.to_owned());
    }
    if probe.logind_available {
        observe.push(observe_signal::SESSION.to_owned());
    }

    let mut enforce = Vec::new();
    if probe.notifications_available {
        enforce.push(Action::Inform.name().to_owned());
    }
    let can_block = enforcer::can_close_windows(backend, probe);
    if can_block {
        enforce.push(Action::Block { close: false }.name().to_owned());
    }
    if can_block && probe.logind_available {
        enforce.push(
            Action::LockOut {
                allow: Vec::new(),
                screen_off: false,
            }
            .name()
            .to_owned(),
        );
    }
    if matches!(backend, BackendKind::Hyprland { .. }) {
        enforce.push(Action::Grayscale.name().to_owned());
    }

    Capabilities {
        platform: "linux".to_owned(),
        observe,
        enforce,
    }
}

/// Linux implementation of [`Observer`], [`Enforcer`], and [`Platform`].
pub struct LinuxPlatform {
    backend: BackendKind,
    probe: SessionProbe,
    enforcer: LinuxEnforcer,
    idle_timeout_ms: u32,
}

impl LinuxPlatform {
    /// Detects the active Linux desktop backend and probes Wayland, logind, and notifications.
    pub async fn detect() -> Self {
        let env = EnvSnapshot::from_env();
        let backend = detect::detect_backend(&env);

        let wayland = if env.wayland_display.is_some() {
            tokio::task::spawn_blocking(wlroots::probe_protocols)
                .await
                .ok()
                .flatten()
                .unwrap_or_default()
        } else {
            WaylandProtocols::default()
        };

        let (logind_available, notifications_available) =
            tokio::join!(idle_lock::logind_is_available(), notify::is_available());

        let probe = SessionProbe {
            wayland,
            logind_available,
            notifications_available,
        };

        let enforcer = LinuxEnforcer::new(backend.clone(), probe);
        Self {
            backend,
            probe,
            enforcer,
            idle_timeout_ms: idle_lock::DEFAULT_IDLE_TIMEOUT_MS,
        }
    }

    /// Creates a dry-run [`LinuxPlatform`] that records enforcement actions instead of executing them.
    pub fn new_dry_run(backend: BackendKind, probe: SessionProbe) -> (Self, DryRunLog) {
        let log = DryRunLog::new();
        let enforcer = LinuxEnforcer::new_dry_run(backend.clone(), probe, log.clone());
        (
            Self {
                backend,
                probe,
                enforcer,
                idle_timeout_ms: idle_lock::DEFAULT_IDLE_TIMEOUT_MS,
            },
            log,
        )
    }

    /// Converts this detected platform into a dry-run instance sharing the same backend and probes.
    pub fn into_dry_run(self) -> (Self, DryRunLog) {
        Self::new_dry_run(self.backend, self.probe)
    }

    /// Sets the inactivity timeout (in milliseconds) used for Wayland `ext-idle-notify-v1`.
    pub fn with_idle_timeout_ms(mut self, timeout_ms: u32) -> Self {
        self.idle_timeout_ms = timeout_ms.max(1_000);
        self
    }

    pub fn backend(&self) -> &BackendKind {
        &self.backend
    }

    pub fn session_probe(&self) -> SessionProbe {
        self.probe
    }

    /// Human-readable description of the chosen backend and any limitations.
    pub fn backend_summary(&self) -> String {
        match &self.backend {
            BackendKind::Hyprland { .. } => "Hyprland IPC".to_owned(),
            BackendKind::Wlroots { .. } => {
                if self.probe.wayland.wlr_foreign_toplevel {
                    "wlroots Wayland (zwlr_foreign_toplevel_manager_v1)".to_owned()
                } else if self.probe.wayland.ext_foreign_toplevel_list {
                    "Wayland (ext_foreign_toplevel_list_v1 only: no focus state or close)"
                        .to_owned()
                } else {
                    "Wayland (no foreign-toplevel protocol advertised)".to_owned()
                }
            }
            BackendKind::X11 { display } => format!("X11 EWMH ({display})"),
            BackendKind::UnsupportedWayland { desktop } => {
                format!("{} ({})", desktop.display_name(), desktop.reason())
            }
            BackendKind::None => "none (no Wayland or X11 display detected)".to_owned(),
        }
    }
}

impl Observer for LinuxPlatform {
    fn start(&self) -> BoxFuture<'_, Result<ObservationStream, PlatformError>> {
        Box::pin(async move {
            let (tx, rx) = mpsc::channel(OBSERVATION_BUFFER);
            let (stop_tx, stop_rx) = watch::channel(false);

            let mut started_any = false;
            let mut last_error: Option<PlatformError> = None;

            // 1. Foreground window observer.
            match &self.backend {
                BackendKind::Hyprland {
                    instance_signature,
                    runtime_dir,
                } => {
                    let client =
                        HyprlandClient::new(runtime_dir.clone(), instance_signature.clone());
                    match hyprland::spawn_observer(client, tx.clone(), stop_rx.clone()).await {
                        Ok(()) => started_any = true,
                        Err(err) => last_error = Some(err),
                    }
                }
                BackendKind::Wlroots { .. } => {
                    if self.probe.wayland.wlr_foreign_toplevel {
                        match wlroots::spawn_observer(tx.clone(), stop_rx.clone()).await {
                            Ok(()) => started_any = true,
                            Err(err) => last_error = Some(err),
                        }
                    }
                }
                BackendKind::X11 { display } => {
                    match x11::spawn_observer(display.clone(), tx.clone(), stop_rx.clone()).await {
                        Ok(()) => started_any = true,
                        Err(err) => last_error = Some(err),
                    }
                }
                BackendKind::UnsupportedWayland { .. } | BackendKind::None => {}
            }

            // 2. Wayland ext-idle-notify-v1 observer (when advertised).
            let mut wayland_idle_started = false;
            if self.probe.wayland.ext_idle_notify {
                match idle_lock::spawn_wayland_idle_observer(
                    self.idle_timeout_ms,
                    tx.clone(),
                    stop_rx.clone(),
                )
                .await
                {
                    Ok(()) => {
                        wayland_idle_started = true;
                        started_any = true;
                    }
                    Err(err) => last_error = Some(err),
                }
            }

            // 3. systemd-logind D-Bus observer (lock state, plus idle fallback).
            if self.probe.logind_available {
                let watch_idle_fallback = !wayland_idle_started;
                match idle_lock::spawn_logind_observer(
                    watch_idle_fallback,
                    tx.clone(),
                    stop_rx.clone(),
                )
                .await
                {
                    Ok(()) => started_any = true,
                    Err(err) => last_error = Some(err),
                }
            }

            if !started_any {
                return Err(last_error.unwrap_or_else(|| {
                    PlatformError::Unavailable(format!(
                        "no Linux observation source available ({})",
                        self.backend_summary()
                    ))
                }));
            }

            Ok(ObservationStream::new(rx, stop_tx))
        })
    }
}

impl Enforcer for LinuxPlatform {
    fn apply<'a>(&'a self, directive: &'a Directive) -> BoxFuture<'a, Outcome> {
        Box::pin(async move { self.enforcer.apply_directive(directive).await })
    }
}

impl Platform for LinuxPlatform {
    fn capabilities(&self) -> Capabilities {
        compute_capabilities(&self.backend, &self.probe)
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    #[test]
    fn capabilities_match_hyprland_backend() {
        let caps = compute_capabilities(
            &BackendKind::Hyprland {
                instance_signature: "sig".into(),
                runtime_dir: PathBuf::from("/run/user/1000"),
            },
            &SessionProbe {
                wayland: WaylandProtocols {
                    ext_idle_notify: true,
                    ..WaylandProtocols::default()
                },
                logind_available: true,
                notifications_available: true,
            },
        );
        assert_eq!(caps.platform, "linux");
        assert!(caps.observe.contains(&"foreground".to_owned()));
        assert!(caps.observe.contains(&"idle".to_owned()));
        assert!(caps.observe.contains(&"session".to_owned()));
        assert!(!caps.observe.contains(&"notification".to_owned()));

        assert!(caps.enforce.contains(&"inform".to_owned()));
        assert!(caps.enforce.contains(&"block".to_owned()));
        assert!(caps.enforce.contains(&"lock_out".to_owned()));
        assert!(caps.enforce.contains(&"grayscale".to_owned()));
        assert!(!caps.enforce.contains(&"wait".to_owned()));
        assert!(!caps.enforce.contains(&"slow_network".to_owned()));
    }

    #[test]
    fn capabilities_are_honest_for_gnome_wayland() {
        let caps = compute_capabilities(
            &BackendKind::UnsupportedWayland {
                desktop: UnsupportedDesktop::Gnome,
            },
            &SessionProbe {
                wayland: WaylandProtocols::default(),
                logind_available: true,
                notifications_available: true,
            },
        );
        assert!(!caps.observe.contains(&"foreground".to_owned()));
        assert!(caps.observe.contains(&"idle".to_owned()));
        assert!(caps.observe.contains(&"session".to_owned()));
        assert_eq!(caps.enforce, vec!["inform".to_owned()]);
    }

    #[test]
    fn capabilities_are_honest_for_ext_foreign_toplevel_list_only() {
        let caps = compute_capabilities(
            &BackendKind::Wlroots {
                wayland_display: "wayland-0".into(),
            },
            &SessionProbe {
                wayland: WaylandProtocols {
                    wlr_foreign_toplevel: false,
                    ext_foreign_toplevel_list: true,
                    ext_idle_notify: true,
                    wlr_output_power: false,
                },
                logind_available: false,
                notifications_available: false,
            },
        );
        assert!(!caps.observe.contains(&"foreground".to_owned()));
        assert_eq!(caps.observe, vec!["idle".to_owned()]);
        assert!(caps.enforce.is_empty());
    }

    #[test]
    fn capabilities_are_honest_for_x11() {
        let caps = compute_capabilities(
            &BackendKind::X11 {
                display: ":0".into(),
            },
            &SessionProbe {
                wayland: WaylandProtocols::default(),
                logind_available: true,
                notifications_available: true,
            },
        );
        assert!(caps.observe.contains(&"foreground".to_owned()));
        assert!(caps.observe.contains(&"idle".to_owned()));
        assert!(caps.observe.contains(&"session".to_owned()));
        assert!(caps.enforce.contains(&"block".to_owned()));
        assert!(caps.enforce.contains(&"lock_out".to_owned()));
        assert!(!caps.enforce.contains(&"grayscale".to_owned()));
    }
}
