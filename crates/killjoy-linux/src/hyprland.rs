//! Hyprland IPC observer and enforcer.
//!
//! Uses `.socket2.sock` for live focus and title events and `.socket.sock` for
//! JSON queries (`j/activewindow`, `j/clients`) and dispatch/keyword commands.
//! Automatically rediscovers `$XDG_RUNTIME_DIR/hypr/<signature>/` when Hyprland
//! starts late or restarts with a new instance signature.

use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use killjoy_platform::{now_ms, Foreground, Observation, ObservationKind, PlatformError};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

use crate::detect;
use crate::identity::{AppIdentityResolver, ResolvedApp, WindowHint};

const RECONNECT_MIN: Duration = Duration::from_millis(150);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// GLSL ES 3.00 fragment shader for Hyprland's `decoration:screen_shader`.
pub const GRAYSCALE_SHADER_GLSL: &str = "\
#version 300 es
precision mediump float;
in vec2 v_texcoord;
uniform sampler2D tex;
out vec4 fragColor;

void main() {
    vec4 pixColor = texture(tex, v_texcoord);
    float gray = dot(pixColor.rgb, vec3(0.2126, 0.7152, 0.0722));
    fragColor = vec4(vec3(gray), pixColor.a);
}
";

/// A window reported by Hyprland's `j/activewindow` or `j/clients`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct HyprWindow {
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub class: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub pid: i64,
    #[serde(default)]
    pub mapped: bool,
}

impl HyprWindow {
    pub fn to_foreground(&self) -> Option<Foreground> {
        if self.class.is_empty() && self.title.is_empty() {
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

    pub fn resolve_identity(&self) -> ResolvedApp {
        let hint = WindowHint {
            class: self.class.clone(),
            instance: None,
            desktop_id: None,
            title: (!self.title.is_empty()).then(|| self.title.clone()),
            pid: self.pid_u32(),
        };
        AppIdentityResolver::global().resolve_live(&hint)
    }

    pub fn pid_u32(&self) -> Option<u32> {
        u32::try_from(self.pid).ok().filter(|&p| p > 1)
    }
}

/// Parsed subset of Hyprland `.socket2.sock` events.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HyprEvent {
    ActiveWindow { class: String, title: String },
    ActiveWindowV2 { address: Option<String> },
    WindowTitleV2 { address: String, title: String },
}

/// Parses one line from Hyprland's `.socket2.sock` event stream.
pub fn parse_event_line(line: &str) -> Option<HyprEvent> {
    let line = line.trim_end_matches(&['\r', '\n'][..]);
    let (event, data) = line.split_once(">>")?;
    match event {
        "activewindow" => {
            let (class, title) = data.split_once(',')?;
            Some(HyprEvent::ActiveWindow {
                class: class.to_owned(),
                title: title.to_owned(),
            })
        }
        "activewindowv2" => {
            let addr = data.trim();
            let normalized = if addr.is_empty() {
                None
            } else if addr.starts_with("0x") {
                Some(addr.to_owned())
            } else {
                Some(format!("0x{addr}"))
            };
            Some(HyprEvent::ActiveWindowV2 {
                address: normalized,
            })
        }
        "windowtitlev2" => {
            let (addr, title) = data.split_once(',')?;
            let addr = addr.trim();
            let normalized = if addr.starts_with("0x") {
                addr.to_owned()
            } else {
                format!("0x{addr}")
            };
            Some(HyprEvent::WindowTitleV2 {
                address: normalized,
                title: title.to_owned(),
            })
        }
        _ => None,
    }
}

/// Parses the JSON returned by `j/activewindow`.
pub fn parse_active_window_json(raw: &str) -> Result<Option<HyprWindow>, PlatformError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == "{}" {
        return Ok(None);
    }
    let window: HyprWindow = serde_json::from_str(trimmed)
        .map_err(|e| PlatformError::Backend(format!("malformed j/activewindow JSON: {e}")))?;
    if window.address.is_empty() && window.class.is_empty() {
        return Ok(None);
    }
    Ok(Some(window))
}

