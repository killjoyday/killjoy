//! Hyprland IPC observer and enforcer.
//!
//! Uses `.socket2.sock` for live focus and title events and `.socket.sock` for
//! JSON queries (`j/activewindow`, `j/clients`) and dispatch/keyword commands.

use std::path::{Path, PathBuf};

use mast_platform::{now_ms, Foreground, Observation, ObservationKind, PlatformError};
use serde::Deserialize;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, watch};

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
        Some(Foreground {
            app: self.class.clone(),
            title: (!self.title.is_empty()).then(|| self.title.clone()),
            domain: None,
        })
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

/// Path where Mast writes the grayscale GLSL shader under `$XDG_RUNTIME_DIR`.
pub fn grayscale_shader_path(runtime_dir: &Path) -> PathBuf {
    runtime_dir.join("mast").join("grayscale.glsl")
}

/// Client for Hyprland's Unix IPC sockets.
#[derive(Debug, Clone)]
pub struct HyprlandClient {
    runtime_dir: PathBuf,
    instance_signature: String,
}

impl HyprlandClient {
    pub fn new(runtime_dir: PathBuf, instance_signature: String) -> Self {
        Self {
            runtime_dir,
            instance_signature,
        }
    }

    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }

    pub fn request_socket_path(&self) -> PathBuf {
        self.runtime_dir
            .join("hypr")
            .join(&self.instance_signature)
            .join(".socket.sock")
    }

    pub fn event_socket_path(&self) -> PathBuf {
        self.runtime_dir
            .join("hypr")
            .join(&self.instance_signature)
            .join(".socket2.sock")
    }

    pub fn shader_path(&self) -> PathBuf {
        grayscale_shader_path(&self.runtime_dir)
    }

    /// Sends one command on `.socket.sock` and returns the full response.
    pub async fn request(&self, command: &str) -> Result<String, PlatformError> {
        let mut stream = UnixStream::connect(self.request_socket_path())
            .await
            .map_err(|e| {
                PlatformError::Unavailable(format!("Hyprland request socket unavailable: {e}"))
            })?;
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

/// Spawns a background task reading `.socket2.sock` and emitting foreground observations.
pub async fn spawn_observer(
    client: HyprlandClient,
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let event_stream = UnixStream::connect(client.event_socket_path())
        .await
        .map_err(|e| {
            PlatformError::Unavailable(format!("Hyprland event socket unavailable: {e}"))
        })?;

    let initial = client.active_window().await.ok().flatten();
    let mut active_address = initial.as_ref().map(|w| w.address.clone());
    let mut last_fg = initial.as_ref().and_then(HyprWindow::to_foreground);

    // Emit initial foreground state so subscribers know what is focused on start.
    if tx
        .send(Observation::new(
            now_ms(),
            ObservationKind::Foreground(last_fg.clone()),
        ))
        .await
        .is_err()
    {
        return Ok(());
    }

    tokio::spawn(async move {
        let mut reader = BufReader::new(event_stream);
        let mut line = String::new();
        loop {
            line.clear();
            let read_res = tokio::select! {
                biased;
                _ = stop.changed() => {
                    if *stop.borrow() {
                        break;
                    }
                    continue;
                }
                res = reader.read_line(&mut line) => res,
            };

            match read_res {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let Some(event) = parse_event_line(&line) else {
                        continue;
                    };
                    match event {
                        HyprEvent::ActiveWindow { class, title } => {
                            let fg = if class.is_empty() && title.is_empty() {
                                None
                            } else {
                                Some(Foreground {
                                    app: class,
                                    title: (!title.is_empty()).then_some(title),
                                    domain: None,
                                })
                            };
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
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_activewindow_and_title_events_with_commas() {
        assert_eq!(
            parse_event_line("activewindow>>firefox,Mast, a screen time system\n"),
            Some(HyprEvent::ActiveWindow {
                class: "firefox".into(),
                title: "Mast, a screen time system".into(),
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
                domain: None,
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
            grayscale_shader_command(Some(Path::new("/run/user/1000/mast/grayscale.glsl"))),
            "eval hl.config({ decoration = { screen_shader = '/run/user/1000/mast/grayscale.glsl' } })"
        );
        assert_eq!(
            grayscale_shader_command(None),
            "eval hl.config({ decoration = { screen_shader = '' } })"
        );
        assert_eq!(
            grayscale_shader_command_legacy(Some(Path::new("/run/user/1000/mast/grayscale.glsl"))),
            "keyword decoration:screen_shader /run/user/1000/mast/grayscale.glsl"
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
}
