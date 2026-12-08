//! Wayland wlroots / ext-foreign-toplevel backend.
//!
//! - Uses `zwlr_foreign_toplevel_manager_v1` for active-window tracking and closing windows.
//! - Detects `ext_foreign_toplevel_list_v1` (read-only window list without focus state or close).
//! - Uses `zwlr_output_power_manager_v1` for compositor DPMS (screen off/on).
//! - Automatically recovers if the compositor starts late or restarts.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use killjoy_platform::{now_ms, Foreground, Observation, ObservationKind, PlatformError};
use tokio::sync::{mpsc, watch};
use wayland_client::backend::ObjectId;
use wayland_client::protocol::{wl_output, wl_registry};
use wayland_client::{event_created_child, Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::foreign_toplevel_list::v1::client::ext_foreign_toplevel_list_v1::ExtForeignToplevelListV1;
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
    self, ZwlrForeignToplevelHandleV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
    self, ZwlrForeignToplevelManagerV1, EVT_TOPLEVEL_OPCODE,
};
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_manager_v1::ZwlrOutputPowerManagerV1;
use wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_v1::{
    self, ZwlrOutputPowerV1,
};

use crate::detect::{self, WaylandProtocols};
use crate::fd_wait::StopPipe;
use crate::identity::{AppIdentityResolver, ResolvedApp, WindowHint};

const RECONNECT_MIN: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

/// `zwlr_foreign_toplevel_handle_v1::State::Activated` wire value.
const WLR_STATE_ACTIVATED: u32 = 2;

/// Connects to the running Wayland compositor, falling back to `systemd --user`
/// `WAYLAND_DISPLAY` or live `$XDG_RUNTIME_DIR/wayland-*` sockets if the initial
/// environment variable points at a dead socket after a compositor restart.
pub(crate) fn connect_wayland() -> Result<Connection, PlatformError> {
    if let Ok(conn) = Connection::connect_to_env() {
        return Ok(conn);
    }

    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);

    if let Some(sd) = detect::read_systemd_user_environment() {
        let rt = sd.xdg_runtime_dir.or_else(|| runtime_dir.clone());
        if let (Some(rt), Some(disp)) = (rt, sd.wayland_display) {
            let path = if disp.starts_with('/') {
                PathBuf::from(&disp)
            } else {
                rt.join(&disp)
            };
            if let Ok(stream) = UnixStream::connect(&path) {
                if let Ok(conn) = Connection::from_socket(stream) {
                    return Ok(conn);
                }
            }
        }
    }

    if let Some(rt) = runtime_dir {
        if let Some(disp) = detect::discover_wayland_socket(&rt) {
            if let Ok(stream) = UnixStream::connect(rt.join(&disp)) {
                if let Ok(conn) = Connection::from_socket(stream) {
                    return Ok(conn);
                }
            }
        }
    }

    Connection::connect_to_env()
        .map_err(|e| PlatformError::Unavailable(format!("Wayland connection failed: {e}")))
}

/// Parses a wlroots toplevel `state` byte array (`wl_array` of native-endian `u32`).
pub fn is_state_activated(bytes: &[u8]) -> bool {
    bytes.chunks_exact(4).any(|chunk| {
        u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) == WLR_STATE_ACTIVATED
    })
}

/// Probes the running Wayland compositor's registry for relevant protocol globals.
pub fn probe_protocols() -> Option<WaylandProtocols> {
    let conn = connect_wayland().ok()?;
    let display = conn.display();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = ProbeState::default();
    let _registry = display.get_registry(&qh, ());
    queue.roundtrip(&mut state).ok()?;
    Some(state.protocols)
}

#[derive(Default)]
struct ProbeState {
    protocols: WaylandProtocols,
}

