use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::{SinkExt, StreamExt};
use killjoy_crypto::{new_event_id, Identity};
use killjoy_model::{AccountId, Envelope, StreamId, TimeMs};
use killjoy_sync::{RelayClient, SubscribeConfig, SubscribeMessage, SyncError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message;

fn test_identity(seed: u8) -> Arc<Identity> {
    Arc::new(Identity::from_seeds(&[seed; 32], &[seed; 32]))
}

fn make_account() -> AccountId {
    AccountId::parse("a_abcdefghijklmnopqrstuvwxyz").unwrap()
}

fn now_ms() -> TimeMs {
    TimeMs(
        i64::try_from(
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_millis(),
        )
        .unwrap(),
    )
}

#[tokio::test]
async fn http_times_out_when_server_accepts_and_says_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Accept TCP connections and hold them open without sending any bytes.
    let server = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });

    let client = RelayClient::with_timeouts(
        &format!("http://{addr}"),
        test_identity(1),
        Duration::from_secs(2),
        Duration::from_millis(150),
    )
    .unwrap();

    let started = std::time::Instant::now();
    let err = tokio::time::timeout(Duration::from_secs(2), client.get_time())
        .await
        .expect("get_time must time out via reqwest read_timeout")
        .unwrap_err();
    let elapsed = started.elapsed();

    assert!(
        matches!(&err, SyncError::Transport(msg) if msg.contains("GET /v1/time")),
        "expected Transport timeout naming method and path, got {err:?}"
    );
    assert!(err.is_retryable());
    assert!(
        elapsed >= Duration::from_millis(100) && elapsed < Duration::from_secs(1),
        "unexpected timeout duration: {elapsed:?}"
    );

    server.abort();
}

#[tokio::test]
async fn http_times_out_when_server_stalls_mid_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).await;
        // Send headers promising 64 bytes, send 6 bytes, then hang forever.
        let partial = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 64\r\n\r\n{\"now\"";
        let _ = stream.write_all(partial.as_bytes()).await;
        let _ = stream.flush().await;
        std::future::pending::<()>().await;
    });

    let client = RelayClient::with_timeouts(
        &format!("http://{addr}"),
        test_identity(2),
        Duration::from_secs(2),
        Duration::from_millis(150),
    )
    .unwrap();

    let err = tokio::time::timeout(Duration::from_secs(2), client.get_time())
        .await
        .expect("mid-body stall must time out")
        .unwrap_err();
    assert!(
        matches!(&err, SyncError::Transport(msg) if msg.contains("GET /v1/time")),
        "expected Transport timeout naming method and path, got {err:?}"
    );
    assert!(err.is_retryable());

    server.abort();
}

#[tokio::test]
async fn http_slow_but_steady_response_is_not_cut_off() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Send a chunked JSON response in 8 chunks, 70 ms apart (~560 ms total),
    // which is well past the 220 ms read-idle timeout. Because each chunk
    // resets the read timeout, the request must succeed.
    let expected = now_ms();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 4096];
        let _ = stream.read(&mut buf).await;

        let head = "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ntransfer-encoding: chunked\r\n\r\n";
        stream.write_all(head.as_bytes()).await.unwrap();
        stream.flush().await.unwrap();

        let body = format!("{{\"now\":{}}}", expected.0);
        // Split into 8 small chunks (valid JSON whitespace padding + payload).
        let chunks = [" ", " ", " ", " ", " ", " ", " ", body.as_str()];
        for chunk in chunks {
            tokio::time::sleep(Duration::from_millis(70)).await;
            let frame = format!("{:x}\r\n{}\r\n", chunk.len(), chunk);
            stream.write_all(frame.as_bytes()).await.unwrap();
            stream.flush().await.unwrap();
        }
        stream.write_all(b"0\r\n\r\n").await.unwrap();
        stream.flush().await.unwrap();
    });

    let client = RelayClient::with_timeouts(
        &format!("http://{addr}"),
        test_identity(3),
        Duration::from_secs(2),
        Duration::from_millis(220),
    )
    .unwrap();

    let started = std::time::Instant::now();
    let resp = tokio::time::timeout(Duration::from_secs(3), client.get_time())
        .await
        .expect("slow steady response should finish")
        .expect("read-idle timeout must not cut off steady progress");
    assert_eq!(resp.now, expected);
    assert!(
        started.elapsed() >= Duration::from_millis(450),
        "test should have spanned more than one read_timeout window, got {:?}",
        started.elapsed()
    );

    server.await.unwrap();
}

