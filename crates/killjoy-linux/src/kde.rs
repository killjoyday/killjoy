//! KDE Plasma backend via KWin scripting and D-Bus (`org.kde.KWin`).
//!
//! Works on both KDE Plasma Wayland (`kwin_wayland`) and KDE Plasma X11 (`kwin_x11`):
//! - Loads an embedded KWin observer script (`assets/kwin/observer.js`) over
//!   `org.kde.kwin.Scripting` that reports active window and title changes via `callDBus`.
//! - Runs an embedded one-shot KWin action script (`assets/kwin/action.js`) to list,
//!   close (`closeWindow()`), or minimize (`minimized = true`) windows.
//! - Watches `org.kde.KWin` ownership on the session D-Bus to recover automatically
//!   if KWin starts late or restarts.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::StreamExt;
use killjoy_platform::{now_ms, Foreground, Observation, ObservationKind, PlatformError};
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot, watch};

use crate::identity::{AppIdentityResolver, ResolvedApp, WindowHint};

const KWIN_BUS: &str = "org.kde.KWin";
const KWIN_SCRIPTING_PATH: &str = "/Scripting";
const KWIN_SCRIPTING_IFACE: &str = "org.kde.kwin.Scripting";
const KWIN_SCRIPT_IFACE: &str = "org.kde.kwin.Script";

const OBSERVER_SCRIPT_TEMPLATE: &str = include_str!("../assets/kwin/observer.js");
const ACTION_SCRIPT_TEMPLATE: &str = include_str!("../assets/kwin/action.js");

const OBSERVER_OBJECT_PATH: &str = "/day/killjoy/KWinObserver";
const ACTION_OBJECT_PATH: &str = "/day/killjoy/KWinAction";

const RECONNECT_MIN: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(5);
const ACTION_TIMEOUT: Duration = Duration::from_secs(5);

static SCRIPT_NONCE: AtomicU64 = AtomicU64::new(1);

/// Raw window payload emitted by the KWin scripts.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct KWinRawWindow {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub resource_class: String,
    #[serde(default)]
    pub resource_name: String,
    #[serde(default)]
    pub desktop_file_name: String,
    #[serde(default)]
    pub caption: String,
    #[serde(default)]
    pub pid: i64,
}

impl KWinRawWindow {
    pub fn pid_u32(&self) -> Option<u32> {
        u32::try_from(self.pid).ok().filter(|&p| p > 1)
    }

    pub fn resolve_identity(&self) -> ResolvedApp {
        let class = if !self.resource_class.is_empty() {
            self.resource_class.clone()
        } else {
            self.resource_name.clone()
        };
        let hint = WindowHint {
            class,
            instance: (!self.resource_name.is_empty()).then(|| self.resource_name.clone()),
            desktop_id: (!self.desktop_file_name.is_empty())
                .then(|| self.desktop_file_name.clone()),
            title: (!self.caption.is_empty()).then(|| self.caption.clone()),
            pid: self.pid_u32(),
        };
        AppIdentityResolver::global().resolve_live(&hint)
    }

    pub fn to_foreground(&self) -> Option<Foreground> {
        if self.resource_class.is_empty()
            && self.resource_name.is_empty()
            && self.desktop_file_name.is_empty()
            && self.caption.is_empty()
        {
            return None;
        }
        let resolved = self.resolve_identity();
        Some(Foreground {
            app: resolved.id,
            title: (!self.caption.is_empty()).then(|| self.caption.clone()),
            pid: self.pid_u32(),
            ..Foreground::default()
        })
    }
}

/// A resolved KWin window entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KWinWindow {
    pub id: String,
    pub app: String,
    pub resolved: ResolvedApp,
    pub title: String,
    pub pid: Option<u32>,
}

impl KWinWindow {
    fn from_raw(raw: KWinRawWindow) -> Self {
        let resolved = raw.resolve_identity();
        let pid = raw.pid_u32();
        Self {
            id: raw.id,
            app: resolved.id.clone(),
            resolved,
            title: raw.caption,
            pid,
        }
    }
}

#[derive(Debug, Deserialize)]
struct ActionPayload {
    #[serde(default)]
    windows: Vec<KWinRawWindow>,
    #[serde(default)]
    affected: usize,
}

