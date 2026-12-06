//! Runs the real `mastd` binary with the scripted test platform: it serves
//! the API, refuses a second instance on the same data directory, and shuts
//! down cleanly on SIGTERM, removing its socket.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use mast_api::client::Client;

/// A short directory: Unix socket paths are limited to about 100 bytes.
fn short_dir() -> tempfile::TempDir {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    tempfile::Builder::new()
        .prefix("mastd-")
        .tempdir_in(base)
        .unwrap()
}

fn mastd(dir: &Path, socket: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_mastd"));
    command
        .args(["--data-dir"])
        .arg(dir.join("data"))
        .arg("--socket")
        .arg(socket)
        .arg("--test-platform")
        .arg(dir.join("platform"))
        .args(["--device-name", "test", "--zone", "Etc/UTC"])
        .env_remove("MAST_CONFIG")
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

fn wait_until(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn terminate(child: &mut Child) -> std::process::ExitStatus {
    let pid = child.id().to_string();
    Command::new("kill").args(["-TERM", &pid]).status().unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            return status;
        }
        assert!(
            start.elapsed() < Duration::from_secs(20),
            "mastd didn't stop"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn serves_refuses_a_second_instance_and_stops_cleanly() {
    let dir = short_dir();
    let socket = dir.path().join("s");
    let mut first = mastd(dir.path(), &socket).spawn().unwrap();
    wait_until("the socket appears", || socket.exists());

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let client = Client::new(&socket);
    let status = runtime.block_on(client.status()).unwrap();
    assert_eq!(status.device_name, "test");
    assert_eq!(status.zone.as_deref(), Some("Etc/UTC"));
    assert_eq!(status.capabilities.platform, "scripted");
    assert!(status.account.is_none());
    let device = status.device;

    // Same data directory, another socket: refused.
    let second = mastd(dir.path(), &dir.path().join("t")).output().unwrap();
    assert!(!second.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("already running"), "{stderr}");

    // Another data directory on the same socket: refused too.
    let other = tempfile::tempdir_in(dir.path()).unwrap();
    let third = mastd(other.path(), &socket).output().unwrap();
    assert!(!third.status.success());
    let stderr = String::from_utf8_lossy(&third.stderr);
    assert!(stderr.contains("listening"), "{stderr}");
    assert!(
        runtime.block_on(client.status()).is_ok(),
        "the first still serves"
    );

    let exit = terminate(&mut first);
    assert!(exit.success(), "{exit:?}");
    assert!(
        !socket.exists(),
        "the socket is removed on a clean shutdown"
    );

    // The data survives: a restart has the same device.
    let mut again = mastd(dir.path(), &socket).spawn().unwrap();
    wait_until("the socket appears again", || socket.exists());
    let restarted = runtime.block_on(client.status()).unwrap();
    assert_eq!(restarted.device, device);
    assert!(terminate(&mut again).success());
}
