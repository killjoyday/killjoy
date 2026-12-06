//! X11 EWMH observer and enforcer using `x11rb`.
//!
//! Tracks `_NET_ACTIVE_WINDOW`, `WM_CLASS`, and `_NET_WM_NAME` / `WM_NAME`,
//! closes windows with `_NET_CLOSE_WINDOW` (escalating to `_NET_WM_PID`),
//! and controls display power through the X11 DPMS extension.

use mast_platform::{now_ms, Foreground, Observation, ObservationKind, PlatformError};
use tokio::sync::{mpsc, watch};
use x11rb::connection::Connection;
use x11rb::protocol::dpms::{ConnectionExt as _, DPMSMode};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeWindowAttributesAux, ClientMessageData, ClientMessageEvent,
    ConnectionExt, EventMask, Window, CLIENT_MESSAGE_EVENT,
};
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;

use crate::fd_wait::StopPipe;

/// Parses X11 `WM_CLASS` (`instance\0class\0`) into the class name (falling back
/// to instance if class is empty).
pub fn parse_wm_class(raw: &[u8]) -> Option<String> {
    let mut parts = raw.split(|&b| b == 0);
    let instance = parts
        .next()
        .map(|s| String::from_utf8_lossy(s).trim().to_owned())
        .unwrap_or_default();
    let class = parts
        .next()
        .map(|s| String::from_utf8_lossy(s).trim().to_owned())
        .unwrap_or_default();

    if !class.is_empty() {
        Some(class)
    } else if !instance.is_empty() {
        Some(instance)
    } else {
        None
    }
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
    pub title: String,
    pub pid: Option<u32>,
}

struct EwmhAtoms {
    net_active_window: Atom,
    net_client_list: Atom,
    net_wm_name: Atom,
    net_wm_pid: Atom,
    net_close_window: Atom,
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
            net_close_window: intern(b"_NET_CLOSE_WINDOW")?,
            utf8_string: intern(b"UTF8_STRING")?,
        })
    }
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
    let class_reply = conn
        .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 1024)
        .ok()?
        .reply()
        .ok()?;
    let app = parse_wm_class(&class_reply.value).unwrap_or_default();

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

    if app.is_empty() && title.is_empty() {
        return None;
    }

    let pid = conn
        .get_property(false, window, atoms.net_wm_pid, AtomEnum::CARDINAL, 0, 1)
        .ok()
        .and_then(|c| c.reply().ok())
        .and_then(|r| r.value32().and_then(|mut it| it.next()))
        .filter(|&p| p > 1);

    Some(X11Window {
        id: window,
        app,
        title,
        pid,
    })
}

fn window_to_foreground(win: &X11Window) -> Foreground {
    Foreground {
        app: win.app.clone(),
        title: (!win.title.is_empty()).then(|| win.title.clone()),
        domain: None,
    }
}

/// Lists EWMH client windows on the X11 display.
pub fn list_windows(display: &str) -> Result<Vec<X11Window>, PlatformError> {
    let (conn, screen_num) = RustConnection::connect(Some(display))
        .map_err(|e| PlatformError::Unavailable(format!("X11 connect failed: {e}")))?;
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
        if let Some(info) = read_window_info(&conn, id, &atoms) {
            out.push(info);
        }
    }
    Ok(out)
}

/// Sends `_NET_CLOSE_WINDOW` for a single X11 window id.
pub fn send_close_window(display: &str, window: Window) -> Result<(), PlatformError> {
    let (conn, screen_num) = RustConnection::connect(Some(display))
        .map_err(|e| PlatformError::Unavailable(format!("X11 connect failed: {e}")))?;
    let root = conn.setup().roots[screen_num].root;
    let atoms = EwmhAtoms::intern(&conn)?;

    let event = build_close_window_event(window, atoms.net_close_window);
    conn.send_event(
        false,
        root,
        EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
        event,
    )
    .map_err(|e| PlatformError::Backend(format!("X11 send_event failed: {e}")))?;
    conn.flush()
        .map_err(|e| PlatformError::Backend(format!("X11 flush failed: {e}")))?;
    Ok(())
}

/// Turns X11 displays off or on using the DPMS extension.
pub fn set_dpms(display: &str, off: bool) -> Result<(), PlatformError> {
    let (conn, _screen_num) = RustConnection::connect(Some(display))
        .map_err(|e| PlatformError::Unavailable(format!("X11 connect failed: {e}")))?;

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

/// Spawns an X11 EWMH foreground window observer task.
pub async fn spawn_observer(
    display: String,
    tx: mpsc::Sender<Observation>,
    stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let (conn, screen_num) = RustConnection::connect(Some(&display))
        .map_err(|e| PlatformError::Unavailable(format!("X11 connect failed: {e}")))?;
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
    let mut last_fg = active_id
        .and_then(|id| read_window_info(&conn, id, &atoms))
        .map(|w| window_to_foreground(&w));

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

    let stop_pipe = StopPipe::from_watch(stop)?;

    tokio::task::spawn_blocking(move || loop {
        let mut changed = false;
        loop {
            match conn.poll_for_event() {
                Ok(Some(Event::PropertyNotify(ev))) => {
                    let root_focus_changed =
                        ev.window == root && ev.atom == atoms.net_active_window;
                    let active_meta_changed = Some(ev.window) == active_id
                        && (ev.atom == atoms.net_wm_name
                            || ev.atom == Atom::from(AtomEnum::WM_NAME)
                            || ev.atom == Atom::from(AtomEnum::WM_CLASS));
                    if root_focus_changed || active_meta_changed {
                        changed = true;
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => break,
                Err(_) => return,
            }
        }

        if changed {
            let new_active = read_active_window_id(&conn, root, &atoms).ok().flatten();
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
            if fg != last_fg {
                last_fg = fg.clone();
                if tx
                    .blocking_send(Observation::new(now_ms(), ObservationKind::Foreground(fg)))
                    .is_err()
                {
                    break;
                }
            }
        }

        match stop_pipe.wait_readable(conn.stream()) {
            Ok(true) => {}
            Ok(false) | Err(_) => break,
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
        assert_eq!(parse_wm_class(b"xterm\0\0"), Some("xterm".into()));
        assert_eq!(parse_wm_class(b"\0\0"), None);
        assert_eq!(parse_wm_class(b""), None);
    }

    #[test]
    fn decodes_window_titles() {
        assert_eq!(decode_title(b"Mast\0"), Some("Mast".into()));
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
