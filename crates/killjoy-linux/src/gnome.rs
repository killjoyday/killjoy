//! GNOME Shell backend via the Killjoy GNOME Shell extension (`killjoy@killjoy.day`).
//!
//! Talks to `day.killjoy.GnomeShell` at `/day/killjoy/GnomeShell` on the session D-Bus
//! for focused-window tracking, window listing/closing, and Clutter grayscale.
//! Probes `org.gnome.Shell.Extensions` to report honestly whether the extension
//! is active, disabled, or not installed so silence policies can act on it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use futures_util::StreamExt;
use killjoy_platform::{now_ms, Foreground, Observation, ObservationKind, PlatformError};
use serde::Deserialize;
use tokio::sync::{mpsc, watch};
use zbus::zvariant::OwnedValue;

use crate::detect::GnomeExtensionState;
use crate::identity::{AppIdentityResolver, ResolvedApp, WindowHint};

/// UUID of the Killjoy GNOME Shell extension (`packaging/gnome-shell/killjoy@killjoy.day`).
pub const EXTENSION_UUID: &str = "killjoy@killjoy.day";
pub const EXTENSION_BUS: &str = "day.killjoy.GnomeShell";
pub const EXTENSION_PATH: &str = "/day/killjoy/GnomeShell";
pub const EXTENSION_IFACE: &str = "day.killjoy.GnomeShell";

const SHELL_EXTENSIONS_BUS: &str = "org.gnome.Shell.Extensions";
const SHELL_EXTENSIONS_PATH: &str = "/org/gnome/Shell/Extensions";
const SHELL_EXTENSIONS_IFACE: &str = "org.gnome.Shell.Extensions";
const SHELL_BUS: &str = "org.gnome.Shell";
const SHELL_PATH: &str = "/org/gnome/Shell";

const RECONNECT_MIN: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// Raw window payload emitted by `killjoy@killjoy.day`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct GnomeRawWindow {
    pub id: u32,
    #[serde(default)]
    pub wm_class: String,
    #[serde(default)]
    pub wm_class_instance: String,
    #[serde(default)]
    pub gtk_application_id: String,
    #[serde(default)]
    pub desktop_id: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pid: i64,
}

impl GnomeRawWindow {
    pub fn pid_u32(&self) -> Option<u32> {
        u32::try_from(self.pid).ok().filter(|&p| p > 1)
    }

    pub fn resolve_identity(&self) -> ResolvedApp {
        let class = if !self.wm_class.is_empty() {
            self.wm_class.clone()
        } else if !self.gtk_application_id.is_empty() {
            self.gtk_application_id.clone()
        } else {
            self.wm_class_instance.clone()
        };
        let desktop_id = if !self.desktop_id.is_empty() {
            Some(self.desktop_id.clone())
        } else if !self.gtk_application_id.is_empty() {
            Some(self.gtk_application_id.clone())
        } else {
            None
        };
        let hint = WindowHint {
            class,
            instance: (!self.wm_class_instance.is_empty()).then(|| self.wm_class_instance.clone()),
            desktop_id,
            title: (!self.title.is_empty()).then(|| self.title.clone()),
            pid: self.pid_u32(),
        };
        AppIdentityResolver::global().resolve_live(&hint)
    }

    pub fn to_foreground(&self) -> Option<Foreground> {
        if self.wm_class.is_empty()
            && self.wm_class_instance.is_empty()
            && self.gtk_application_id.is_empty()
            && self.desktop_id.is_empty()
            && self.title.is_empty()
        {
            return None;
        }
        let resolved = self.resolve_identity();
        Some(Foreground {
            app: resolved.id,
            title: (!self.title.is_empty()).then(|| self.title.clone()),
            pid: self.pid_u32(),
            ..Foreground::default()
        })
    }
}

/// Resolved window reported by the GNOME Shell extension.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GnomeWindow {
    pub id: u32,
    pub app: String,
    pub resolved: ResolvedApp,
    pub title: String,
    pub pid: Option<u32>,
}

impl GnomeWindow {
    fn from_raw(raw: GnomeRawWindow) -> Self {
        let resolved = raw.resolve_identity();
        let pid = raw.pid_u32();
        Self {
            id: raw.id,
            app: resolved.id.clone(),
            resolved,
            title: raw.title,
            pid,
        }
    }
}

