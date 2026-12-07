use std::pin::Pin;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::{SinkExt, Stream, StreamExt};
use mast_model::{AccountId, Envelope, Signer, TimeMs};
use rand::Rng;
use serde::Deserialize;
use tokio::sync::mpsc;
use tokio_tungstenite::{connect_async, tungstenite, tungstenite::Message};
use url::Url;

use crate::{
    auth::{build_signed_ws_url, local_now_ms},
    error::{code_from_status, error_from_http, parse_retry_after},
    types::{check_stamps, SubscribeConfig, SubscribeMessage},
    RelayClient, SyncError,
};

const PING_FRAME: &str = r#"{"t":"ping"}"#;
const CHANNEL_CAPACITY: usize = 64;

#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum WireServerMessage {
    Hello {
        now: TimeMs,
        head: u64,
    },
    Events {
        events: Vec<Envelope>,
    },
    Pong {
        #[allow(dead_code)]
        now: TimeMs,
    },
}

/// One live WebSocket subscription to the relay.
///
/// Delivers `Hello` and `Events` messages, periodically sends `{ "t": "ping" }`,
/// and surfaces disconnects as an `Err(SyncError::Disconnected(_))` or
/// `Err(SyncError::Transport(_))` item before ending. Dropping the subscription
/// closes the underlying WebSocket connection.
pub struct Subscription {
    rx: mpsc::Receiver<Result<SubscribeMessage, SyncError>>,
}

impl Subscription {
    pub async fn next(&mut self) -> Option<Result<SubscribeMessage, SyncError>> {
        self.rx.recv().await
    }
}

