//! Runtime detection of the Linux display server and compositor backend.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;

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

    /// Reads the process environment and fills in any missing graphical session
    /// variables from `systemctl --user show-environment` (and live sockets under
    /// `$XDG_RUNTIME_DIR` when available).
    ///
    /// This lets `killjoyd` discover a compositor that started after the service, or
    /// one that restarted with a new `HYPRLAND_INSTANCE_SIGNATURE`.
    pub fn from_env_or_systemd() -> Self {
        let mut env = Self::from_env();
        if let Some(sd) = read_systemd_user_environment() {
            env.merge_missing(&sd);
        }
        if let Some(ref runtime_dir) = env.xdg_runtime_dir {
            if env.hyprland_instance_signature.is_none() {
                if let Some(sig) = discover_hyprland_signature(runtime_dir) {
                    env.hyprland_instance_signature = Some(sig);
                }
            }
            if env.wayland_display.is_none() && env.display.is_none() {
                if let Some(sock) = discover_wayland_socket(runtime_dir) {
                    env.wayland_display = Some(sock);
                }
            }
        }
        env
    }

    /// Fills any `None` fields in `self` from `other`.
    pub fn merge_missing(&mut self, other: &Self) {
        if self.hyprland_instance_signature.is_none() {
            self.hyprland_instance_signature = other.hyprland_instance_signature.clone();
        }
        if self.xdg_runtime_dir.is_none() {
            self.xdg_runtime_dir = other.xdg_runtime_dir.clone();
        }
        if self.wayland_display.is_none() {
            self.wayland_display = other.wayland_display.clone();
        }
        if self.display.is_none() {
            self.display = other.display.clone();
        }
        if self.xdg_current_desktop.is_none() {
            self.xdg_current_desktop = other.xdg_current_desktop.clone();
        }
        if self.xdg_session_desktop.is_none() {
            self.xdg_session_desktop = other.xdg_session_desktop.clone();
        }
        if self.desktop_session.is_none() {
            self.desktop_session = other.desktop_session.clone();
        }
    }

    pub(crate) fn desktop_tokens(&self) -> Vec<String> {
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

/// Parses the `KEY=VALUE` lines emitted by `systemctl --user show-environment`.
pub fn parse_systemd_environment(output: &str) -> EnvSnapshot {
    let mut map: HashMap<&str, String> = HashMap::new();
    for line in output.lines() {
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        if !val.is_empty() {
            map.insert(key.trim(), val.to_owned());
        }
    }
    EnvSnapshot {
        hyprland_instance_signature: map.remove("HYPRLAND_INSTANCE_SIGNATURE"),
        xdg_runtime_dir: map.remove("XDG_RUNTIME_DIR").map(PathBuf::from),
        wayland_display: map.remove("WAYLAND_DISPLAY"),
        display: map.remove("DISPLAY"),
        xdg_current_desktop: map.remove("XDG_CURRENT_DESKTOP"),
        xdg_session_desktop: map.remove("XDG_SESSION_DESKTOP"),
        desktop_session: map.remove("DESKTOP_SESSION"),
    }
}

/// Queries `systemctl --user show-environment` for the latest session environment.
pub fn read_systemd_user_environment() -> Option<EnvSnapshot> {
    let output = Command::new("systemctl")
        .args(["--user", "show-environment"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Some(parse_systemd_environment(&text))
}

/// Finds the newest live Hyprland instance signature under `<runtime_dir>/hypr/`.
pub fn discover_hyprland_signature(runtime_dir: &Path) -> Option<String> {
    let hypr_dir = runtime_dir.join("hypr");
    let entries = std::fs::read_dir(&hypr_dir).ok()?;
    let mut candidates: Vec<(std::time::SystemTime, String)> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let sock2 = path.join(".socket2.sock");
        let sock1 = path.join(".socket.sock");
        if !sock2.exists() || !sock1.exists() {
            continue;
        }
        // Only accept sockets that actually accept a connection so stale
        // directories from dead Hyprland instances are skipped.
        if std::os::unix::net::UnixStream::connect(&sock1).is_err() {
            continue;
        }
        let mtime = std::fs::metadata(&sock2)
            .and_then(|m| m.modified())
            .unwrap_or(std::time::SystemTime::UNIX_EPOCH);
        if let Some(name) = entry.file_name().to_str() {
            candidates.push((mtime, name.to_owned()));
        }
    }
    candidates.sort_by(|a, b| b.0.cmp(&a.0));
    candidates.into_iter().next().map(|(_, sig)| sig)
}

/// Finds the first connectable `wayland-*` socket under `<runtime_dir>`.
pub fn discover_wayland_socket(runtime_dir: &Path) -> Option<String> {
    let entries = std::fs::read_dir(runtime_dir).ok()?;
    let mut names: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if !name.starts_with("wayland-") || name.ends_with(".lock") {
            continue;
        }
        let path = entry.path();
        if std::os::unix::net::UnixStream::connect(&path).is_ok() {
            names.push(name);
        }
    }
    names.sort();
    names.into_iter().next()
}

/// Status of the Killjoy GNOME Shell extension (`killjoy@killjoy.day`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum GnomeExtensionState {
    /// Installed, enabled, and answering on `day.killjoy.GnomeShell`.
    Active,
    /// Installed in GNOME Shell, but disabled or errored.
    Disabled,
    /// Not installed in GNOME Shell.
    NotInstalled,
    /// Could not reach `org.gnome.Shell.Extensions` or `day.killjoy.GnomeShell`.
    #[default]
    Unavailable,
}

