//! X11 EWMH observer and enforcer using `x11rb`.
//!
//! Tracks `_NET_ACTIVE_WINDOW`, `WM_CLASS`, `_GTK_APPLICATION_ID`, and
//! `_NET_WM_NAME` / `WM_NAME`, observes idle/active via `MIT-SCREEN-SAVER`,
//! closes windows with `_NET_CLOSE_WINDOW` (escalating to `_NET_WM_PID`),
//! and controls display power through the X11 DPMS extension.

use std::time::Duration;

use killjoy_platform::{now_ms, Foreground, Observation, ObservationKind, PlatformError};
use tokio::sync::{mpsc, watch};
use x11rb::connection::Connection;
use x11rb::protocol::dpms::{ConnectionExt as _, DPMSMode};
use x11rb::protocol::screensaver::ConnectionExt as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageData, ClientMessageEvent,
    ConnectionExt, EventMask, Window, CLIENT_MESSAGE_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use crate::detect;
use crate::fd_wait::StopPipe;
use crate::identity::{AppIdentityResolver, ResolvedApp, WindowHint};

const RECONNECT_MIN: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// Parses X11 `WM_CLASS` (`instance\0class\0`) into `(instance, class)`.
pub fn parse_wm_class_pair(raw: &[u8]) -> (Option<String>, Option<String>) {
    let mut parts = raw.split(|&b| b == 0);
    let instance = parts
        .next()
        .map(|s| String::from_utf8_lossy(s).trim().to_owned())
        .filter(|s| !s.is_empty());
    let class = parts
        .next()
        .map(|s| String::from_utf8_lossy(s).trim().to_owned())
        .filter(|s| !s.is_empty());
    (instance, class)
}

/// Parses X11 `WM_CLASS` (`instance\0class\0`) into the class name (falling back
/// to instance if class is empty).
pub fn parse_wm_class(raw: &[u8]) -> Option<String> {
    let (instance, class) = parse_wm_class_pair(raw);
    class.or(instance)
}

/// Decodes a window title property (`_NET_WM_NAME` UTF-8 or `WM_NAME`).
pub fn decode_title(raw: &[u8]) -> Option<String> {
    let trimmed = String::from_utf8_lossy(raw)
        .trim_end_matches('\0')
        .to_owned();
    (!trimmed.is_empty()).then_some(trimmed)
}

/// Builds an EWMH `_NET_CLOSE_WINDOW` client message event sent to `root`.
pub fn build_close_window_event(window: Window, net_close_window: Atom) -> ClientMessageEvent {
    ClientMessageEvent {
        response_type: CLIENT_MESSAGE_EVENT,
        format: 32,
        sequence: 0,
        window,
        type_: net_close_window,
        // [timestamp (0 = current), source indication (2 = pager/WM tool), 0, 0, 0]
        data: ClientMessageData::from([0u32, 2, 0, 0, 0]),
    }
}

/// A window discovered via X11 EWMH properties.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct X11Window {
    pub id: Window,
    pub app: String,
    pub resolved: ResolvedApp,
    pub title: String,
    pub pid: Option<u32>,
}

struct EwmhAtoms {
    net_active_window: Atom,
    net_client_list: Atom,
    net_wm_name: Atom,
    net_wm_pid: Atom,
    net_wm_window_type: Atom,
    net_wm_window_type_desktop: Atom,
    net_wm_window_type_dock: Atom,
    net_wm_window_type_splash: Atom,
    net_wm_window_type_notification: Atom,
    net_close_window: Atom,
    gtk_application_id: Atom,
    utf8_string: Atom,
}

