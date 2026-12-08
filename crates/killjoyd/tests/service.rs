//! Runs the real `killjoyd` binary with the scripted test platform: it serves
//! the API, refuses a second instance on the same data directory, and shuts
//! down cleanly on SIGTERM, removing its socket.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use killjoy_api::client::Client;
use killjoy_api::loopback;

/// A short directory: Unix socket paths are limited to about 100 bytes.
fn short_dir() -> tempfile::TempDir {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    tempfile::Builder::new()
        .prefix("killjoyd-")
        .tempdir_in(base)
        .unwrap()
}

fn killjoyd_base(dir: &Path, socket: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_killjoyd"));
    command
        .args(["--data-dir"])
        .arg(dir.join("data"))
        .arg("--socket")
        .arg(socket)
        .arg("--test-platform")
        .arg(dir.join("platform"))
        .args(["--device-name", "test", "--zone", "Etc/UTC"])
        .env_remove("KILLJOY_CONFIG")
        .env_remove("KILLJOY_DASHBOARD_PORT")
        .env_remove("KILLJOY_NO_DASHBOARD")
        .env("XDG_CONFIG_HOME", dir.join("config"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    command
}

fn killjoyd(dir: &Path, socket: &Path) -> Command {
    let mut command = killjoyd_base(dir, socket);
    command.args(["--dashboard-port", "0"]);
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
            "killjoyd didn't stop"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn serves_refuses_a_second_instance_and_stops_cleanly() {
    let dir = short_dir();
    let socket = dir.path().join("s");
    let mut first = killjoyd(dir.path(), &socket).spawn().unwrap();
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
    let second = killjoyd(dir.path(), &dir.path().join("t"))
        .output()
        .unwrap();
    assert!(!second.status.success());
    let stderr = String::from_utf8_lossy(&second.stderr);
    assert!(stderr.contains("already running"), "{stderr}");

    // Another data directory on the same socket: refused too.
    let other = tempfile::tempdir_in(dir.path()).unwrap();
    let third = killjoyd(other.path(), &socket).output().unwrap();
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
    let mut again = killjoyd(dir.path(), &socket).spawn().unwrap();
    wait_until("the socket appears again", || socket.exists());
    let restarted = runtime.block_on(client.status()).unwrap();
    assert_eq!(restarted.device, device);
    assert!(terminate(&mut again).success());
}

fn http_get(addr: &str, path: &str, token: Option<&str>) -> (u16, String) {
    let mut stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut req = format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(token) = token {
        req.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    req.push_str("\r\n");
    stream.write_all(req.as_bytes()).unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    let status = response
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("bad HTTP response: {response}"));
    (status, response)
}

#[test]
fn serves_dashboard_handles_taken_port_and_can_disable() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // 1. Normal dashboard startup on an ephemeral port.
    let dir = short_dir();
    let socket = dir.path().join("s");
    let mut proc = killjoyd(dir.path(), &socket).spawn().unwrap();
    wait_until("the socket appears", || socket.exists());
    let client = Client::new(&socket);
    let status = runtime.block_on(client.status()).unwrap();

    let addr_path = loopback::address_path(&socket);
    let token_path = loopback::token_path(&socket);
    assert!(addr_path.exists(), "loopback-address written");
    assert!(token_path.exists(), "loopback-token written");
    let addr = std::fs::read_to_string(&addr_path)
        .unwrap()
        .trim()
        .to_owned();
    let token = std::fs::read_to_string(&token_path)
        .unwrap()
        .trim()
        .to_owned();

    // Dashboard root responds (200 if web/build is embedded, 503 with instructions otherwise).
    let (root_code, _) = http_get(&addr, "/", None);
    assert!(
        root_code == 200 || root_code == 503,
        "unexpected dashboard status {root_code}"
    );
    // API without token is refused with 401.
    let (unauth_code, _) = http_get(&addr, "/v1/status", None);
    assert_eq!(unauth_code, 401);
    // API with token returns the same device id.
    let (auth_code, auth_body) = http_get(&addr, "/v1/status", Some(&token));
    assert_eq!(auth_code, 200);
    assert!(
        auth_body.contains(&status.device.to_string()),
        "{auth_body}"
    );

    assert!(terminate(&mut proc).success());
    assert!(
        !addr_path.exists(),
        "loopback-address removed on clean shutdown"
    );

    // 2. Port already taken: killjoyd still starts and serves the Unix socket.
    let blocker = TcpListener::bind("127.0.0.1:0").unwrap();
    let taken_port = blocker.local_addr().unwrap().port();
    let mut proc = killjoyd_base(dir.path(), &socket);
    proc.args(["--dashboard-port", &taken_port.to_string()]);
    let mut proc = proc.spawn().unwrap();
    wait_until("the socket appears with taken port", || socket.exists());
    assert!(runtime.block_on(client.status()).is_ok());
    assert!(
        !addr_path.exists(),
        "no address file when loopback port is taken"
    );
    assert!(terminate(&mut proc).success());
    drop(blocker);

    // 3. --no-dashboard disables the loopback server.
    let mut proc = killjoyd_base(dir.path(), &socket);
    proc.arg("--no-dashboard");
    let mut proc = proc.spawn().unwrap();
    wait_until("the socket appears without dashboard", || socket.exists());
    assert!(runtime.block_on(client.status()).is_ok());
    assert!(!addr_path.exists(), "no address file when disabled");
    assert!(terminate(&mut proc).success());
}
