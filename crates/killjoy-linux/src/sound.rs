//! Which apps are playing sound, from PipeWire or PulseAudio, and whether
//! the one in front is.
//!
//! Both sound servers speak the PulseAudio native protocol on
//! `$XDG_RUNTIME_DIR/pulse/native` (PipeWire through `pipewire-pulse`). The
//! watcher keeps two connections: one subscribed to changes of playback
//! streams ("sink inputs") and clients, and one it asks for the list of
//! streams whenever something changed. It never polls. Each playback stream
//! becomes a [`SoundStream`]:
//!
//! - running unless the stream is corked (paused by its app);
//! - with the process in `application.process.id`, unless the stream or its
//!   client carries a Flatpak app id (`pipewire.access.portal.app_id`, which
//!   `pipewire-pulse` sets for sandboxed clients): a sandboxed app reports
//!   its process id inside the sandbox, which means nothing here, so such a
//!   stream is matched by app id only;
//! - with the app id the identity resolver makes of that process, for
//!   windows whose process the compositor doesn't name (wlroots).
//!
//! Event sounds (`media.role` `event`: notification and bell sounds) are left
//! out: a beep is not something playing.
//!
//! With no sound server, or while it is away, nothing is known to be
//! playing, and the watcher tries again with a growing pause (2 seconds to a
//! minute), so a server that starts late or restarts is picked up.
//!
//! [`merge`] sits between the desktop's observers and the node: it sets
//! [`Foreground::audible`] on each foreground report, and reports the
//! foreground again when its sound starts or stops. The decision itself is
//! [`killjoy_platform::sound::front_is_playing`].

use std::ffi::CStr;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use killjoy_platform::sound::{front_is_playing, SoundStream};
use killjoy_platform::{now_ms, Foreground, Observation, ObservationKind};
use pulseaudio::protocol::{self, Command, Prop, Props, SubscriptionMask};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use tokio::sync::{mpsc, watch};

use crate::fd_wait::StopPipe;
use crate::identity::{AppIdentityResolver, WindowHint};

/// What is known to be playing: `None` when there is no sound server to ask.
pub type Streams = Option<Vec<SoundStream>>;

/// A request or reply that takes longer than this means the server is stuck;
/// the watcher drops the connection and starts again.
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const FIRST_RETRY: Duration = Duration::from_secs(2);
const LONGEST_RETRY: Duration = Duration::from_secs(60);
/// A connection that lasted this long was working; the next retry starts
/// from [`FIRST_RETRY`] again.
const HEALTHY: Duration = Duration::from_secs(30);

const PORTAL_APP_ID: &CStr = c"pipewire.access.portal.app_id";