impl GnomeExtensionState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Disabled => "disabled",
            Self::NotInstalled => "not_installed",
            Self::Unavailable => "unavailable",
        }
    }
}

/// Whether a KDE Plasma session is running on Wayland or X11.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KdeSession {
    Wayland { wayland_display: String },
    X11 { display: String },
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
    Kde {
        session: KdeSession,
    },
    Gnome {
        wayland_display: String,
    },
    X11 {
        display: String,
    },
    None,
}

impl BackendKind {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Hyprland { .. } => "hyprland",
            Self::Wlroots { .. } => "wlroots",
            Self::Kde {
                session: KdeSession::Wayland { .. },
            } => "kde-wayland",
            Self::Kde {
                session: KdeSession::X11 { .. },
            } => "kde-x11",
            Self::Gnome { .. } => "gnome-wayland",
            Self::X11 { .. } => "x11",
            Self::None => "none",
        }
    }

    pub fn x11_display(&self) -> Option<&str> {
        match self {
            Self::X11 { display }
            | Self::Kde {
                session: KdeSession::X11 { display },
            } => Some(display.as_str()),
            _ => None,
        }
    }
}

/// Runtime probes describing which Linux services are reachable in this session.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SessionProbe {
    pub wayland: WaylandProtocols,
    pub x11_screensaver: bool,
    pub x11_dpms: bool,
    pub kwin_scripting_available: bool,
    pub gnome_extension: GnomeExtensionState,
    pub mutter_idle_available: bool,
    pub screensaver_lock_available: bool,
    pub logind_available: bool,
    pub notifications_available: bool,
    /// True when `killjoy-guard` answered `status` on its Unix socket.
    pub guard_available: bool,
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

    let tokens = env.desktop_tokens();
    let is_gnome = tokens
        .iter()
        .any(|t| t == "gnome" || t == "ubuntu" || t == "budgie" || t == "pantheon");
    let is_kde = tokens
        .iter()
        .any(|t| t == "kde" || t == "plasma" || t == "plasmawayland" || t == "plasmax11");

    if let Some(wayland_display) = env.wayland_display.clone() {
        if is_gnome {
            return BackendKind::Gnome { wayland_display };
        }
        if is_kde {
            return BackendKind::Kde {
                session: KdeSession::Wayland { wayland_display },
            };
        }
        return BackendKind::Wlroots { wayland_display };
    }

    if let Some(display) = env.display.clone() {
        if is_kde {
            return BackendKind::Kde {
                session: KdeSession::X11 { display },
            };
        }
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
    fn detects_gnome_on_wayland() {
        let env = EnvSnapshot {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("ubuntu:GNOME".into()),
            display: Some(":0".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            detect_backend(&env),
            BackendKind::Gnome {
                wayland_display: "wayland-0".into(),
            }
        );
    }

    #[test]
    fn detects_kde_on_wayland_and_x11() {
        let wl = EnvSnapshot {
            wayland_display: Some("wayland-0".into()),
            xdg_current_desktop: Some("KDE".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            detect_backend(&wl),
            BackendKind::Kde {
                session: KdeSession::Wayland {
                    wayland_display: "wayland-0".into(),
                },
            }
        );

        let x11 = EnvSnapshot {
            display: Some(":0".into()),
            xdg_current_desktop: Some("KDE".into()),
            ..EnvSnapshot::default()
        };
        assert_eq!(
            detect_backend(&x11),
            BackendKind::Kde {
                session: KdeSession::X11 {
                    display: ":0".into(),
                },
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

    #[test]
    fn parses_systemd_show_environment_output() {
        let raw = "\
HOME=/home/alice
WAYLAND_DISPLAY=wayland-1
DISPLAY=:0
HYPRLAND_INSTANCE_SIGNATURE=deadbeef_1234
XDG_CURRENT_DESKTOP=Hyprland
XDG_RUNTIME_DIR=/run/user/1000
";
        let snap = parse_systemd_environment(raw);
        assert_eq!(snap.wayland_display.as_deref(), Some("wayland-1"));
        assert_eq!(snap.display.as_deref(), Some(":0"));
        assert_eq!(
            snap.hyprland_instance_signature.as_deref(),
            Some("deadbeef_1234")
        );
        assert_eq!(snap.xdg_current_desktop.as_deref(), Some("Hyprland"));
        assert_eq!(snap.xdg_runtime_dir, Some(PathBuf::from("/run/user/1000")));
    }
}
