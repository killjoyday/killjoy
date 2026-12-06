//! Runtime detection of the Linux display server and compositor backend.

use std::path::PathBuf;

/// Environment variables inspected when choosing a Linux backend.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnvSnapshot {
    pub hyprland_instance_signature: Option<String>,
    pub xdg_runtime_dir: Option<PathBuf>,
    pub wayland_display: Option<String>,
    pub display: Option<String>,
    pub xdg_current_desktop: Option<String>,
    pub xdg_session_desktop: Option<String>,
    pub desktop_session: Option<String>,
}

impl EnvSnapshot {
    pub fn from_env() -> Self {
        let non_empty = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
        Self {
            hyprland_instance_signature: non_empty("HYPRLAND_INSTANCE_SIGNATURE"),
            xdg_runtime_dir: non_empty("XDG_RUNTIME_DIR").map(PathBuf::from),
            wayland_display: non_empty("WAYLAND_DISPLAY"),
            display: non_empty("DISPLAY"),
            xdg_current_desktop: non_empty("XDG_CURRENT_DESKTOP"),
            xdg_session_desktop: non_empty("XDG_SESSION_DESKTOP"),
            desktop_session: non_empty("DESKTOP_SESSION"),
        }
    }

    fn desktop_tokens(&self) -> Vec<String> {
        let mut tokens = Vec::new();
        for raw in [
            self.xdg_current_desktop.as_deref(),
            self.xdg_session_desktop.as_deref(),
            self.desktop_session.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            for part in raw.split(':') {
                let lower = part.trim().to_ascii_lowercase();
                if !lower.is_empty() {
                    tokens.push(lower);
                }
            }
        }
        tokens
    }
}

/// Wayland desktop environments that intentionally do not expose foreground
/// window tracking to unprivileged Wayland clients.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnsupportedDesktop {
    Gnome,
    Kde,
}

impl UnsupportedDesktop {
    pub fn display_name(self) -> &'static str {
        match self {
            Self::Gnome => "GNOME on Wayland",
            Self::Kde => "KDE Plasma on Wayland",
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::Gnome => {
                "GNOME on Wayland does not expose foreign-toplevel protocols; \
                 a GNOME Shell extension is required for foreground tracking and window closing"
            }
            Self::Kde => {
                "KDE Plasma on Wayland does not expose foreign-toplevel protocols to \
                 unprivileged clients; a KWin script or privileged Plasma interface is required"
            }
        }
    }
}

/// Wayland protocol globals probed from the running compositor.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WaylandProtocols {
    pub wlr_foreign_toplevel: bool,
    pub ext_foreign_toplevel_list: bool,
    pub ext_idle_notify: bool,
    pub wlr_output_power: bool,
}

/// Detected Linux display backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendKind {
    Hyprland {
        instance_signature: String,
        runtime_dir: PathBuf,
    },
    Wlroots {
        wayland_display: String,
    },
    X11 {
        display: String,
    },
    UnsupportedWayland {
        desktop: UnsupportedDesktop,
    },
    None,
}

impl BackendKind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Hyprland { .. } => "hyprland",
            Self::Wlroots { .. } => "wlroots",
            Self::X11 { .. } => "x11",
            Self::UnsupportedWayland {
                desktop: UnsupportedDesktop::Gnome,
            } => "gnome-wayland",
            Self::UnsupportedWayland {
                desktop: UnsupportedDesktop::Kde,
            } => "kde-wayland",
            Self::None => "none",
        }
    }
}

/// Runtime probes describing which Linux services are reachable in this session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionProbe {
    pub wayland: WaylandProtocols,
    pub logind_available: bool,
    pub notifications_available: bool,
}

/// Chooses the desktop backend from environment variables.
pub fn detect_backend(env: &EnvSnapshot) -> BackendKind {
    if let (Some(sig), Some(runtime_dir)) = (
        env.hyprland_instance_signature.clone(),
        env.xdg_runtime_dir.clone(),
    ) {
        return BackendKind::Hyprland {
            instance_signature: sig,
            runtime_dir,
        };
    }

    if let Some(wayland_display) = env.wayland_display.clone() {
        let tokens = env.desktop_tokens();
        if tokens
            .iter()
            .any(|t| t == "gnome" || t == "ubuntu" || t == "budgie" || t == "pantheon")
        {
            return BackendKind::UnsupportedWayland {
                desktop: UnsupportedDesktop::Gnome,
            };
        }
        if tokens
            .iter()
            .any(|t| t == "kde" || t == "plasma" || t == "plasmawayland")
        {
            return BackendKind::UnsupportedWayland {
                desktop: UnsupportedDesktop::Kde,
            };
        }
        return BackendKind::Wlroots { wayland_display };
    }

    if let Some(display) = env.display.clone() {
        return BackendKind::X11 { display };
    }

    BackendKind::None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_hyprland_when_signature_and_runtime_dir_present() {
        let env = EnvSnapshot {
            hyprland_instance_signature: Some("abc_123".into()),
            xdg_runtime_dir: Some(PathBuf::from("/run/user/1000")),
            wayland_display: Some("wayland-1".into()),
            display: Some(":0".into()),
            xdg_current_desktop: Some("Hyprland".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            detect_backend(&env),
            BackendKind::Hyprland {
                instance_signature: "abc_123".into(),
                runtime_dir: PathBuf::from("/run/user/1000"),
            }
        );
    }

    #[test]
    fn detects_wlroots_for_sway_on_wayland() {
        let env = EnvSnapshot {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("sway".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            detect_backend(&env),
            BackendKind::Wlroots {
                wayland_display: "wayland-0".into(),
            }
        );
    }

    #[test]
    fn detects_gnome_on_wayland_as_unsupported() {
        let env = EnvSnapshot {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("ubuntu:GNOME".into()),
            display: Some(":0".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            detect_backend(&env),
            BackendKind::UnsupportedWayland {
                desktop: UnsupportedDesktop::Gnome,
            }
        );
    }

    #[test]
    fn detects_kde_on_wayland_as_unsupported() {
        let env = EnvSnapshot {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("KDE".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            detect_backend(&env),
            BackendKind::UnsupportedWayland {
                desktop: UnsupportedDesktop::Kde,
            }
        );
    }

    #[test]
    fn falls_back_to_x11_when_only_display_set() {
        let env = EnvSnapshot {
            display: Some(":0".into()),
            xdg_current_desktop: Some("GNOME".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            detect_backend(&env),
            BackendKind::X11 {
                display: ":0".into(),
            }
        );
    }

    #[test]
    fn returns_none_when_headless() {
        assert_eq!(detect_backend(&EnvSnapshot::default()), BackendKind::None);
    }
}