impl EwmhAtoms {
    fn intern(conn: &RustConnection) -> Result<Self, PlatformError> {
        let intern = |name: &[u8]| -> Result<Atom, PlatformError> {
            let reply = conn
                .intern_atom(false, name)
                .map_err(|e| PlatformError::Backend(format!("X11 intern_atom send failed: {e}")))?
                .reply()
                .map_err(|e| {
                    PlatformError::Backend(format!("X11 intern_atom reply failed: {e}"))
                })?;
            Ok(reply.atom)
        };

        Ok(Self {
            net_active_window: intern(b"_NET_ACTIVE_WINDOW")?,
            net_client_list: intern(b"_NET_CLIENT_LIST")?,
            net_wm_name: intern(b"_NET_WM_NAME")?,
            net_wm_pid: intern(b"_NET_WM_PID")?,
            net_wm_window_type: intern(b"_NET_WM_WINDOW_TYPE")?,
            net_wm_window_type_desktop: intern(b"_NET_WM_WINDOW_TYPE_DESKTOP")?,
            net_wm_window_type_dock: intern(b"_NET_WM_WINDOW_TYPE_DOCK")?,
            net_wm_window_type_splash: intern(b"_NET_WM_WINDOW_TYPE_SPLASH")?,
            net_wm_window_type_notification: intern(b"_NET_WM_WINDOW_TYPE_NOTIFICATION")?,
            net_close_window: intern(b"_NET_CLOSE_WINDOW")?,
            gtk_application_id: intern(b"_GTK_APPLICATION_ID")?,
            utf8_string: intern(b"UTF8_STRING")?,
        })
    }

    fn is_shell_window_type(&self, atom: Atom) -> bool {
        atom == self.net_wm_window_type_desktop
            || atom == self.net_wm_window_type_dock
            || atom == self.net_wm_window_type_splash
            || atom == self.net_wm_window_type_notification
    }
}

fn is_shell_window(conn: &RustConnection, window: Window, atoms: &EwmhAtoms) -> bool {
    let Ok(cookie) = conn.get_property(
        false,
        window,
        atoms.net_wm_window_type,
        AtomEnum::ATOM,
        0,
        16,
    ) else {
        return false;
    };
    let Ok(reply) = cookie.reply() else {
        return false;
    };
    reply
        .value32()
        .map(|mut it| it.any(|atom| atoms.is_shell_window_type(atom)))
        .unwrap_or(false)
}

fn read_active_window_id(
    conn: &RustConnection,
    root: Window,
    atoms: &EwmhAtoms,
) -> Result<Option<Window>, PlatformError> {
    let reply = conn
        .get_property(false, root, atoms.net_active_window, AtomEnum::WINDOW, 0, 1)
        .map_err(|e| PlatformError::Backend(format!("X11 get_property failed: {e}")))?
        .reply()
        .map_err(|e| PlatformError::Backend(format!("X11 get_property reply failed: {e}")))?;
    let id = reply.value32().and_then(|mut it| it.next()).unwrap_or(0);
    Ok((id != 0).then_some(id))
}

fn read_window_info(conn: &RustConnection, window: Window, atoms: &EwmhAtoms) -> Option<X11Window> {
    let (instance, class) = conn
        .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| parse_wm_class_pair(&r.value))
        .unwrap_or((None, None));

    let gtk_app_id = conn
        .get_property(
            false,
            window,
            atoms.gtk_application_id,
            atoms.utf8_string,
            0,
            1024,
        )
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| decode_title(&r.value));

    let title = conn
        .get_property(false, window, atoms.net_wm_name, atoms.utf8_string, 0, 1024)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| decode_title(&r.value))
        .or_else(|| {
            conn.get_property(false, window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 1024)
                .ok()
                .and_then(|c| c.reply().ok())
                .and_then(|r| decode_title(&r.value))
        })
        .unwrap_or_default();

    let raw_class = class
        .clone()
        .or_else(|| instance.clone())
        .unwrap_or_default();
    if raw_class.is_empty() && gtk_app_id.is_none() && title.is_empty() {
        return None;
    }

    let pid = conn
        .get_property(false, window, atoms.net_wm_pid, AtomEnum::CARDINAL, 0, 1)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().and_then(|mut it| it.next()))
        .filter(|&p| p > 1);

    let hint = WindowHint {
        class: raw_class,
        instance,
        desktop_id: gtk_app_id,
        title: (!title.is_empty()).then(|| title.clone()),
        pid,
    };
    let resolved = AppIdentityResolver::global().resolve_live(&hint);

    Some(X11Window {
        id: window,
        app: resolved.id.clone(),
        resolved,
        title,
        pid,
    })
}

