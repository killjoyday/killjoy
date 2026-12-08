//! Runs the real guard against real packets, without root on the host.
//!
//! Start it through `crates/killjoy-guard/tests/netns.sh`, which puts it in a
//! fresh user, network, mount and pid namespace where it is root and uids 1
//! to 65536 exist. Inside, it builds this network:
//!
//! ```text
//!   this namespace                      namespace "peer" (the internet)
//!   v0 10.99.0.1, fd99::1  <--veth-->   v1 10.99.0.2 .. 10.99.0.7, fd99::2 .. fd99::7
//!   killjoy-guard (root)                   DNS on :53, HTTP on :80 :443 :853,
//!   users 1000 and 1001 (managed)       UDP echo on :443
//!   user 1002 (not managed)
//! ```
//!
//! and checks, by connecting as each user, that leases do what they say.
//! Everything it creates lives in the namespaces and goes with them.

use std::fmt::Display;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitCode, Stdio};
use std::time::{Duration, Instant};

use killjoy_guard::config::{Config, Silence, SilencePolicy};
use killjoy_guard::dns_wire as wire;
use killjoy_guard::proto::{
    EventKind, LeaseOutcome, LeaseRequest, LockReason, Op, RefusalCode, Reply, Request, Response,
    Restriction, UninstallStep, MAX_MESSAGE_BYTES,
};

const DIR: &str = "/run/killjoy-test";
const DNS: &str = "10.99.0.2";
const DNS6: &str = "fd99::2";
/// What the stand-in for the internet's DNS knows.
const NAMES: &[(&str, &str, &str)] = &[
    ("blocked.test", "10.99.0.3", "fd99::3"),
    ("www.blocked.test", "10.99.0.3", "fd99::3"),
    ("open.test", "10.99.0.4", "fd99::4"),
    ("allowed.test", "10.99.0.5", "fd99::5"),
    ("relay.test", "10.99.0.6", "fd99::6"),
    ("doh.test", "10.99.0.7", "fd99::7"),
];
const USER: u32 = 1000;
const OTHER: u32 = 1001;
const STRANGER: u32 = 1002;

fn main() -> ExitCode {
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match arguments.as_slice() {
        ["outer", bin] => return outer(Path::new(bin)),
        ["serve"] => serve(),
        ["get", address, port, path] => get(address, port, path),
        ["put", address, port, bytes] => put(address, port, bytes),
        ["udp", address, port] => udp(address, port),
        ["resolve", server, name, kind, transport] => resolve(server, name, kind, transport),
        ["call", socket, json] => call(socket, json, false),
        ["hold", socket, json] => call(socket, json, true),
        ["raw", socket, what] => raw(socket, what),
        ["touch", path] => std::fs::write(path, b"").map_err(|e| e.to_string()),
        _ => Err("see the comment at the top of killjoy-guard-nstest.rs".to_owned()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            println!("fail {error}");
            ExitCode::FAILURE
        }
    }
}

// ---- The small programs run as each user ----

fn connect(address: &str, port: &str) -> Result<TcpStream, String> {
    let address: IpAddr = address.parse().map_err(|_| "bad address")?;
    let port: u16 = port.parse().map_err(|_| "bad port")?;
    let stream = TcpStream::connect_timeout(&(address, port).into(), Duration::from_secs(3))
        .map_err(|error| format!("{:?}", error.kind()))?;
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .map_err(|e| e.to_string())?;
    Ok(stream)
}