/// Parses the JSON array returned by `j/clients`.
pub fn parse_clients_json(raw: &str) -> Result<Vec<HyprWindow>, PlatformError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    serde_json::from_str(trimmed)
        .map_err(|e| PlatformError::Backend(format!("malformed j/clients JSON: {e}")))
}

fn normalize_address(address: &str) -> String {
    if address.starts_with("0x") {
        address.to_owned()
    } else {
        format!("0x{address}")
    }
}

fn escape_lua_single_quoted(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\'', "\\'")
}

/// Formats the Hyprland 0.56+ Lua IPC command to close a specific window by address.
pub fn close_window_command(address: &str) -> String {
    let addr = normalize_address(address);
    format!("dispatch hl.dsp.window.close({{ window = 'address:{addr}' }})")
}

/// Formats the legacy hyprlang IPC command to close a specific window by address.
pub fn close_window_command_legacy(address: &str) -> String {
    let addr = normalize_address(address);
    format!("dispatch closewindow address:{addr}")
}

/// Formats the Hyprland 0.56+ Lua IPC command to toggle DPMS.
pub fn dpms_command(off: bool) -> &'static str {
    if off {
        "dispatch hl.dsp.dpms({ action = 'off' })"
    } else {
        "dispatch hl.dsp.dpms({ action = 'on' })"
    }
}

/// Formats the legacy hyprlang IPC command to toggle DPMS.
pub fn dpms_command_legacy(off: bool) -> &'static str {
    if off {
        "dispatch dpms off"
    } else {
        "dispatch dpms on"
    }
}

/// Formats the Hyprland 0.56+ Lua IPC command to set or clear the grayscale screen shader.
pub fn grayscale_shader_command(shader_path: Option<&Path>) -> String {
    let value = match shader_path {
        Some(path) => escape_lua_single_quoted(&path.to_string_lossy()),
        None => String::new(),
    };
    format!("eval hl.config({{ decoration = {{ screen_shader = '{value}' }} }})")
}

/// Formats the legacy hyprlang IPC command to set or clear the grayscale screen shader.
pub fn grayscale_shader_command_legacy(shader_path: Option<&Path>) -> String {
    match shader_path {
        Some(path) => format!("keyword decoration:screen_shader {}", path.display()),
        None => "keyword decoration:screen_shader [[EMPTY]]".to_owned(),
    }
}

/// Path where Killjoy writes the grayscale GLSL shader under `$XDG_RUNTIME_DIR`.
pub fn grayscale_shader_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("killjoy").join("grayscale.glsl")
}

/// Client for Hyprland's Unix IPC sockets with live signature rediscovery.
#[derive(Debug, Clone)]
pub struct HyprlandClient {
    runtime_dir: PathBuf,
    instance_signature: Arc<RwLock<String>>,
    check_systemd_env: bool,
}

impl HyprlandClient {
    pub fn new(runtime_dir: PathBuf, instance_signature: String) -> Self {
        Self {
            runtime_dir,
            instance_signature: Arc::new(RwLock::new(instance_signature)),
            check_systemd_env: true,
        }
    }