#[tokio::test]
async fn websocket_handshake_times_out_when_server_says_nothing() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    // Accept TCP and never answer the HTTP Upgrade request.
    let server = tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((stream, _)) = listener.accept().await {
            held.push(stream);
        }
    });

    let client = RelayClient::new(&format!("http://{addr}"), test_identity(4)).unwrap();
    let cfg = SubscribeConfig {
        connect_timeout: Duration::from_millis(150),
        ..SubscribeConfig::default()
    };

    let started = std::time::Instant::now();
    let res = tokio::time::timeout(
        Duration::from_secs(2),
        client.subscribe(&make_account(), 0, cfg),
    )
    .await
    .expect("subscribe handshake must time out");
    let err = match res {
        Ok(_) => panic!("expected Transport timeout, got Ok(Subscription)"),
        Err(err) => err,
    };
    let elapsed = started.elapsed();

    assert!(
        matches!(&err, SyncError::Transport(msg) if msg.contains("GET /v1/accounts/") && msg.contains("/subscribe")),
        "expected Transport timeout on WS handshake naming method and path, got {err:?}"
    );
    assert!(err.is_retryable());
    assert!(
        elapsed >= Duration::from_millis(100) && elapsed < Duration::from_secs(1),
        "unexpected WS connect timeout duration: {elapsed:?}"
    );

    server.abort();
}

#[tokio::test]
async fn websocket_times_out_when_server_goes_silent_after_handshake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let hello = serde_json::json!({ "t": "hello", "now": now_ms(), "head": 0 });
        ws.send(Message::Text(hello.to_string().into()))
            .await
            .unwrap();
        // Read frames (including pings) and never reply or close.
        while let Some(Ok(_)) = ws.next().await {}
    });

    let client = RelayClient::new(&format!("http://{addr}"), test_identity(5)).unwrap();
    let cfg = SubscribeConfig {
        ping_interval: Duration::from_millis(80),
        pong_timeout: Duration::from_millis(100),
        ..SubscribeConfig::default()
    };

    let mut sub = client.subscribe(&make_account(), 0, cfg).await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(1), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(first, SubscribeMessage::Hello { head: 0, .. }));

    let started = std::time::Instant::now();
    let err = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .expect("silent websocket must fail on pong deadline")
        .unwrap()
        .unwrap_err();
    let elapsed = started.elapsed();

    assert!(
        matches!(err, SyncError::Transport(_)),
        "expected Transport on missed pong, got {err:?}"
    );
    assert!(err.is_retryable());
    assert!(
        elapsed >= Duration::from_millis(140) && elapsed < Duration::from_secs(1),
        "expected failure around ping_interval + pong_timeout (180 ms), got {elapsed:?}"
    );

    server.abort();
}

