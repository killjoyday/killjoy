//! The guard's Unix socket: who is asking, and one bounded request at a time.
//!
//! The socket is open to every local user. Who a connection speaks for comes
//! from the kernel (`SO_PEERCRED`), never from the message. Connections from
//! uids the guard doesn't manage are answered `forbidden` and closed before
//! anything they send is read.

use std::collections::HashMap;
use std::io::{self, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use crate::line::{read_line, Line};
use crate::proto::{RefusalCode, Request, Response, MAX_MESSAGE_BYTES, PROTOCOL_VERSION};

/// Connections one uid may hold at once.
const MAX_CONNECTIONS_PER_UID: usize = 4;
/// A connection that sends nothing for this long is closed. A client that
/// sets every 15 seconds never notices.
const IDLE: Duration = Duration::from_secs(120);
const REPLY_TIMEOUT: Duration = Duration::from_secs(30);

/// A request on its way to the main loop, with where to send the answer.
pub struct Incoming {
    pub uid: u32,
    pub request: Request,
    pub reply: mpsc::SyncSender<Response>,
}

/// Creates the socket, replacing one left by an earlier run.
pub fn bind(path: &Path) -> io::Result<UnixListener> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    Ok(listener)
}

/// Accepts connections until the listener fails. `allowed` are the uids
/// that may speak: the managed users and root.
pub fn serve<T: Send + 'static>(
    listener: UnixListener,
    allowed: Vec<u32>,
    requests: mpsc::Sender<T>,
    wrap: fn(Incoming) -> T,
) {
    let open: Arc<Mutex<HashMap<u32, usize>>> = Arc::default();
    for stream in listener.incoming() {
        let Ok(stream) = stream else {
            std::thread::sleep(Duration::from_millis(50));
            continue;
        };
        let Ok(peer) = rustix::net::sockopt::socket_peercred(&stream) else {
            continue;
        };
        let uid = peer.uid.as_raw();
        if !allowed.contains(&uid) {
            let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
            refuse(
                &stream,
                RefusalCode::Forbidden,
                "the guard doesn't manage this user",
            );
            continue;
        }
        let admitted = open.lock().is_ok_and(|mut open| {
            let count = open.entry(uid).or_insert(0);
            let room = *count < MAX_CONNECTIONS_PER_UID;
            if room {
                *count += 1;
            }
            room
        });
        if !admitted {
            continue;
        }
        let open = Arc::clone(&open);
        let requests = requests.clone();
        std::thread::spawn(move || {
            let _ = converse(&stream, uid, &requests, wrap);
            if let Ok(mut open) = open.lock() {
                if let Some(count) = open.get_mut(&uid) {
                    *count = count.saturating_sub(1);
                }
            }
        });
    }
}

fn refuse(mut stream: &UnixStream, code: RefusalCode, message: &str) {
    let _ = write_response(&mut stream, &Response::refuse(code, message));
}

fn write_response(stream: &mut &UnixStream, response: &Response) -> io::Result<()> {
    let mut line = serde_json::to_vec(response)?;
    line.push(b'\n');
    stream.write_all(&line)
}

fn converse<T>(
    stream: &UnixStream,
    uid: u32,
    requests: &mpsc::Sender<T>,
    wrap: fn(Incoming) -> T,
) -> io::Result<()> {
    stream.set_read_timeout(Some(IDLE))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let mut reader = BufReader::new(stream);
    let mut writer = stream;
    loop {
        let line = match read_line(&mut reader, MAX_MESSAGE_BYTES)? {
            Line::Text(line) => line,
            Line::End => return Ok(()),
            Line::TooLong => {
                refuse(stream, RefusalCode::TooLarge, "request too long");
                return Ok(());
            }
        };
        // A request that doesn't parse ends the conversation: after one, the
        // guard can't know where the next message starts.
        let request: Request = match serde_json::from_slice(&line) {
            Ok(request) => request,
            Err(error) => {
                refuse(stream, RefusalCode::BadRequest, &error.to_string());
                return Ok(());
            }
        };
        if request.v != PROTOCOL_VERSION {
            refuse(stream, RefusalCode::Version, "this guard speaks version 1");
            return Ok(());
        }
        let (reply, answer) = mpsc::sync_channel(1);
        let incoming = Incoming {
            uid,
            request,
            reply,
        };
        if requests.send(wrap(incoming)).is_err() {
            return Ok(());
        }
        let response = answer.recv_timeout(REPLY_TIMEOUT).unwrap_or_else(|_| {
            Response::refuse(RefusalCode::Internal, "the guard didn't answer in time")
        });
        write_response(&mut writer, &response)?;
    }
}
