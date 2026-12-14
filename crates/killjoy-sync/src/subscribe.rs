use std::pin::Pin;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_util::Stream;
use killjoy_model::{AccountId, Envelope, Signer, TimeMs};
use serde::Deserialize;
use tokio::sync::mpsc;
use url::Url;

use crate::{
    auth::{build_signed_ws_url, local_now_ms},
    error::RelayErrorCode,
    runtime::{self, Interval, MonotonicInstant},
    transport::{Transport, WsIncoming, WsOutgoing},
    types::{check_stamps, SubscribeConfig, SubscribeMessage},
    RelayClient, SyncError,
};

const PING_FRAME: &str = r#"{"t":"ping"}"#;
const CHANNEL_CAPACITY: usize = 64;
/// Relay close code when a client's grant has been revoked (`relay/src/account.ts`).
const CLOSE_REVOKED: u16 = 4003;

#[derive(Debug, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
enum WireServerMessage {
    Hello {
        now: TimeMs,
        head: u64,
        requests: Option<u8>,
    },
    Result(killjoy_model::SocketResult),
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
    requests: crate::socket::Requests,
    transport: &dyn Transport,
    base_url: &Url,
    signer: &dyn Signer,
    account: &AccountId,
    after: u64,
    config: SubscribeConfig,
) -> Result<Subscription, SyncError> {
    let prefix = format!("/v1/accounts/{account}/");
    let ws_url = build_signed_ws_url(
        base_url,
        signer,
        &format!("v1/accounts/{account}/subscribe"),
        after,
        local_now_ms(),
    )?;

    let connect_timeout = config.connect_timeout.max(Duration::from_millis(10));
    let conn = transport
        .connect_ws(ws_url.to_string(), connect_timeout)
        .await?;

    let (tx, rx) = mpsc::channel(CHANNEL_CAPACITY);
    let ping_interval = config.ping_interval.max(Duration::from_millis(10));
    let pong_timeout = config.pong_timeout.max(Duration::from_millis(10));

    runtime::spawn(async move {
        let sink = conn.tx;
        let mut channel: Option<Arc<crate::socket::Channel>> = None;
        let mut stream = conn.rx;
        // The last `seq` and `received` delivered on this connection.
        let mut stamps = (after, None);
        let mut ticker = Interval::new(ping_interval);
        // Skip the immediate first tick so we wait one full interval before pinging.
        ticker.tick().await;
        // Set when a ping is sent and cleared when any frame arrives from the
        // relay. An already-armed deadline is kept so a later ping cannot push
        // back an earlier unanswered one.
        let mut pong_deadline: Option<MonotonicInstant> = None;

        loop {
            tokio::select! {
                _ = tx.closed() => {
                    let close_wait = pong_timeout.min(Duration::from_secs(1));
                    let _ = runtime::timeout(close_wait, sink.send(WsOutgoing::Close)).await;
                    break;
                }
                _ = async {
                    match pong_deadline {
                        Some(deadline) => runtime::sleep_until(deadline).await,
                        None => std::future::pending().await,
                    }
                } => {
                    let _ = tx.send(Err(SyncError::Transport(
                        "relay did not answer ping within deadline".into(),
                    ))).await;
                    break;
                }
                _ = ticker.tick() => {
                    match runtime::timeout(
                        pong_timeout,
                        sink.send(WsOutgoing::Text(PING_FRAME.into())),
                    )
                    .await
                    {
                        Ok(Ok(())) => {
                            pong_deadline
                                .get_or_insert_with(|| {
                                    MonotonicInstant::now()
                                        .checked_add(pong_timeout)
                                        .unwrap_or_else(MonotonicInstant::now)
                                });
                        }
                        Ok(Err(_)) => {
                            let _ = tx.send(Err(SyncError::Transport(
                                "websocket sink closed".into(),
                            ))).await;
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
                maybe_msg = stream.recv() => {
                    match maybe_msg {
                        Some(Ok(WsIncoming::Text(text))) => {
                            pong_deadline = None;
                            match serde_json::from_str::<WireServerMessage>(text.as_str()) {
                                Ok(WireServerMessage::Result(reply)) => {
                                    if let Some(active) = &channel {
                                        active.complete(reply);
                                    }
                                }
                                Ok(WireServerMessage::Hello { now, head, requests: version }) => {
                                    if version == Some(killjoy_model::SOCKET_REQUESTS) {
                                        channel = Some(requests.offer(prefix.clone(), sink.clone()));
                                    }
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
                        Some(Ok(WsIncoming::Ping(payload))) => {
                            pong_deadline = None;
                            match runtime::timeout(
                                pong_timeout,
                                sink.send(WsOutgoing::Pong(payload)),
                            )
                            .await
                            {
                                Ok(Ok(())) => {}
                                Ok(Err(_)) => {
                                    let _ = tx.send(Err(SyncError::Transport(
                                        "websocket sink closed".into(),
                                    ))).await;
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
                        Some(Ok(WsIncoming::Pong)) => {
                            pong_deadline = None;
                        }
                        Some(Ok(WsIncoming::Closed { code, reason })) => {
                            let err = if code == Some(CLOSE_REVOKED) {
                                SyncError::Relay {
                                    code: RelayErrorCode::Forbidden,
                                    message: reason,
                                    status: 403,
                                    retry_after: None,
                                }
                            } else {
                                SyncError::Disconnected(reason)
                            };
                            let _ = tx.send(Err(err)).await;
                            break;
                        }
                        Some(Err(err)) => {
                            let _ = tx.send(Err(err)).await;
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

        runtime::spawn(async move {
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
                            _ = runtime::sleep(delay) => continue 'reconnect,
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
                    _ = runtime::sleep(delay) => {}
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
    let span = ceiling.saturating_sub(half);
    let jitter = if span > 0 {
        runtime::random_u64() % (span + 1)
    } else {
        0
    };
    Duration::from_millis(half.saturating_add(jitter))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transport::{HttpRequest, HttpResponse, TransportFuture, WsConnection};
    use killjoy_model::{ClientId, Signer};

    struct TestSigner(ClientId);
    impl Signer for TestSigner {
        fn client(&self) -> &ClientId {
            &self.0
        }
        fn sign(&self, message: &[u8]) -> Vec<u8> {
            message.to_vec()
        }
    }

    struct ScriptedTransport {
        http_body: Vec<u8>,
        ws_frames: Vec<WsIncoming>,
    }

    impl Transport for ScriptedTransport {
        fn http(&self, _req: HttpRequest) -> TransportFuture<'_, Result<HttpResponse, SyncError>> {
            let body = self.http_body.clone();
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 200,
                    retry_after: None,
                    body,
                })
            })
        }

        fn connect_ws(
            &self,
            _url: String,
            _connect_timeout: Duration,
        ) -> TransportFuture<'_, Result<WsConnection, SyncError>> {
            let frames = self.ws_frames.clone();
            Box::pin(async move {
                let (out_tx, _out_rx) = mpsc::channel(8);
                let (in_tx, in_rx) = mpsc::channel(8);
                for frame in frames {
                    let _ = in_tx.send(Ok(frame)).await;
                }
                Ok(WsConnection {
                    tx: out_tx,
                    rx: in_rx,
                })
            })
        }
    }

    #[tokio::test]
    async fn negotiated_writer_replays_exact_request_over_http_after_lost_reply() {
        use killjoy_model::{SocketOp, SocketRequest};

        struct LostReply(mpsc::Sender<HttpRequest>, mpsc::Sender<SocketRequest>);

        impl Transport for LostReply {
            fn http(
                &self,
                req: HttpRequest,
            ) -> TransportFuture<'_, Result<HttpResponse, SyncError>> {
                self.0.try_send(req).unwrap();
                Box::pin(async {
                    Ok(HttpResponse {
                        status: 200,
                        retry_after: None,
                        body: br#"{"accepted":[],"rejected":[]}"#.to_vec(),
                    })
                })
            }

            fn connect_ws(
                &self,
                _: String,
                _: Duration,
            ) -> TransportFuture<'_, Result<WsConnection, SyncError>> {
                let capture = self.1.clone();
                Box::pin(async move {
                    let (tx, mut outgoing) = mpsc::channel(2);
                    let (incoming, rx) = mpsc::channel(2);
                    tokio::spawn(async move {
                        incoming
                            .send(Ok(WsIncoming::Text(
                                r#"{"t":"hello","now":1796500000000,"head":0,"requests":1}"#.into(),
                            )))
                            .await
                            .unwrap();
                        for expected in [SocketOp::Streams, SocketOp::Events] {
                            let Some(WsOutgoing::Text(text)) = outgoing.recv().await else {
                                panic!()
                            };
                            let frame: SocketRequest = serde_json::from_str(&text).unwrap();
                            assert_eq!(frame.op, expected);
                            if expected == SocketOp::Events {
                                capture.send(frame).await.unwrap();
                                return; // disconnect without the append result
                            }
                            let result = serde_json::json!({"t":"result", "id":frame.id, "status":200,
                                "body":r#"{"streams":[]}"#});
                            incoming
                                .send(Ok(WsIncoming::Text(result.to_string())))
                                .await
                                .unwrap();
                        }
                    });
                    Ok(WsConnection { tx, rx })
                })
            }
        }

        let (http, mut received) = mpsc::channel(1);
        let (ws, mut sent) = mpsc::channel(1);
        let client = RelayClient::with_transport(
            "https://relay.example.com",
            Arc::new(LostReply(http, ws)),
            Arc::new(killjoy_crypto::Identity::generate()),
        )
        .unwrap();
        let account = AccountId::parse("a_abcdefghijklmnopqrstuvwxyz").unwrap();
        let mut subscription = client
            .subscribe(&account, 0, SubscribeConfig::default())
            .await
            .unwrap();
        assert!(matches!(
            subscription.next().await,
            Some(Ok(SubscribeMessage::Hello { .. }))
        ));
        let writer = client.clone();
        assert!(writer
            .list_streams(&account)
            .await
            .unwrap()
            .streams
            .is_empty());
        assert!(received.try_recv().is_err());
        let vector: serde_json::Value =
            serde_json::from_str(include_str!("../../../testdata/vectors/event.json")).unwrap();
        let event = serde_json::from_value(vector["envelope"].clone()).unwrap();
        writer.append_events(&account, &[event]).await.unwrap();
        let frame = sent.try_recv().unwrap();
        let retry = received.try_recv().unwrap();
        assert_eq!(retry.body.unwrap(), frame.body.as_bytes());
        assert!(retry
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("killjoy-signature") && v == &frame.signature));
    }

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

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn map_connect_error_falls_back_to_status_when_ws_body_is_empty() {
        use tokio_tungstenite::tungstenite;

        let resp = tungstenite::http::Response::builder()
            .status(401)
            .body(Some(Vec::new()))
            .unwrap();
        let err = crate::transport::map_connect_error(tungstenite::Error::Http(resp));
        assert_eq!(
            err.relay_code(),
            Some(crate::RelayErrorCode::Unauthenticated)
        );
        assert!(!err.is_retryable());

        let resp_502 = tungstenite::http::Response::builder()
            .status(502)
            .body(None)
            .unwrap();
        let err_502 = crate::transport::map_connect_error(tungstenite::Error::Http(resp_502));
        assert!(matches!(
            err_502,
            SyncError::UnexpectedStatus { status: 502, .. }
        ));
        assert!(err_502.is_retryable());
    }

    #[tokio::test]
    async fn custom_transport_handles_http_and_revoked_ws_close_code() {
        let transport = Arc::new(ScriptedTransport {
            http_body: br#"{"now":1796500000000}"#.to_vec(),
            ws_frames: vec![
                WsIncoming::Text(r#"{"t":"hello","now":1796500000000,"head":0}"#.into()),
                WsIncoming::Closed {
                    code: Some(CLOSE_REVOKED),
                    reason: "4003 (client no longer has a valid grant)".into(),
                },
            ],
        });
        let signer = Arc::new(TestSigner(
            ClientId::parse("c_abcdefghijklmnopqrstuvwxyz").unwrap(),
        ));
        let client =
            RelayClient::with_transport("https://relay.example.com", transport, signer).unwrap();
        let time = client.get_time().await.unwrap();
        assert_eq!(time.now, TimeMs(1_796_500_000_000));

        let account = AccountId::parse("a_abcdefghijklmnopqrstuvwxyz").unwrap();
        let mut sub = client
            .subscribe(&account, 0, SubscribeConfig::default())
            .await
            .unwrap();
        assert!(matches!(
            sub.next().await,
            Some(Ok(SubscribeMessage::Hello { head: 0, .. }))
        ));
        let err = sub.next().await.unwrap().unwrap_err();
        assert_eq!(err.relay_code(), Some(RelayErrorCode::Forbidden));
        assert!(!err.is_retryable());
    }
}