/// Parses one focused-window JSON payload from `day.killjoy.GnomeShell`.
pub fn parse_focused_window(json: &str) -> Result<Option<GnomeRawWindow>, PlatformError> {
    let trimmed = json.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(None);
    }
    serde_json::from_str::<Option<GnomeRawWindow>>(trimmed)
        .map_err(|e| PlatformError::Backend(format!("malformed GNOME focus JSON: {e}")))
}

/// Parses the JSON array returned by `day.killjoy.GnomeShell.ListWindows`.
pub fn parse_window_list(json: &str) -> Result<Vec<GnomeRawWindow>, PlatformError> {
    let trimmed = json.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(trimmed)
        .map_err(|e| PlatformError::Backend(format!("malformed GNOME window list JSON: {e}")))
}

/// Checks whether `killjoy@killjoy.day` exists on disk in user or system extension paths.
fn extension_files_exist() -> bool {
    let mut dirs = Vec::new();
    if let Some(data_home) = std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(data_home).join("gnome-shell/extensions"));
    } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
        dirs.push(PathBuf::from(home).join(".local/share/gnome-shell/extensions"));
    }
    dirs.push(PathBuf::from("/usr/local/share/gnome-shell/extensions"));
    dirs.push(PathBuf::from("/usr/share/gnome-shell/extensions"));

    dirs.iter()
        .any(|d| d.join(EXTENSION_UUID).join("metadata.json").is_file())
}

/// Probes the current state of the Killjoy GNOME Shell extension.
pub async fn probe_extension_state() -> GnomeExtensionState {
    let Ok(conn) = zbus::Connection::session().await else {
        return if extension_files_exist() {
            GnomeExtensionState::Unavailable
        } else {
            GnomeExtensionState::NotInstalled
        };
    };

    // 1. Direct check: is `day.killjoy.GnomeShell` answering on the session bus?
    if let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await {
        if let Ok(bus_name) = EXTENSION_BUS.try_into() {
            if dbus.name_has_owner(bus_name).await.unwrap_or(false) {
                if let Ok(proxy) =
                    zbus::Proxy::new(&conn, EXTENSION_BUS, EXTENSION_PATH, EXTENSION_IFACE).await
                {
                    if proxy.call::<_, _, String>("Ping", &()).await.is_ok() {
                        return GnomeExtensionState::Active;
                    }
                }
            }
        }
    }

    // 2. Ask GNOME Shell's Extensions D-Bus API (first via org.gnome.Shell, then
    //    org.gnome.Shell.Extensions) to distinguish NotInstalled vs Disabled.
    for (bus, path) in [
        (SHELL_BUS, SHELL_PATH),
        (SHELL_EXTENSIONS_BUS, SHELL_EXTENSIONS_PATH),
    ] {
        if let Ok(proxy) = zbus::Proxy::new(&conn, bus, path, SHELL_EXTENSIONS_IFACE).await {
            if let Ok(info) = proxy
                .call::<_, _, HashMap<String, OwnedValue>>("GetExtensionInfo", &(EXTENSION_UUID,))
                .await
            {
                if info.is_empty() {
                    return GnomeExtensionState::NotInstalled;
                }
                // GNOME Shell ExtensionState: 1 = ACTIVE/ENABLED, 2 = DISABLED, 3 = ERROR,
                // 4 = OUT_OF_DATE, 6 = INITIALIZED (installed, not enabled).
                let state_num: Option<f64> = info
                    .get("state")
                    .and_then(|v| f64::try_from(v).ok())
                    .or_else(|| {
                        info.get("state")
                            .and_then(|v| i32::try_from(v).ok())
                            .map(f64::from)
                    });
                let enabled: Option<bool> =
                    info.get("enabled").and_then(|v| bool::try_from(v).ok());
                if state_num == Some(1.0) && enabled != Some(false) {
                    // Extension reports ACTIVE in Shell, yet day.killjoy.GnomeShell didn't answer Ping.
                    return GnomeExtensionState::Unavailable;
                }
                return GnomeExtensionState::Disabled;
            }
        }
    }

    // 3. Filesystem fallback when GNOME Shell isn't reachable on D-Bus yet.
    if extension_files_exist() {
        GnomeExtensionState::Disabled
    } else {
        GnomeExtensionState::NotInstalled
    }
}

