//! Runs the real local API server over the fake backend on a temporary
//! socket, on its own thread, for tests that drive the `killjoy` binary.

#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use killjoy_api::testing::FakeBackend;

pub struct Server {
    pub backend: FakeBackend,
    pub socket: PathBuf,
    dir: PathBuf,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// A short directory: Unix socket paths are limited to about 100 bytes.
fn short_dir() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    std::env::temp_dir().join(format!(
        "mcli-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

impl Server {
    pub fn start() -> Self {
        let backend = FakeBackend::new();
        let dir = short_dir();
        let socket = dir.join("killjoy.sock");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let thread = {
            let backend = backend.clone();
            let socket = socket.clone();
            std::thread::spawn(move || {
                let runtime = tokio::runtime::Builder::new_multi_thread()
                    .enable_all()
                    .build()
                    .unwrap();
                runtime
                    .block_on(killjoy_api::server::serve_unix(
                        socket,
                        Arc::new(backend),
                        async move {
                            let _ = stopped.await;
                        },
                    ))
                    .unwrap();
            })
        };
        for _ in 0..500 {
            if socket.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(socket.exists(), "the server didn't start");
        Self {
            backend,
            socket,
            dir,
            stop: Some(stop),
            thread: Some(thread),
        }
    }

    /// The `killjoy` binary, pointed at this server, in UTC.
    pub fn killjoy(&self) -> assert_cmd::Command {
        let mut command = assert_cmd::Command::new(env!("CARGO_BIN_EXE_killjoy"));
        command.arg("--socket").arg(&self.socket).env("TZ", "UTC");
        command
    }

    /// The same as a plain `std::process::Command`, for long-running children.
    pub fn killjoy_process(&self) -> std::process::Command {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_killjoy"));
        command.arg("--socket").arg(&self.socket).env("TZ", "UTC");
        command
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}