#[tokio::test]
async fn websocket_stays_alive_when_relay_answers_pings_and_ws_frames() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let signer = test_identity(6);
    let client_id = signer.client_id().clone();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let hello = serde_json::json!({ "t": "hello", "now": now_ms(), "head": 0 });
        ws.send(Message::Text(hello.to_string().into()))
            .await
            .unwrap();

        let mut pings = 0usize;
        while let Some(Ok(msg)) = ws.next().await {
            if let Message::Text(text) = msg {
                if text.as_str().contains(r#""t":"ping""#) {
                    pings += 1;
                    match pings {
                        // Answer first ping with JSON pong (like the Killjoy relay).
                        1 => {
                            let pong = serde_json::json!({ "t": "pong", "now": now_ms() });
                            ws.send(Message::Text(pong.to_string().into()))
                                .await
                                .unwrap();
                        }
                        // Answer second ping with a WebSocket-level Pong frame.
                        2 => {
                            ws.send(Message::Pong(Vec::new().into())).await.unwrap();
                        }
                        // Answer third ping with a WebSocket-level Ping frame.
                        3 => {
                            ws.send(Message::Ping(b"hi".to_vec().into())).await.unwrap();
                        }
                        // After surviving three cycles, send an event and finish.
                        _ => {
                            let env = Envelope {
                                id: new_event_id(now_ms()),
                                stream: StreamId::parse("s_aaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(),
                                epoch: 1,
                                sender: client_id.clone(),
                                slot: None,
                                body: "Y2lwaGVydGV4dA".into(),
                                sig: "c2ln".into(),
                                seq: Some(1),
                                received: Some(now_ms()),
                            };
                            let ev = serde_json::json!({ "t": "events", "events": [env] });
                            ws.send(Message::Text(ev.to_string().into())).await.unwrap();
                            break;
                        }
                    }
                }
            }
        }
    });

    let client = RelayClient::new(&format!("http://{addr}"), signer).unwrap();
    let cfg = SubscribeConfig {
        ping_interval: Duration::from_millis(60),
        pong_timeout: Duration::from_millis(120),
        ..SubscribeConfig::default()
    };

    let mut sub = client.subscribe(&make_account(), 0, cfg).await.unwrap();
    let hello = tokio::time::timeout(Duration::from_secs(1), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(hello, SubscribeMessage::Hello { .. }));

    // Must survive all 3 ping cycles and receive the event on the 4th.
    let ev = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .expect("connection answering pings must not time out");
    assert!(matches!(ev, SubscribeMessage::Events(events) if events.len() == 1));

    server.await.unwrap();
}

#[tokio::test]
async fn resuming_subscription_reports_disconnect_and_recovers_from_silent_socket() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let signer = test_identity(7);
    let client_id = signer.client_id().clone();
    let connections = Arc::new(AtomicUsize::new(0));
    let conn_count = Arc::clone(&connections);

    let server = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let n = conn_count.fetch_add(1, Ordering::SeqCst) + 1;
            let client_id = client_id.clone();
            tokio::spawn(async move {
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                let hello = serde_json::json!({ "t": "hello", "now": now_ms(), "head": 0 });
                ws.send(Message::Text(hello.to_string().into()))
                    .await
                    .unwrap();
                if n == 1 {
                    // First connection: go completely silent after Hello.
                    while let Some(Ok(_)) = ws.next().await {}
                } else {
                    // Second connection: deliver an event immediately and answer pings.
                    let env = Envelope {
                        id: new_event_id(now_ms()),
                        stream: StreamId::parse("s_aaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(),
                        epoch: 1,
                        sender: client_id,
                        slot: None,
                        body: "Y2lwaGVydGV4dA".into(),
                        sig: "c2ln".into(),
                        seq: Some(1),
                        received: Some(now_ms()),
                    };
                    let ev = serde_json::json!({ "t": "events", "events": [env] });
                    ws.send(Message::Text(ev.to_string().into())).await.unwrap();
                    while let Some(Ok(msg)) = ws.next().await {
                        if let Message::Text(text) = msg {
                            if text.as_str().contains(r#""t":"ping""#) {
                                let pong = serde_json::json!({ "t": "pong", "now": now_ms() });
                                let _ = ws.send(Message::Text(pong.to_string().into())).await;
                            }
                        }
                    }
                }
            });
        }
    });

    let client = RelayClient::new(&format!("http://{addr}"), signer).unwrap();
    let mut sub = client.subscribe_resuming(
        make_account(),
        0,
        SubscribeConfig {
            ping_interval: Duration::from_millis(60),
            pong_timeout: Duration::from_millis(80),
            connect_timeout: Duration::from_secs(2),
            initial_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(50),
        },
    );

    // 1. Initial Hello on connection #1.
    let first = tokio::time::timeout(Duration::from_secs(1), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(first, SubscribeMessage::Hello { .. }));

    // 2. Pong deadline fires -> Disconnected notice.
    let disc = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match disc {
        SubscribeMessage::Disconnected { reason } => {
            assert!(
                reason.contains("transport error"),
                "expected transport error in disconnect reason, got {reason:?}"
            );
        }
        other => panic!("expected Disconnected, got {other:?}"),
    }

    // 3. Reconnects to connection #2 -> Hello + Event.
    let second = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(second, SubscribeMessage::Hello { .. }));

    let ev = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(ev, SubscribeMessage::Events(events) if events.len() == 1));
    assert_eq!(connections.load(Ordering::SeqCst), 2);

    server.abort();
}