/// Parses the JSON payload emitted by `observer.js` (`"null"` or a window object).
pub fn parse_observer_payload(json: &str) -> Result<Option<KWinRawWindow>, PlatformError> {
    let trimmed = json.trim();
    if trimmed.is_empty() || trimmed == "null" {
        return Ok(None);
    }
    serde_json::from_str::<Option<KWinRawWindow>>(trimmed)
        .map_err(|e| PlatformError::Backend(format!("malformed KWin observer JSON: {e}")))
}

/// Renders `observer.js` with the target D-Bus service name and object path.
pub fn render_observer_script(bus_name: &str, object_path: &str) -> String {
    OBSERVER_SCRIPT_TEMPLATE
        .replace("__BUS_NAME__", bus_name)
        .replace("__OBJECT_PATH__", object_path)
}

/// Renders `action.js` for `"list"`, `"close"`, or `"minimize"`.
pub fn render_action_script(
    bus_name: &str,
    object_path: &str,
    action: &str,
    target_ids: &[String],
) -> Result<String, PlatformError> {
    let ids_json = serde_json::to_string(target_ids)
        .map_err(|e| PlatformError::Backend(format!("encoding KWin target ids: {e}")))?;
    Ok(ACTION_SCRIPT_TEMPLATE
        .replace("__BUS_NAME__", bus_name)
        .replace("__OBJECT_PATH__", object_path)
        .replace("__ACTION__", action)
        .replace("__TARGET_IDS__", &ids_json))
}

fn runtime_script_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("killjoy")
}

/// Returns `true` if `org.kde.KWin` is running and exposes `/Scripting`.
pub async fn is_available() -> bool {
    let Ok(conn) = zbus::Connection::session().await else {
        return false;
    };
    let Ok(dbus) = zbus::fdo::DBusProxy::new(&conn).await else {
        return false;
    };
    let Ok(bus_name) = KWIN_BUS.try_into() else {
        return false;
    };
    if !dbus.name_has_owner(bus_name).await.unwrap_or(false) {
        return false;
    }
    let Ok(proxy) =
        zbus::Proxy::new(&conn, KWIN_BUS, KWIN_SCRIPTING_PATH, KWIN_SCRIPTING_IFACE).await
    else {
        return false;
    };
    proxy
        .call::<_, _, bool>("isScriptLoaded", &("__killjoy_probe__",))
        .await
        .is_ok()
}

async fn load_and_run_script(
    conn: &zbus::Connection,
    script_path: &Path,
    plugin_name: &str,
) -> Result<(), PlatformError> {
    let scripting = zbus::Proxy::new(conn, KWIN_BUS, KWIN_SCRIPTING_PATH, KWIN_SCRIPTING_IFACE)
        .await
        .map_err(|e| PlatformError::Unavailable(format!("KWin Scripting proxy error: {e}")))?;

    // Unload any stale script with the same plugin name first.
    let _ = scripting
        .call::<_, _, bool>("unloadScript", &(plugin_name,))
        .await;

    let path_str = script_path.to_string_lossy().into_owned();
    let script_id: i32 = scripting
        .call("loadScript", &(path_str.as_str(), plugin_name))
        .await
        .map_err(|e| PlatformError::Backend(format!("KWin loadScript failed: {e}")))?;

    if script_id < 0 {
        return Err(PlatformError::Backend(format!(
            "KWin loadScript rejected `{plugin_name}` (id={script_id})"
        )));
    }

    let script_obj_path = format!("/Scripting/Script{script_id}");
    let script_proxy =
        zbus::Proxy::new(conn, KWIN_BUS, script_obj_path.as_str(), KWIN_SCRIPT_IFACE)
            .await
            .map_err(|e| PlatformError::Backend(format!("KWin Script proxy error: {e}")))?;
    script_proxy
        .call::<_, _, ()>("run", &())
        .await
        .map_err(|e| PlatformError::Backend(format!("KWin Script.run failed: {e}")))?;

    Ok(())
}

async fn unload_script(conn: &zbus::Connection, plugin_name: &str) {
    if let Ok(scripting) =
        zbus::Proxy::new(conn, KWIN_BUS, KWIN_SCRIPTING_PATH, KWIN_SCRIPTING_IFACE).await
    {
        let _ = scripting
            .call::<_, _, bool>("unloadScript", &(plugin_name,))
            .await;
    }
}

struct KWinActionReceiver {
    reply: Arc<Mutex<Option<oneshot::Sender<String>>>>,
}

#[zbus::interface(name = "day.killjoy.KWinAction")]
impl KWinActionReceiver {
    #[zbus(name = "Result")]
    async fn result(&self, json: String) {
        if let Ok(mut guard) = self.reply.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(json);
            }
        }
    }
}

