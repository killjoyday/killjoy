//! A relay that lies by leaving things out, for the end-to-end checks of
//! what a device does when the relay withholds something and later hands
//! it over (`docs/security.md`, decisions D and G), or by listing a grant
//! as registered at another time (question F).
//!
//! It listens on a local port and passes every request through to the real
//! relay, HTTP and the subscription's WebSocket alike, except that it drops
//! what it has been told to hold: events of one sender in one stream, from
//! `GET /events` answers and the subscription, and grants of one client, from
//! `GET /grants` answers; and it moves the `registered_at` of one client's
//! grants in `GET /grants` answers when told to. It can also answer that a
//! stream key one device made was never wrapped to another, and fail every
//! announcement of a new stream key (as a dropped connection would). It sees what the relay
//! sees, envelopes and grants, and nothing more; it can't read an event.
//! `release` stops all of it, after which the relay's own answers pass.
//!
//! One request per connection: answers say `connection: close`.

use std::sync::{Arc, Mutex};

use anyhow::{bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use killjoy_model::{ClientId, StreamId};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_tungstenite::tungstenite::handshake::server::{Request, Response};
use tokio_tungstenite::tungstenite::Message;

/// What the proxy holds back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Hold {
    /// Events `sender` appended to `stream`.
    Events { stream: StreamId, sender: ClientId },
    /// `client`'s grants.
    Grant { client: ClientId },
    /// Not a hold: `client`'s grants listed as registered `by_ms` later
    /// (earlier, if negative) than the relay registered them.
    Restamp { client: ClientId, by_ms: i64 },
    /// The keys `issuer` announced, wrapped to anyone: `GET` answers
    /// `not_found`, as if nobody had wrapped them, and a `PUT` of one is
    /// answered as if the relay took it but never reaches the relay. The
    /// proxy learns who announced which stream epoch from the
    /// `GET /streams` answers that pass through it.
    WrappedKeys { issuer: ClientId },
    /// Every announcement of a stream key (`PUT .../keys/{epoch}`) fails
    /// before it reaches the relay.
    KeyAnnouncements,
    /// Drops every frame on open WebSockets without closing them, and accepts
    /// new connections without answering or closing them until released.
    Silence,
}

#[derive(Default)]
struct Shared {
    holds: Vec<Hold>,
    /// What was left out of some answer, without repeats: event ids,
    /// `grant:<client>` for grants and `key:<stream>/<epoch>` for keys.
    withheld: Vec<String>,
    /// Who announced each stream epoch, as listed so far.
    issuers: std::collections::HashMap<(String, u64), String>,
    /// Wakes connections parked by [`Hold::Silence`] when `release` runs.
    unblocked: Arc<tokio::sync::Notify>,
}

pub struct Proxy {
    url: String,
    shared: Arc<Mutex<Shared>>,
    task: JoinHandle<()>,
}

impl Proxy {
    /// Starts a proxy in front of `upstream` (`http://host:port`).
    pub async fn start(upstream: &str) -> Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}", listener.local_addr()?);
        let shared = Arc::new(Mutex::new(Shared::default()));
        let upstream = upstream.trim_end_matches('/').to_owned();
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(std::time::Duration::from_secs(10))
            .read_timeout(std::time::Duration::from_secs(30))
            .build()
            .context("an HTTP client for the proxy")?;
        let task = tokio::spawn({
            let shared = shared.clone();
            async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let (shared, upstream, http) = (shared.clone(), upstream.clone(), http.clone());
                    tokio::spawn(async move {
                        if let Err(error) = serve(stream, &upstream, &http, &shared).await {
                            eprintln!("  (proxy: {error:#})");
                        }
                    });
                }
            }
        });
        Ok(Self { url, shared, task })
    }

    /// The address to give a device as its relay.
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn hold(&self, hold: Hold) {
        lock(&self.shared).holds.push(hold);
    }

    /// Stops holding anything back.
    pub fn release(&self) {
        let mut shared = lock(&self.shared);
        shared.holds.clear();
        shared.unblocked.notify_waiters();
    }

    /// What has been left out of an answer so far.
    pub fn withheld(&self) -> Vec<String> {
        lock(&self.shared).withheld.clone()
    }

    /// Who announced each stream epoch, from the listings that passed
    /// through: `(stream, epoch) -> issuer`.
    pub fn issuers(&self) -> std::collections::HashMap<(String, u64), String> {
        lock(&self.shared).issuers.clone()
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.task.abort();
    }
}