/// Downloads `path` and prints `ok <body bytes> <milliseconds>`.
fn get(address: &str, port: &str, path: &str) -> Result<(), String> {
    let started = Instant::now();
    let mut stream = connect(address, port)?;
    stream
        .write_all(format!("GET {path}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let mut body = Vec::new();
    stream.read_to_end(&mut body).map_err(|e| e.to_string())?;
    println!("ok {} {}", body.len(), started.elapsed().as_millis());
    Ok(())
}

/// Uploads `bytes` bytes and prints `ok <bytes> <milliseconds>`.
fn put(address: &str, port: &str, bytes: &str) -> Result<(), String> {
    let bytes: usize = bytes.parse().map_err(|_| "bad size")?;
    let started = Instant::now();
    let mut stream = connect(address, port)?;
    stream
        .write_all(format!("PUT {bytes}\n").as_bytes())
        .and_then(|()| stream.write_all(&vec![7u8; bytes]))
        .map_err(|e| e.to_string())?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer).map_err(|e| e.to_string())?;
    if answer != b"got" {
        return Err("upload not confirmed".into());
    }
    println!("ok {bytes} {}", started.elapsed().as_millis());
    Ok(())
}

/// Sends one datagram and waits for its echo: what QUIC would need.
fn udp(address: &str, port: &str) -> Result<(), String> {
    let address: IpAddr = address.parse().map_err(|_| "bad address")?;
    let port: u16 = port.parse().map_err(|_| "bad port")?;
    let local: SocketAddr = if address.is_ipv4() {
        ([0, 0, 0, 0], 0).into()
    } else {
        ([0u16; 8], 0).into()
    };
    let socket = UdpSocket::bind(local).map_err(|e| e.to_string())?;
    socket
        .set_read_timeout(Some(Duration::from_secs(1)))
        .map_err(|e| e.to_string())?;
    socket
        .send_to(b"ping", (address, port))
        .map_err(|e| format!("{:?}", e.kind()))?;
    let mut buffer = [0u8; 16];
    let (length, _) = socket
        .recv_from(&mut buffer)
        .map_err(|e| format!("{:?}", e.kind()))?;
    println!("ok {length} 0");
    Ok(())
}

/// Asks `server` for `name` the way a stub resolver would and prints the
/// addresses, or `nxdomain`.
fn resolve(server: &str, name: &str, kind: &str, transport: &str) -> Result<(), String> {
    let server: IpAddr = server.parse().map_err(|_| "bad server")?;
    let qtype = if kind == "aaaa" {
        wire::TYPE_AAAA
    } else {
        wire::TYPE_A
    };
    let query = wire::query(0x4d47, name, qtype).ok_or("bad name")?;
    let reply = if transport == "tcp" {
        let mut stream = connect(&server.to_string(), "53")?;
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .map_err(|e| e.to_string())?;
        let mut framed = u16::try_from(query.len())
            .map_err(|_| "long query")?
            .to_be_bytes()
            .to_vec();
        framed.extend_from_slice(&query);
        stream.write_all(&framed).map_err(|e| e.to_string())?;
        let mut length = [0u8; 2];
        stream
            .read_exact(&mut length)
            .map_err(|e| format!("{:?}", e.kind()))?;
        let mut reply = vec![0u8; usize::from(u16::from_be_bytes(length))];
        stream.read_exact(&mut reply).map_err(|e| e.to_string())?;
        reply
    } else {
        let local: SocketAddr = if server.is_ipv4() {
            ([0, 0, 0, 0], 0).into()
        } else {
            ([0u16; 8], 0).into()
        };
        let socket = UdpSocket::bind(local).map_err(|e| e.to_string())?;
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .map_err(|e| e.to_string())?;
        socket
            .send_to(&query, (server, 53))
            .map_err(|e| format!("{:?}", e.kind()))?;
        let mut buffer = [0u8; 2048];
        let (length, _) = socket
            .recv_from(&mut buffer)
            .map_err(|e| format!("{:?}", e.kind()))?;
        buffer[..length].to_vec()
    };
    if reply.get(..2) != query.get(..2) {
        return Err("reply id differs".into());
    }
    match wire::rcode(&reply) {
        Some(wire::RCODE_NXDOMAIN) => println!("nxdomain"),
        Some(0) => {
            let addresses: Vec<String> = wire::addresses(&reply)
                .iter()
                .map(|(address, _)| address.to_string())
                .collect();
            println!("ok {}", addresses.join(","));
        }
        other => return Err(format!("rcode {other:?}")),
    }
    Ok(())
}

/// Sends one request to the guard and prints the response line. With `hold`,
/// stays connected afterwards until killed.
fn call(socket: &str, json: &str, hold: bool) -> Result<(), String> {
    let mut stream = UnixStream::connect(socket).map_err(|e| e.to_string())?;
    stream
        .write_all(format!("{json}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    let mut response = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte).map_err(|e| e.to_string())? == 1 && byte[0] != b'\n' {
        response.push(byte[0]);
    }
    println!("{}", String::from_utf8_lossy(&response));
    if hold {
        loop {
            std::thread::sleep(Duration::from_secs(3600));
        }
    }
    Ok(())
}

/// Sends something that isn't a proper request and prints what comes back.
fn raw(socket: &str, what: &str) -> Result<(), String> {
    let payload: Vec<u8> = match what {
        "garbage" => b"\x00\xff{{{ not json\n".to_vec(),
        "oversized" => {
            let mut line = vec![b' '; MAX_MESSAGE_BYTES + 4096];
            line.push(b'\n');
            line
        }
        "endless" => vec![b'x'; 4 * MAX_MESSAGE_BYTES],
        "version" => b"{\"v\":2,\"op\":\"status\"}\n".to_vec(),
        "unknown" => b"{\"v\":1,\"op\":{\"release\":{\"all\":true}}}\n".to_vec(),
        "extra" => b"{\"v\":1,\"op\":\"status\",\"as_uid\":1000}\n".to_vec(),
        _ => return Err("unknown kind".into()),
    };
    let mut stream = UnixStream::connect(socket).map_err(|e| e.to_string())?;
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|e| e.to_string())?;
    // The guard may answer and close before everything is written.
    let _ = stream.write_all(&payload);
    let mut response = Vec::new();
    let mut chunk = [0u8; 1024];
    while let Ok(length @ 1..) = stream.read(&mut chunk) {
        response.extend_from_slice(&chunk[..length]);
    }
    println!("{}", String::from_utf8_lossy(&response).trim());
    Ok(())
}

// ---- The stand-in for the internet, run in the peer namespace ----

fn serve() -> Result<(), String> {
    let any: IpAddr = "::".parse().map_err(|_| "address")?;
    let bind_error = |e: std::io::Error| format!("bind: {e}");

    let dns = UdpSocket::bind((any, 53)).map_err(bind_error)?;
    std::thread::spawn(move || {
        let mut buffer = [0u8; 2048];
        while let Ok((length, peer)) = dns.recv_from(&mut buffer) {
            if let Some(reply) = dns_answer(&buffer[..length]) {
                let _ = dns.send_to(&reply, peer);
            }
        }
    });
    let dns_tcp = TcpListener::bind((any, 53)).map_err(bind_error)?;
    std::thread::spawn(move || {
        for mut stream in dns_tcp.incoming().flatten() {
            let mut length = [0u8; 2];
            if stream.read_exact(&mut length).is_err() {
                continue;
            }
            let mut query = vec![0u8; usize::from(u16::from_be_bytes(length))];
            if stream.read_exact(&mut query).is_err() {
                continue;
            }
            if let Some(reply) = dns_answer(&query) {
                let mut framed = u16::try_from(reply.len())
                    .unwrap_or(0)
                    .to_be_bytes()
                    .to_vec();
                framed.extend_from_slice(&reply);
                let _ = stream.write_all(&framed);
            }
        }
    });
    let echo = UdpSocket::bind((any, 443)).map_err(bind_error)?;
    std::thread::spawn(move || {
        let mut buffer = [0u8; 2048];
        while let Ok((length, peer)) = echo.recv_from(&mut buffer) {
            let _ = echo.send_to(&buffer[..length], peer);
        }
    });
    for port in [80u16, 443, 853] {
        let listener = TcpListener::bind((any, port)).map_err(bind_error)?;
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let _ = http(stream);
                });
            }
        });
    }
    println!("serving");
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}

