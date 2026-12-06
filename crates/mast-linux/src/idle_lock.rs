//! Idle and session-lock observation and locking.
//!
//! - Uses Wayland `ext-idle-notify-v1` for idle/active transitions where available.
//! - Uses systemd-logind (`org.freedesktop.login1.Session`) over D-Bus for lock/unlock
//!   state, locking the session, and as the idle fallback when `ext-idle-notify-v1` is absent.

use futures_util::StreamExt;
use mast_platform::{now_ms, Observation, ObservationKind, PlatformError};
use tokio::sync::{mpsc, watch};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use zbus::zvariant::OwnedObjectPath;

use crate::fd_wait::StopPipe;

/// Default inactivity timeout (60 seconds) used for `ext-idle-notify-v1`.
pub const DEFAULT_IDLE_TIMEOUT_MS: u32 = 60_000;

const LOGIN1_BUS: &str = "org.freedesktop.login1";
const LOGIN1_MANAGER_PATH: &str = "/org/freedesktop/login1";
const LOGIN1_MANAGER_IFACE: &str = "org.freedesktop.login1.Manager";
const LOGIN1_USER_SELF_PATH: &str = "/org/freedesktop/login1/user/self";
const LOGIN1_USER_IFACE: &str = "org.freedesktop.login1.User";
const LOGIN1_SESSION_IFACE: &str = "org.freedesktop.login1.Session";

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

/// Spawns a Wayland `ext-idle-notify-v1` observer task.
pub async fn spawn_wayland_idle_observer(
    timeout_ms: u32,
    tx: mpsc::Sender<Observation>,
    stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let conn = Connection::connect_to_env()
        .map_err(|e| PlatformError::Unavailable(format!("Wayland connection failed: {e}")))?;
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

    let notification = notifier.get_idle_notification(timeout_ms, &seat, &qh, ());
    queue
        .flush()
        .map_err(|e| PlatformError::Backend(format!("Wayland flush failed: {e}")))?;

    let stop_pipe = StopPipe::from_watch(stop)?;

    tokio::task::spawn_blocking(move || {
        let _keep_alive = notification;
        loop {
            if queue.dispatch_pending(&mut state).is_err() {
                break;
            }
            for obs in state.pending.drain(..) {
                if tx.blocking_send(obs).is_err() {
                    return;
                }
            }
            if queue.flush().is_err() {
                break;
            }

            let Some(guard) = queue.prepare_read() else {
                continue;
            };

            let ready = match stop_pipe.wait_readable(&guard.connection_fd()) {
                Ok(ready) => ready,
                Err(_) => {
                    drop(guard);
                    break;
                }
            };
            if !ready {
                drop(guard);
                break;
            }

            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(ref io_err))
                    if io_err.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => break,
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

/// Locks the user's current logind session via `org.freedesktop.login1.Session.Lock`.
pub async fn lock_session() -> Result<(), PlatformError> {
    let conn = zbus::Connection::system()
        .await
        .map_err(|e| PlatformError::Unavailable(format!("system D-Bus unavailable: {e}")))?;
    let path = resolve_session_path(&conn).await?;
    let session = zbus::Proxy::new(&conn, LOGIN1_BUS, path, LOGIN1_SESSION_IFACE)
        .await
        .map_err(|e| PlatformError::Backend(format!("logind Session proxy error: {e}")))?;
    session
        .call::<_, _, ()>("Lock", &())
        .await
        .map_err(|e| PlatformError::Backend(format!("logind Lock call failed: {e}")))?;
    Ok(())
}

/// Spawns a logind D-Bus observer for `LockedHint`/`Lock`/`Unlock` and (optionally) `IdleHint`.
pub async fn spawn_logind_observer(
    watch_idle: bool,
    tx: mpsc::Sender<Observation>,
    mut stop: watch::Receiver<bool>,
) -> Result<(), PlatformError> {
    let conn = zbus::Connection::system()
        .await
        .map_err(|e| PlatformError::Unavailable(format!("system D-Bus unavailable: {e}")))?;
    let path = resolve_session_path(&conn).await?;
    let session = zbus::Proxy::new(&conn, LOGIN1_BUS, path, LOGIN1_SESSION_IFACE)
        .await
        .map_err(|e| PlatformError::Backend(format!("logind Session proxy error: {e}")))?;

    let initial_locked = session
        .get_property::<bool>("LockedHint")
        .await
        .unwrap_or(false);
    let initial_idle = if watch_idle {
        session
            .get_property::<bool>("IdleHint")
            .await
            .unwrap_or(false)
    } else {
        false
    };

    tokio::spawn(async move {
        let mut locked_state = initial_locked;
        let mut idle_state = initial_idle;

        let mut locked_prop = session.receive_property_changed::<bool>("LockedHint").await;
        let mut idle_prop = session.receive_property_changed::<bool>("IdleHint").await;
        let Ok(mut lock_sig) = session.receive_signal("Lock").await else {
            return;
        };
        let Ok(mut unlock_sig) = session.receive_signal("Unlock").await else {
            return;
        };

        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => {
                    if *stop.borrow() {
                        break;
                    }
                }
                Some(change) = locked_prop.next() => {
                    if let Ok(val) = change.get().await {
                        if val != locked_state {
                            locked_state = val;
                            let kind = if val { ObservationKind::Locked } else { ObservationKind::Unlocked };
                            if tx.send(Observation::new(now_ms(), kind)).await.is_err() {
                                break;
                            }
                        }
                    }
                }
                Some(_) = lock_sig.next() => {
                    if !locked_state {
                        locked_state = true;
                        if tx.send(Observation::new(now_ms(), ObservationKind::Locked)).await.is_err() {
                            break;
                        }
                    }
                }
                Some(_) = unlock_sig.next() => {
                    if locked_state {
                        locked_state = false;
                        if tx.send(Observation::new(now_ms(), ObservationKind::Unlocked)).await.is_err() {
                            break;
                        }
                    }
                }
                Some(change) = idle_prop.next(), if watch_idle => {
                    if let Ok(val) = change.get().await {
                        if val != idle_state {
                            idle_state = val;
                            let kind = if val { ObservationKind::Idle } else { ObservationKind::Active };
                            if tx.send(Observation::new(now_ms(), kind)).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    });

    Ok(())
}