async fn run_action(action: &str, target_ids: &[String]) -> Result<ActionPayload, PlatformError> {
    let nonce = SCRIPT_NONCE.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let plugin_name = format!("killjoy_action_{pid}_{nonce}");
    let (reply_tx, reply_rx) = oneshot::channel::<String>();

    let receiver = KWinActionReceiver {
        reply: Arc::new(Mutex::new(Some(reply_tx))),
    };
    let conn = zbus::connection::Builder::session()
        .map_err(|e| PlatformError::Unavailable(format!("session D-Bus builder failed: {e}")))?
        .serve_at(ACTION_OBJECT_PATH, receiver)
        .map_err(|e| PlatformError::Backend(format!("serving KWinAction object failed: {e}")))?
        .build()
        .await
        .map_err(|e| PlatformError::Unavailable(format!("session D-Bus connect failed: {e}")))?;

    let bus_name = conn
        .unique_name()
        .ok_or_else(|| PlatformError::Backend("D-Bus connection has no unique name".into()))?
        .to_string();

    let script_dir = runtime_script_dir();
    tokio::fs::create_dir_all(&script_dir).await?;
    let script_path = script_dir.join(format!("{plugin_name}.js"));
    let script_src = render_action_script(&bus_name, ACTION_OBJECT_PATH, action, target_ids)?;
    tokio::fs::write(&script_path, script_src).await?;

    let load_res = load_and_run_script(&conn, &script_path, &plugin_name).await;
    let payload_res = match load_res {
        Ok(()) => match tokio::time::timeout(ACTION_TIMEOUT, reply_rx).await {
            Ok(Ok(json)) => serde_json::from_str::<ActionPayload>(&json)
                .map_err(|e| PlatformError::Backend(format!("malformed KWin action JSON: {e}"))),
            Ok(Err(_)) => Err(PlatformError::Backend(
                "KWin action reply channel dropped".into(),
            )),
            Err(_) => Err(PlatformError::Backend(format!(
                "timed out waiting for KWin `{action}` script reply"
            ))),
        },
        Err(err) => Err(err),
    };

    unload_script(&conn, &plugin_name).await;
    let _ = tokio::fs::remove_file(&script_path).await;
    payload_res
}

/// Lists all open non-skip-taskbar windows managed by KWin.
pub async fn list_windows() -> Result<Vec<KWinWindow>, PlatformError> {
    let payload = run_action("list", &[]).await?;
    Ok(payload
        .windows
        .into_iter()
        .map(KWinWindow::from_raw)
        .collect())
}

/// Requests KWin to close the windows with the given `internalId` strings.
pub async fn close_windows(ids: &[String]) -> Result<usize, PlatformError> {
    if ids.is_empty() {
        return Ok(0);
    }
    let payload = run_action("close", ids).await?;
    Ok(payload.affected)
}

/// Requests KWin to minimize the windows with the given `internalId` strings.
pub async fn minimize_windows(ids: &[String]) -> Result<usize, PlatformError> {
    if ids.is_empty() {
        return Ok(0);
    }
    let payload = run_action("minimize", ids).await?;
    Ok(payload.affected)
}

struct KWinObserverBridge {
    events_tx: mpsc::Sender<String>,
}

#[zbus::interface(name = "day.killjoy.KWinObserver")]
impl KWinObserverBridge {
    #[zbus(name = "ActiveWindowChanged")]
    async fn active_window_changed(&self, json: String) {
        let _ = self.events_tx.send(json).await;
    }
}