#[derive(Debug, thiserror::Error)]
enum WatchError {
    #[error("no PulseAudio or PipeWire socket")]
    NoServer,
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Protocol(#[from] protocol::ProtocolError),
    #[error("unexpected reply {0}")]
    Unexpected(u32),
}

/// Starts watching the sound server until `stop` fires. The receiver always
/// holds the latest state.
pub fn spawn_watcher(stop: watch::Receiver<bool>) -> watch::Receiver<Streams> {
    spawn_watcher_at(pulseaudio::socket_path_from_env, stop)
}

/// [`spawn_watcher`] with the socket found by `locate` on each attempt.
fn spawn_watcher_at(
    locate: fn() -> Option<PathBuf>,
    stop: watch::Receiver<bool>,
) -> watch::Receiver<Streams> {
    let (tx, rx) = watch::channel(None);
    tokio::spawn(watch_loop(locate, tx, stop));
    rx
}

async fn watch_loop(
    locate: fn() -> Option<PathBuf>,
    tx: watch::Sender<Streams>,
    mut stop: watch::Receiver<bool>,
) {
    let mut retry = FIRST_RETRY;
    let mut logged = false;
    while !*stop.borrow() {
        let started = Instant::now();
        let outcome = match StopPipe::from_watch(stop.clone()) {
            Ok(pipe) => {
                let tx = tx.clone();
                tokio::task::spawn_blocking(move || session(locate, &pipe, &tx))
                    .await
                    .unwrap_or_else(|err| Err(std::io::Error::other(err.to_string()).into()))
            }
            Err(err) => Err(err.into()),
        };
        tx.send_replace(None);
        match outcome {
            Ok(()) => break,
            Err(err) => {
                if !logged {
                    tracing::info!(
                        "sound server: {err}; nothing is known to be playing until it is back"
                    );
                    logged = true;
                }
            }
        }
        if started.elapsed() >= HEALTHY {
            retry = FIRST_RETRY;
            logged = false;
        }
        tokio::select! {
            _ = tokio::time::sleep(retry) => {}
            _ = stop.changed() => {}
        }
        retry = (retry * 2).min(LONGEST_RETRY);
    }
}

/// One connection to the sound server, until it fails (an error) or `stop`
/// fires (`Ok`).
fn session(
    locate: fn() -> Option<PathBuf>,
    stop: &StopPipe,
    tx: &watch::Sender<Streams>,
) -> Result<(), WatchError> {
    let socket = locate().ok_or(WatchError::NoServer)?;
    let cookie = pulseaudio::cookie_path_from_env()
        .and_then(|path| std::fs::read(path).ok())
        .unwrap_or_default();
    let mut events = Connection::open(&socket, &cookie)?;
    let mut queries = Connection::open(&socket, &cookie)?;
    events.subscribe(SubscriptionMask::SINK_INPUT | SubscriptionMask::CLIENT)?;
    publish(tx, queries.streams()?);
    loop {
        if events.reader.buffer().is_empty() && !stop.wait_readable(events.reader.get_ref())? {
            return Ok(());
        }
        events.next_event()?;
        // Changes come in bursts (a new stream, its client, a volume being
        // dragged): take all that are waiting before asking once.
        while !events.reader.buffer().is_empty() || readable_now(events.reader.get_ref())? {
            events.next_event()?;
        }
        publish(tx, queries.streams()?);
    }
}

fn publish(tx: &watch::Sender<Streams>, streams: Vec<SoundStream>) {
    tx.send_if_modified(|current| {
        let next = Some(streams);
        let changed = *current != next;
        *current = next;
        changed
    });
}

fn readable_now(socket: &UnixStream) -> std::io::Result<bool> {
    let mut fds = [PollFd::new(socket, PollFlags::IN)];
    let zero = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    Ok(poll(&mut fds, Some(&zero)).map_err(std::io::Error::from)? > 0)
}

struct Connection {
    reader: BufReader<UnixStream>,
    version: u16,
    seq: u32,
}

impl Connection {
    fn open(path: &Path, cookie: &[u8]) -> Result<Self, WatchError> {
        let socket = UnixStream::connect(path)?;
        socket.set_read_timeout(Some(IO_TIMEOUT))?;
        socket.set_write_timeout(Some(IO_TIMEOUT))?;
        let mut connection = Self {
            reader: BufReader::new(socket),
            version: protocol::MAX_VERSION,
            seq: 0,
        };
        let auth = protocol::AuthParams {
            version: protocol::MAX_VERSION,
            supports_shm: false,
            supports_memfd: false,
            cookie: cookie.to_vec(),
        };
        let reply: protocol::AuthReply = connection.ask(Command::Auth(auth))?;
        connection.version = protocol::MAX_VERSION.min(reply.version);
        let mut props = Props::new();
        props.set(Prop::ApplicationName, c"Killjoy");
        let _: protocol::SetClientNameReply = connection.ask(Command::SetClientName(props))?;
        Ok(connection)
    }

    fn send(&mut self, command: Command) -> Result<u32, WatchError> {
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        protocol::write_command_message(self.reader.get_mut(), seq, &command, self.version)?;
        Ok(seq)
    }

    fn ask<T: protocol::CommandReply>(&mut self, command: Command) -> Result<T, WatchError> {
        let seq = self.send(command)?;
        let (got, reply) = protocol::read_reply_message::<T>(&mut self.reader, self.version)?;
        if got != seq {
            return Err(WatchError::Unexpected(got));
        }
        Ok(reply)
    }

    fn subscribe(&mut self, mask: SubscriptionMask) -> Result<(), WatchError> {
        let seq = self.send(Command::Subscribe(mask))?;
        let got = protocol::read_ack_message(&mut self.reader)?;
        if got != seq {
            return Err(WatchError::Unexpected(got));
        }
        Ok(())
    }

    /// Reads one message the server sent on its own. Only subscription
    /// events are expected; what they say doesn't matter, since the whole
    /// list is read again after them.
    fn next_event(&mut self) -> Result<(), WatchError> {
        protocol::read_command_message(&mut self.reader, self.version)?;
        Ok(())
    }