/// Human-readable reason explaining why GNOME observation/enforcement is unavailable.
pub fn extension_gap_reason(state: GnomeExtensionState) -> &'static str {
    match state {
        GnomeExtensionState::Active => "GNOME Shell extension killjoy@killjoy.day is active",
        GnomeExtensionState::Disabled => {
            "GNOME Shell extension killjoy@killjoy.day is installed but disabled \
             (enable it with `gnome-extensions enable killjoy@killjoy.day`)"
        }
        GnomeExtensionState::NotInstalled => {
            "GNOME Shell extension killjoy@killjoy.day is not installed \
             (install packaging/gnome-shell/killjoy@killjoy.day and enable it)"
        }
        GnomeExtensionState::Unavailable => {
            "GNOME Shell extension killjoy@killjoy.day is unreachable on the session D-Bus"
        }
    }
}

async fn extension_proxy() -> Result<zbus::Proxy<'static>, PlatformError> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| PlatformError::Unavailable(format!("session D-Bus unavailable: {e}")))?;
    zbus::Proxy::new(&conn, EXTENSION_BUS, EXTENSION_PATH, EXTENSION_IFACE)
        .await
        .map_err(|e| PlatformError::Unavailable(format!("day.killjoy.GnomeShell proxy error: {e}")))
}

/// Lists all open windows reported by `killjoy@killjoy.day`.
pub async fn list_windows() -> Result<Vec<GnomeWindow>, PlatformError> {
    let proxy = extension_proxy().await?;
    let json: String = proxy
        .call("ListWindows", &())
        .await
        .map_err(|e| PlatformError::Unavailable(format!("GNOME ListWindows failed: {e}")))?;
    let raw = parse_window_list(&json)?;
    Ok(raw.into_iter().map(GnomeWindow::from_raw).collect())
}

/// Asks `killjoy@killjoy.day` to close the window with the given MetaWindow id.
pub async fn close_window(id: u32) -> Result<bool, PlatformError> {
    let proxy = extension_proxy().await?;
    proxy
        .call("CloseWindow", &(id,))
        .await
        .map_err(|e| PlatformError::Backend(format!("GNOME CloseWindow failed: {e}")))
}

/// Toggles compositor-wide Clutter grayscale via `killjoy@killjoy.day`.
pub async fn set_grayscale(enabled: bool) -> Result<(), PlatformError> {
    let proxy = extension_proxy().await?;
    let ok: bool = proxy
        .call("SetGrayscale", &(enabled,))
        .await
        .map_err(|e| PlatformError::Backend(format!("GNOME SetGrayscale failed: {e}")))?;
    if ok {
        Ok(())
    } else {
        Err(PlatformError::Backend(
            "GNOME Shell extension declined SetGrayscale".into(),
        ))
    }
}

