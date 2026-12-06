//! Linux implementation of `mast-platform`.
//!
//! Selects the desktop backend at runtime:
//! - Hyprland IPC (`.socket.sock` / `.socket2.sock`, with signature rediscovery on restart)
//! - wlroots Wayland compositors (`zwlr_foreign_toplevel_manager_v1`, `zwlr_output_power_manager_v1`)
//! - KDE Plasma on Wayland and X11 via KWin scripting over D-Bus (`org.kde.KWin`)
//! - GNOME on Wayland via the Mast GNOME Shell extension (`mast@mast.dev` -> `dev.mast.GnomeShell`)
//! - X11 EWMH (`_NET_ACTIVE_WINDOW`, `WM_CLASS`, `_NET_WM_NAME`, `_NET_CLOSE_WINDOW`, `MIT-SCREEN-SAVER`, DPMS)
//! - Idle and lock state via Wayland `ext-idle-notify-v1`, X11 `MIT-SCREEN-SAVER`,
//!   `org.gnome.Mutter.IdleMonitor`, `systemd-logind`, and session D-Bus ScreenSaver services

pub mod detect;
pub mod enforcer;
mod fd_wait;
pub mod gnome;
pub mod hyprland;
pub mod identity;
pub mod idle_lock;
pub mod kde;
pub mod notify;
pub mod process;
pub mod wlroots;
pub mod x11;

use std::sync::{Arc, RwLock};

use mast_model::{Action, Capabilities};
use mast_platform::{
    observe_signal, BoxFuture, CapabilityGap, Directive, Enforcer, ObservationStream, Observer,
    Outcome, Platform, PlatformError,
};
use tokio::sync::{mpsc, watch};

pub use detect::{
    BackendKind, EnvSnapshot, GnomeExtensionState, KdeSession, SessionProbe, WaylandProtocols,
};
pub use enforcer::{DryRunAction, DryRunLog, LinuxEnforcer};
use hyprland::HyprlandClient;

const OBSERVATION_BUFFER: usize = 64;