fn lock(shared: &Mutex<Shared>) -> std::sync::MutexGuard<'_, Shared> {
    // A panic while holding the lock would end the test anyway.
    shared
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Removes held events from a list of envelopes. Returns whether any went.
fn filter_events(shared: &Mutex<Shared>, events: &mut Vec<Value>) -> bool {
    let mut shared = lock(shared);
    let before = events.len();
    let mut dropped = Vec::new();
    events.retain(|envelope| {
        let held = shared.holds.iter().any(|hold| match hold {
            Hold::Events { stream, sender } => {
                envelope["stream"] == stream.as_str() && envelope["sender"] == sender.as_str()
            }
            _ => false,
        });
        if held {
            dropped.push(envelope["id"].as_str().unwrap_or_default().to_owned());
        }
        !held
    });
    for id in dropped {
        if !shared.withheld.contains(&id) {
            shared.withheld.push(id);
        }
    }
    events.len() != before
}

/// The client a grant (`payload_b64.sig_b64[.person_sig_b64]`) is for.
fn grant_client(grant: &str) -> Option<String> {
    signed_field(grant, "client")
}

/// A field of the payload of a signed value (`payload_b64.sig_b64…`).
fn signed_field(value: &str, field: &str) -> Option<String> {
    let payload = value.split('.').next()?;
    let json: Value = serde_json::from_slice(&killjoy_crypto::from_b64(payload).ok()?).ok()?;
    json[field].as_str().map(str::to_owned)
}

/// `(stream, epoch, reader)` for `/v1/accounts/{a}/streams/{s}/keys/{e}/wrapped/{c}`,
/// with no reader for `/v1/accounts/{a}/streams/{s}/keys/{e}`.
fn key_path(path: &str) -> Option<(String, u64, Option<String>)> {
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    match parts.as_slice() {
        ["v1", "accounts", _, "streams", stream, "keys", epoch] => {
            Some((stream.to_string(), epoch.parse().ok()?, None))
        }
        ["v1", "accounts", _, "streams", stream, "keys", epoch, "wrapped", reader] => Some((
            stream.to_string(),
            epoch.parse().ok()?,
            Some(reader.to_string()),
        )),
        _ => None,
    }
}

/// Whether to answer a request for a stream key instead of passing it on,
/// and how: a wrapped key held back is `not_found`, one sent is taken and
/// dropped, and an announcement held back fails as an unavailable relay
/// would.
fn refuse_key(
    shared: &Mutex<Shared>,
    method: &str,
    (stream, epoch, reader): (String, u64, Option<String>),
) -> Option<(u16, &'static str, &'static str)> {
    let mut shared = lock(shared);
    match (method, reader) {
        ("GET" | "PUT", Some(_)) => {
            let issuer = shared.issuers.get(&(stream.clone(), epoch)).cloned()?;
            let held = shared.holds.iter().any(
                |hold| matches!(hold, Hold::WrappedKeys { issuer: i } if i.as_str() == issuer),
            );
            if !held {
                return None;
            }
            let id = format!("key:{stream}/{epoch}");
            if !shared.withheld.contains(&id) {
                shared.withheld.push(id);
            }
            if method == "PUT" {
                Some((200, "", ""))
            } else {
                Some((404, "not_found", "no wrapped key"))
            }
        }
        ("PUT", None) if shared.holds.contains(&Hold::KeyAnnouncements) => {
            Some((503, "unavailable", "held by the proxy"))
        }
        _ => None,
    }
}