/// Spawns a GNOME Shell foreground observer listening to `day.killjoy.GnomeShell.FocusChanged`.
///
/// Watches `NameOwnerChanged` for `day.killjoy.GnomeShell` so:
/// - Starting before GNOME Shell or before the extension is enabled waits cleanly.
/// - Disabling the extension or restarting GNOME Shell immediately emits
///   `Foreground(None)` and updates `live_state` to the current honest state.
/// - Re-enabling the extension or finishing a GNOME Shell restart automatically
///   resubscribes and resumes reporting foreground windows.
pub async fn spawn_observer(
    live_state: Arc<RwLock<GnomeExtensionState>>,
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| PlatformError::Unavailable(format!("session D-Bus unavailable: {e}")))?;
    let dbus = zbus::fdo::DBusProxy::new(&conn)
        .await
        .map_err(|e| PlatformError::Backend(format!("DBusProxy error: {e}")))?;
    let mut owner_changes = dbus
        .receive_name_owner_changed_with_args(&[(0, EXTENSION_BUS)])
        .await
        .map_err(|e| PlatformError::Backend(format!("NameOwnerChanged subscribe failed: {e}")))?;

    tokio::spawn(async move {
        let mut last_fg: Option<Foreground> = None;
        let mut emitted_initial = false;
        let mut backoff = RECONNECT_MIN;

        loop {
            if *stop.borrow() || tx.is_closed() {
                break;
            }

            let state = probe_extension_state().await;
            if let Ok(mut guard) = live_state.write() {
                *guard = state;
            }

            if state != GnomeExtensionState::Active {
                if last_fg.take().is_some()
                    && tx
                        .send(Observation::new(
                            now_ms(),
                            ObservationKind::Foreground(None),
                        ))
                        .await
                        .is_err()
                {
                    break;
                }
                tracing::debug!(
                    state = state.as_str(),
                    "GNOME Shell extension not active; waiting"
                );
                tokio::select! {
                    biased;
                    _ = stop.changed() => {
                        if *stop.borrow() {
                            break;
                        }
                    }
                    maybe_change = owner_changes.next() => {
                        if maybe_change.is_none() {
                            break;
                        }
                        backoff = RECONNECT_MIN;
                    }
                    _ = tokio::time::sleep(backoff) => {
                        backoff = (backoff * 2).min(RECONNECT_MAX);
                    }
                }
                continue;
            }

            backoff = RECONNECT_MIN;
            let Ok(proxy) =
                zbus::Proxy::new(&conn, EXTENSION_BUS, EXTENSION_PATH, EXTENSION_IFACE).await
            else {
                tokio::time::sleep(backoff).await;
                continue;
            };
            let Ok(mut focus_sig) = proxy.receive_signal("FocusChanged").await else {
                tokio::time::sleep(backoff).await;
                continue;
            };

            if let Ok(json) = proxy.call::<_, _, String>("GetFocusedWindow", &()).await {
                if let Ok(raw) = parse_focused_window(&json) {
                    let fg = raw.as_ref().and_then(GnomeRawWindow::to_foreground);
                    if !emitted_initial || fg != last_fg {
                        emitted_initial = true;
                        last_fg = fg.clone();
                        if tx
                            .send(Observation::new(now_ms(), ObservationKind::Foreground(fg)))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }
                }
            }

            loop {
                tokio::select! {
                    biased;
                    _ = stop.changed() => {
                        if *stop.borrow() {
                            return;
                        }
                    }
                    maybe_msg = focus_sig.next() => {
                        let Some(msg) = maybe_msg else { break };
                        if let Ok(json) = msg.body().deserialize::<String>() {
                            if let Ok(raw) = parse_focused_window(&json) {
                                let fg = raw.as_ref().and_then(GnomeRawWindow::to_foreground);
                                if fg != last_fg {
                                    last_fg = fg.clone();
                                    if tx
                                        .send(Observation::new(now_ms(), ObservationKind::Foreground(fg)))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                            }
                        }
                    }
                    maybe_change = owner_changes.next() => {
                        let Some(sig) = maybe_change else { return };
                        if let Ok(args) = sig.args() {
                            if args.new_owner().is_none() {
                                tracing::warn!("day.killjoy.GnomeShell left session bus (extension disabled or GNOME Shell restarted)");
                                break;
                            }
                            // New owner appeared: break inner loop to re-query initial focus & resubscribe.
                            break;
                        }
                    }
                }
            }
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_gnome_window_payloads_and_resolves_identity() {
        assert_eq!(parse_focused_window("null").unwrap(), None);

        let raw = parse_focused_window(
            r#"{"id":1629506238,"wm_class":"Firefox","wm_class_instance":"Navigator","gtk_application_id":"","desktop_id":"org.mozilla.firefox.desktop","title":"Killjoy","pid":4843}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(raw.id, 1629506238);
        assert_eq!(raw.pid_u32(), Some(4843));
        let fg = raw.to_foreground().unwrap();
        assert_eq!(fg.app, "firefox");
        assert_eq!(fg.title.as_deref(), Some("Killjoy"));

        let list = parse_window_list(
            r#"[{"id":1,"wm_class":"foot","wm_class_instance":"foot","gtk_application_id":"","desktop_id":"foot.desktop","title":"shell","pid":100}]"#,
        )
        .unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].to_foreground().unwrap().app, "foot");
    }
}