/// Spawns a KWin foreground observer over session D-Bus.
///
/// Automatically waits if KWin is not yet running at start, and reloads the
/// observer script whenever `org.kde.KWin` restarts on the session bus.
pub async fn spawn_observer(
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let nonce = SCRIPT_NONCE.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let plugin_name = format!("killjoy_observer_{pid}_{nonce}");

    let (events_tx, mut events_rx) = mpsc::channel::<String>(64);
    let bridge = KWinObserverBridge { events_tx };

    let conn = zbus::connection::Builder::session()
        .map_err(|e| PlatformError::Unavailable(format!("session D-Bus builder failed: {e}")))?
        .serve_at(OBSERVER_OBJECT_PATH, bridge)
        .map_err(|e| PlatformError::Backend(format!("serving KWinObserver object failed: {e}")))?
        .build()
        .await
        .map_err(|e| PlatformError::Unavailable(format!("session D-Bus connect failed: {e}")))?;

    let bus_name = conn
        .unique_name()
        .ok_or_else(|| PlatformError::Backend("D-Bus connection has no unique name".into()))?
        .to_string();

    let script_dir = runtime_script_dir();
    tokio::fs::create_dir_all(&script_dir).await?;
    let script_path = script_dir.join(format!("{plugin_name}.js"));
    let script_src = render_observer_script(&bus_name, OBSERVER_OBJECT_PATH);
    tokio::fs::write(&script_path, script_src).await?;

    let dbus = zbus::fdo::DBusProxy::new(&conn)
        .await
        .map_err(|e| PlatformError::Backend(format!("DBusProxy error: {e}")))?;
    let mut owner_changes = dbus
        .receive_name_owner_changed_with_args(&[(0, KWIN_BUS)])
        .await
        .map_err(|e| PlatformError::Backend(format!("NameOwnerChanged subscribe failed: {e}")))?;

    tokio::spawn(async move {
        let mut last_fg: Option<Foreground> = None;
        let mut emitted_initial = false;
        let mut script_loaded = false;
        let mut backoff = RECONNECT_MIN;

        loop {
            if *stop.borrow() || tx.is_closed() {
                break;
            }

            if !script_loaded {
                match load_and_run_script(&conn, &script_path, &plugin_name).await {
                    Ok(()) => {
                        script_loaded = true;
                        backoff = RECONNECT_MIN;
                        tracing::info!(plugin = %plugin_name, "loaded KWin observer script");
                    }
                    Err(err) => {
                        tracing::debug!(error = %err, "KWin not ready; waiting to load script");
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
                }
            }

            tokio::select! {
                biased;
                _ = stop.changed() => {
                    if *stop.borrow() {
                        break;
                    }
                }
                maybe_json = events_rx.recv() => {
                    let Some(json) = maybe_json else { break };
                    match parse_observer_payload(&json) {
                        Ok(raw) => {
                            let fg = raw.as_ref().and_then(KWinRawWindow::to_foreground);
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
                        Err(err) => {
                            tracing::warn!(error = %err, "ignoring malformed KWin event");
                        }
                    }
                }
                maybe_change = owner_changes.next() => {
                    let Some(sig) = maybe_change else { break };
                    if let Ok(args) = sig.args() {
                        let new_owner = args.new_owner();
                        if new_owner.is_none() {
                            tracing::warn!("org.kde.KWin left session bus; waiting for restart");
                            script_loaded = false;
                            if last_fg.take().is_some()
                                && tx
                                    .send(Observation::new(now_ms(), ObservationKind::Foreground(None)))
                                    .await
                                    .is_err()
                            {
                                break;
                            }
                        } else {
                            tracing::info!("org.kde.KWin appeared on session bus; reloading observer script");
                            script_loaded = false;
                            backoff = RECONNECT_MIN;
                        }
                    }
                }
            }
        }

        unload_script(&conn, &plugin_name).await;
        let _ = tokio::fs::remove_file(&script_path).await;
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_kwin_observer_payloads() {
        assert_eq!(parse_observer_payload("null").unwrap(), None);
        assert_eq!(parse_observer_payload("").unwrap(), None);

        let raw = parse_observer_payload(
            r#"{"id":"{bf00f125-83a5-4e27-b998-9770d0d00c44}","resource_class":"Google-chrome","resource_name":"google-chrome","desktop_file_name":"google-chrome","caption":"Killjoy - Google Chrome","pid":4242}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(raw.pid_u32(), Some(4242));
        let fg = raw.to_foreground().unwrap();
        assert_eq!(fg.app, "google-chrome");
        assert_eq!(fg.title.as_deref(), Some("Killjoy - Google Chrome"));
    }

    #[test]
    fn renders_kwin_scripts_with_substitutions() {
        let obs = render_observer_script(":1.42", "/day/killjoy/KWinObserver");
        assert!(obs.contains("\":1.42\""));
        assert!(obs.contains("\"/day/killjoy/KWinObserver\""));
        assert!(!obs.contains("__BUS_NAME__"));

        let act = render_action_script(
            ":1.42",
            "/day/killjoy/KWinAction",
            "close",
            &["{abc}".into()],
        )
        .unwrap();
        assert!(act.contains("\"close\""));
        assert!(act.contains("[\"{abc}\"]"));
        assert!(!act.contains("__TARGET_IDS__"));
    }
}
