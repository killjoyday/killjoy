//! Idle and session-lock observation and locking.
//!
//! - Idle / Active:
//!   - Wayland `ext-idle-notify-v1` where advertised by the compositor.
//!   - GNOME `org.gnome.Mutter.IdleMonitor` on GNOME sessions.
//!   - X11 `MIT-SCREEN-SAVER` (handled in `crate::x11`) on X11 sessions.
//!   - `systemd-logind` `IdleHint` as fallback.
//! - Locked / Unlocked and session locking:
//!   - `systemd-logind` (`org.freedesktop.login1.Session`) over the system D-Bus.
//!   - Session D-Bus screensavers (`org.freedesktop.ScreenSaver`,
//!     `org.gnome.ScreenSaver`, `org.xfce.ScreenSaver`) when logind is unavailable
//!     or as an additional lock/unlock source.

use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use killjoy_platform::{now_ms, Observation, ObservationKind, PlatformError};
use tokio::sync::{mpsc, watch};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use zbus::zvariant::OwnedObjectPath;

use crate::fd_wait::StopPipe;
use crate::wlroots;

/// Default inactivity timeout (60 seconds) used for `ext-idle-notify-v1`,
/// `MIT-SCREEN-SAVER`, and `Mutter.IdleMonitor`.
pub const DEFAULT_IDLE_TIMEOUT_MS: u32 = 60_000;

const RECONNECT_MIN: Duration = Duration::from_millis(250);
const RECONNECT_MAX: Duration = Duration::from_secs(5);

const LOGIN1_BUS: &str = "org.freedesktop.login1";
const LOGIN1_MANAGER_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_MANAGER_IFACE: &str = "org.freedesktop.login1.Manager";
const LOGIN1_USER_SELF_PATH: &str = "/org/freedesktop/login1/user/self";
const LOGIN1_USER_IFACE: &str = "org.freedesktop.login1.User";
const LOGIN1_SESSION_IFACE: &str = "org.freedesktop.login1.Session";

const MUTTER_IDLE_BUS: &str = "org.gnome.Mutter.IdleMonitor";
const MUTTER_IDLE_PATH: &str = "/org/gnome/Mutter/IdleMonitor/Core";
const MUTTER_IDLE_IFACE: &str = "org.gnome.Mutter.IdleMonitor";

/// Known session D-Bus screensaver endpoints: `(bus_name, object_path, interface)`.
const SCREENSAVER_ENDPOINTS: &[(&str, &str, &str)] = &[
    (
        "org.freedesktop.ScreenSaver",
        "/ScreenSaver",
        "org.freedesktop.ScreenSaver",
    ),
    (
        "org.gnome.ScreenSaver",
        "/org/gnome/ScreenSaver",
        "org.gnome.ScreenSaver",
    ),
    (
        "org.xfce.ScreenSaver",
        "/org/xfce/ScreenSaver",
        "org.xfce.ScreenSaver",
    ),
];

struct WaylandIdleState {
    notifier: Option<ExtIdleNotifierV1>,
    seat: Option<wl_seat::WlSeat>,
    pending: Vec<Observation>,
}