impl Stream for Subscription {
    type Item = Result<SubscribeMessage, SyncError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

pub(crate) async fn connect_subscription(
    base_url: &Url,
    signer: &dyn Signer,
    account: &AccountId,
    after: u64,
    config: SubscribeConfig,
) -> Result<Subscription, SyncError> {
    let ws_path = format!("/v1/accounts/{account}/subscribe");
    let ws_url = build_signed_ws_url(
        base_url,
        signer,
        &format!("v1/accounts/{account}/subscribe"),
        after,
        local_now_ms(),
    )?;

    let connect_timeout = config.connect_timeout.max(Duration::from_millis(10));
    let (ws_stream, _response) =
        tokio::time::timeout(connect_timeout, connect_async(ws_url.as_str()))
            .await
            .map_err(|_| {
                SyncError::Transport(format!("GET {ws_path}: websocket connect timed out"))
            })?
            .map_err(map_connect_error)?;

    let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
    let ping_interval = config.ping_interval.max(Duration::from_millis(10));
    let pong_timeout = config.pong_timeout.max(Duration::from_millis(10));

    tokio::spawn(async move {
        let (mut sink, mut stream) = ws_stream.split();
        // The last `seq` and `received` delivered on this connection.
        let mut stamps = (after, None);
        let mut ticker = tokio::time::interval(ping_interval);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        // Skip the immediate first tick so we wait one full interval before pinging.
        ticker.tick().await;
        // Set when a ping is sent and cleared when any frame arrives from the
        // relay. An already-armed deadline is kept so a later ping cannot push
        // back an earlier unanswered one.
        let mut pong_deadline: Option<tokio::time::Instant> = None;

        loop {
            tokio::select! {
                _ = tx.closed() => {
                    let close_wait = pong_timeout.min(Duration::from_secs(1));
                    let _ = tokio::time::timeout(close_wait, sink.send(Message::Close(None))).await;
                    break;
                }
                _ = async {
                    match pong_deadline {
                        Some(deadline) => tokio::time::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => {
                    let _ = tx.send(Err(SyncError::Transport(
                        "relay did not answer ping within deadline".into(),
                    ))).await;
                    break;
                }
                _ = ticker.tick() => {
                    match tokio::time::timeout(
                        pong_timeout,
                        sink.send(Message::Text(PING_FRAME.into())),
                    )
                    .await
                    {
                        Ok(Ok(())) => {
                            pong_deadline
                                .get_or_insert_with(|| tokio::time::Instant::now() + pong_timeout);
                        }
                        Ok(Err(err)) => {
                            let _ = tx.send(Err(SyncError::Transport(err.to_string()))).await;
                            break;
                        }
                        Err(_) => {
                            let _ = tx.send(Err(SyncError::Transport(
                                "websocket ping send timed out".into(),
                            ))).await;
                            break;
                        }
                    }
                }
                maybe_msg = stream.next() => {
                    match maybe_msg {
                        Some(Ok(Message::Text(text))) => {
                            pong_deadline = None;
                            match serde_json::from_str::<WireServerMessage>(text.as_str()) {
                                Ok(WireServerMessage::Hello { now, head }) => {
                                    if tx.send(Ok(SubscribeMessage::Hello { now, head })).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(WireServerMessage::Events { events }) => {
                                    match check_stamps(&events, stamps.0, stamps.1, local_now_ms()) {
                                        Ok(last) => stamps = last,
                                        Err(err) => {
                                            let _ = tx.send(Err(err)).await;
                                            break;
                                        }
                                    }
                                    if tx.send(Ok(SubscribeMessage::Events(events))).await.is_err() {
                                        break;
                                    }
                                }
                                Ok(WireServerMessage::Pong { .. }) => {}
                                Err(err) => {
                                    let _ = tx.send(Err(SyncError::InvalidResponse(err.to_string()))).await;
                                    break;
                                }
                            }
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            pong_deadline = None;
                            match tokio::time::timeout(
                                pong_timeout,
                                sink.send(Message::Pong(payload)),
                            )
                            .await
                            {
                                Ok(Ok(())) => {}
                                Ok(Err(err)) => {
                                    let _ = tx.send(Err(SyncError::Transport(err.to_string()))).await;
                                    break;
                                }
                                Err(_) => {
                                    let _ = tx.send(Err(SyncError::Transport(
                                        "websocket pong send timed out".into(),
                                    ))).await;
                                    break;
                                }
                            }
                        }
                        Some(Ok(Message::Pong(_))) => {
                            pong_deadline = None;
                        }
                        Some(Ok(Message::Binary(_))) => {
                            let _ = tx.send(Err(SyncError::InvalidResponse(
                                "unexpected binary websocket frame".into(),
                            ))).await;
                            break;
                        }
                        Some(Ok(Message::Frame(_))) => {
                            pong_deadline = None;
                        }
                        Some(Ok(Message::Close(frame))) => {
                            let reason = frame
                                .map(|f| format!("{} ({})", f.code, f.reason))
                                .unwrap_or_else(|| "server closed connection".into());
                            let _ = tx.send(Err(SyncError::Disconnected(reason))).await;
                            break;
                        }
                        Some(Err(err)) => {
                            let _ = tx.send(Err(SyncError::Disconnected(err.to_string()))).await;
                            break;
                        }
                        None => {
                            let _ = tx.send(Err(SyncError::Disconnected(
                                "websocket stream ended".into(),
                            ))).await;
                            break;
                        }
                    }
                }
            }
        }
    });

    Ok(Subscription { rx })
}

fn map_connect_error(err: tungstenite::Error) -> SyncError {
    match err {
        tungstenite::Error::Http(resp) => {
            let status = resp.status().as_u16();
            let retry_after = parse_retry_after(
                resp.headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()),
            );
            let body = resp.body().as_deref().unwrap_or(&[]);
            if !body.is_empty() {
                return error_from_http(status, retry_after, body);
            }
            // tungstenite stops reading after the response headers when a server
            // flushes headers before the body (as workerd/Cloudflare Workers does),
            // leaving `body` empty. Fall back to the protocol's 1:1 HTTP status mapping.
            if let Some(code) = code_from_status(status) {
                return SyncError::Relay {
                    code,
                    message: resp
                        .status()
                        .canonical_reason()
                        .unwrap_or("websocket upgrade rejected")
                        .to_owned(),
                    status,
                    retry_after,
                };
            }
            error_from_http(status, retry_after, body)
        }
        other => SyncError::Transport(other.to_string()),
    }
}

/// A self-healing subscription that reconnects across disconnects using capped
/// exponential backoff with jitter, resuming from the highest `seq` delivered.
///
/// Non-retryable relay errors (such as `Unauthenticated` or `Forbidden`) are
/// surfaced as `Err(SyncError)` and stop the stream.
pub struct ResumingSubscription {
    rx: mpsc::Receiver<Result<SubscribeMessage, SyncError>>,
    last_seq: Arc<AtomicU64>,
}

impl ResumingSubscription {
    pub(crate) fn new(
        client: RelayClient,
        account: AccountId,
        after: u64,
        config: SubscribeConfig,
    ) -> Self {
        let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
        let last_seq = Arc::new(AtomicU64::new(after));
        let shared_seq = Arc::clone(&last_seq);

        tokio::spawn(async move {
            let mut attempt: u32 = 0;

            'reconnect: loop {
                if tx.is_closed() {
                    break;
                }

                let resume_from = shared_seq.load(Ordering::Relaxed);
                let sub = match client.subscribe(&account, resume_from, config).await {
                    Ok(sub) => sub,
                    Err(err) => {
                        if !err.is_retryable() {
                            let _ = tx.send(Err(err)).await;
                            break;
                        }
                        let backoff = backoff_with_jitter(
                            attempt,
                            config.initial_backoff,
                            config.max_backoff,
                        );
                        let delay = err.retry_after().map_or(backoff, |ra| backoff.max(ra));
                        if tx
                            .send(Ok(SubscribeMessage::Disconnected {
                                reason: err.to_string(),
                            }))
                            .await
                            .is_err()
                        {
                            break 'reconnect;
                        }
                        attempt = attempt.saturating_add(1);
                        tokio::select! {
                            _ = tx.closed() => break 'reconnect,
                            _ = tokio::time::sleep(delay) => continue 'reconnect,
                        }
                    }
                };

                let mut sub = sub;
                loop {
                    tokio::select! {
                        _ = tx.closed() => break 'reconnect,
                        item = sub.next() => {
                            match item {
                                Some(Ok(msg)) => {
                                    match &msg {
                                        SubscribeMessage::Hello { .. } => {
                                            attempt = 0;
                                        }
                                        SubscribeMessage::Events(events) => {
                                            if let Some(max_seq) =
                                                events.iter().filter_map(|e| e.seq).max()
                                            {
                                                shared_seq.fetch_max(max_seq, Ordering::Relaxed);
                                            }
                                        }
                                        SubscribeMessage::Disconnected { .. } => {}
                                    }
                                    if tx.send(Ok(msg)).await.is_err() {
                                        break 'reconnect;
                                    }
                                }
                                Some(Err(err)) => {
                                    if !err.is_retryable() {
                                        let _ = tx.send(Err(err)).await;
                                        break 'reconnect;
                                    }
                                    if tx
                                        .send(Ok(SubscribeMessage::Disconnected {
                                            reason: err.to_string(),
                                        }))
                                        .await
                                        .is_err()
                                    {
                                        break 'reconnect;
                                    }
                                    break;
                                }
                                None => {
                                    if tx
                                        .send(Ok(SubscribeMessage::Disconnected {
                                            reason: "websocket stream ended".into(),
                                        }))
                                        .await
                                        .is_err()
                                    {
                                        break 'reconnect;
                                    }
                                    break;
                                }
                            }
                        }
                    }
                }

                let delay =
                    backoff_with_jitter(attempt, config.initial_backoff, config.max_backoff);
                attempt = attempt.saturating_add(1);
                tokio::select! {
                    _ = tx.closed() => break 'reconnect,
                    _ = tokio::time::sleep(delay) => {}
                }
            }
        });

        Self { rx, last_seq }
    }

    pub async fn next(&mut self) -> Option<Result<SubscribeMessage, SyncError>> {
        self.rx.recv().await
    }

    /// Returns the highest `seq` delivered so far (or the initial `after`).
    pub fn last_seq(&self) -> u64 {
        self.last_seq.load(Ordering::Relaxed)
    }
}

impl Stream for ResumingSubscription {
    type Item = Result<SubscribeMessage, SyncError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

/// Capped exponential backoff with equal jitter in `[base / 2, base]`.
pub(crate) fn backoff_with_jitter(attempt: u32, initial: Duration, max: Duration) -> Duration {
    let max_ms = u64::try_from(max.as_millis()).unwrap_or(u64::MAX);
    let initial_ms = u64::try_from(initial.as_millis())
        .unwrap_or(u64::MAX)
        .min(max_ms);
    if max_ms == 0 {
        return Duration::ZERO;
    }
    let shift = attempt.min(30);
    let factor = 1u64.checked_shl(shift).unwrap_or(u64::MAX);
    let ceiling = initial_ms.saturating_mul(factor).min(max_ms);
    let half = ceiling / 2;
    let jitter = if ceiling > half {
        rand::rng().random_range(0..=(ceiling - half))
    } else {
        0
    };
    Duration::from_millis(half.saturating_add(jitter))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_is_bounded_and_capped() {
        let initial = Duration::from_millis(100);
        let max = Duration::from_millis(1000);
        for attempt in 0..10 {
            let d = backoff_with_jitter(attempt, initial, max);
            assert!(d <= max, "attempt {attempt}: {d:?} > {max:?}");
            let expected_cap = (100u64.saturating_mul(1u64 << attempt.min(30))).min(1000);
            assert!(
                d >= Duration::from_millis(expected_cap / 2),
                "attempt {attempt}: {d:?} < half cap {}",
                expected_cap / 2
            );
        }
    }

    #[test]
    fn map_connect_error_falls_back_to_status_when_ws_body_is_empty() {
        let resp = tungstenite::http::Response::builder()
            .status(401)
            .body(Some(Vec::new()))
            .unwrap();
        let err = map_connect_error(tungstenite::Error::Http(resp));
        assert_eq!(
            err.relay_code(),
            Some(crate::RelayErrorCode::Unauthenticated)
        );
        assert!(!err.is_retryable());

        let resp_502 = tungstenite::http::Response::builder()
            .status(502)
            .body(None)
            .unwrap();
        let err_502 = map_connect_error(tungstenite::Error::Http(resp_502));
        assert!(matches!(
            err_502,
            SyncError::UnexpectedStatus { status: 502, .. }
        ));
        assert!(err_502.is_retryable());
    }
}