    /// Creates a client that discovers restarted instances solely under `runtime_dir/hypr/`
    /// (without querying the host's `systemctl --user`). Useful for isolated tests.
    pub fn new_isolated(runtime_dir: PathBuf, instance_signature: String) -> Self {
        Self {
            runtime_dir,
            instance_signature: Arc::new(RwLock::new(instance_signature)),
            check_systemd_env: false,
        }
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    pub fn current_signature(&self) -> String {
        self.instance_signature
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    fn set_signature(&self, sig: String) {
        if let Ok(mut guard) = self.instance_signature.write() {
            *guard = sig;
        }
    }

    fn socket_path_for(&self, sig: &str, name: &str) -> PathBuf {
        self.runtime_dir.join("hypr").join(sig).join(name)
    }

    pub fn request_socket_path(&self) -> PathBuf {
        self.socket_path_for(&self.current_signature(), ".socket.sock")
    }

    pub fn event_socket_path(&self) -> PathBuf {
        self.socket_path_for(&self.current_signature(), ".socket2.sock")
    }

    pub fn shader_path(&self) -> PathBuf {
        grayscale_shader_path(&self.runtime_dir)
    }

    /// Checks whether a newer live Hyprland instance exists (via `systemd --user`
    /// or scanning `<runtime_dir>/hypr/`) and updates the active signature.
    pub fn refresh_signature(&self) -> Option<String> {
        let current = self.current_signature();

        // 1. Check systemd user environment if enabled.
        if self.check_systemd_env {
            if let Some(sd) = detect::read_systemd_user_environment() {
                if let Some(sig) = sd.hyprland_instance_signature {
                    if sig != current
                        && std::os::unix::net::UnixStream::connect(
                            self.socket_path_for(&sig, ".socket.sock"),
                        )
                        .is_ok()
                    {
                        tracing::info!(
                            old = %current,
                            new = %sig,
                            "discovered restarted Hyprland instance from systemd environment"
                        );
                        self.set_signature(sig.clone());
                        return Some(sig);
                    }
                }
            }
        }

        // 2. Scan `<runtime_dir>/hypr/*/.socket.sock` for the newest live instance.
        if let Some(sig) = detect::discover_hyprland_signature(&self.runtime_dir) {
            if sig != current {
                tracing::info!(
                    old = %current,
                    new = %sig,
                    "discovered restarted Hyprland instance under runtime dir"
                );
                self.set_signature(sig.clone());
            }
            return Some(sig);
        }

        None
    }

    /// Connects to `.socket.sock`, automatically rediscovering the live instance
    /// if the cached signature's socket is gone or refused.
    async fn connect_request_socket(&self) -> Result<UnixStream, PlatformError> {
        match UnixStream::connect(self.request_socket_path()).await {
            Ok(stream) => Ok(stream),
            Err(first_err) => {
                if self.refresh_signature().is_some() {
                    if let Ok(stream) = UnixStream::connect(self.request_socket_path()).await {
                        return Ok(stream);
                    }
                }
                Err(PlatformError::Unavailable(format!(
                    "Hyprland request socket unavailable: {first_err}"
                )))
            }
        }
    }

    /// Connects to `.socket2.sock`, automatically rediscovering the live instance.
    async fn connect_event_socket(&self) -> Result<UnixStream, PlatformError> {
        match UnixStream::connect(self.event_socket_path()).await {
            Ok(stream) => Ok(stream),
            Err(first_err) => {
                if self.refresh_signature().is_some() {
                    if let Ok(stream) = UnixStream::connect(self.event_socket_path()).await {
                        return Ok(stream);
                    }
                }
                Err(PlatformError::Unavailable(format!(
                    "Hyprland event socket unavailable: {first_err}"
                )))
            }
        }
    }

    /// Sends one command on `.socket.sock` and returns the full response.
    pub async fn request(&self, command: &str) -> Result<String, PlatformError> {
        let mut stream = self.connect_request_socket().await?;
        send_request(&mut stream, command).await
    }

    pub async fn active_window(&self) -> Result<Option<HyprWindow>, PlatformError> {
        let raw = self.request("j/activewindow").await?;
        parse_active_window_json(&raw)
    }

    pub async fn clients(&self) -> Result<Vec<HyprWindow>, PlatformError> {
        let raw = self.request("j/clients").await?;
        parse_clients_json(&raw)
    }

    async fn request_with_fallback(
        &self,
        primary: &str,
        fallback: &str,
    ) -> Result<(), PlatformError> {
        let reply = self.request(primary).await?;
        if check_ok_reply(primary, &reply).is_ok() {
            return Ok(());
        }
        let fallback_reply = self.request(fallback).await?;
        check_ok_reply(fallback, &fallback_reply)
    }

    pub async fn close_window(&self, address: &str) -> Result<(), PlatformError> {
        let primary = close_window_command(address);
        let fallback = close_window_command_legacy(address);
        self.request_with_fallback(&primary, &fallback).await
    }

    pub async fn set_dpms(&self, off: bool) -> Result<(), PlatformError> {
        self.request_with_fallback(dpms_command(off), dpms_command_legacy(off))
            .await
    }

    pub async fn set_grayscale(&self, enabled: bool) -> Result<(), PlatformError> {
        let (primary, fallback) = if enabled {
            let path = self.shader_path();
            if let Some(parent) = path.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&path, GRAYSCALE_SHADER_GLSL).await?;
            (
                grayscale_shader_command(Some(&path)),
                grayscale_shader_command_legacy(Some(&path)),
            )
        } else {
            (
                grayscale_shader_command(None),
                grayscale_shader_command_legacy(None),
            )
        };
        self.request_with_fallback(&primary, &fallback).await
    }
}

fn check_ok_reply(cmd: &str, reply: &str) -> Result<(), PlatformError> {
    let trimmed = reply.trim();
    if trimmed == "ok" || trimmed.is_empty() {
        Ok(())
    } else {
        Err(PlatformError::Backend(format!(
            "Hyprland rejected `{cmd}`: {trimmed}"
        )))
    }
}

async fn send_request<S>(stream: &mut S, command: &str) -> Result<String, PlatformError>
where
    S: AsyncReadExt + AsyncWriteExt + Unpin,
{
    stream.write_all(command.as_bytes()).await?;
    stream.shutdown().await?;
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await?;
    String::from_utf8(buf)
        .map_err(|e| PlatformError::Backend(format!("non-UTF-8 Hyprland reply: {e}")))
}

fn resolve_activewindow_event(class: &str, title: &str, pid: Option<u32>) -> Option<Foreground> {
    if class.is_empty() && title.is_empty() {
        return None;
    }
    let hint = WindowHint {
        class: class.to_owned(),
        instance: None,
        desktop_id: None,
        title: (!title.is_empty()).then(|| title.to_owned()),
        pid,
    };
    let resolved = AppIdentityResolver::global().resolve_live(&hint);
    Some(Foreground {
        app: resolved.id,
        title: (!title.is_empty()).then(|| title.to_owned()),
        pid,
        ..Foreground::default()
    })
}

/// Spawns a background task reading `.socket2.sock` and emitting foreground observations.
///
/// Automatically waits if Hyprland is not yet ready at start, and reconnects
/// (rediscovering a new `HYPRLAND_INSTANCE_SIGNATURE`) if Hyprland restarts.
pub async fn spawn_observer(
    client: HyprlandClient,
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    tokio::spawn(async move {
        let mut backoff = RECONNECT_MIN;
        let mut last_fg: Option<Foreground> = None;
        let mut emitted_initial = false;

        loop {
            if *stop.borrow() || tx.is_closed() {
                break;
            }

            let event_stream = match client.connect_event_socket().await {
                Ok(stream) => {
                    backoff = RECONNECT_MIN;
                    stream
                }
                Err(err) => {
                    tracing::debug!(error = %err, "Hyprland socket not ready; retrying");
                    tokio::select! {
                        biased;
                        _ = stop.changed() => {
                            if *stop.borrow() {
                                break;
                            }
                        }
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(RECONNECT_MAX);
                    continue;
                }
            };

            let initial = client.active_window().await.ok().flatten();
            let mut active_address = initial.as_ref().map(|w| w.address.clone());
            let current_fg = initial.as_ref().and_then(HyprWindow::to_foreground);

            if !emitted_initial || current_fg != last_fg {
                emitted_initial = true;
                last_fg = current_fg.clone();
                if tx
                    .send(Observation::new(
                        now_ms(),
                        ObservationKind::Foreground(current_fg),
                    ))
                    .await
                    .is_err()
                {
                    break;
                }
            }

            let mut reader = BufReader::new(event_stream);
            let mut line = String::new();
            let mut stopped = false;

            loop {
                line.clear();
                let read_res = tokio::select! {
                    biased;
                    _ = stop.changed() => {
                        if *stop.borrow() {
                            stopped = true;
                            break;
                        }
                        continue;
                    }
                    res = reader.read_line(&mut line) => res,
                };

                match read_res {
                    Ok(0) | Err(_) => {
                        tracing::warn!("Hyprland event socket closed; waiting for compositor");
                        break;
                    }
                    Ok(_) => {
                        let Some(event) = parse_event_line(&line) else {
                            continue;
                        };
                        match event {
                            HyprEvent::ActiveWindow { class, title } => {
                                // Query activewindow briefly to pick up PID for identity resolution
                                // (terminals/Electron/Flatpak) if available.
                                let pid = client
                                    .active_window()
                                    .await
                                    .ok()
                                    .flatten()
                                    .and_then(|w| w.pid_u32());
                                let fg = resolve_activewindow_event(&class, &title, pid);
                                if fg != last_fg {
                                    last_fg = fg.clone();
                                    if tx
                                        .send(Observation::new(
                                            now_ms(),
                                            ObservationKind::Foreground(fg),
                                        ))
                                        .await
                                        .is_err()
                                    {
                                        stopped = true;
                                        break;
                                    }
                                }
                            }
                            HyprEvent::ActiveWindowV2 { address } => {
                                active_address = address;
                            }
                            HyprEvent::WindowTitleV2 { address, title } => {
                                if active_address.as_deref() == Some(address.as_str()) {
                                    if let Some(mut fg) = last_fg.clone() {
                                        let new_title = (!title.is_empty()).then_some(title);
                                        if fg.title != new_title {
                                            fg.title = new_title;
                                            last_fg = Some(fg.clone());
                                            if tx
                                                .send(Observation::new(
                                                    now_ms(),
                                                    ObservationKind::Foreground(Some(fg)),
                                                ))
                                                .await
                                                .is_err()
                                            {
                                                stopped = true;
                                                break;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }

            if stopped {
                break;
            }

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

            tokio::select! {
                biased;
                _ = stop.changed() => {
                    if *stop.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(backoff) => {}
            }
            backoff = (backoff * 2).min(RECONNECT_MAX);
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::UnixListener;

    #[test]
    fn parses_activewindow_and_title_events_with_commas() {
        assert_eq!(
            parse_event_line("activewindow>>firefox,Killjoy, a screen time system\n"),
            Some(HyprEvent::ActiveWindow {
                class: "firefox".into(),
                title: "Killjoy, a screen time system".into(),
            })
        );
        assert_eq!(
            parse_event_line("activewindow>>,\n"),
            Some(HyprEvent::ActiveWindow {
                class: String::new(),
                title: String::new(),
            })
        );
        assert_eq!(
            parse_event_line("activewindowv2>>55a1234\n"),
            Some(HyprEvent::ActiveWindowV2 {
                address: Some("0x55a1234".into()),
            })
        );
        assert_eq!(
            parse_event_line("activewindowv2>>\n"),
            Some(HyprEvent::ActiveWindowV2 { address: None })
        );
        assert_eq!(
            parse_event_line("windowtitlev2>>55a1234,New, Title\n"),
            Some(HyprEvent::WindowTitleV2 {
                address: "0x55a1234".into(),
                title: "New, Title".into(),
            })
        );
        assert_eq!(parse_event_line("workspace>>2\n"), None);
    }

    #[test]
    fn parses_active_window_and_clients_json() {
        assert_eq!(parse_active_window_json("{}").unwrap(), None);
        let win = parse_active_window_json(
            r#"{"address":"0x1234","class":"foot","title":"shell","pid":4242,"mapped":true}"#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(win.class, "foot");
        assert_eq!(win.pid_u32(), Some(4242));
        assert_eq!(
            win.to_foreground(),
            Some(Foreground {
                app: "foot".into(),
                title: Some("shell".into()),
                pid: Some(4242),
                ..Foreground::default()
            })
        );

        let clients = parse_clients_json(
            r#"[{"address":"0x1","class":"a","title":"t1","pid":10,"mapped":true}]"#,
        )
        .unwrap();
        assert_eq!(clients.len(), 1);
    }

    #[test]
    fn formats_ipc_commands_correctly() {
        assert_eq!(
            close_window_command("0x55a1"),
            "dispatch hl.dsp.window.close({ window = 'address:0x55a1' })"
        );
        assert_eq!(
            close_window_command("55a1"),
            "dispatch hl.dsp.window.close({ window = 'address:0x55a1' })"
        );
        assert_eq!(
            close_window_command_legacy("55a1"),
            "dispatch closewindow address:0x55a1"
        );
        assert_eq!(
            dpms_command(true),
            "dispatch hl.dsp.dpms({ action = 'off' })"
        );
        assert_eq!(
            dpms_command(false),
            "dispatch hl.dsp.dpms({ action = 'on' })"
        );
        assert_eq!(dpms_command_legacy(true), "dispatch dpms off");
        assert_eq!(dpms_command_legacy(false), "dispatch dpms on");
        assert_eq!(
            grayscale_shader_command(Some(Path::new("/run/user/1000/killjoy/grayscale.glsl"))),
            "eval hl.config({ decoration = { screen_shader = '/run/user/1000/killjoy/grayscale.glsl' } })"
        );
        assert_eq!(
            grayscale_shader_command(None),
            "eval hl.config({ decoration = { screen_shader = '' } })"
        );
        assert_eq!(
            grayscale_shader_command_legacy(Some(Path::new(
                "/run/user/1000/killjoy/grayscale.glsl"
            ))),
            "keyword decoration:screen_shader /run/user/1000/killjoy/grayscale.glsl"
        );
        assert_eq!(
            grayscale_shader_command_legacy(None),
            "keyword decoration:screen_shader [[EMPTY]]"
        );
    }

    #[tokio::test]
    async fn send_request_round_trips_over_unix_socketpair() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let server_task = tokio::spawn(async move {
            let mut req = String::new();
            server.read_to_string(&mut req).await.unwrap();
            assert_eq!(req, "dispatch dpms off");
            server.write_all(b"ok").await.unwrap();
            server.shutdown().await.unwrap();
        });

        let reply = send_request(&mut client, "dispatch dpms off")
            .await
            .unwrap();
        server_task.await.unwrap();
        assert_eq!(reply, "ok");
    }

    /// Stand-in Hyprland instance using real Unix sockets under `<runtime_dir>/hypr/<sig>/`.
    struct StandInHyprland {
        dir: PathBuf,
        stop_tx: watch::Sender<bool>,
        event_tx: mpsc::Sender<String>,
        commands: Arc<std::sync::Mutex<Vec<String>>>,
    }

    impl StandInHyprland {
        fn start(runtime_dir: &Path, sig: &str, active_json: &str) -> Self {
            let dir = runtime_dir.join("hypr").join(sig);
            std::fs::create_dir_all(&dir).unwrap();
            let req_listener = UnixListener::bind(dir.join(".socket.sock")).unwrap();
            let evt_listener = UnixListener::bind(dir.join(".socket2.sock")).unwrap();
            let (stop_tx, mut stop_req) = watch::channel(false);
            let mut stop_evt = stop_tx.subscribe();
            let (event_tx, mut event_rx) = mpsc::channel::<String>(16);
            let commands = Arc::new(std::sync::Mutex::new(Vec::new()));

            let active_owned = active_json.to_owned();
            let commands_c = commands.clone();
            tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = stop_req.changed() => break,
                        res = req_listener.accept() => {
                            let Ok((mut stream, _)) = res else { break };
                            let active = active_owned.clone();
                            let cmds = commands_c.clone();
                            tokio::spawn(async move {
                                let mut req = String::new();
                                let _ = stream.read_to_string(&mut req).await;
                                cmds.lock().unwrap().push(req.clone());
                                let reply = if req == "j/activewindow" {
                                    active
                                } else {
                                    "ok".to_owned()
                                };
                                let _ = stream.write_all(reply.as_bytes()).await;
                                let _ = stream.shutdown().await;
                            });
                        }
                    }
                }
            });

            tokio::spawn(async move {
                loop {
                    let mut stream = tokio::select! {
                        biased;
                        _ = stop_evt.changed() => break,
                        res = evt_listener.accept() => match res {
                            Ok((s, _)) => s,
                            Err(_) => break,
                        }
                    };
                    loop {
                        tokio::select! {
                            biased;
                            _ = stop_evt.changed() => return,
                            msg = event_rx.recv() => match msg {
                                Some(line) => {
                                    if stream.write_all(line.as_bytes()).await.is_err() {
                                        break;
                                    }
                                }
                                None => return,
                            }
                        }
                    }
                }
            });

            Self {
                dir,
                stop_tx,
                event_tx,
                commands,
            }
        }

        fn shutdown(self) {
            let _ = self.stop_tx.send(true);
            let _ = std::fs::remove_file(self.dir.join(".socket.sock"));
            let _ = std::fs::remove_file(self.dir.join(".socket2.sock"));
        }
    }

    fn short_test_dir(prefix: &str) -> PathBuf {
        // Keep socket paths short (under SUN_LEN) and outside `/tmp`.
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_dir())
            .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target"));
        let unique = format!("{prefix}-{}-{}", std::process::id(), now_ms().0);
        let dir = base.join(unique);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[tokio::test]
    async fn recovers_from_pre_ready_start_and_compositor_restart_with_new_signature() {
        let runtime_dir = short_test_dir("killjoy-hypr-rec");
        let client = HyprlandClient::new_isolated(runtime_dir.clone(), "sig-1".into());
        let (tx, mut rx) = mpsc::channel(16);
        let (stop_tx, stop_rx) = watch::channel(false);

        // Start observer BEFORE Hyprland exists.
        spawn_observer(client.clone(), tx, stop_rx).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;

        // Bring up instance 1 (`sig-1`).
        let inst1 = StandInHyprland::start(
            &runtime_dir,
            "sig-1",
            r#"{"address":"0x1","class":"killjoy-app-one","title":"First","pid":0,"mapped":true}"#,
        );
        let first = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("first observation")
            .unwrap();
        assert_eq!(
            first.kind,
            ObservationKind::Foreground(Some(Foreground {
                app: "killjoy-app-one".into(),
                title: Some("First".into()),
                ..Foreground::default()
            }))
        );

        // Kill instance 1 -> observer must emit Foreground(None).
        inst1.shutdown();
        let cleared = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("cleared observation after compositor exit")
            .unwrap();
        assert_eq!(cleared.kind, ObservationKind::Foreground(None));

        // Bring up instance 2 with a NEW signature (`sig-2`).
        let inst2 = StandInHyprland::start(
            &runtime_dir,
            "sig-2",
            r#"{"address":"0x2","class":"killjoy-app-two","title":"Second","pid":0,"mapped":true}"#,
        );
        let recovered = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("recovered observation from sig-2")
            .unwrap();
        assert_eq!(
            recovered.kind,
            ObservationKind::Foreground(Some(Foreground {
                app: "killjoy-app-two".into(),
                title: Some("Second".into()),
                ..Foreground::default()
            }))
        );

        // Live events on instance 2 arrive too.
        inst2
            .event_tx
            .send("activewindow>>killjoy-app-three,Third\n".into())
            .await
            .unwrap();
        let live = tokio::time::timeout(Duration::from_secs(5), rx.recv())
            .await
            .expect("live event on sig-2")
            .unwrap();
        assert_eq!(
            live.kind,
            ObservationKind::Foreground(Some(Foreground {
                app: "killjoy-app-three".into(),
                title: Some("Third".into()),
                ..Foreground::default()
            }))
        );

        // Enforcer commands through the same client also automatically hit sig-2.
        client.close_window("0x2").await.unwrap();
        assert!(inst2
            .commands
            .lock()
            .unwrap()
            .iter()
            .any(|c| c.contains("0x2")));
        assert_eq!(client.current_signature(), "sig-2");

        let _ = stop_tx.send(true);
        inst2.shutdown();
        let _ = std::fs::remove_dir_all(&runtime_dir);
    }
}