fn window_to_foreground(win: &X11Window) -> Foreground {
    Foreground {
        app: win.app.clone(),
        title: (!win.title.is_empty()).then(|| win.title.clone()),
        pid: win.pid,
        ..Foreground::default()
    }
}

/// Resolves the best X11 display string, checking `preferred` first and falling
/// back to `systemd --user` environment if the preferred display is unreachable.
fn connect_x11(preferred: &str) -> Result<(RustConnection, usize), PlatformError> {
    if let Ok(pair) = RustConnection::connect(Some(preferred)) {
        return Ok(pair);
    }
    if let Some(sd) = detect::read_systemd_user_environment() {
        if let Some(display) = sd.display {
            if display != preferred {
                if let Ok(pair) = RustConnection::connect(Some(&display)) {
                    return Ok(pair);
                }
            }
        }
    }
    RustConnection::connect(Some(preferred))
        .map_err(|e| PlatformError::Unavailable(format!("X11 connect failed ({preferred}): {e}")))
}

/// Returns `true` if the X11 `MIT-SCREEN-SAVER` extension responds on `display`.
pub fn screensaver_available(display: &str) -> bool {
    let Ok((conn, screen_num)) = connect_x11(display) else {
        return false;
    };
    let root = conn.setup().roots[screen_num].root;
    conn.screensaver_query_info(root)
        .ok()
        .and_then(|c| c.reply().ok())
        .is_some()
}

/// Returns `true` if the X11 DPMS extension is available and reports DPMS-capable.
pub fn dpms_available(display: &str) -> bool {
    let Ok((conn, _)) = connect_x11(display) else {
        return false;
    };
    conn.dpms_capable()
        .ok()
        .and_then(|c| c.reply().ok())
        .map(|r| r.capable)
        .unwrap_or(false)
}

/// Lists EWMH client windows on the X11 display.
pub fn list_windows(display: &str) -> Result<Vec<X11Window>, PlatformError> {
    let (conn, screen_num) = connect_x11(display)?;
    let root = conn.setup().roots[screen_num].root;
    let atoms = EwmhAtoms::intern(&conn)?;

    let mut ids: Vec<Window> = conn
        .get_property(
            false,
            root,
            atoms.net_client_list,
            AtomEnum::WINDOW,
            0,
            4096,
        )
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().map(|it| it.collect()))
        .unwrap_or_default();

    if let Ok(Some(active)) = read_active_window_id(&conn, root, &atoms) {
        if !ids.contains(&active) {
            ids.push(active);
        }
    }

    let mut out = Vec::new();
    for id in ids {
        if is_shell_window(&conn, id, &atoms) {
            continue;
        }
        if let Some(info) = read_window_info(&conn, id, &atoms) {
            out.push(info);
        }
    }
    Ok(out)
}

/// Sends `_NET_CLOSE_WINDOW` for a single X11 window id.
pub fn send_close_window(display: &str, window: Window) -> Result<(), PlatformError> {
    let (conn, screen_num) = connect_x11(display)?;
    let root = conn.setup().roots[screen_num].root;
    let atoms = EwmhAtoms::intern(&conn)?;

    let event = build_close_window_event(window, atoms.net_close_window);
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        event,
    )
    .map_err(|e| PlatformError::Backend(format!("X11 send_event failed: {e}")))?
    .check()
    .map_err(|e| PlatformError::Backend(format!("X11 send_event check failed: {e}")))?;
    Ok(())
}

/// Turns X11 displays off or on using the DPMS extension.
pub fn set_dpms(display: &str, off: bool) -> Result<(), PlatformError> {
    let (conn, _screen_num) = connect_x11(display)?;

    let capable = conn
        .dpms_capable()
        .map_err(|e| PlatformError::Unavailable(format!("X11 DPMS extension unavailable: {e}")))?
        .reply()
        .map_err(|e| PlatformError::Unavailable(format!("X11 DPMS reply failed: {e}")))?
        .capable;
    if !capable {
        return Err(PlatformError::Unavailable(
            "X11 display reports DPMS not capable".into(),
        ));
    }

    let _ = conn.dpms_enable();
    let mode = if off { DPMSMode::OFF } else { DPMSMode::ON };
    conn.dpms_force_level(mode)
        .map_err(|e| PlatformError::Backend(format!("X11 dpms_force_level failed: {e}")))?;
    conn.flush()
        .map_err(|e| PlatformError::Backend(format!("X11 flush failed: {e}")))?;
    Ok(())
}