fn dns_answer(query: &[u8]) -> Option<Vec<u8>> {
    let question = wire::parse_query(query)?;
    let Some((_, v4, v6)) = NAMES.iter().find(|(name, _, _)| *name == question.name) else {
        return Some(wire::empty_reply(query, &question, wire::RCODE_NXDOMAIN));
    };
    let addresses: Vec<IpAddr> = [v4, v6].iter().filter_map(|a| a.parse().ok()).collect();
    Some(wire::answer(query, &question, &addresses, 30))
}

/// `GET /bytes/N` sends N bytes; `PUT N` reads N bytes and says `got`.
fn http(mut stream: TcpStream) -> std::io::Result<()> {
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    while stream.read(&mut byte)? == 1 && byte[0] != b'\n' && line.len() < 256 {
        line.push(byte[0]);
    }
    let line = String::from_utf8_lossy(&line).into_owned();
    if let Some(count) = line.strip_prefix("GET /bytes/") {
        let count: usize = count.trim().parse().unwrap_or(0);
        stream.write_all(&vec![b'x'; count])?;
    } else if let Some(count) = line.strip_prefix("PUT ") {
        let count: usize = count.trim().parse().unwrap_or(0);
        let mut body = vec![0u8; count];
        stream.read_exact(&mut body)?;
        stream.write_all(b"got")?;
    } else {
        stream.write_all(b"hello")?;
    }
    Ok(())
}

// ---- The test itself ----

struct Test {
    program: PathBuf,
    guard_program: PathBuf,
    socket: String,
    passed: usize,
    failed: Vec<String>,
}