/// An answer the proxy makes up instead of asking the relay: an error, or
/// for status 200 the relay's answer to a `PUT` it took.
async fn answer(stream: &mut TcpStream, status: u16, code: &str, message: &str) -> Result<()> {
    let body = if status == 200 {
        serde_json::json!({ "registered_at": 0 }).to_string()
    } else {
        serde_json::json!({ "error": { "code": code, "message": message } }).to_string()
    };
    let head = format!(
        "HTTP/1.1 {status} Proxy\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    );
    stream.write_all(head.as_bytes()).await?;
    stream.write_all(body.as_bytes()).await?;
    stream.shutdown().await?;
    Ok(())
}

/// Removes held grants from a `GET /grants` answer, and restamps the ones
/// to restamp. The relay lists grants in registration order, and so does
/// what is left: a restamped grant is moved to where its new time puts it.
fn filter_grants(shared: &Mutex<Shared>, listed: &mut Value) {
    let mut shared = lock(shared);
    let Some(grants) = listed["grants"].as_array_mut() else {
        return;
    };
    for g in grants.iter_mut() {
        let client = g["grant"].as_str().and_then(grant_client);
        for hold in &shared.holds {
            if let Hold::Restamp {
                client: moved,
                by_ms,
            } = hold
            {
                if client.as_deref() == Some(moved.as_str()) {
                    let at = g["registered_at"].as_i64().unwrap_or_default();
                    g["registered_at"] = (at + by_ms).into();
                }
            }
        }
    }
    grants.sort_by_key(|g| g["registered_at"].as_i64().unwrap_or_default());
    let mut dropped = Vec::new();
    grants.retain(|g| {
        let client = g["grant"].as_str().and_then(grant_client);
        let held = shared.holds.iter().any(|hold| match hold {
            Hold::Grant { client: held } => client.as_deref() == Some(held.as_str()),
            _ => false,
        });
        if held {
            dropped.push(format!("grant:{}", client.unwrap_or_default()));
        }
        !held
    });
    for id in dropped {
        if !shared.withheld.contains(&id) {
            shared.withheld.push(id);
        }
    }
}

fn is_silent(shared: &Mutex<Shared>) -> bool {
    lock(shared).holds.contains(&Hold::Silence)
}

async fn serve(
    mut stream: TcpStream,
    upstream: &str,
    http: &reqwest::Client,
    shared: &Mutex<Shared>,
) -> Result<()> {
    if is_silent(shared) {
        let notify = lock(shared).unblocked.clone();
        let mut buf = [0u8; 1024];
        loop {
            let notified = notify.notified();
            if !is_silent(shared) {
                return Ok(());
            }
            tokio::select! {
                _ = notified => return Ok(()),
                res = stream.read(&mut buf) => {
                    if matches!(res, Ok(0) | Err(_)) {
                        return Ok(());
                    }
                }
            }
        }
    }
    // Look at the request's head without taking it, to tell a WebSocket
    // upgrade (which tungstenite reads itself) from plain HTTP.
    let mut peeked = vec![0u8; 16 * 1024];
    let head = loop {
        let n = stream.peek(&mut peeked).await?;
        if n == 0 {
            return Ok(());
        }
        if let Some(end) = find(&peeked[..n], b"\r\n\r\n") {
            break String::from_utf8_lossy(&peeked[..end]).into_owned();
        }
        if n == peeked.len() {
            bail!("a request head over 16 KiB");
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    };
    if head.to_ascii_lowercase().contains("upgrade: websocket") {
        subscription(stream, upstream, shared).await
    } else {
        plain(stream, upstream, http, shared).await
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

async fn plain(
    mut stream: TcpStream,
    upstream: &str,
    http: &reqwest::Client,
    shared: &Mutex<Shared>,
) -> Result<()> {
    let mut buffer = Vec::new();
    let end = loop {
        let mut chunk = [0u8; 8192];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            bail!("the request ended inside its head");
        }
        buffer.extend_from_slice(&chunk[..n]);
        if let Some(end) = find(&buffer, b"\r\n\r\n") {
            break end;
        }
    };
    let head = String::from_utf8_lossy(&buffer[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let mut first = lines.next().unwrap_or_default().split(' ');
    let (method, target) = (
        first.next().unwrap_or_default().to_owned(),
        first.next().unwrap_or_default().to_owned(),
    );
    let mut headers = Vec::new();
    let mut length = 0usize;
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            let (name, value) = (name.trim().to_ascii_lowercase(), value.trim().to_owned());
            if name == "content-length" {
                length = value.parse().context("content-length")?;
            }
            if !matches!(
                name.as_str(),
                "host" | "content-length" | "connection" | "transfer-encoding" | "accept-encoding"
            ) {
                headers.push((name, value));
            }
        }
    }
    let mut body = buffer[end + 4..].to_vec();
    while body.len() < length {
        let mut chunk = [0u8; 8192];
        let n = stream.read(&mut chunk).await?;
        if n == 0 {
            bail!("the request ended inside its body");
        }
        body.extend_from_slice(&chunk[..n]);
    }

    let path = target.split('?').next().unwrap_or_default().to_owned();
    if let Some(refusal) = key_path(&path).and_then(|key| refuse_key(shared, &method, key)) {
        let (status, code, message) = refusal;
        return answer(&mut stream, status, code, message).await;
    }

    let mut request = http.request(
        reqwest::Method::from_bytes(method.as_bytes())?,
        format!("{upstream}{target}"),
    );
    for (name, value) in &headers {
        request = request.header(name, value);
    }
    let response = request.body(body.clone()).send().await?;
    let status = response.status();
    let kept: Vec<(String, String)> = response
        .headers()
        .iter()
        .filter(|(name, _)| {
            !matches!(
                name.as_str(),
                "content-length" | "connection" | "transfer-encoding" | "content-encoding"
            )
        })
        .filter_map(|(name, value)| Some((name.to_string(), value.to_str().ok()?.to_owned())))
        .collect();
    let mut body = response.bytes().await?.to_vec();
    if method == "GET" && status.is_success() && path.ends_with("/streams") {
        let listed: Value = serde_json::from_slice(&body)?;
        let mut shared_now = lock(shared);
        for key in listed["streams"].as_array().into_iter().flatten() {
            let (Some(key_stream), Some(epoch), Some(issuer)) = (
                key["stream"].as_str(),
                key["epoch"].as_u64(),
                key["record"]
                    .as_str()
                    .and_then(|r| signed_field(r, "issuer")),
            ) else {
                continue;
            };
            shared_now
                .issuers
                .insert((key_stream.to_owned(), epoch), issuer);
        }
    }
    if method == "GET" && status.is_success() {
        if path.ends_with("/events") {
            let mut answer: Value = serde_json::from_slice(&body)?;
            if let Some(events) = answer["events"].as_array_mut() {
                if filter_events(shared, events) {
                    body = serde_json::to_vec(&answer)?;
                }
            }
        } else if path.ends_with("/grants") {
            let mut answer: Value = serde_json::from_slice(&body)?;
            filter_grants(shared, &mut answer);
            body = serde_json::to_vec(&answer)?;
        }
    }

    let mut out = format!(
        "HTTP/1.1 {} {}\r\n",
        status.as_u16(),
        status.canonical_reason().unwrap_or("")
    );
    for (name, value) in kept {
        out.push_str(&format!("{name}: {value}\r\n"));
    }
    out.push_str(&format!(
        "content-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    ));
    stream.write_all(out.as_bytes()).await?;
    stream.write_all(&body).await?;
    stream.shutdown().await?;
    Ok(())
}

/// A subscription: the device's WebSocket on one side, the relay's on the
/// other, with held events taken out of each `events` message.
async fn subscription(stream: TcpStream, upstream: &str, shared: &Mutex<Shared>) -> Result<()> {
    let mut target = String::new();
    let device =
        tokio_tungstenite::accept_hdr_async(stream, |request: &Request, response: Response| {
            target = request.uri().to_string();
            Ok(response)
        })
        .await?;
    let ws = upstream
        .replacen("http://", "ws://", 1)
        .replacen("https://", "wss://", 1);
    let relay = match tokio_tungstenite::connect_async(format!("{ws}{target}")).await {
        Ok((relay, _)) => relay,
        Err(error) => {
            // The relay refused the upgrade (a revoked client, say). Close
            // the device's side with a code it reads as a refusal.
            let (mut sink, _) = device.split();
            let _ = sink.close().await;
            return Err(error.into());
        }
    };
    let (mut to_device, mut from_device) = device.split();
    let (mut to_relay, mut from_relay) = relay.split();
    loop {
        tokio::select! {
            message = from_device.next() => match message {
                Some(Ok(message)) => {
                    let close = message.is_close();
                    if close {
                        if !is_silent(shared) {
                            let _ = to_relay.send(message).await;
                        }
                        return Ok(());
                    }
                    if is_silent(shared) {
                        continue;
                    }
                    to_relay.send(message).await?;
                }
                _ => return Ok(()),
            },
            message = from_relay.next() => match message {
                Some(Ok(Message::Text(text))) => {
                    if is_silent(shared) {
                        continue;
                    }
                    let mut parsed: Value = serde_json::from_str(text.as_str())?;
                    if parsed["t"] == "events" {
                        if let Some(events) = parsed["events"].as_array_mut() {
                            if filter_events(shared, events) {
                                if events.is_empty() {
                                    continue;
                                }
                                to_device.send(Message::Text(parsed.to_string().into())).await?;
                                continue;
                            }
                        }
                    }
                    to_device.send(Message::Text(text)).await?;
                }
                Some(Ok(message)) => {
                    if is_silent(shared) {
                        continue;
                    }
                    let close = message.is_close();
                    to_device.send(message).await?;
                    if close {
                        return Ok(());
                    }
                }
                _ => {
                    if !is_silent(shared) {
                        let _ = to_device.close().await;
                    }
                    return Ok(());
                }
            },
        }
    }
}
