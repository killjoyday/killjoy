//! End-to-end checks of the Linux service: real `killjoyd` processes, driven
//! only through the `killjoy` binary (and, for the MCP checks, `killjoy mcp`).
//!
//! ```text
//! killjoyd-e2e local                       standalone services, scripted desktop
//! killjoyd-e2e relay <relay-url> <token>   two services on one account
//! ```
//!
//! The services use the hidden scripted test platform: the harness plays the
//! desktop by appending to `observations.jsonl` and reads what the service
//! enforced from `directives.jsonl`. Everything else goes through `killjoy`.
//! `killjoyd` and `killjoy` are looked for next to this binary. Data goes under
//! `target/killjoyd-e2e`, sockets under `$XDG_RUNTIME_DIR`; both are removed
//! afterwards. Prints each step and exits non-zero on the first failure.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, ExitCode, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

const GAME: &str = "org.example.game";
const NOTES: &str = "org.example.notes";
const CHAT: &str = "org.example.chat";

fn step(text: impl AsRef<str>) {
    println!("• {}", text.as_ref());
}

fn ok(text: impl AsRef<str>) {
    println!("  ✓ {}", text.as_ref());
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Where `killjoyd` and `killjoy` are: next to this binary.
fn binary(name: &str) -> Result<PathBuf> {
    let here = std::env::current_exe()?;
    let path = here
        .parent()
        .context("this binary has no directory")?
        .join(name);
    if !path.exists() {
        bail!(
            "{} is missing; build it next to killjoyd-e2e",
            path.display()
        );
    }
    Ok(path)
}

/// Polls `check` until it returns `Some`, or fails after `timeout`.
fn wait_for<T>(
    what: &str,
    timeout: Duration,
    mut check: impl FnMut() -> Result<Option<T>>,
) -> Result<T> {
    let start = Instant::now();
    loop {
        if let Some(value) = check()? {
            ok(format!("{what} ({} ms)", start.elapsed().as_millis()));
            return Ok(value);
        }
        if start.elapsed() > timeout {
            bail!("timed out waiting for: {what}");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// One running `killjoyd`.
struct Service {
    name: String,
    dir: PathBuf,
    socket: PathBuf,
    child: Child,
}

impl Service {
    fn start(name: &str, work: &Path, sockets: &Path) -> Result<Self> {
        let dir = work.join(name);
        let socket = sockets.join(format!("{name}.sock"));
        std::fs::create_dir_all(&dir)?;
        let log = std::fs::File::create(dir.join("killjoyd.log"))?;
        let child = Command::new(binary("killjoyd")?)
            .arg("--data-dir")
            .arg(dir.join("data"))
            .arg("--socket")
            .arg(&socket)
            .arg("--test-platform")
            .arg(dir.join("platform"))
            .args(["--device-name", name, "--zone", "Etc/UTC", "-vv"])
            .env("XDG_CONFIG_HOME", dir.join("config"))
            .env_remove("KILLJOY_CONFIG")
            .env_remove("KILLJOY_LOG")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(log)
            .spawn()
            .context("starting killjoyd")?;
        let mut service = Self {
            name: name.to_owned(),
            dir,
            socket,
            child,
        };
        let socket = service.socket.clone();
        wait_for(
            &format!("{name}: killjoyd is up"),
            Duration::from_secs(20),
            || {
                if let Some(status) = service.child.try_wait()? {
                    bail!("killjoyd {name} exited early ({status}); see its killjoyd.log");
                }
                Ok(socket.exists().then_some(()))
            },
        )?;
        Ok(service)
    }

    fn killjoy_command(&self) -> Result<Command> {
        let mut command = Command::new(binary("killjoy")?);
        command.arg("--socket").arg(&self.socket);
        Ok(command)
    }

    /// Runs `killjoy --json <args>` and returns its output as JSON.
    fn json(&self, args: &[&str]) -> Result<Value> {
        let output = self
            .killjoy_command()?
            .arg("--json")
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            bail!(
                "{}: killjoy {} failed: {}",
                self.name,
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        serde_json::from_slice(&output.stdout)
            .with_context(|| format!("{}: killjoy {} printed no JSON", self.name, args.join(" ")))
    }

    /// Runs `killjoy <args>` and returns what it printed.
    fn text(&self, args: &[&str]) -> Result<String> {
        let output = self
            .killjoy_command()?
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        if !output.status.success() {
            bail!(
                "{}: killjoy {} failed: {}",
                self.name,
                args.join(" "),
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    }

    /// Runs `killjoy <args>`, which must fail, and returns its message.
    fn refused(&self, args: &[&str]) -> Result<String> {
        let output = self
            .killjoy_command()?
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        if output.status.success() {
            bail!(
                "{}: killjoy {} should have failed",
                self.name,
                args.join(" ")
            );
        }
        Ok(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }

    /// Runs `killjoy --json rule add -` with this rule.
    fn add_rule(&self, rule: Value) -> Result<Value> {
        let mut child = self
            .killjoy_command()?
            .args(["--json", "rule", "add", "-"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .context("no stdin")?
            .write_all(rule.to_string().as_bytes())?;
        let output = child.wait_with_output()?;
        if !output.status.success() {
            bail!(
                "killjoy rule add failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
        }
        Ok(serde_json::from_slice(&output.stdout)?)
    }

    /// Plays the desktop: one observation, as the scripted platform reads them.
    fn observe(&self, kind: Value) -> Result<()> {
        let path = self.dir.join("platform/observations.jsonl");
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)?;
        writeln!(file, "{kind}")?;
        Ok(())
    }

    fn front(&self, app: &str) -> Result<()> {
        self.observe(json!({ "foreground": { "app": app } }))
    }

    /// Every directive the service has sent to the platform, with its outcome.
    fn directives(&self) -> Result<Vec<Value>> {
        let text =
            std::fs::read_to_string(self.dir.join("platform/directives.jsonl")).unwrap_or_default();
        text.lines()
            .map(|line| serde_json::from_str(line).map_err(Into::into))
            .collect()
    }

    /// The first directive acting on `app` with an action named `action`.
    fn app_directive(&self, app: &str, action: &str) -> Result<Option<Value>> {
        Ok(self.directives()?.into_iter().find(|d| {
            let kind = &d["directive"]["kind"]["app"];
            kind["app"] == app && kind["action"]["do"] == action
        }))
    }

    fn rule(&self, id: &str) -> Result<Option<Value>> {
        let rules = self.json(&["rules"])?;
        Ok(rules["rules"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|r| r["rule"]["id"] == id)
            .cloned())
    }

    fn allowed(&self, app: &str) -> Result<bool> {
        Ok(self.json(&["decide", "--app", app])?["allowed"] == true)
    }

    fn stop(mut self) -> Result<()> {
        let pid = self.child.id().to_string();
        Command::new("kill").args(["-TERM", &pid]).status()?;
        let start = Instant::now();
        let status = loop {
            if let Some(status) = self.child.try_wait()? {
                break status;
            }
            if start.elapsed() > Duration::from_secs(20) {
                let _ = self.child.kill();
                bail!("{}: killjoyd didn't stop within 20 s of SIGTERM", self.name);
            }
            std::thread::sleep(Duration::from_millis(100));
        };
        if !status.success() {
            bail!("{}: killjoyd exited with {status}", self.name);
        }
        if self.socket.exists() {
            bail!("{}: the socket was left behind", self.name);
        }
        ok(format!("{}: stopped cleanly on SIGTERM", self.name));
        Ok(())
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        // Only reached on failure; stop() waits for the child itself.
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

/// A child process whose stdout lines arrive on a channel.
struct Lines {
    child: Child,
    lines: mpsc::Receiver<String>,
}

impl Lines {
    fn spawn(mut command: Command) -> Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdout = child.stdout.take().context("no stdout")?;
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        Ok(Self { child, lines })
    }

    /// The next line that satisfies `want`, within `timeout`.
    fn until(&self, timeout: Duration, mut want: impl FnMut(&str) -> bool) -> Result<String> {
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self
                .lines
                .recv_timeout(left)
                .map_err(|_| anyhow!("timed out waiting for output"))?;
            if want(&line) {
                return Ok(line);
            }
        }
    }

    fn stdin(&mut self) -> Result<&mut ChildStdin> {
        self.child.stdin.as_mut().context("no stdin")
    }
}

impl Drop for Lines {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A `killjoy mcp` session over stdio.
struct Mcp {
    process: Lines,
    next_id: u64,
}

impl Mcp {
    fn start(service: &Service) -> Result<Self> {
        let mut command = service.killjoy_command()?;
        command.arg("mcp");
        let mut mcp = Self {
            process: Lines::spawn(command)?,
            next_id: 1,
        };
        let init = mcp.request(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "killjoyd-e2e", "version": "0" }
            }),
        )?;
        if init["result"]["serverInfo"]["name"] != "killjoy" {
            bail!("unexpected initialize answer: {init}");
        }
        mcp.send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized", "params": {} }))?;
        Ok(mcp)
    }

    fn send(&mut self, message: Value) -> Result<()> {
        let stdin = self.process.stdin()?;
        writeln!(stdin, "{message}")?;
        stdin.flush()?;
        Ok(())
    }

    fn request(&mut self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }))?;
        let line = self.process.until(Duration::from_secs(20), |line| {
            serde_json::from_str::<Value>(line).is_ok_and(|m| m["id"] == json!(id))
        })?;
        Ok(serde_json::from_str(&line)?)
    }

    /// Calls a tool: `Ok` with its structured result, or `Err` with the
    /// message of a tool-level refusal.
    fn call(&mut self, tool: &str, arguments: Value) -> Result<std::result::Result<Value, String>> {
        let response = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        )?;
        if let Some(error) = response.get("error") {
            bail!("{tool}: protocol error {error}");
        }
        let result = &response["result"];
        Ok(if result["isError"] == true {
            Err(result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned())
        } else {
            Ok(result["structuredContent"].clone())
        })
    }
}

/// The work directory and the socket directory, removed when dropped.
struct Dirs {
    work: PathBuf,
    sockets: PathBuf,
}

impl Dirs {
    fn new() -> Result<Self> {
        let work = std::env::current_dir()?.join("target/killjoyd-e2e");
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .context("XDG_RUNTIME_DIR isn't set; the sockets go there")?;
        let sockets = runtime.join(format!("killjoyd-e2e-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&work);
        std::fs::create_dir_all(&work)?;
        std::fs::create_dir_all(&sockets)?;
        Ok(Self { work, sockets })
    }
}

impl Drop for Dirs {
    fn drop(&mut self) {
        if std::env::var_os("KILLJOYD_E2E_KEEP").is_some() {
            println!("kept {}", self.work.display());
        } else {
            let _ = std::fs::remove_dir_all(&self.work);
        }
        let _ = std::fs::remove_dir_all(&self.sockets);
    }
}

fn local(dirs: &Dirs) -> Result<()> {
    step("status");
    let a = Service::start("alpha", &dirs.work, &dirs.sockets)?;
    let status = a.json(&["status"])?;
    if status["device_name"] != "alpha" || status["capabilities"]["platform"] != "scripted" {
        bail!("unexpected status: {status}");
    }
    if status.get("account").is_some() {
        bail!("a new service has an account: {status}");
    }
    let text = a.text(&["status"])?;
    if !text.contains("none (standalone)") {
        bail!("status doesn't say standalone:\n{text}");
    }
    ok(format!("device {} is standalone", status["device"]));
    let refused = a.refused(&["pair", "accept", "AAAA-BBBB-CCCC-DDDD"])?;
    ok(format!(
        "pair accept without an account is refused: {refused}"
    ));

    step("standalone usage, then a daily limit");
    a.front(GAME)?;
    std::thread::sleep(Duration::from_millis(3_500));
    a.front(NOTES)?;
    let seconds = wait_for("usage shows the game", Duration::from_secs(10), || {
        let usage = a.json(&["usage", "--by", "app"])?;
        Ok(usage["groups"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|g| g["key"] == GAME)
            .and_then(|g| g["seconds"].as_u64())
            .filter(|s| *s >= 3))
    })?;
    ok(format!("{seconds} s of {GAME} today"));
    let text = a.text(&["usage", "--by", "app"])?;
    if !text.contains(GAME) {
        bail!("killjoy usage doesn't list the game:\n{text}");
    }
    let limit = a.json(&[
        "limit",
        "--target",
        &format!("app:{GAME}"),
        "--per-day",
        "2s",
        "--retire-delay",
        "0s",
        "--name",
        "Game limit",
    ])?;
    let limit_id = limit["rule"]["id"]
        .as_str()
        .context("no rule id")?
        .to_owned();
    if limit["rule"]["action"] != json!([{ "do": "block", "close": true }]) {
        bail!("the limit's default action isn't block-and-close: {limit}");
    }
    ok(format!("added {limit_id}"));
    if a.allowed(GAME)? {
        bail!("the game is allowed after crossing its limit");
    }
    if !a.allowed(NOTES)? {
        bail!("notes are blocked by a limit on the game");
    }
    ok("decide: the game is blocked, notes are not");
    a.front(GAME)?;
    let directive = wait_for(
        "the service blocks the game in front",
        Duration::from_secs(10),
        || a.app_directive(GAME, "block"),
    )?;
    let until = directive["directive"]["until"].as_i64();
    if directive["directive"]["rule_name"] != "Game limit" || until.is_none_or(|t| t <= now_ms()) {
        bail!("the block directive doesn't name the rule and its end: {directive}");
    }
    ok(format!(
        "it names \"Game limit\" and ends in {} min",
        (until.unwrap_or_default() - now_ms()) / 60_000
    ));
    a.front(NOTES)?;
    wait_for(
        "an enforced receipt is recorded",
        Duration::from_secs(10),
        || {
            let receipts = a.json(&["events", "--type", "core/receipt", "--latest"])?;
            Ok(receipts["events"]
                .as_array()
                .into_iter()
                .flatten()
                .any(|e| e["data"]["kind"] == "enforced" && e["data"]["app"] == GAME)
                .then_some(()))
        },
    )?;

    step("retire and cancel");
    let chat = a.add_rule(json!({
        "kind": "block",
        "name": "No chat",
        "target": { "any": [{ "app": CHAT }] },
        "action": [{ "do": "block" }],
        "retire": { "delay_ms": 3_600_000 },
    }))?;
    let chat_id = chat["rule"]["id"]
        .as_str()
        .context("no rule id")?
        .to_owned();
    let started = a.json(&["rule", "retire", &chat_id])?;
    let at = started["at"].as_i64().context("no retirement time")?;
    if (at - now_ms() - 3_600_000).abs() > 60_000 {
        bail!("a 1 h delay retires at the wrong time: {started}");
    }
    let retire_event = started["event"].as_str().context("no event")?.to_owned();
    let state = a.rule(&chat_id)?.context("the rule is gone")?;
    if state["retiring"][0]["event"] != retire_event.as_str() || state["in_force"] != true {
        bail!("rules doesn't show the pending retirement: {state}");
    }
    ok("retiring a 1 h block: still in force, retirement pending in an hour");
    a.json(&["retirement", "cancel", &retire_event])?;
    let state = a.rule(&chat_id)?.context("the rule is gone")?;
    if state.get("retiring").is_some() || state["in_force"] != true {
        bail!("the cancelled retirement is still listed: {state}");
    }
    ok("cancelled: no retirement pending");
    let again = a.refused(&["rule", "retire", "r_aaaaaaaaaaaaaaaaaaaaaaaaaa"])?;
    ok(format!("retiring an unknown rule is refused: {again}"));
    a.json(&["rule", "retire", &limit_id])?;
    wait_for(
        "the game limit with no delay retires",
        Duration::from_secs(10),
        || {
            let state = a.rule(&limit_id)?.context("the rule is gone")?;
            Ok(state.get("retired").is_some().then_some(()))
        },
    )?;
    if !a.allowed(GAME)? {
        bail!("the game is still blocked after its limit retired");
    }
    ok("the game is allowed again");
    let refused = a.refused(&["rule", "retire", &limit_id])?;
    ok(format!("retiring it again is refused: {refused}"));

    step("events and watch");
    let mut command = a.killjoy_command()?;
    command.args(["--json", "watch"]);
    let watch = Lines::spawn(command)?;
    // `killjoy watch` prints once it is subscribed; give it a moment.
    std::thread::sleep(Duration::from_millis(500));
    a.json(&["event", "add", "app.e2e/ping", "--data", "{\"n\":1}"])?;
    let line = watch.until(Duration::from_secs(10), |line| {
        line.contains("app.e2e/ping")
    })?;
    let message: Value = serde_json::from_str(&line)?;
    if message["kind"] != "event" || message["event"]["trusted"] != false {
        bail!("unexpected watch message: {message}");
    }
    ok("watch printed the new app event, marked untrusted");
    a.front(CHAT)?;
    watch.until(Duration::from_secs(10), |line| {
        serde_json::from_str::<Value>(line)
            .is_ok_and(|m| m["kind"] == "decision" && m["activity"]["app"] == CHAT)
    })?;
    ok("watch printed the decision about the blocked chat app in front");
    a.front(NOTES)?;
    drop(watch);
    let events = a.json(&["events", "--type", "app.e2e/*"])?;
    let listed = events["events"].as_array().map_or(0, Vec::len);
    if listed != 1 || events["events"][0]["data"]["n"] != 1 {
        bail!("events doesn't list the app event once: {events}");
    }
    ok("events lists it");
    let refused = a.refused(&["event", "add", "core/rule", "--data", "{}"])?;
    ok(format!("a core/ event is refused: {refused}"));

    step("the MCP server against the real service");
    let mut mcp = Mcp::start(&a)?;
    let block = mcp
        .call(
            "add_block",
            json!({ "rule": {
                "kind": "block",
                "name": "Agent: no game tonight",
                "target": { "any": [{ "app": GAME }] },
                "action": [{ "do": "block" }],
                "retire": { "delay_ms": 3_600_000 },
            }}),
        )?
        .map_err(|e| anyhow!("add_block was refused: {e}"))?;
    let agent_rule = block["rule"]["id"]
        .as_str()
        .context("no rule id")?
        .to_owned();
    if a.allowed(GAME)? {
        bail!("the agent's block isn't in force");
    }
    ok(format!("add_block added {agent_rule}, in force at once"));
    let allow = json!({ "rule": { "kind": "allow", "target": { "any": [{ "app": GAME }] } } });
    match mcp.call("add_block", allow)? {
        Ok(result) => bail!("an allow through add_block was accepted: {result}"),
        Err(message) => ok(format!("an allow is refused: {message}")),
    }
    let long = json!({ "rule": {
        "kind": "block", "target": { "any": [{ "app": GAME }] },
        "action": [{ "do": "block" }], "retire": { "delay_ms": 7 * 86_400_000_i64 },
    }});
    match mcp.call("add_block", long)? {
        Ok(result) => bail!("a block past the cap was accepted: {result}"),
        Err(message) => ok(format!("a week-long commitment is refused: {message}")),
    }
    mcp.call(
        "propose",
        json!({
            "add": { "kind": "allow", "target": { "any": [{ "app": GAME }] } },
            "retire": agent_rule,
            "reason": "the person asked for a game tonight",
        }),
    )?
    .map_err(|e| anyhow!("propose was refused: {e}"))?;
    let proposals = a.json(&["events", "--type", "core/proposal"])?;
    if proposals["events"].as_array().map_or(0, Vec::len) != 1 {
        bail!("the proposal wasn't recorded: {proposals}");
    }
    if a.allowed(GAME)? {
        bail!("a proposal changed what is enforced");
    }
    ok("propose filed a core/proposal and changed nothing");
    let listed = mcp
        .call("list_rules", json!({}))?
        .map_err(|e| anyhow!("list_rules was refused: {e}"))?;
    if !listed["rules"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|r| r["rule"]["id"] == agent_rule.as_str())
    {
        bail!("list_rules doesn't show the agent's block");
    }
    ok("list_rules shows it");
    drop(mcp);

    step("lock now, on a second service");
    let b = Service::start("bravo", &dirs.work, &dirs.sockets)?;
    b.front(NOTES)?;
    std::thread::sleep(Duration::from_millis(300));
    let lock = b.json(&["lock", "--for", "2m", "--allow", "app:org.example.dialer"])?;
    let lock_id = lock["rule"]["id"]
        .as_str()
        .context("no rule id")?
        .to_owned();
    let directive = wait_for("a lock-out is held", Duration::from_secs(10), || {
        Ok(b.directives()?
            .into_iter()
            .find(|d| d["directive"]["kind"]["device"]["lock_out"]["active"] == true))
    })?;
    let allow = &directive["directive"]["kind"]["device"]["lock_out"]["allow"];
    if !allow.to_string().contains("org.example.dialer") {
        bail!("the lock-out doesn't carry its allowlist: {directive}");
    }
    let until = directive["directive"]["until"].as_i64().unwrap_or_default();
    if (until - now_ms() - 120_000).abs() > 15_000 {
        bail!("the lock-out doesn't end in two minutes: {directive}");
    }
    ok("it allows the dialer and ends in two minutes");
    let retire = b.json(&["rule", "retire", &lock_id])?;
    let at = retire["at"].as_i64().unwrap_or_default();
    if at < until - 1_000 {
        bail!("a lock could be retired before it ends: {retire}");
    }
    ok("retiring it takes effect only when it ends");

    a.stop()?;
    b.stop()?;
    Ok(())
}

fn relay(dirs: &Dirs, url: &str, token: &str) -> Result<()> {
    const SYNC: Duration = Duration::from_secs(30);
    step("two services; create an account on the first");
    let a = Service::start("alpha", &dirs.work, &dirs.sockets)?;
    let b = Service::start("bravo", &dirs.work, &dirs.sockets)?;
    let created = a.json(&[
        "account",
        "create",
        "--relay",
        url,
        "--signup-token",
        token,
        "--device-name",
        "alpha",
    ])?;
    ok(format!("account {}", created["account"]));
    let status = a.json(&["status"])?;
    if status["account"]["account"] != created["account"] {
        bail!("status doesn't show the account: {status}");
    }

    step("pair the second: killjoy pair start there, killjoy pair accept here");
    let mut command = b.killjoy_command()?;
    command.args(["pair", "start", "--relay", url, "--device-name", "bravo"]);
    let mut pairing = Lines::spawn(command)?;
    let line = pairing.until(Duration::from_secs(20), |l| l.starts_with("Pairing code: "))?;
    let code = line.trim_start_matches("Pairing code: ").trim().to_owned();
    ok(format!("bravo shows {code}"));
    let accepted = a.json(&["pair", "accept", &code, "--yes"])?;
    let bravo = accepted["device"].as_str().context("no device")?.to_owned();
    ok(format!("alpha admitted {bravo}"));
    pairing.until(SYNC, |l| l.starts_with("Paired"))?;
    let exit = pairing.child.wait()?;
    if !exit.success() {
        bail!("killjoy pair start exited with {exit}");
    }
    ok("bravo says it is paired");

    wait_for(
        "killjoy devices on both lists two valid devices",
        SYNC,
        || {
            let count = |s: &Service| -> Result<usize> {
                Ok(s.json(&["devices"])?["devices"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|d| d["valid"] == true)
                    .count())
            };
            Ok((count(&a)? == 2 && count(&b)? == 2).then_some(()))
        },
    )?;
    print!("{}", a.text(&["devices"])?);

    step("a rule added on alpha is enforced on bravo");
    let added = a.json(&[
        "focus",
        "--target",
        &format!("app:{GAME}"),
        "--for",
        "30m",
        "--name",
        "Focus",
    ])?;
    let rule = added["rule"]["id"]
        .as_str()
        .context("no rule id")?
        .to_owned();
    wait_for("bravo has the rule in force", SYNC, || {
        Ok(b.rule(&rule)?
            .filter(|r| r["in_force"] == true && r.get("received").is_some())
            .map(|_| ()))
    })?;
    if b.allowed(GAME)? {
        bail!("bravo allows the game");
    }
    b.front(GAME)?;
    wait_for(
        "bravo blocks the game when it comes to the front",
        SYNC,
        || b.app_directive(GAME, "block"),
    )?;
    b.front(NOTES)?;

    step("revoke bravo from alpha");
    let revoked = a.json(&["device", "revoke", &bravo])?;
    if revoked["device"] != bravo.as_str() {
        bail!("unexpected revoke answer: {revoked}");
    }
    let devices = a.json(&["devices"])?;
    let entry = devices["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|d| d["id"] == bravo.as_str())
        .cloned()
        .context("bravo isn't listed any more")?;
    if entry["valid"] != false {
        bail!("bravo is still valid on alpha: {entry}");
    }
    ok("alpha lists bravo as revoked");
    let refused = a.refused(&["device", "revoke", created["device"].as_str().unwrap_or("")])?;
    ok(format!("alpha can't revoke itself: {refused}"));
    b.json(&["event", "add", "app.e2e/after", "--data", "{}"])?;
    let shut_out = wait_for("the relay refuses bravo's new events", SYNC, || {
        let status = b.json(&["status"])?;
        let rejected = status["rejected"].as_u64().unwrap_or(0);
        Ok((rejected > 0 || status.get("relay_error").is_some()).then_some(status))
    })?;
    ok(format!(
        "bravo: {} rejected, relay error {}",
        shut_out["rejected"], shut_out["relay_error"]
    ));
    let late = a.json(&["events", "--type", "app.e2e/after"])?;
    if late["events"].as_array().is_some_and(|e| !e.is_empty()) {
        bail!("alpha stored bravo's event from after its revocation");
    }
    ok("alpha never got it");

    a.stop()?;
    b.stop()?;
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let usage = "usage: killjoyd-e2e local | killjoyd-e2e relay <relay-url> <signup-token>";
    let result =
        Dirs::new().and_then(
            |dirs| match args.iter().map(String::as_str).collect::<Vec<_>>()[..] {
                ["local"] => local(&dirs),
                ["relay", url, token] => relay(&dirs, url, token),
                _ => Err(anyhow!(usage)),
            },
        );
    match result {
        Ok(()) => {
            println!("all passed");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("FAILED: {error:#}");
            ExitCode::FAILURE
        }
    }
}