fn sh(command: &str) -> Result<(), String> {
    let status = Command::new("/bin/sh")
        .args(["-c", command])
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{command}` failed"))
    }
}

fn block(domain: &str, hold_ms: u64) -> LeaseRequest {
    LeaseRequest {
        restriction: Restriction::BlockDomains {
            domains: vec![domain.into()],
        },
        hold_ms,
    }
}

fn slow(kbps: u32, hold_ms: u64) -> LeaseRequest {
    LeaseRequest {
        restriction: Restriction::SlowNetwork { kbps },
        hold_ms,
    }
}

impl Test {
    fn check(&mut self, name: &str, ok: bool, detail: impl Display) {
        if ok {
            self.passed += 1;
            println!("ok    {name}");
        } else {
            println!("FAIL  {name}: {detail}");
            self.failed.push(name.to_owned());
        }
    }

    /// Runs one of this program's small commands as `uid`.
    fn run_as(&self, uid: u32, arguments: &[&str]) -> String {
        let mut command = Command::new(&self.program);
        command.args(arguments).stderr(Stdio::null());
        if uid != 0 {
            command.uid(uid).gid(uid);
        }
        match command.output() {
            Ok(output) => String::from_utf8_lossy(&output.stdout).trim().to_owned(),
            Err(error) => format!("fail spawn {error}"),
        }
    }

    /// Whether `uid` can fetch a page from `address:port`.
    fn reaches(&self, uid: u32, address: &str, port: u16) -> bool {
        self.run_as(uid, &["get", address, &port.to_string(), "/"])
            .starts_with("ok ")
    }

    fn lookup(&self, uid: u32, server: &str, name: &str, kind: &str, transport: &str) -> String {
        self.run_as(uid, &["resolve", server, name, kind, transport])
    }

    /// Bytes per second of a transfer of `bytes` bytes as `uid`.
    fn speed(&self, uid: u32, verb: &str, bytes: usize) -> Result<f64, String> {
        let argument = match verb {
            "get" => format!("/bytes/{bytes}"),
            _ => bytes.to_string(),
        };
        let output = self.run_as(uid, &[verb, "10.99.0.4", "80", &argument]);
        let fields: Vec<&str> = output.split(' ').collect();
        match fields.as_slice() {
            ["ok", got, millis] if got.parse() == Ok(bytes) => {
                let millis: f64 = millis.parse().map_err(|_| output.clone())?;
                Ok(bytes as f64 / (millis.max(1.0) / 1000.0))
            }
            _ => Err(output),
        }
    }

    fn call(&self, uid: u32, op: Op) -> Result<Reply, RefusalCode> {
        let json = serde_json::to_string(&Request::new(op)).unwrap_or_default();
        let output = self.run_as(uid, &["call", &self.socket, &json]);
        let response: Response = serde_json::from_str(&output).map_err(|_| {
            println!("      (no usable answer: {output:?})");
            RefusalCode::Internal
        })?;
        match (response.reply, response.error) {
            (Some(reply), _) => Ok(reply),
            (None, Some(refusal)) => Err(refusal.code),
            (None, None) => Err(RefusalCode::Internal),
        }
    }

    fn set(&self, uid: u32, leases: Vec<LeaseRequest>) -> Result<Reply, RefusalCode> {
        self.call(uid, Op::Set { leases })
    }

    /// Like [`Test::set`], from a process that stays connected.
    fn set_and_hold(&self, uid: u32, leases: Vec<LeaseRequest>) -> Option<Child> {
        let json = serde_json::to_string(&Request::new(Op::Set { leases })).ok()?;
        Command::new(&self.program)
            .args(["hold", &self.socket, &json])
            .uid(uid)
            .gid(uid)
            .stdout(Stdio::null())
            .spawn()
            .ok()
    }

    fn event_kinds(&self, uid: u32) -> Vec<EventKind> {
        match self.call(uid, Op::Events) {
            Ok(Reply::Events { events, .. }) => events.iter().map(|e| e.kind).collect(),
            _ => Vec::new(),
        }
    }

    fn start_guard(&self) -> Result<Child, String> {
        let _ = std::fs::remove_file(&self.socket);
        let child = Command::new(&self.guard_program)
            .args(["run", "--config", &format!("{DIR}/config.json")])
            .spawn()
            .map_err(|e| e.to_string())?;
        if eventually(5000, || Path::new(&self.socket).exists()) {
            Ok(child)
        } else {
            Err("the guard didn't open its socket".into())
        }
    }
}

/// Tries `condition` every 100 ms for up to `millis`.
fn eventually(millis: u64, mut condition: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_millis(millis);
    loop {
        if condition() {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn set_up(bin: &Path) -> Result<Test, String> {
    // A private /run: room for the test's files and for `ip netns`.
    sh("mount -t tmpfs tmpfs /run")?;
    sh(&format!("mkdir -p /run/netns {DIR} && chmod 755 {DIR}"))?;
    for name in ["killjoy-guard", "killjoy-guard-nstest"] {
        let from = bin.join(name);
        std::fs::copy(&from, format!("{DIR}/{name}"))
            .map_err(|e| format!("copying {}: {e}", from.display()))?;
    }
    sh(&format!(
        "chmod 755 {DIR}/killjoy-guard {DIR}/killjoy-guard-nstest"
    ))?;

    sh("ip link set lo up")?;
    sh("ip netns add peer")?;
    sh("ip link add v0 type veth peer name v1 netns peer")?;
    sh("ip addr add 10.99.0.1/24 dev v0 && ip -6 addr add fd99::1/64 dev v0 nodad && ip link set v0 up")?;
    sh("ip -n peer link set lo up && ip -n peer link set v1 up")?;
    for host in 2..=7 {
        sh(&format!(
            "ip -n peer addr add 10.99.0.{host}/24 dev v1 && ip -n peer -6 addr add fd99::{host}/64 dev v1 nodad"
        ))?;
    }
    sh("ip route add default via 10.99.0.2 && ip -6 route add default via fd99::2")?;

    let mut config = Config::for_users(vec![USER, OTHER]);
    config.always_allow = vec!["relay.test".into()];
    config.silence = Silence {
        grace_secs: 3,
        policy: SilencePolicy::LockOut,
        lockout_after_secs: 6,
        restart_every_secs: 2,
    };
    config.restart_command = vec![
        format!("{DIR}/killjoy-guard-nstest"),
        "touch".into(),
        format!("{DIR}/restarted-{{uid}}"),
    ];
    config.session_path = format!("{DIR}/session-{{uid}}");
    config.upstream_dns = vec![(DNS.parse::<IpAddr>().map_err(|_| "address")?, 53).into()];
    // A resolver known by address (also allowed.test's) and one by name.
    config.doh_addresses = ["10.99.0.5", "fd99::5"]
        .iter()
        .filter_map(|a| a.parse().ok())
        .collect();
    config.doh_hosts = vec!["doh.test".into()];
    config.uninstall_delay_secs = 2;
    config.state_dir = format!("{DIR}/state").into();
    config.socket = format!("{DIR}/guard.sock").into();
    let json = serde_json::to_vec_pretty(&config).map_err(|e| e.to_string())?;
    std::fs::write(format!("{DIR}/config.json"), json).map_err(|e| e.to_string())?;

    let test = Test {
        program: format!("{DIR}/killjoy-guard-nstest").into(),
        guard_program: format!("{DIR}/killjoy-guard").into(),
        socket: format!("{DIR}/guard.sock"),
        passed: 0,
        failed: Vec::new(),
    };
    Command::new("ip")
        .args(["netns", "exec", "peer"])
        .arg(&test.program)
        .arg("serve")
        .stdout(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    if !eventually(5000, || test.reaches(0, "10.99.0.4", 80)) {
        return Err("the test servers didn't come up".into());
    }
    Ok(test)
}

fn outer(bin: &Path) -> ExitCode {
    let mut test = match set_up(bin) {
        Ok(test) => test,
        Err(error) => {
            println!("setting up the namespace failed: {error}");
            return ExitCode::from(2);
        }
    };
    if let Err(error) = scenarios(&mut test) {
        println!("FAIL  stopped early: {error}");
        test.failed.push("stopped early".into());
    }
    println!(
        "\n{} checks passed, {} failed",
        test.passed,
        test.failed.len()
    );
    for name in &test.failed {
        println!("  failed: {name}");
    }
    if test.failed.is_empty() {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

#[allow(clippy::too_many_lines)]
fn scenarios(t: &mut Test) -> Result<(), String> {
    let mut guard = t.start_guard()?;
    let all_open = |t: &Test, uid: u32| {
        t.reaches(uid, "10.99.0.3", 80)
            && t.reaches(uid, "fd99::3", 80)
            && t.reaches(uid, "10.99.0.4", 80)
            && t.reaches(uid, "fd99::4", 80)
    };

    let worker_unprivileged = eventually(3000, || {
        sh("pgrep -u 65534 -f 'killjoy-guard [d]ns-worker' >/dev/null").is_ok()
    }) && sh("pgrep -u 0 -f 'killjoy-guard [d]ns-worker' >/dev/null")
        .is_err();
    t.check(
        "the DNS worker runs as the unprivileged account",
        worker_unprivileged,
        "",
    );

    println!("-- before any lease");
    let open = all_open(t, USER);
    t.check("a managed user reaches everything", open, "");
    let direct = t.lookup(USER, DNS, "blocked.test", "a", "udp");
    t.check("and resolves every name", direct == "ok 10.99.0.3", &direct);

    println!("-- who may speak");
    let refused = t.set(STRANGER, vec![slow(8, 60_000)]);
    t.check(
        "an unmanaged user's set is refused",
        refused == Err(RefusalCode::Forbidden),
        format!("{refused:?}"),
    );
    let refused = t.call(STRANGER, Op::Status);
    t.check(
        "and so is its status",
        refused == Err(RefusalCode::Forbidden),
        format!("{refused:?}"),
    );
    for op in [
        Op::Recover {
            uid: USER,
            minutes: 5,
        },
        Op::Uninstall {
            step: UninstallStep::Request,
        },
    ] {
        let refused = t.call(USER, op.clone());
        t.check(
            &format!(
                "a managed user can't {}",
                serde_json::to_string(&op).unwrap_or_default()
            ),
            refused == Err(RefusalCode::Forbidden),
            format!("{refused:?}"),
        );
    }
    let _ = t.set(OTHER, vec![slow(8000, 0)]);
    let status = t.call(USER, Op::Status);
    let untouched = matches!(&status, Ok(Reply::Status(s)) if s.leases.is_empty());
    t.check(
        "one managed user's leases don't appear on another",
        untouched,
        format!("{status:?}"),
    );
    let _ = t.set(OTHER, vec![]);

    println!("-- malformed and oversized messages");
    for (what, code) in [
        ("garbage", "bad_request"),
        ("oversized", "too_large"),
        ("endless", "too_large"),
        ("version", "version"),
        ("unknown", "bad_request"),
        ("extra", "bad_request"),
    ] {
        let answer = t.run_as(USER, &["raw", &t.socket, what]);
        t.check(
            &format!("a {what} message is refused as {code}"),
            answer.contains(&format!("\"code\":\"{code}\"")) && !answer.contains("\"reply\""),
            &answer,
        );
    }
    let invalid = t.set(
        USER,
        vec![block("nodots", 0), block("bad;name.test", 0), slow(0, 0)],
    );
    let all_invalid = matches!(&invalid, Ok(Reply::Set { results, standing })
        if standing.is_empty() && results.iter().all(|r| r.outcome == LeaseOutcome::Invalid));
    t.check(
        "invalid leases are refused one by one",
        all_invalid,
        format!("{invalid:?}"),
    );
    let open = all_open(t, USER);
    t.check("and none of that changed anything", open, "");

    println!("-- a domain block (held 8 s)");
    let holder = t.set_and_hold(USER, vec![block("blocked.test", 8000)]);
    let block_started = Instant::now();
    let blocked = eventually(4000, || {
        !t.reaches(USER, "10.99.0.3", 80) && !t.reaches(USER, "fd99::3", 80)
    });
    t.check(
        "the domain's IPv4 and IPv6 addresses are refused",
        blocked,
        "",
    );
    for (server, kind, transport) in [
        (DNS, "a", "udp"),
        (DNS, "aaaa", "udp"),
        (DNS6, "a", "udp"),
        (DNS, "a", "tcp"),
        (DNS6, "aaaa", "tcp"),
    ] {
        let answer = t.lookup(USER, server, "blocked.test", kind, transport);
        t.check(
            &format!("its name doesn't resolve ({kind} over {transport} to {server})"),
            answer == "nxdomain",
            &answer,
        );
    }
    let answer = t.lookup(USER, DNS, "cdn.blocked.test", "a", "udp");
    t.check("nor does a subdomain", answer == "nxdomain", &answer);
    let answer = t.lookup(USER, DNS, "use-application-dns.net", "a", "udp");
    t.check(
        "nor the name that turns Firefox's DoH off",
        answer == "nxdomain",
        &answer,
    );
    let answer = t.lookup(USER, DNS, "open.test", "a", "udp");
    t.check("other names resolve", answer == "ok 10.99.0.4", &answer);
    let answer = t.lookup(USER, DNS6, "open.test", "aaaa", "tcp");
    t.check("over IPv6 and TCP too", answer == "ok fd99::4", &answer);
    let others = t.reaches(USER, "10.99.0.4", 80) && t.reaches(USER, "fd99::4", 80);
    t.check("other domains are reachable", others, "");
    let udp_blocked = t.run_as(USER, &["udp", "10.99.0.3", "443"]);
    let udp_open = t.run_as(USER, &["udp", "10.99.0.4", "443"]);
    t.check(
        "UDP (QUIC) to the domain is refused, to others not",
        udp_blocked.starts_with("fail") && udp_open.starts_with("ok"),
        format!("{udp_blocked} / {udp_open}"),
    );
    let dot = !t.reaches(USER, "10.99.0.4", 853) && t.reaches(OTHER, "10.99.0.4", 853);
    t.check(
        "DNS over TLS (port 853) is refused for that user only",
        dot,
        "",
    );
    let doh = !t.reaches(USER, "10.99.0.5", 443)
        && !t.reaches(USER, "fd99::5", 443)
        && t.reaches(USER, "10.99.0.5", 80);
    t.check(
        "a DoH resolver listed by address is refused on 443 only",
        doh,
        "",
    );
    let doh = eventually(4000, || {
        !t.reaches(USER, "10.99.0.7", 443) && !t.reaches(USER, "fd99::7", 443)
    });
    t.check("a DoH resolver listed by name is refused", doh, "");
    let other_user = all_open(t, OTHER) && all_open(t, 0);
    t.check("another user and root are untouched", other_user, "");
    let answer = t.lookup(OTHER, DNS, "blocked.test", "a", "udp");
    t.check("and resolve the name", answer == "ok 10.99.0.3", &answer);

    if let Some(mut holder) = holder {
        let _ = holder.kill();
        let _ = holder.wait();
    }
    let stands = !t.reaches(USER, "10.99.0.3", 80) && !t.reaches(USER, "fd99::3", 80);
    t.check("the block stands after the client is killed", stands, "");
    let dropped = t.set(USER, vec![]);
    let held = matches!(&dropped, Ok(Reply::Set { standing, .. })
        if standing.len() == 1 && !standing[0].asserted && standing[0].held_ms > 0);
    t.check(
        "a set without it doesn't release it",
        held,
        format!("{dropped:?}"),
    );
    let stands = !t.reaches(USER, "10.99.0.3", 80);
    t.check(
        "and the block still stands after that client disconnects",
        stands,
        "",
    );
    let early = block_started.elapsed() < Duration::from_millis(7000);
    t.check(
        "(all of that inside the hold)",
        early,
        format!("{:?}", block_started.elapsed()),
    );
    std::thread::sleep(Duration::from_millis(8000).saturating_sub(block_started.elapsed()));
    let lifted = eventually(2500, || all_open(t, USER));
    t.check(
        "it lifts at the lease's end with no client involved",
        lifted,
        format!("{:?} after it started", block_started.elapsed()),
    );
    let answer = t.lookup(USER, DNS, "blocked.test", "a", "udp");
    t.check(
        "and the name resolves again",
        answer == "ok 10.99.0.3",
        &answer,
    );

    println!("-- a slow network (800 kbit/s = 100 kB/s)");
    let free = t.speed(USER, "get", 600_000);
    let _ = t.set(USER, vec![slow(800, 0)]);
    let down = t.speed(USER, "get", 600_000);
    let up = t.speed(USER, "put", 600_000);
    let other = t.speed(OTHER, "get", 600_000);
    println!(
        "      unrestricted {free:.0?} B/s; slowed: down {down:.0?} B/s, up {up:.0?} B/s; other user {other:.0?} B/s"
    );
    // 600 kB at 100 kB/s with a 100 kB bucket takes about 5 s: 120 kB/s.
    let roughly = |speed: &Result<f64, String>| {
        speed
            .as_ref()
            .is_ok_and(|s| (40_000.0..=160_000.0).contains(s))
    };
    t.check(
        "downloads are held to roughly the rate",
        roughly(&down),
        format!("{down:?}"),
    );
    t.check(
        "uploads are held to roughly the rate",
        roughly(&up),
        format!("{up:?}"),
    );
    t.check(
        "another user is not slowed",
        other.as_ref().is_ok_and(|s| *s > 1_000_000.0),
        format!("{other:?}"),
    );
    let _ = t.set(USER, vec![]);
    let after = t.speed(USER, "get", 600_000);
    t.check(
        "a lease with no hold ends when dropped",
        after.as_ref().is_ok_and(|s| *s > 1_000_000.0),
        format!("{after:?}"),
    );

    println!("-- a lock-out, except allowed.test");
    let local = TcpListener::bind("127.0.0.1:8099").map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        for stream in local.incoming().flatten() {
            let _ = http(stream);
        }
    });
    let lock = LeaseRequest {
        restriction: Restriction::LockOut {
            allow_domains: vec!["allowed.test".into()],
        },
        hold_ms: 0,
    };
    let _ = t.set(USER, vec![lock]);
    let cut = !t.reaches(USER, "10.99.0.4", 80)
        && !t.reaches(USER, "fd99::4", 80)
        && !t.reaches(USER, "10.99.0.3", 80);
    t.check("everything else is refused, IPv4 and IPv6", cut, "");
    let answer = t.lookup(USER, DNS, "open.test", "a", "udp");
    t.check(
        "names outside the allowlist don't resolve",
        answer == "nxdomain",
        &answer,
    );
    // Resolve, then connect at once: the address must already be let through.
    let answer = t.lookup(USER, DNS, "allowed.test", "a", "udp");
    let reached = t.reaches(USER, "10.99.0.5", 80);
    t.check(
        "an allowed name resolves and is reachable straight away",
        answer == "ok 10.99.0.5" && reached,
        format!("{answer}, reached: {reached}"),
    );
    let answer = t.lookup(USER, DNS6, "allowed.test", "aaaa", "udp");
    let reached = t.reaches(USER, "fd99::5", 80);
    t.check(
        "over IPv6 too",
        answer == "ok fd99::5" && reached,
        format!("{answer}, reached: {reached}"),
    );
    // Nobody resolves relay.test here: the guard looks leased names up itself.
    let relay = eventually(4000, || {
        t.reaches(USER, "10.99.0.6", 80) && t.reaches(USER, "fd99::6", 80)
    });
    t.check(
        "the always-allowed host is reachable without a lookup",
        relay,
        "",
    );
    let loopback = t.reaches(USER, "127.0.0.1", 8099);
    t.check("loopback stays open", loopback, "");
    let other_user = all_open(t, OTHER);
    t.check("another user is not locked out", other_user, "");
    let _ = t.set(USER, vec![]);
    let open = all_open(t, USER);
    t.check("dropping the lock-out opens the network", open, "");

    println!("-- the guard is killed and started again");
    let _ = t.set(USER, vec![block("blocked.test", 6000), slow(800, 6000)]);
    let restart_started = Instant::now();
    let blocked = eventually(4000, || !t.reaches(USER, "10.99.0.3", 80));
    t.check("(block in place)", blocked, "");
    let _ = guard.kill();
    let _ = guard.wait();
    let stands = !t.reaches(USER, "10.99.0.3", 80) && !t.reaches(USER, "fd99::3", 80);
    t.check("with the guard dead the block stands", stands, "");
    let answer = t.lookup(USER, DNS, "open.test", "a", "udp");
    t.check(
        "and that user's DNS fails closed",
        answer.starts_with("fail"),
        &answer,
    );
    guard = t.start_guard()?;
    let status = t.call(USER, Op::Status);
    let kept = matches!(&status, Ok(Reply::Status(s))
        if s.leases.len() == 2 && s.leases.iter().all(|l| l.held_ms > 0 && l.held_ms <= 6000));
    t.check(
        "the leases survived the restart with their ends",
        kept,
        format!("{status:?}"),
    );
    let stands = eventually(4000, || {
        !t.reaches(USER, "10.99.0.3", 80) && !t.reaches(USER, "fd99::3", 80)
    });
    let answer = t.lookup(USER, DNS, "blocked.test", "a", "udp");
    t.check(
        "and are enforced again",
        stands && answer == "nxdomain",
        &answer,
    );
    let kinds = t.event_kinds(USER);
    t.check(
        "the restart is on record",
        kinds.contains(&EventKind::GuardRestarted),
        format!("{kinds:?}"),
    );
    t.check(
        "(all of that inside the hold)",
        restart_started.elapsed() < Duration::from_millis(5500),
        format!("{:?}", restart_started.elapsed()),
    );
    let _ = t.set(USER, vec![]);
    std::thread::sleep(Duration::from_millis(6000).saturating_sub(restart_started.elapsed()));
    let lifted = eventually(2500, || all_open(t, USER));
    t.check("they end on time after the restart", lifted, "");

    println!("-- the firewall table is removed behind the guard's back");
    let _ = t.set(USER, vec![block("blocked.test", 0)]);
    let _ = eventually(4000, || !t.reaches(USER, "10.99.0.3", 80));
    sh("nft delete table inet killjoy_guard")?;
    let gone = t.reaches(USER, "10.99.0.3", 80);
    t.check("(with the table gone the block is gone)", gone, "");
    let restored = eventually(20_000, || !t.reaches(USER, "10.99.0.3", 80));
    let kinds = t.event_kinds(USER);
    t.check(
        "the guard puts it back and records it",
        restored && kinds.contains(&EventKind::RulesetChanged),
        format!("restored: {restored}, {kinds:?}"),
    );
    let _ = t.set(USER, vec![]);

    println!("-- the user's service goes silent (grace 3 s)");
    std::fs::write(format!("{DIR}/session-{USER}"), b"").map_err(|e| e.to_string())?;
    let _ = t.set(USER, vec![slow(8000, 0)]);
    let locked = eventually(
        6000,
        || matches!(t.call(USER, Op::Status), Ok(Reply::Status(s)) if s.locked == Some(LockReason::Silence)),
    );
    t.check(
        "silence with a lease standing locks the network",
        locked,
        "",
    );
    let cut = !t.reaches(USER, "10.99.0.4", 80) && !t.reaches(USER, "fd99::4", 80);
    let relay = eventually(4000, || t.reaches(USER, "10.99.0.6", 80));
    t.check(
        "down to the always-allowed host",
        cut && relay,
        format!("cut: {cut}, relay: {relay}"),
    );
    let status = t.call(USER, Op::Status);
    let kept = matches!(&status, Ok(Reply::Status(s)) if s.leases.len() == 1);
    t.check(
        "the lease it was holding still stands",
        kept,
        format!("{status:?}"),
    );
    let restarted = eventually(3000, || {
        Path::new(&format!("{DIR}/restarted-{USER}")).exists()
    });
    t.check(
        "the guard ran the command that starts the service",
        restarted,
        "",
    );
    let other_open = all_open(t, OTHER) && !Path::new(&format!("{DIR}/restarted-{OTHER}")).exists();
    t.check("a user who isn't logged in is left alone", other_open, "");

    let recovered = t.call(
        0,
        Op::Recover {
            uid: USER,
            minutes: 1,
        },
    );
    t.check(
        "root's recover releases what only silence was holding",
        recovered == Ok(Reply::Recovered { released: 1 }),
        format!("{recovered:?}"),
    );
    let open = eventually(2000, || all_open(t, USER));
    t.check("and lifts the lock-out", open, "");

    let _ = t.set(USER, vec![]);
    let kinds = t.event_kinds(USER);
    let expected = [
        EventKind::ServiceSilent,
        EventKind::SilenceLockout,
        EventKind::Recovered,
        EventKind::ServiceReturned,
    ];
    let mut wanted = expected.iter();
    let mut next = wanted.next();
    for kind in &kinds {
        if Some(kind) == next {
            next = wanted.next();
        }
    }
    t.check(
        "silence, lock-out, recovery and return are on record, in order",
        next.is_none(),
        format!("{kinds:?}"),
    );
    if let Ok(Reply::Events { events, .. }) = t.call(USER, Op::Events) {
        let through = events.last().map_or(0, |event| event.seq);
        let _ = t.call(USER, Op::Ack { through });
    }
    let kinds = t.event_kinds(USER);
    t.check(
        "acknowledged records are dropped",
        kinds.is_empty(),
        format!("{kinds:?}"),
    );
    std::fs::remove_file(format!("{DIR}/session-{USER}")).map_err(|e| e.to_string())?;

    println!("-- uninstall (delay 2 s)");
    let _ = t.set(USER, vec![block("blocked.test", 0)]);
    let uninstall = |t: &Test, step| t.call(0, Op::Uninstall { step });
    let early = uninstall(t, UninstallStep::Finish);
    t.check(
        "finishing before asking does nothing",
        early
            == Ok(Reply::Uninstall {
                allowed_in_ms: None,
                finished: false,
            }),
        format!("{early:?}"),
    );
    let asked = uninstall(t, UninstallStep::Request);
    let waiting = matches!(asked, Ok(Reply::Uninstall { allowed_in_ms: Some(ms), finished: false }) if ms > 0);
    t.check("asking starts the delay", waiting, format!("{asked:?}"));
    let early = uninstall(t, UninstallStep::Finish);
    let refused = matches!(early, Ok(Reply::Uninstall { allowed_in_ms: Some(ms), finished: false }) if ms > 0);
    t.check(
        "finishing inside the delay is refused",
        refused,
        format!("{early:?}"),
    );
    let stands = !t.reaches(USER, "10.99.0.3", 80);
    let kinds = t.event_kinds(USER);
    t.check(
        "the block stands meanwhile and the request is on record",
        stands && kinds.contains(&EventKind::UninstallRequested),
        format!("stands: {stands}, {kinds:?}"),
    );
    std::thread::sleep(Duration::from_millis(2100));
    let done = uninstall(t, UninstallStep::Finish);
    t.check(
        "after the delay the guard agrees to go",
        done == Ok(Reply::Uninstall {
            allowed_in_ms: Some(0),
            finished: true,
        }),
        format!("{done:?}"),
    );
    let status = guard.wait().map_err(|e| e.to_string())?;
    let table_gone = sh("nft list table inet killjoy_guard 2>/dev/null").is_err();
    t.check(
        "it exits with the status that stops systemd restarting it, table removed",
        status.code() == Some(64) && table_gone && all_open(t, USER),
        format!("{status:?}, table gone: {table_gone}"),
    );
    Ok(())
}