impl Dispatch<wl_registry::WlRegistry, ()> for ProbeState {
    fn event(
        state: &mut Self,
        _proxy: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global { interface, .. } = event {
            if interface == ZwlrForeignToplevelManagerV1::interface().name {
                state.protocols.wlr_foreign_toplevel = true;
            } else if interface == ExtForeignToplevelListV1::interface().name {
                state.protocols.ext_foreign_toplevel_list = true;
            } else if interface == ExtIdleNotifierV1::interface().name {
                state.protocols.ext_idle_notify = true;
            } else if interface == ZwlrOutputPowerManagerV1::interface().name {
                state.protocols.wlr_output_power = true;
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ToplevelEntry {
    pending_app: String,
    pending_title: String,
    pending_activated: bool,
    app: String,
    title: String,
    activated: bool,
}

impl ToplevelEntry {
    fn commit(&mut self) {
        self.app = self.pending_app.clone();
        self.title = self.pending_title.clone();
        self.activated = self.pending_activated;
    }

    fn resolve_identity(&self) -> ResolvedApp {
        let hint = WindowHint {
            class: self.app.clone(),
            instance: None,
            desktop_id: None,
            title: (!self.title.is_empty()).then(|| self.title.clone()),
            pid: None,
        };
        AppIdentityResolver::global().resolve_live(&hint)
    }

    fn to_foreground(&self) -> Option<Foreground> {
        if self.app.is_empty() && self.title.is_empty() {
            return None;
        }
        let resolved = self.resolve_identity();
        Some(Foreground {
            app: resolved.id,
            title: (!self.title.is_empty()).then(|| self.title.clone()),
            ..Foreground::default()
        })
    }
}

struct WlrObserverState {
    manager: Option<ZwlrForeignToplevelManagerV1>,
    toplevels: HashMap<ObjectId, ToplevelEntry>,
    last_fg: Option<Foreground>,
    pending_observations: Vec<Observation>,
}

impl WlrObserverState {
    fn new(last_fg: Option<Foreground>) -> Self {
        Self {
            manager: None,
            toplevels: HashMap::new(),
            last_fg,
            pending_observations: Vec::new(),
        }
    }

    fn sync_foreground(&mut self) {
        let active = self
            .toplevels
            .values()
            .find(|t| t.activated)
            .and_then(ToplevelEntry::to_foreground);
        if active != self.last_fg {
            self.last_fg = active.clone();
            self.pending_observations.push(Observation::new(
                now_ms(),
                ObservationKind::Foreground(active),
            ));
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, ()> for WlrObserverState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == ZwlrForeignToplevelManagerV1::interface().name
                && state.manager.is_none()
            {
                let manager = registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(
                    name,
                    version.min(3),
                    qh,
                    (),
                );
                state.manager = Some(manager);
            }
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WlrObserverState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            state
                .toplevels
                .insert(toplevel.id(), ToplevelEntry::default());
        }
    }

    event_created_child!(WlrObserverState, ZwlrForeignToplevelManagerV1, [
        EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WlrObserverState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let id = proxy.id();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                state.toplevels.entry(id).or_default().pending_title = title;
            }
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                state.toplevels.entry(id).or_default().pending_app = app_id;
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state: raw } => {
                state.toplevels.entry(id).or_default().pending_activated = is_state_activated(&raw);
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                if let Some(entry) = state.toplevels.get_mut(&id) {
                    entry.commit();
                }
                state.sync_foreground();
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state.toplevels.remove(&id);
                proxy.destroy();
                state.sync_foreground();
            }
            _ => {}
        }
    }
}

/// Runs one connected wlroots observer session until stopped (`Ok(true)`) or disconnected (`Ok(false)`).
fn run_wlroots_session(
    tx: &mpsc::Sender<Observation>,
    stop_pipe: &StopPipe,
    last_fg: &mut Option<Foreground>,
) -> Result<bool, PlatformError> {
    let conn = connect_wayland()?;
    let display = conn.display();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = WlrObserverState::new(last_fg.clone());

    let _registry = display.get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| PlatformError::Backend(format!("Wayland registry roundtrip failed: {e}")))?;

    if state.manager.is_none() {
        return Err(PlatformError::Unavailable(
            "compositor does not advertise zwlr_foreign_toplevel_manager_v1".into(),
        ));
    }

    // Second roundtrip populates initial toplevel handles and their Done events.
    queue
        .roundtrip(&mut state)
        .map_err(|e| PlatformError::Backend(format!("Wayland toplevel roundtrip failed: {e}")))?;

    for obs in state.pending_observations.drain(..) {
        if tx.blocking_send(obs).is_err() {
            *last_fg = state.last_fg;
            return Ok(true);
        }
    }

    loop {
        if queue.dispatch_pending(&mut state).is_err() {
            *last_fg = state.last_fg;
            return Ok(false);
        }
        for obs in state.pending_observations.drain(..) {
            if tx.blocking_send(obs).is_err() {
                *last_fg = state.last_fg;
                return Ok(true);
            }
        }
        if queue.flush().is_err() {
            *last_fg = state.last_fg;
            return Ok(false);
        }

        let Some(guard) = queue.prepare_read() else {
            continue;
        };

        let ready = match stop_pipe.wait_readable(&guard.connection_fd()) {
            Ok(ready) => ready,
            Err(_) => {
                drop(guard);
                *last_fg = state.last_fg;
                return Ok(false);
            }
        };
        if !ready {
            drop(guard);
            *last_fg = state.last_fg;
            return Ok(true);
        }

        match guard.read() {
            Ok(_) => {}
            Err(wayland_client::backend::WaylandError::Io(ref io_err))
                if io_err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => {
                *last_fg = state.last_fg;
                return Ok(false);
            }
        }
    }
}

/// Spawns a Wayland `zwlr_foreign_toplevel_manager_v1` foreground observer task
/// with automatic reconnect if the compositor starts late or restarts.
pub async fn spawn_observer(
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let stop_pipe = Arc::new(StopPipe::from_watch(stop.clone())?);

    tokio::spawn(async move {
        let mut backoff = RECONNECT_MIN;
        let mut last_fg: Option<Foreground> = None;

        loop {
            if *stop.borrow() || tx.is_closed() {
                break;
            }

            let tx_c = tx.clone();
            let pipe_c = stop_pipe.clone();
            let prev_fg = last_fg.clone();

            let res = tokio::task::spawn_blocking(move || {
                let mut fg = prev_fg;
                let outcome = run_wlroots_session(&tx_c, &pipe_c, &mut fg);
                (outcome, fg)
            })
            .await;

            match res {
                Ok((Ok(true), _)) => break,
                Ok((Ok(false), fg)) => {
                    last_fg = fg;
                    backoff = RECONNECT_MIN;
                    tracing::warn!("wlroots Wayland connection lost; waiting to reconnect");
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
                Ok((Err(err), fg)) => {
                    last_fg = fg;
                    tracing::debug!(error = %err, "wlroots compositor not ready; retrying");
                }
                Err(_) => break,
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

/// Snapshot of a wlroots toplevel window.
#[derive(Debug, Clone)]
pub struct WlrWindow {
    pub app: String,
    pub title: String,
}

struct WlrCloseState {
    manager: Option<ZwlrForeignToplevelManagerV1>,
    handles: HashMap<ObjectId, (ZwlrForeignToplevelHandleV1, ToplevelEntry)>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for WlrCloseState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == ZwlrForeignToplevelManagerV1::interface().name
                && state.manager.is_none()
            {
                state.manager = Some(registry.bind::<ZwlrForeignToplevelManagerV1, _, _>(
                    name,
                    version.min(3),
                    qh,
                    (),
                ));
            }
        }
    }
}

impl Dispatch<ZwlrForeignToplevelManagerV1, ()> for WlrCloseState {
    fn event(
        state: &mut Self,
        _proxy: &ZwlrForeignToplevelManagerV1,
        event: zwlr_foreign_toplevel_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Toplevel { toplevel } = event {
            let id = toplevel.id();
            state
                .handles
                .insert(id, (toplevel, ToplevelEntry::default()));
        }
    }

    event_created_child!(WlrCloseState, ZwlrForeignToplevelManagerV1, [
        EVT_TOPLEVEL_OPCODE => (ZwlrForeignToplevelHandleV1, ())
    ]);
}

impl Dispatch<ZwlrForeignToplevelHandleV1, ()> for WlrCloseState {
    fn event(
        state: &mut Self,
        proxy: &ZwlrForeignToplevelHandleV1,
        event: zwlr_foreign_toplevel_handle_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        let id = proxy.id();
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                if let Some((_, entry)) = state.handles.get_mut(&id) {
                    entry.pending_title = title;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some((_, entry)) = state.handles.get_mut(&id) {
                    entry.pending_app = app_id;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                if let Some((_, entry)) = state.handles.get_mut(&id) {
                    entry.commit();
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                state.handles.remove(&id);
                proxy.destroy();
            }
            _ => {}
        }
    }
}

/// Closes all wlroots toplevels matching `app` (and optional exact `title`).
/// Returns the number of matching windows requested to close.
pub fn close_matching_windows(app: &str, title: Option<&str>) -> Result<usize, PlatformError> {
    close_where(|resolved, w_title| {
        resolved.matches_target(app) && title.is_none_or(|expected| w_title == expected)
    })
}

/// Closes all wlroots toplevels for which `predicate(&resolved, title)` returns `true`.
pub fn close_where<F>(mut predicate: F) -> Result<usize, PlatformError>
where
    F: FnMut(&ResolvedApp, &str) -> bool,
{
    let conn = connect_wayland()?;
    let display = conn.display();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = WlrCloseState {
        manager: None,
        handles: HashMap::new(),
    };
    let _registry = display.get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| PlatformError::Backend(format!("Wayland registry roundtrip failed: {e}")))?;

    if state.manager.is_none() {
        return Err(PlatformError::Unavailable(
            "zwlr_foreign_toplevel_manager_v1 not advertised".into(),
        ));
    }

    queue
        .roundtrip(&mut state)
        .map_err(|e| PlatformError::Backend(format!("Wayland toplevel roundtrip failed: {e}")))?;

    let mut closed = 0usize;
    for (handle, entry) in state.handles.values() {
        let resolved = entry.resolve_identity();
        if predicate(&resolved, &entry.title) {
            handle.close();
            closed += 1;
        }
    }

    if closed > 0 {
        queue
            .roundtrip(&mut state)
            .map_err(|e| PlatformError::Backend(format!("Wayland close roundtrip failed: {e}")))?;
    }

    Ok(closed)
}

struct PowerState {
    manager: Option<ZwlrOutputPowerManagerV1>,
    outputs: Vec<wl_output::WlOutput>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for PowerState {
    fn event(
        state: &mut Self,
        registry: &wl_registry::WlRegistry,
        event: wl_registry::Event,
        _data: &(),
        _conn: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version,
        } = event
        {
            if interface == ZwlrOutputPowerManagerV1::interface().name && state.manager.is_none() {
                state.manager =
                    Some(registry.bind::<ZwlrOutputPowerManagerV1, _, _>(name, 1, qh, ()));
            } else if interface == wl_output::WlOutput::interface().name {
                state
                    .outputs
                    .push(registry.bind::<wl_output::WlOutput, _, _>(name, version.min(4), qh, ()));
            }
        }
    }
}

impl Dispatch<wl_output::WlOutput, ()> for PowerState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_output::WlOutput,
        _event: wl_output::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputPowerManagerV1, ()> for PowerState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrOutputPowerManagerV1,
        _event: wayland_protocols_wlr::output_power_management::v1::client::zwlr_output_power_manager_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ZwlrOutputPowerV1, ()> for PowerState {
    fn event(
        _state: &mut Self,
        _proxy: &ZwlrOutputPowerV1,
        _event: zwlr_output_power_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

/// Turns all outputs off (`off = true`) or on (`off = false`) using `zwlr_output_power_manager_v1`.
pub fn set_dpms(off: bool) -> Result<usize, PlatformError> {
    let conn = connect_wayland()?;
    let display = conn.display();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = PowerState {
        manager: None,
        outputs: Vec::new(),
    };
    let _registry = display.get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| PlatformError::Backend(format!("Wayland registry roundtrip failed: {e}")))?;

    let Some(manager) = state.manager.clone() else {
        return Err(PlatformError::Unavailable(
            "zwlr_output_power_manager_v1 not advertised".into(),
        ));
    };

    let mode = if off {
        zwlr_output_power_v1::Mode::Off
    } else {
        zwlr_output_power_v1::Mode::On
    };

    let mut controllers = Vec::with_capacity(state.outputs.len());
    for output in &state.outputs {
        let power = manager.get_output_power(output, &qh, ());
        power.set_mode(mode);
        controllers.push(power);
    }

    queue
        .roundtrip(&mut state)
        .map_err(|e| PlatformError::Backend(format!("Wayland power roundtrip failed: {e}")))?;

    let count = controllers.len();
    for power in controllers {
        power.destroy();
    }
    let _ = queue.flush();
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_activated_state_array() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&0u32.to_ne_bytes()); // Maximized
        bytes.extend_from_slice(&2u32.to_ne_bytes()); // Activated
        assert!(is_state_activated(&bytes));

        let inactive = 1u32.to_ne_bytes(); // Minimized
        assert!(!is_state_activated(&inactive));
        assert!(!is_state_activated(&[]));
    }
}