impl Dispatch<wl_registry::WlRegistry, ()> for WaylandIdleState {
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
            if interface == ExtIdleNotifierV1::interface().name && state.notifier.is_none() {
                state.notifier =
                    Some(registry.bind::<ExtIdleNotifierV1, _, _>(name, version.min(2), qh, ()));
            } else if interface == wl_seat::WlSeat::interface().name && state.seat.is_none() {
                state.seat =
                    Some(registry.bind::<wl_seat::WlSeat, _, _>(name, version.min(5), qh, ()));
            }
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for WaylandIdleState {
    fn event(
        _state: &mut Self,
        _proxy: &wl_seat::WlSeat,
        _event: wl_seat::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for WaylandIdleState {
    fn event(
        _state: &mut Self,
        _proxy: &ExtIdleNotifierV1,
        _event: wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotificationV1, ()> for WaylandIdleState {
    fn event(
        state: &mut Self,
        _proxy: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _data: &(),
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => {
                state
                    .pending
                    .push(Observation::new(now_ms(), ObservationKind::Idle));
            }
            ext_idle_notification_v1::Event::Resumed => {
                state
                    .pending
                    .push(Observation::new(now_ms(), ObservationKind::Active));
            }
            _ => {}
        }
    }
}

fn run_wayland_idle_session(
    timeout_ms: u32,
    tx: &mpsc::Sender<Observation>,
    stop_pipe: &StopPipe,
) -> Result<bool, PlatformError> {
    let conn = wlroots::connect_wayland()?;
    let display = conn.display();
    let mut queue = conn.new_event_queue();
    let qh = queue.handle();
    let mut state = WaylandIdleState {
        notifier: None,
        seat: None,
        pending: Vec::new(),
    };

    let _registry = display.get_registry(&qh, ());
    queue
        .roundtrip(&mut state)
        .map_err(|e| PlatformError::Backend(format!("Wayland registry roundtrip failed: {e}")))?;

    let (Some(notifier), Some(seat)) = (state.notifier.clone(), state.seat.clone()) else {
        return Err(PlatformError::Unavailable(
            "compositor does not advertise ext_idle_notifier_v1 or wl_seat".into(),
        ));
    };

    let _notification = notifier.get_idle_notification(timeout_ms, &seat, &qh, ());
    queue
        .flush()
        .map_err(|e| PlatformError::Backend(format!("Wayland flush failed: {e}")))?;

    loop {
        if queue.dispatch_pending(&mut state).is_err() {
            return Ok(false);
        }
        for obs in state.pending.drain(..) {
            if tx.blocking_send(obs).is_err() {
                return Ok(true);
            }
        }
        if queue.flush().is_err() {
            return Ok(false);
        }

        let Some(guard) = queue.prepare_read() else {
            continue;
        };

        let ready = match stop_pipe.wait_readable(&guard.connection_fd()) {
            Ok(ready) => ready,
            Err(_) => {
                drop(guard);
                return Ok(false);
            }
        };
        if !ready {
            drop(guard);
            return Ok(true);
        }

        match guard.read() {
            Ok(_) => {}
            Err(wayland_client::backend::WaylandError::Io(ref io_err))
                if io_err.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => return Ok(false),
        }
    }
}

/// Spawns a Wayland `ext-idle-notify-v1` observer task with automatic reconnect.
pub async fn spawn_wayland_idle_observer(
    timeout_ms: u32,
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let stop_pipe = Arc::new(StopPipe::from_watch(stop.clone())?);

    tokio::spawn(async move {
        let mut backoff = RECONNECT_MIN;
        loop {
            if *stop.borrow() || tx.is_closed() {
                break;
            }
            let tx_c = tx.clone();
            let pipe_c = stop_pipe.clone();
            let res = tokio::task::spawn_blocking(move || {
                run_wayland_idle_session(timeout_ms, &tx_c, &pipe_c)
            })
            .await;

            match res {
                Ok(Ok(true)) | Err(_) => break,
                Ok(Ok(false)) => {
                    backoff = RECONNECT_MIN;
                    tracing::debug!("Wayland idle connection closed; reconnecting");
                }
                Ok(Err(err)) => {
                    tracing::debug!(error = %err, "Wayland idle not ready; retrying");
                }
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

/// Returns `true` if `org.gnome.Mutter.IdleMonitor` answers `GetIdletime`.
pub async fn mutter_idle_is_available() -> bool {
    let Ok(conn) = zbus::Connection::session().await else {
        return false;
    };
    let Ok(proxy) =
        zbus::Proxy::new(&conn, MUTTER_IDLE_BUS, MUTTER_IDLE_PATH, MUTTER_IDLE_IFACE).await
    else {
        return false;
    };
    proxy.call::<_, _, u64>("GetIdletime", &()).await.is_ok()
}

/// Spawns an idle/active observer backed by GNOME's `org.gnome.Mutter.IdleMonitor`.
pub async fn spawn_mutter_idle_observer(
    timeout_ms: u32,
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let threshold_ms = u64::from(timeout_ms.max(1_000));

    tokio::spawn(async move {
        let mut is_idle = false;
        let mut backoff = RECONNECT_MIN;

        loop {
            if *stop.borrow() || tx.is_closed() {
                break;
            }
            let idle_ms = async {
                let conn = zbus::Connection::session().await.ok()?;
                let proxy =
                    zbus::Proxy::new(&conn, MUTTER_IDLE_BUS, MUTTER_IDLE_PATH, MUTTER_IDLE_IFACE)
                        .await
                        .ok()?;
                proxy.call::<_, _, u64>("GetIdletime", &()).await.ok()
            }
            .await;

            let sleep_for = match idle_ms {
                Some(ms) => {
                    backoff = RECONNECT_MIN;
                    let now_idle = ms >= threshold_ms;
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
                        let remaining = threshold_ms.saturating_sub(ms);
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

/// Resolves the current user's graphical/primary logind session object path.
pub async fn resolve_session_path(
    conn: &zbus::Connection,
) -> Result<OwnedObjectPath, PlatformError> {
    if let Ok(user_proxy) =
        zbus::Proxy::new(conn, LOGIN1_BUS, LOGIN1_USER_SELF_PATH, LOGIN1_USER_IFACE).await
    {
        if let Ok((id, path)) = user_proxy
            .get_property::<(String, OwnedObjectPath)>("Display")
            .await
        {
            if !id.is_empty() && path.as_str() != "/" {
                return Ok(path);
            }
        }
    }

    let manager = zbus::Proxy::new(conn, LOGIN1_BUS, LOGIN1_MANAGER_PATH, LOGIN1_MANAGER_IFACE)
        .await
        .map_err(|e| PlatformError::Unavailable(format!("logind Manager unavailable: {e}")))?;

    if let Ok(session_id) = std::env::var("XDG_SESSION_ID") {
        if !session_id.is_empty() {
            if let Ok(path) = manager
                .call::<_, _, OwnedObjectPath>("GetSession", &(session_id.as_str(),))
                .await
            {
                return Ok(path);
            }
        }
    }

    manager
        .call::<_, _, OwnedObjectPath>("GetSession", &("auto",))
        .await
        .map_err(|e| PlatformError::Unavailable(format!("no logind session found: {e}")))
}

/// Returns `true` if systemd-logind and a user session are reachable on the system bus.
pub async fn logind_is_available() -> bool {
    let Ok(conn) = zbus::Connection::system().await else {
        return false;
    };
    resolve_session_path(&conn).await.is_ok()
}

/// Finds the first owned session D-Bus screensaver service.
async fn find_active_screensaver(
    conn: &zbus::Connection,
) -> Option<(&'static str, &'static str, &'static str)> {
    let dbus = zbus::fdo::DBusProxy::new(conn).await.ok()?;
    for &(bus, path, iface) in SCREENSAVER_ENDPOINTS {
        if let Ok(name) = bus.try_into() {
            if dbus.name_has_owner(name).await.unwrap_or(false) {
                return Some((bus, path, iface));
            }
        }
    }
    None
}

/// Returns `true` if a session D-Bus screensaver service is running (e.g.
/// `org.freedesktop.ScreenSaver`, `org.gnome.ScreenSaver`, or `org.xfce.ScreenSaver`).
pub async fn screensaver_lock_is_available() -> bool {
    let Ok(conn) = zbus::Connection::session().await else {
        return false;
    };
    find_active_screensaver(&conn).await.is_some()
}

/// Locks the user's session via `systemd-logind`, falling back to a running
/// session D-Bus screensaver (`org.freedesktop.ScreenSaver`, `org.gnome.ScreenSaver`,
/// or `org.xfce.ScreenSaver`) when logind is unavailable.
pub async fn lock_session() -> Result<&'static str, PlatformError> {
    if let Ok(conn) = zbus::Connection::system().await {
        if let Ok(path) = resolve_session_path(&conn).await {
            if let Ok(session) =
                zbus::Proxy::new(&conn, LOGIN1_BUS, path, LOGIN1_SESSION_IFACE).await
            {
                if session.call::<_, _, ()>("Lock", &()).await.is_ok() {
                    return Ok("logind");
                }
            }
        }
    }

    let conn = zbus::Connection::session()
        .await
        .map_err(|e| PlatformError::Unavailable(format!("session D-Bus unavailable: {e}")))?;
    let Some((bus, path, iface)) = find_active_screensaver(&conn).await else {
        return Err(PlatformError::Unavailable(
            "neither systemd-logind nor a session D-Bus ScreenSaver service is available".into(),
        ));
    };
    let proxy = zbus::Proxy::new(&conn, bus, path, iface)
        .await
        .map_err(|e| PlatformError::Backend(format!("{bus} proxy error: {e}")))?;
    proxy
        .call::<_, _, ()>("Lock", &())
        .await
        .map_err(|e| PlatformError::Backend(format!("{bus}.Lock failed: {e}")))?;
    Ok(bus)
}

/// Spawns a logind D-Bus observer for `LockedHint`/`Lock`/`Unlock` and (optionally) `IdleHint`.
pub async fn spawn_logind_observer(
    watch_idle: bool,
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    tokio::spawn(async move {
        let mut backoff = RECONNECT_MIN;
        let mut locked_state = false;
        let mut idle_state = false;

        loop {
            if *stop.borrow() || tx.is_closed() {
                break;
            }
            let conn = match zbus::Connection::system().await {
                Ok(c) => c,
                Err(_) => {
                    tokio::select! {
                        biased;
                        _ = stop.changed() => if *stop.borrow() { break; },
                        _ = tokio::time::sleep(backoff) => {}
                    }
                    backoff = (backoff * 2).min(RECONNECT_MAX);
                    continue;
                }
            };
            let Ok(path) = resolve_session_path(&conn).await else {
                tokio::select! {
                    biased;
                    _ = stop.changed() => if *stop.borrow() { break; },
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(RECONNECT_MAX);
                continue;
            };
            let Ok(session) = zbus::Proxy::new(&conn, LOGIN1_BUS, path, LOGIN1_SESSION_IFACE).await
            else {
                tokio::select! {
                    biased;
                    _ = stop.changed() => if *stop.borrow() { break; },
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(RECONNECT_MAX);
                continue;
            };

            backoff = RECONNECT_MIN;
            locked_state = session
                .get_property::<bool>("LockedHint")
                .await
                .unwrap_or(locked_state);
            if watch_idle {
                idle_state = session
                    .get_property::<bool>("IdleHint")
                    .await
                    .unwrap_or(idle_state);
            }

            let mut locked_prop = session.receive_property_changed::<bool>("LockedHint").await;
            let mut idle_prop = session.receive_property_changed::<bool>("IdleHint").await;
            let Ok(mut lock_sig) = session.receive_signal("Lock").await else {
                continue;
            };
            let Ok(mut unlock_sig) = session.receive_signal("Unlock").await else {
                continue;
            };

            loop {
                tokio::select! {
                    biased;
                    _ = stop.changed() => {
                        if *stop.borrow() {
                            return;
                        }
                    }
                    maybe = locked_prop.next() => match maybe {
                        Some(change) => {
                            if let Ok(val) = change.get().await {
                                if val != locked_state {
                                    locked_state = val;
                                    let kind = if val { ObservationKind::Locked } else { ObservationKind::Unlocked };
                                    if tx.send(Observation::new(now_ms(), kind)).await.is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                        None => break,
                    },
                    maybe = lock_sig.next() => match maybe {
                        Some(_) => {
                            if !locked_state {
                                locked_state = true;
                                if tx.send(Observation::new(now_ms(), ObservationKind::Locked)).await.is_err() {
                                    return;
                                }
                            }
                        }
                        None => break,
                    },
                    maybe = unlock_sig.next() => match maybe {
                        Some(_) => {
                            if locked_state {
                                locked_state = false;
                                if tx.send(Observation::new(now_ms(), ObservationKind::Unlocked)).await.is_err() {
                                    return;
                                }
                            }
                        }
                        None => break,
                    },
                    maybe = idle_prop.next(), if watch_idle => match maybe {
                        Some(change) => {
                            if let Ok(val) = change.get().await {
                                if val != idle_state {
                                    idle_state = val;
                                    let kind = if val { ObservationKind::Idle } else { ObservationKind::Active };
                                    if tx.send(Observation::new(now_ms(), kind)).await.is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                        None => break,
                    },
                }
            }
        }
    });

    Ok(())
}

/// Spawns a session D-Bus screensaver observer watching `ActiveChanged(bool)` on
/// `org.freedesktop.ScreenSaver`, `org.gnome.ScreenSaver`, or `org.xfce.ScreenSaver`.
pub async fn spawn_screensaver_lock_observer(
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    tokio::spawn(async move {
        let mut backoff = RECONNECT_MIN;
        let mut locked_state = false;

        loop {
            if *stop.borrow() || tx.is_closed() {
                break;
            }
            let Ok(conn) = zbus::Connection::session().await else {
                tokio::select! {
                    biased;
                    _ = stop.changed() => if *stop.borrow() { break; },
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(RECONNECT_MAX);
                continue;
            };
            let Some((bus, path, iface)) = find_active_screensaver(&conn).await else {
                tokio::select! {
                    biased;
                    _ = stop.changed() => if *stop.borrow() { break; },
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(RECONNECT_MAX);
                continue;
            };
            let Ok(proxy) = zbus::Proxy::new(&conn, bus, path, iface).await else {
                tokio::select! {
                    biased;
                    _ = stop.changed() => if *stop.borrow() { break; },
                    _ = tokio::time::sleep(backoff) => {}
                }
                backoff = (backoff * 2).min(RECONNECT_MAX);
                continue;
            };

            backoff = RECONNECT_MIN;
            let initial = proxy
                .call::<_, _, bool>("GetActive", &())
                .await
                .unwrap_or(false);
            if initial != locked_state {
                locked_state = initial;
                let kind = if initial {
                    ObservationKind::Locked
                } else {
                    ObservationKind::Unlocked
                };
                if tx.send(Observation::new(now_ms(), kind)).await.is_err() {
                    return;
                }
            }

            let Ok(mut active_sig) = proxy.receive_signal("ActiveChanged").await else {
                continue;
            };

            loop {
                tokio::select! {
                    biased;
                    _ = stop.changed() => {
                        if *stop.borrow() {
                            return;
                        }
                    }
                    maybe = active_sig.next() => match maybe {
                        Some(msg) => {
                            if let Ok(active) = msg.body().deserialize::<bool>() {
                                if active != locked_state {
                                    locked_state = active;
                                    let kind = if active {
                                        ObservationKind::Locked
                                    } else {
                                        ObservationKind::Unlocked
                                    };
                                    if tx.send(Observation::new(now_ms(), kind)).await.is_err() {
                                        return;
                                    }
                                }
                            }
                        }
                        None => break,
                    }
                }
            }
        }
    });

    Ok(())
}