/// Runs one connected X11 foreground observation session until stopped or disconnected.
/// Returns `true` if stopped cleanly, `false` if the X11 server disconnected.
fn run_x11_session(
    display: &str,
    tx: &mpsc::Sender<Observation>,
    stop_pipe: &StopPipe,
    last_fg: &mut Option<Foreground>,
    emitted_initial: &mut bool,
) -> Result<bool, PlatformError> {
    let (conn, screen_num) = connect_x11(display)?;
    let root = conn.setup().roots[screen_num].root;
    let atoms = EwmhAtoms::intern(&conn)?;

    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .map_err(|e| PlatformError::Backend(format!("X11 root event mask failed: {e}")))?;
    conn.flush()
        .map_err(|e| PlatformError::Backend(format!("X11 flush failed: {e}")))?;

    let mut active_id = read_active_window_id(&conn, root, &atoms).ok().flatten();
    if let Some(id) = active_id {
        let _ = conn.change_window_attributes(
            id,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
        );
        let _ = conn.flush();
    }
    let current_fg = active_id
        .and_then(|id| read_window_info(&conn, id, &atoms))
        .map(|w| window_to_foreground(&w));

    if !*emitted_initial || current_fg != *last_fg {
        *emitted_initial = true;
        *last_fg = current_fg.clone();
        if tx
            .blocking_send(Observation::new(
                now_ms(),
                ObservationKind::Foreground(current_fg),
            ))
            .is_err()
        {
            return Ok(true);
        }
    }

    loop {
        let mut changed = false;
        loop {
            match conn.poll_for_event() {
                Ok(Some(Event::PropertyNotify(ev))) => {
                    let root_focus_changed =
                        ev.window == root && ev.atom == atoms.net_active_window;
                    let active_meta_changed = Some(ev.window) == active_id
                        && (ev.atom == atoms.net_wm_name
                            || ev.atom == Atom::from(AtomEnum::WM_NAME)
                            || ev.atom == Atom::from(AtomEnum::WM_CLASS)
                            || ev.atom == atoms.gtk_application_id);
                    if root_focus_changed || active_meta_changed {
                        changed = true;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => return Ok(false),
            }
        }

        if changed {
            let new_active = match read_active_window_id(&conn, root, &atoms) {
                Ok(id) => id,
                Err(_) => return Ok(false),
            };
            if new_active != active_id {
                active_id = new_active;
                if let Some(id) = active_id {
                    let _ = conn.change_window_attributes(
                        id,
                        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
                    );
                    let _ = conn.flush();
                }
            }
            let fg = active_id
                .and_then(|id| read_window_info(&conn, id, &atoms))
                .map(|w| window_to_foreground(&w));
            if fg != *last_fg {
                *last_fg = fg.clone();
                if tx
                    .blocking_send(Observation::new(now_ms(), ObservationKind::Foreground(fg)))
                    .is_err()
                {
                    return Ok(true);
                }
            }
        }

        match stop_pipe.wait_readable(conn.stream()) {
            Ok(true) => {}
            Ok(false) => return Ok(true),
            Err(_) => return Ok(false),
        }
    }
}

/// Spawns an X11 EWMH foreground window observer task that automatically
/// recovers if the X11 server starts late or restarts.
pub async fn spawn_observer(
    display_name: String,
    tx: mpsc::Sender<Observation>,
    stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let stop_pipe = StopPipe::from_watch(stop.clone())?;
    let mut stop_rx = stop;

    tokio::spawn(async move {
        let mut backoff = RECONNECT_MIN;
        let mut last_fg: Option<Foreground> = None;
        let mut emitted_initial = false;
        let stop_pipe = std::sync::Arc::new(stop_pipe);

        loop {
            if *stop_rx.borrow() || tx.is_closed() {
                break;
            }
            let disp = display_name.clone();
            let tx_c = tx.clone();
            let pipe_c = stop_pipe.clone();
            let prev_fg = last_fg.clone();
            let prev_emitted = emitted_initial;

            let res = tokio::task::spawn_blocking(move || {
                let mut fg = prev_fg;
                let mut emitted = prev_emitted;
                let outcome = run_x11_session(&disp, &tx_c, &pipe_c, &mut fg, &mut emitted);
                (outcome, fg, emitted)
            })
            .await;

            match res {
                Ok((Ok(true), _, _)) => break,
                Ok((Ok(false), fg, emitted)) => {
                    last_fg = fg;
                    emitted_initial = emitted;
                    backoff = RECONNECT_MIN;
                    tracing::warn!(x11_display = %display_name, "X11 connection lost; waiting to reconnect");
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
                }
                Ok((Err(err), fg, emitted)) => {
                    last_fg = fg;
                    emitted_initial = emitted;
                    tracing::debug!(x11_display = %display_name, error = %err, "X11 not ready; retrying");
                }
                Err(_) => break,
            }

            tokio::select! {
                biased;
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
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

/// Spawns an X11 `MIT-SCREEN-SAVER` idle/active observer task with automatic reconnect.
pub async fn spawn_idle_observer(
    display: String,
    timeout_ms: u32,
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let threshold_ms = timeout_ms.max(1_000);

    tokio::spawn(async move {
        let mut is_idle = false;
        let mut backoff = RECONNECT_MIN;

        loop {
            if *stop.borrow() || tx.is_closed() {
                break;
            }
            let disp = display.clone();
            let query = tokio::task::spawn_blocking(move || -> Option<u32> {
                let (conn, screen_num) = connect_x11(&disp).ok()?;
                let root = conn.setup().roots[screen_num].root;
                let reply = conn.screensaver_query_info(root).ok()?.reply().ok()?;
                Some(reply.ms_since_user_input)
            })
            .await
            .ok()
            .flatten();

            let sleep_for = match query {
                Some(idle_ms) => {
                    backoff = RECONNECT_MIN;
                    let now_idle = idle_ms >= threshold_ms;
                    if now_idle != is_idle {
                        is_idle = now_idle;
                        let kind = if is_idle {
                            ObservationKind::Idle
                        } else {
                            ObservationKind::Active
                        };
                        if tx.send(Observation::new(now_ms(), kind)).await.is_err() {
                            break;
                        }
                    }
                    if is_idle {
                        Duration::from_millis(500)
                    } else {
                        let remaining = threshold_ms.saturating_sub(idle_ms) as u64;
                        Duration::from_millis(remaining.clamp(250, 1_000))
                    }
                }
                None => {
                    let wait = backoff;
                    backoff = (backoff * 2).min(RECONNECT_MAX);
                    wait
                }
            };

            tokio::select! {
                biased;
                _ = stop.changed() => {
                    if *stop.borrow() {
                        break;
                    }
                }
                _ = tokio::time::sleep(sleep_for) => {}
            }
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_wm_class_extracting_class_name() {
        assert_eq!(
            parse_wm_class(b"Navigator\0firefox\0"),
            Some("firefox".into())
        );
        assert_eq!(
            parse_wm_class_pair(b"google-chrome\0Google-chrome\0"),
            (Some("google-chrome".into()), Some("Google-chrome".into()))
        );
        assert_eq!(parse_wm_class(b"xterm\0\0"), Some("xterm".into()));
        assert_eq!(parse_wm_class(b"\0\0"), None);
        assert_eq!(parse_wm_class(b""), None);
    }

    #[test]
    fn decodes_window_titles() {
        assert_eq!(decode_title(b"Killjoy\0"), Some("Killjoy".into()));
        assert_eq!(decode_title(b""), None);
        assert_eq!(decode_title(b"\0"), None);
    }

    #[test]
    fn builds_ewmh_close_window_event() {
        let ev = build_close_window_event(0x4200001, 314);
        assert_eq!(ev.response_type, CLIENT_MESSAGE_EVENT);
        assert_eq!(ev.format, 32);
        assert_eq!(ev.window, 0x4200001);
        assert_eq!(ev.type_, 314);
        assert_eq!(ev.data.as_data32(), [0, 2, 0, 0, 0]);
    }
}
