//! Runs the real server on a named pipe over the fake backend and talks to
//! it with the real client. Windows only; the Unix socket has `roundtrip.rs`.

#![cfg(windows)]

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use killjoy_api::client::{Client, ClientError};
use killjoy_api::server::{bind_pipe, plain_instances, serve_pipe, serve_pipe_listener};
use killjoy_api::testing::FakeBackend;
use tokio::sync::oneshot;

fn test_pipe() -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
        r"\\.\pipe\killjoy-api-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

async fn wait_for_server(client: &Client) {
    for _ in 0..200 {
        if client.status().await.is_ok() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the server never answered");
}

#[tokio::test(flavor = "multi_thread")]
async fn serves_requests_one_after_another_and_at_once() {
    let name = test_pipe();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve_pipe(
        plain_instances(name.clone()),
        Arc::new(FakeBackend::new()),
        async move {
            let _ = stopped.await;
        },
    ));
    let client = Client::new(&name);
    wait_for_server(&client).await;

    let status = client.status().await.unwrap();
    assert!(!status.version.is_empty());
    client.rules().await.unwrap();

    // Each request takes a pipe instance; the server must keep up.
    let calls: Vec<_> = (0..16)
        .map(|_| {
            let client = client.clone();
            tokio::spawn(async move { client.status().await })
        })
        .collect();
    for call in calls {
        call.await.unwrap().unwrap();
    }

    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
    assert!(matches!(
        client.status().await,
        Err(ClientError::Connect { .. })
    ));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_server_on_the_same_pipe_is_refused() {
    let name = test_pipe();
    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve_pipe(
        plain_instances(name.clone()),
        Arc::new(FakeBackend::new()),
        async move {
            let _ = stopped.await;
        },
    ));
    wait_for_server(&Client::new(&name)).await;

    let second = serve_pipe(
        plain_instances(name.clone()),
        Arc::new(FakeBackend::new()),
        async {},
    )
    .await;
    assert!(second.is_err());

    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn bind_pipe_claims_the_pipe_before_serving() {
    let name = test_pipe();
    let listener = bind_pipe(plain_instances(name.clone())).unwrap();
    // A second bind fails immediately, before the first listener even starts serving.
    assert!(bind_pipe(plain_instances(name.clone())).is_err());

    let (stop, stopped) = oneshot::channel::<()>();
    let server = tokio::spawn(serve_pipe_listener(
        listener,
        Arc::new(FakeBackend::new()),
        async move {
            let _ = stopped.await;
        },
    ));
    let client = Client::new(&name);
    wait_for_server(&client).await;
    assert!(!client.status().await.unwrap().version.is_empty());

    stop.send(()).unwrap();
    server.await.unwrap().unwrap();
}

#[tokio::test]
async fn nothing_listening_reads_as_the_service_not_running() {
    let error = Client::new(test_pipe()).status().await.unwrap_err();
    assert!(
        error.to_string().contains("isn't running"),
        "unexpected message: {error}"
    );
}