/// Computes honest [`Capabilities`] matching what `backend` and `probe` actually support.
pub fn compute_capabilities(backend: &BackendKind, probe: &SessionProbe) -> Capabilities {
    let mut observe = Vec::new();

    let can_observe_foreground = match backend {
        BackendKind::Hyprland { .. } | BackendKind::X11 { .. } => true,
        BackendKind::Wlroots { .. } => probe.wayland.wlr_foreign_toplevel,
        BackendKind::Kde {
            session: KdeSession::Wayland { .. },
        } => probe.kwin_scripting_available,
        BackendKind::Kde {
            session: KdeSession::X11 { .. },
        } => true,
        BackendKind::Gnome { .. } => probe.gnome_extension == GnomeExtensionState::Active,
        BackendKind::None => false,
    };
    if can_observe_foreground {
        observe.push(observe_signal::FOREGROUND.to_owned());
    }
    if probe.wayland.ext_idle_notify
        || probe.x11_screensaver
        || probe.mutter_idle_available
        || probe.logind_available
    {
        observe.push(observe_signal::IDLE.to_owned());
    }
    if probe.logind_available || probe.screensaver_lock_available {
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
    if can_block && enforcer::can_lock_session(probe) {
        enforce.push(
            Action::LockOut {
                allow: Vec::new(),
                screen_off: false,
            }
            .name()
            .to_owned(),
        );
    }
    if enforcer::can_grayscale(backend, probe) {
        enforce.push(Action::Grayscale.name().to_owned());
    }

    Capabilities {
        platform: "linux".to_owned(),
        observe,
        enforce,
    }
}

/// Computes machine-readable capability gaps for silence policies and diagnostics.
pub fn compute_capability_gaps(backend: &BackendKind, probe: &SessionProbe) -> Vec<CapabilityGap> {
    let mut gaps = Vec::new();
    match backend {
        BackendKind::Gnome { .. } => match probe.gnome_extension {
            GnomeExtensionState::Active => {}
            GnomeExtensionState::NotInstalled => gaps.push(CapabilityGap {
                code: "gnome_extension_not_installed".into(),
                detail: gnome::extension_gap_reason(GnomeExtensionState::NotInstalled).into(),
            }),
            GnomeExtensionState::Disabled => gaps.push(CapabilityGap {
                code: "gnome_extension_disabled".into(),
                detail: gnome::extension_gap_reason(GnomeExtensionState::Disabled).into(),
            }),
            GnomeExtensionState::Unavailable => gaps.push(CapabilityGap {
                code: "gnome_extension_unavailable".into(),
                detail: gnome::extension_gap_reason(GnomeExtensionState::Unavailable).into(),
            }),
        },
        BackendKind::Kde {
            session: KdeSession::Wayland { .. },
        } if !probe.kwin_scripting_available => {
            gaps.push(CapabilityGap {
                code: "kwin_scripting_unavailable".into(),
                detail: "KWin D-Bus scripting interface (org.kde.KWin /Scripting) is unavailable"
                    .into(),
            });
        }
        BackendKind::Wlroots { .. } if !probe.wayland.wlr_foreign_toplevel => {
            gaps.push(CapabilityGap {
                code: "wayland_no_foreign_toplevel_management".into(),
                detail: if probe.wayland.ext_foreign_toplevel_list {
                    "compositor advertises only read-only ext_foreign_toplevel_list_v1 (no focus state or close)"
                        .into()
                } else {
                    "compositor does not advertise zwlr_foreign_toplevel_manager_v1".into()
                },
            });
        }
        BackendKind::None => {
            gaps.push(CapabilityGap {
                code: "no_graphical_session".into(),
                detail: "no Wayland or X11 display detected".into(),
            });
        }
        _ => {}
    }
    gaps
}

/// Linux implementation of [`Observer`], [`Enforcer`], and [`Platform`].
pub struct LinuxPlatform {
    backend: BackendKind,
    probe: SessionProbe,
    hyprland_client: Option<HyprlandClient>,
    gnome_state: Arc<RwLock<GnomeExtensionState>>,
    enforcer: LinuxEnforcer,
    idle_timeout_ms: u32,
}

impl LinuxPlatform {
    /// Detects the active Linux desktop backend and probes Wayland, X11, KWin,
    /// GNOME Shell, logind, screensaver, and notifications.
    pub async fn detect() -> Self {
        let env = EnvSnapshot::from_env_or_systemd();
        Self::detect_from_env(env).await
    }

    /// Detects and probes using an explicit [`EnvSnapshot`].
    pub async fn detect_from_env(env: EnvSnapshot) -> Self {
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

        let x11_display = backend.x11_display().map(str::to_owned);
        let (x11_screensaver, x11_dpms) = if let Some(disp) = x11_display {
            tokio::task::spawn_blocking(move || {
                (
                    x11::screensaver_available(&disp),
                    x11::dpms_available(&disp),
                )
            })
            .await
            .unwrap_or((false, false))
        } else {
            (false, false)
        };

        let probe_kwin = matches!(backend, BackendKind::Kde { .. });
        let probe_gnome = matches!(backend, BackendKind::Gnome { .. });

        let (
            logind_available,
            screensaver_lock_available,
            notifications_available,
            kwin_scripting_available,
            gnome_extension,
            mutter_idle_available,
        ) = tokio::join!(
            idle_lock::logind_is_available(),
            idle_lock::screensaver_lock_is_available(),
            notify::is_available(),
            async {
                if probe_kwin {
                    kde::is_available().await
                } else {
                    false
                }
            },
            async {
                if probe_gnome {
                    gnome::probe_extension_state().await
                } else {
                    GnomeExtensionState::Unavailable
                }
            },
            async {
                if probe_gnome {
                    idle_lock::mutter_idle_is_available().await
                } else {
                    false
                }
            },
        );

        let probe = SessionProbe {
            wayland,
            x11_screensaver,
            x11_dpms,
            kwin_scripting_available,
            gnome_extension,
            mutter_idle_available,
            screensaver_lock_available,
            logind_available,
            notifications_available,
        };

        let hyprland_client = match &backend {
            BackendKind::Hyprland {
                instance_signature,
                runtime_dir,
            } => Some(HyprlandClient::new(
                runtime_dir.clone(),
                instance_signature.clone(),
            )),
            _ => None,
        };
        let gnome_state = Arc::new(RwLock::new(probe.gnome_extension));
        let enforcer = LinuxEnforcer::with_shared(
            backend.clone(),
            probe,
            hyprland_client.clone(),
            gnome_state.clone(),
            None,
        );
        Self {
            backend,
            probe,
            hyprland_client,
            gnome_state,
            enforcer,
            idle_timeout_ms: idle_lock::DEFAULT_IDLE_TIMEOUT_MS,
        }
    }

    /// Creates a dry-run [`LinuxPlatform`] that records enforcement actions instead of executing them.
    pub fn new_dry_run(backend: BackendKind, probe: SessionProbe) -> (Self, DryRunLog) {
        let log = DryRunLog::new();
        let hyprland_client = match &backend {
            BackendKind::Hyprland {
                instance_signature,
                runtime_dir,
            } => Some(HyprlandClient::new(
                runtime_dir.clone(),
                instance_signature.clone(),
            )),
            _ => None,
        };
        let gnome_state = Arc::new(RwLock::new(probe.gnome_extension));
        let enforcer = LinuxEnforcer::with_shared(
            backend.clone(),
            probe,
            hyprland_client.clone(),
            gnome_state.clone(),
            Some(log.clone()),
        );
        (
            Self {
                backend,
                probe,
                hyprland_client,
                gnome_state,
                enforcer,
                idle_timeout_ms: idle_lock::DEFAULT_IDLE_TIMEOUT_MS,
            },
            log,
        )
    }

    /// Converts this detected platform into a dry-run instance sharing the same backend and probes.
    pub fn into_dry_run(self) -> (Self, DryRunLog) {
        let probe = self.session_probe();
        Self::new_dry_run(self.backend, probe)
    }

    /// Sets the inactivity timeout (in milliseconds) used for idle observers.
    pub fn with_idle_timeout_ms(mut self, timeout_ms: u32) -> Self {
        self.idle_timeout_ms = timeout_ms.max(1_000);
        self
    }

    pub fn backend(&self) -> &BackendKind {
        &self.backend
    }

    pub fn session_probe(&self) -> SessionProbe {
        let mut probe = self.probe;
        if let Ok(state) = self.gnome_state.read() {
            probe.gnome_extension = *state;
        }
        probe
    }

    /// Human-readable description of the chosen backend and any limitations.
    pub fn backend_summary(&self) -> String {
        let probe = self.session_probe();
        match &self.backend {
            BackendKind::Hyprland { .. } => "Hyprland IPC".to_owned(),
            BackendKind::Wlroots { .. } => {
                if probe.wayland.wlr_foreign_toplevel {
                    "wlroots Wayland (zwlr_foreign_toplevel_manager_v1)".to_owned()
                } else if probe.wayland.ext_foreign_toplevel_list {
                    "Wayland (ext_foreign_toplevel_list_v1 only: no focus state or close)"
                        .to_owned()
                } else {
                    "Wayland (no foreign-toplevel protocol advertised)".to_owned()
                }
            }
            BackendKind::Kde {
                session: KdeSession::Wayland { .. },
            } => {
                if probe.kwin_scripting_available {
                    "KDE Plasma Wayland (KWin scripting over D-Bus)".to_owned()
                } else {
                    "KDE Plasma Wayland (KWin scripting unavailable)".to_owned()
                }
            }
            BackendKind::Kde {
                session: KdeSession::X11 { display },
            } => {
                if probe.kwin_scripting_available {
                    format!("KDE Plasma X11 (KWin scripting over D-Bus, {display})")
                } else {
                    format!("KDE Plasma X11 (X11 EWMH fallback, {display})")
                }
            }
            BackendKind::Gnome { .. } => match probe.gnome_extension {
                GnomeExtensionState::Active => {
                    "GNOME on Wayland (extension mast@mast.dev active)".to_owned()
                }
                GnomeExtensionState::Disabled => {
                    "GNOME on Wayland (extension mast@mast.dev disabled)".to_owned()
                }
                GnomeExtensionState::NotInstalled => {
                    "GNOME on Wayland (extension mast@mast.dev not installed)".to_owned()
                }
                GnomeExtensionState::Unavailable => {
                    "GNOME on Wayland (extension mast@mast.dev unreachable)".to_owned()
                }
            },
            BackendKind::X11 { display } => format!("X11 EWMH ({display})"),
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
            let probe = self.session_probe();

            // 1. Foreground window observer (each backend recovers internally on restart).
            match &self.backend {
                BackendKind::Hyprland {
                    instance_signature,
                    runtime_dir,
                } => {
                    let client = self.hyprland_client.clone().unwrap_or_else(|| {
                        HyprlandClient::new(runtime_dir.clone(), instance_signature.clone())
                    });
                    match hyprland::spawn_observer(client, tx.clone(), stop_rx.clone()).await {
                        Ok(()) => started_any = true,
                        Err(err) => last_error = Some(err),
                    }
                }
                BackendKind::Wlroots { .. } => {
                    if probe.wayland.wlr_foreign_toplevel {
                        match wlroots::spawn_observer(tx.clone(), stop_rx.clone()).await {
                            Ok(()) => started_any = true,
                            Err(err) => last_error = Some(err),
                        }
                    }
                }
                BackendKind::Kde { session } => {
                    if probe.kwin_scripting_available {
                        match kde::spawn_observer(tx.clone(), stop_rx.clone()).await {
                            Ok(()) => started_any = true,
                            Err(err) => last_error = Some(err),
                        }
                    } else if let KdeSession::X11 { display } = session {
                        match x11::spawn_observer(display.clone(), tx.clone(), stop_rx.clone())
                            .await
                        {
                            Ok(()) => started_any = true,
                            Err(err) => last_error = Some(err),
                        }
                    } else {
                        // Start the KWin observer anyway so if KWin comes up shortly
                        // after Mast starts, it attaches automatically.
                        match kde::spawn_observer(tx.clone(), stop_rx.clone()).await {
                            Ok(()) => started_any = true,
                            Err(err) => last_error = Some(err),
                        }
                    }
                }
                BackendKind::Gnome { .. } => {
                    // Always spawn the GNOME extension observer so enabling/restarting
                    // `mast@mast.dev` is picked up automatically without restarting mastd.
                    match gnome::spawn_observer(
                        self.gnome_state.clone(),
                        tx.clone(),
                        stop_rx.clone(),
                    )
                    .await
                    {
                        Ok(()) => started_any = true,
                        Err(err) => last_error = Some(err),
                    }
                }
                BackendKind::X11 { display } => {
                    match x11::spawn_observer(display.clone(), tx.clone(), stop_rx.clone()).await {
                        Ok(()) => started_any = true,
                        Err(err) => last_error = Some(err),
                    }
                }
                BackendKind::None => {}
            }

            // 2. Idle observer: prefer Wayland ext-idle-notify-v1, then GNOME Mutter
            //    IdleMonitor, then X11 MIT-SCREEN-SAVER, else logind IdleHint.
            let mut dedicated_idle_started = false;
            if probe.wayland.ext_idle_notify {
                match idle_lock::spawn_wayland_idle_observer(
                    self.idle_timeout_ms,
                    tx.clone(),
                    stop_rx.clone(),
                )
                .await
                {
                    Ok(()) => {
                        dedicated_idle_started = true;
                        started_any = true;
                    }
                    Err(err) => last_error = Some(err),
                }
            } else if probe.mutter_idle_available {
                match idle_lock::spawn_mutter_idle_observer(
                    self.idle_timeout_ms,
                    tx.clone(),
                    stop_rx.clone(),
                )
                .await
                {
                    Ok(()) => {
                        dedicated_idle_started = true;
                        started_any = true;
                    }
                    Err(err) => last_error = Some(err),
                }
            } else if probe.x11_screensaver {
                if let Some(display) = self.backend.x11_display() {
                    match x11::spawn_idle_observer(
                        display.to_owned(),
                        self.idle_timeout_ms,
                        tx.clone(),
                        stop_rx.clone(),
                    )
                    .await
                    {
                        Ok(()) => {
                            dedicated_idle_started = true;
                            started_any = true;
                        }
                        Err(err) => last_error = Some(err),
                    }
                }
            }

            // 3. Session lock/unlock observer: systemd-logind and/or session D-Bus ScreenSaver.
            if probe.logind_available {
                let watch_idle_fallback = !dedicated_idle_started;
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
            } else if probe.screensaver_lock_available {
                match idle_lock::spawn_screensaver_lock_observer(tx.clone(), stop_rx.clone()).await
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
        compute_capabilities(&self.backend, &self.session_probe())
    }

    fn capability_gaps(&self) -> Vec<CapabilityGap> {
        compute_capability_gaps(&self.backend, &self.session_probe())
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
                ..SessionProbe::default()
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
    fn capabilities_are_honest_for_gnome_wayland_with_and_without_extension() {
        let gnome = BackendKind::Gnome {
            wayland_display: "wayland-0".into(),
        };
        let without = SessionProbe {
            gnome_extension: GnomeExtensionState::NotInstalled,
            mutter_idle_available: true,
            logind_available: true,
            notifications_available: true,
            ..SessionProbe::default()
        };
        let caps = compute_capabilities(&gnome, &without);
        assert!(!caps.observe.contains(&"foreground".to_owned()));
        assert!(caps.observe.contains(&"idle".to_owned()));
        assert!(caps.observe.contains(&"session".to_owned()));
        assert_eq!(caps.enforce, vec!["inform".to_owned()]);
        let gaps = compute_capability_gaps(&gnome, &without);
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0].code, "gnome_extension_not_installed");

        let disabled = SessionProbe {
            gnome_extension: GnomeExtensionState::Disabled,
            ..without
        };
        assert_eq!(
            compute_capability_gaps(&gnome, &disabled)[0].code,
            "gnome_extension_disabled"
        );

        let with = SessionProbe {
            gnome_extension: GnomeExtensionState::Active,
            ..without
        };
        let caps = compute_capabilities(&gnome, &with);
        assert!(caps.observe.contains(&"foreground".to_owned()));
        assert!(caps.enforce.contains(&"block".to_owned()));
        assert!(caps.enforce.contains(&"lock_out".to_owned()));
        assert!(caps.enforce.contains(&"grayscale".to_owned()));
        assert!(compute_capability_gaps(&gnome, &with).is_empty());
    }

    #[test]
    fn capabilities_are_honest_for_kde_wayland_and_x11() {
        let kde_wl = BackendKind::Kde {
            session: KdeSession::Wayland {
                wayland_display: "wayland-0".into(),
            },
        };
        let caps = compute_capabilities(
            &kde_wl,
            &SessionProbe {
                wayland: WaylandProtocols {
                    ext_idle_notify: true,
                    ..WaylandProtocols::default()
                },
                kwin_scripting_available: true,
                logind_available: true,
                notifications_available: true,
                ..SessionProbe::default()
            },
        );
        assert!(caps.observe.contains(&"foreground".to_owned()));
        assert!(caps.observe.contains(&"idle".to_owned()));
        assert!(caps.observe.contains(&"session".to_owned()));
        assert!(caps.enforce.contains(&"block".to_owned()));
        assert!(caps.enforce.contains(&"lock_out".to_owned()));
        assert!(!caps.enforce.contains(&"grayscale".to_owned()));
        assert!(compute_capability_gaps(
            &kde_wl,
            &SessionProbe {
                kwin_scripting_available: true,
                ..SessionProbe::default()
            }
        )
        .is_empty());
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
                ..SessionProbe::default()
            },
        );
        assert!(!caps.observe.contains(&"foreground".to_owned()));
        assert_eq!(caps.observe, vec!["idle".to_owned()]);
        assert!(caps.enforce.is_empty());
    }

    #[test]
    fn capabilities_are_honest_for_x11_with_screensaver() {
        let caps = compute_capabilities(
            &BackendKind::X11 {
                display: ":0".into(),
            },
            &SessionProbe {
                x11_screensaver: true,
                screensaver_lock_available: true,
                notifications_available: true,
                ..SessionProbe::default()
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