    fn streams(&mut self) -> Result<Vec<SoundStream>, WatchError> {
        let inputs: protocol::SinkInputInfoList = self.ask(Command::GetSinkInputInfoList)?;
        let clients: protocol::ClientInfoList = self.ask(Command::GetClientInfoList)?;
        Ok(inputs
            .iter()
            .filter_map(|input| {
                let client = input
                    .client_index
                    .and_then(|index| clients.iter().find(|c| c.index == index))
                    .map(|c| &c.props);
                to_stream(input, client, &resolve_app)
            })
            .collect())
    }
}

/// The app id the identity resolver gives a process, as it would for a
/// window it owns.
fn resolve_app(pid: Option<u32>, binary: Option<&str>) -> Option<String> {
    let class = binary.unwrap_or_default();
    if pid.is_none() && class.is_empty() {
        return None;
    }
    let hint = WindowHint {
        class: class.to_owned(),
        pid,
        ..WindowHint::default()
    };
    Some(AppIdentityResolver::global().resolve_live(&hint).id).filter(|id| !id.is_empty())
}

fn text(props: &Props, key: &CStr) -> Option<String> {
    let bytes = props.get_bytes(key)?;
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).ok()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn prop(props: &Props, key: Prop) -> Option<String> {
    let bytes = props.get(key)?;
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    let text = std::str::from_utf8(bytes).ok()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

/// One playback stream as a [`SoundStream`], or `None` for an event sound.
fn to_stream(
    input: &protocol::SinkInputInfo,
    client: Option<&Props>,
    resolve: &impl Fn(Option<u32>, Option<&str>) -> Option<String>,
) -> Option<SoundStream> {
    let props = &input.props;
    if prop(props, Prop::MediaRole).as_deref() == Some("event") {
        return None;
    }
    let playing = !input.corked;
    let sandboxed =
        text(props, PORTAL_APP_ID).or_else(|| client.and_then(|c| text(c, PORTAL_APP_ID)));
    if let Some(app) = sandboxed {
        return Some(SoundStream {
            pid: None,
            app: Some(app),
            playing,
        });
    }
    let either = |key: Prop| prop(props, key).or_else(|| client.and_then(|c| prop(c, key)));
    let pid = either(Prop::ApplicationProcessId)
        .and_then(|p| p.parse::<u32>().ok())
        .filter(|&p| p > 1);
    let binary = either(Prop::ApplicationProcessBinary);
    Some(SoundStream {
        pid,
        app: resolve(pid, binary.as_deref()),
        playing,
    })
}

/// The parent of a process, from `/proc/<pid>/stat`.
pub fn proc_parent(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_stat_parent(&stat)
}

/// The fourth field of `/proc/<pid>/stat`. The second, the command name in
/// parentheses, may itself contain spaces and parentheses, so the fields are
/// counted from the last `)`.
fn parse_stat_parent(stat: &str) -> Option<u32> {
    let rest = &stat[stat.rfind(')')? + 1..];
    rest.split_whitespace().nth(1)?.parse().ok()
}

/// Passes observations from `inner` to `out`, with [`Foreground::audible`]
/// set from what `sound` says is playing, and reports the foreground again
/// when its sound starts or stops. Ends when either channel closes.
pub async fn merge(
    mut inner: mpsc::Receiver<Observation>,
    mut sound: watch::Receiver<Streams>,
    out: mpsc::Sender<Observation>,
    parent: impl Fn(u32) -> Option<u32> + Send + 'static,
) {
    let mut front: Option<Foreground> = None;
    let mut watching = true;
    loop {
        tokio::select! {
            observation = inner.recv() => {
                let Some(mut observation) = observation else { break };
                if let ObservationKind::Foreground(fg) = &mut observation.kind {
                    if let Some(fg) = fg.as_mut() {
                        fg.audible = playing(fg, &sound.borrow(), &parent);
                    }
                    front = fg.clone();
                }
                if out.send(observation).await.is_err() {
                    break;
                }
            }
            changed = sound.changed(), if watching => {
                if changed.is_err() {
                    // The watcher has stopped: nothing more is known.
                    watching = false;
                }
                let Some(fg) = front.as_mut() else { continue };
                let now = watching && playing(fg, &sound.borrow(), &parent);
                if now != fg.audible {
                    fg.audible = now;
                    let again = Observation::new(
                        now_ms(),
                        ObservationKind::Foreground(Some(fg.clone())),
                    );
                    if out.send(again).await.is_err() {
                        break;
                    }
                }
            }
        }
    }
}

fn playing(front: &Foreground, streams: &Streams, parent: &impl Fn(u32) -> Option<u32>) -> bool {
    streams
        .as_deref()
        .is_some_and(|streams| front_is_playing(front, streams, parent))
}

#[cfg(test)]
mod tests {
    use std::ffi::CString;

    use super::*;

    fn input(props: &[(&CStr, &str)], corked: bool) -> protocol::SinkInputInfo {
        let mut p = Props::new();
        for (key, value) in props {
            p.set_bytes(*key, CString::new(*value).unwrap().into_bytes_with_nul());
        }
        protocol::SinkInputInfo {
            props: p,
            corked,
            ..Default::default()
        }
    }

    fn resolve(pid: Option<u32>, binary: Option<&str>) -> Option<String> {
        Some(format!("{}:{}", pid.unwrap_or(0), binary.unwrap_or("-")))
    }

    #[test]
    fn a_stream_takes_its_process_and_corked_means_paused() {
        let mpv = input(
            &[
                (c"application.process.id", "4242"),
                (c"application.process.binary", "mpv"),
            ],
            false,
        );
        assert_eq!(
            to_stream(&mpv, None, &resolve),
            Some(SoundStream {
                pid: Some(4242),
                app: Some("4242:mpv".into()),
                playing: true,
            })
        );
        let paused = input(&[(c"application.process.id", "4242")], true);
        assert!(!to_stream(&paused, None, &resolve).unwrap().playing);
    }

    #[test]
    fn a_sandboxed_stream_is_known_by_its_app_id_only() {
        let client = input(
            &[
                (c"pipewire.access.portal.app_id", "org.videolan.VLC"),
                (c"application.process.id", "2"),
            ],
            false,
        )
        .props;
        let stream = input(&[(c"application.process.id", "2")], false);
        assert_eq!(
            to_stream(&stream, Some(&client), &resolve),
            Some(SoundStream {
                pid: None,
                app: Some("org.videolan.VLC".into()),
                playing: true,
            })
        );
    }

    #[test]
    fn the_client_fills_in_what_the_stream_leaves_out_and_events_are_ignored() {
        let client = input(&[(c"application.process.id", "77")], false).props;
        let stream = input(&[], false);
        assert_eq!(
            to_stream(&stream, Some(&client), &resolve).unwrap().pid,
            Some(77)
        );
        let bell = input(
            &[(c"media.role", "event"), (c"application.process.id", "77")],
            false,
        );
        assert_eq!(to_stream(&bell, None, &resolve), None);
    }

    #[test]
    fn reads_the_parent_from_proc_stat() {
        assert_eq!(
            parse_stat_parent("4242 (mpv (video) x) S 101 4242 101 0 -1"),
            Some(101)
        );
        assert_eq!(parse_stat_parent("garbage"), None);
        // This process has a parent.
        assert!(proc_parent(std::process::id()).is_some());
    }

    fn fg(app: &str, pid: u32) -> Observation {
        Observation::new(
            killjoy_model::TimeMs(0),
            ObservationKind::Foreground(Some(Foreground {
                app: app.into(),
                pid: Some(pid),
                ..Foreground::default()
            })),
        )
    }

    fn audible(observation: &Observation) -> Option<(String, bool)> {
        match &observation.kind {
            ObservationKind::Foreground(Some(fg)) => Some((fg.app.clone(), fg.audible)),
            _ => None,
        }
    }

    fn running(pid: u32) -> SoundStream {
        SoundStream {
            pid: Some(pid),
            app: None,
            playing: true,
        }
    }

    #[tokio::test]
    async fn merge_marks_the_front_and_reports_changes_in_its_sound() {
        let (inner_tx, inner_rx) = mpsc::channel(8);
        let (sound_tx, sound_rx) = watch::channel::<Streams>(None);
        let (out_tx, mut out) = mpsc::channel(8);
        // A player (10) with an audio child (11); an editor (20).
        let parent = |pid: u32| match pid {
            11 => Some(10),
            _ => Some(1),
        };
        let task = tokio::spawn(merge(inner_rx, sound_rx, out_tx, parent));

        inner_tx.send(fg("player", 10)).await.unwrap();
        assert_eq!(
            audible(&out.recv().await.unwrap()),
            Some(("player".into(), false))
        );

        // The player's child starts a stream: the player is reported again.
        sound_tx.send_replace(Some(vec![running(11)]));
        assert_eq!(
            audible(&out.recv().await.unwrap()),
            Some(("player".into(), true))
        );

        // The editor comes to the front while the player plays behind it.
        inner_tx.send(fg("editor", 20)).await.unwrap();
        assert_eq!(
            audible(&out.recv().await.unwrap()),
            Some(("editor".into(), false))
        );
        // Changes in sound that aren't the editor's report nothing.
        sound_tx.send_replace(Some(vec![running(11), running(30)]));
        inner_tx
            .send(Observation::new(
                killjoy_model::TimeMs(1),
                ObservationKind::Idle,
            ))
            .await
            .unwrap();
        assert_eq!(out.recv().await.unwrap().kind, ObservationKind::Idle);

        // Back to the player, which then pauses; then the server goes away.
        inner_tx.send(fg("player", 10)).await.unwrap();
        assert_eq!(
            audible(&out.recv().await.unwrap()),
            Some(("player".into(), true))
        );
        sound_tx.send_replace(Some(vec![SoundStream {
            playing: false,
            ..running(11)
        }]));
        assert_eq!(
            audible(&out.recv().await.unwrap()),
            Some(("player".into(), false))
        );
        sound_tx.send_replace(Some(vec![running(11)]));
        assert_eq!(
            audible(&out.recv().await.unwrap()),
            Some(("player".into(), true))
        );
        sound_tx.send_replace(None);
        assert_eq!(
            audible(&out.recv().await.unwrap()),
            Some(("player".into(), false))
        );

        // Closing the observers ends the merge.
        drop(inner_tx);
        task.await.unwrap();
    }

    #[tokio::test]
    async fn a_watcher_that_stops_leaves_the_front_silent() {
        let (inner_tx, inner_rx) = mpsc::channel(8);
        let (sound_tx, sound_rx) = watch::channel::<Streams>(Some(vec![running(10)]));
        let (out_tx, mut out) = mpsc::channel(8);
        let task = tokio::spawn(merge(inner_rx, sound_rx, out_tx, |_| None));
        inner_tx.send(fg("player", 10)).await.unwrap();
        assert_eq!(
            audible(&out.recv().await.unwrap()),
            Some(("player".into(), true))
        );
        drop(sound_tx);
        assert_eq!(
            audible(&out.recv().await.unwrap()),
            Some(("player".into(), false))
        );
        drop(inner_tx);
        task.await.unwrap();
    }

    /// A stand-in sound server on a socket in a temporary directory: it
    /// answers the watcher's handshake and queries with `inputs`, and sends
    /// a subscription event when told to.
    struct FakeServer {
        inputs: std::sync::Arc<std::sync::Mutex<Vec<protocol::SinkInputInfo>>>,
        subscribed: std::sync::Arc<std::sync::Mutex<Option<UnixStream>>>,
        listener: Option<std::thread::JoinHandle<()>>,
        _dir: tempfile::TempDir,
    }

    static SOCKET: std::sync::Mutex<Option<PathBuf>> = std::sync::Mutex::new(None);

    fn fake_socket() -> Option<PathBuf> {
        SOCKET.lock().ok()?.clone()
    }

    impl FakeServer {
        fn start() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("native");
            let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
            *SOCKET.lock().unwrap() = Some(path);
            let inputs = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
            let subscribed = std::sync::Arc::new(std::sync::Mutex::new(None));
            let (i, sub) = (inputs.clone(), subscribed.clone());
            let handle = std::thread::spawn(move || {
                // The watcher opens two connections.
                for _ in 0..2 {
                    let Ok((conn, _)) = listener.accept() else {
                        return;
                    };
                    let (i, sub) = (i.clone(), sub.clone());
                    std::thread::spawn(move || serve(conn, &i, &sub));
                }
            });
            Self {
                inputs,
                subscribed,
                listener: Some(handle),
                _dir: dir,
            }
        }

        fn set(&self, inputs: Vec<protocol::SinkInputInfo>) {
            *self.inputs.lock().unwrap() = inputs;
            let mut sub = self.subscribed.lock().unwrap();
            let conn = sub.as_mut().expect("the watcher subscribed");
            let event = protocol::SubscriptionEvent {
                event_facility: protocol::SubscriptionEventFacility::SinkInput,
                event_type: protocol::SubscriptionEventType::Changed,
                index: Some(1),
            };
            protocol::write_command_message(
                conn,
                u32::MAX,
                &Command::SubscribeEvent(event),
                protocol::MAX_VERSION,
            )
            .unwrap();
        }

        /// Closes the connections, as a server that exits does.
        fn stop(&mut self) {
            if let Some(handle) = self.listener.take() {
                handle.join().unwrap();
            }
            if let Some(conn) = self.subscribed.lock().unwrap().take() {
                let _ = conn.shutdown(std::net::Shutdown::Both);
            }
            *SOCKET.lock().unwrap() = None;
        }
    }

    fn serve(
        conn: UnixStream,
        inputs: &std::sync::Mutex<Vec<protocol::SinkInputInfo>>,
        subscribed: &std::sync::Mutex<Option<UnixStream>>,
    ) {
        let version = protocol::MAX_VERSION;
        let mut writer = conn.try_clone().unwrap();
        let mut reader = BufReader::new(conn);
        while let Ok((seq, command)) = protocol::read_command_message(&mut reader, version) {
            let sent = match command {
                Command::Auth(_) => protocol::write_reply_message(
                    &mut writer,
                    seq,
                    &protocol::AuthReply {
                        version,
                        ..Default::default()
                    },
                    version,
                ),
                Command::SetClientName(_) => protocol::write_reply_message(
                    &mut writer,
                    seq,
                    &protocol::SetClientNameReply { client_id: 1 },
                    version,
                ),
                Command::Subscribe(_) => {
                    *subscribed.lock().unwrap() = Some(writer.try_clone().unwrap());
                    protocol::write_ack_message(&mut writer, seq)
                }
                Command::GetSinkInputInfoList => {
                    let list = inputs.lock().unwrap().clone();
                    protocol::write_reply_message(&mut writer, seq, &list, version)
                }
                Command::GetClientInfoList => protocol::write_reply_message(
                    &mut writer,
                    seq,
                    &protocol::ClientInfoList::new(),
                    version,
                ),
                other => panic!("unexpected {other:?}"),
            };
            if sent.is_err() {
                return;
            }
        }
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn the_watcher_follows_the_server_and_knows_nothing_without_it() {
        let mut server = FakeServer::start();
        let (stop_tx, stop_rx) = watch::channel(false);
        let mut rx = spawn_watcher_at(fake_socket, stop_rx);
        let next = |rx: &mut watch::Receiver<Streams>| {
            let mut rx = rx.clone();
            async move {
                tokio::time::timeout(Duration::from_secs(5), rx.changed())
                    .await
                    .expect("a change in time")
                    .unwrap();
                let streams = rx.borrow_and_update().clone();
                streams
            }
        };
        // Connected, nothing playing.
        assert_eq!(next(&mut rx).await, Some(vec![]));
        rx.borrow_and_update();

        let mut player = input(
            &[
                (c"application.process.id", "4242"),
                (c"application.process.binary", "mpv"),
            ],
            false,
        );
        player.name = CString::new("film").unwrap();
        server.set(vec![player.clone()]);
        let streams = next(&mut rx).await.expect("known");
        rx.borrow_and_update();
        assert_eq!(streams.len(), 1);
        assert_eq!(streams[0].pid, Some(4242));
        assert!(streams[0].playing);

        player.corked = true;
        server.set(vec![player]);
        let streams = next(&mut rx).await.expect("known");
        rx.borrow_and_update();
        assert!(!streams[0].playing);

        // The server goes away: nothing is known.
        server.stop();
        assert_eq!(next(&mut rx).await, None);
        stop_tx.send(true).unwrap();
    }

    #[tokio::test]
    async fn with_no_server_the_watcher_knows_nothing_and_stops() {
        let (stop_tx, stop_rx) = watch::channel(false);
        let rx = spawn_watcher_at(|| None, stop_rx);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(rx.borrow().is_none());
        stop_tx.send(true).unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            while rx.has_changed().is_ok() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the watcher ends when stopped");
    }
}
