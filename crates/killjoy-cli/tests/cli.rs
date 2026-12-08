//! Runs the `killjoy` binary against the real server over the fake backend.

// The CLI's integration harness serves the local API over a Unix socket;
// on Windows the CLI is exercised over its named pipe (see killjoy-windows).
#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::Server;
use killjoy_api::testing::{self, DEVICE, OTHER_DEVICE, PAIRING_CODE};
use killjoy_model::{TimeMs, Usage};
use serde_json::Value;

fn stdout(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stdout).into_owned()
}

fn stderr(assert: &assert_cmd::assert::Assert) -> String {
    String::from_utf8_lossy(&assert.get_output().stderr).into_owned()
}

fn json(assert: &assert_cmd::assert::Assert) -> Value {
    serde_json::from_slice(&assert.get_output().stdout).expect("stdout is JSON")
}

fn usage(app: &str, service: &str, category: &str, seconds: u32) -> Usage {
    Usage {
        seconds,
        app: Some(app.into()),
        service: Some(service.into()),
        category: Some(category.into()),
        ..Usage::default()
    }
}

#[test]
fn reports_a_service_that_isnt_running() {
    let assert = assert_cmd::Command::new(env!("CARGO_BIN_EXE_killjoy"))
        .args(["--socket", "/nonexistent/killjoy.sock", "status"])
        .assert()
        .failure();
    let err = stderr(&assert);
    assert!(err.contains("isn't running"), "{err}");
    assert!(err.contains("/nonexistent/killjoy.sock"), "{err}");
}

#[test]
fn status_in_both_modes() {
    let server = Server::start();
    let assert = server.killjoy().arg("status").assert().success();
    let out = stdout(&assert);
    assert!(
        out.contains("Device    laptop (c_aaaaaaaaaaaaaaaaaaaaaaaaaa)"),
        "{out}"
    );
    assert!(out.contains("none (standalone)"), "{out}");
    assert!(
        out.contains("agrees with this device's clock; nothing corrects it"),
        "{out}"
    );

    let assert = server
        .killjoy()
        .args(["status", "--json"])
        .assert()
        .success();
    let status = json(&assert);
    assert_eq!(status["device"], DEVICE);
    assert_eq!(status["capabilities"]["platform"], "linux");
}

#[test]
fn account_pairing_and_devices() {
    let server = Server::start();
    // Pairing a fresh device: shows the code, then waits until done.
    let assert = server
        .killjoy()
        .args([
            "pair",
            "start",
            "--relay",
            "https://r.example",
            "--device-name",
            "laptop",
        ])
        .timeout(Duration::from_secs(20))
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(
        out.contains(&format!("Pairing code: {PAIRING_CODE}")),
        "{out}"
    );
    assert!(
        out.contains("Paired: this device is now on account a_"),
        "{out}"
    );

    // Now on an account, a second create is refused with the service's message.
    let assert = server
        .killjoy()
        .args([
            "account",
            "create",
            "--relay",
            "https://r.example",
            "--signup-token",
            "t",
            "--device-name",
            "laptop",
        ])
        .assert()
        .failure();
    assert!(stderr(&assert).contains("already has an account"));

    let assert = server
        .killjoy()
        .args(["pair", "accept", PAIRING_CODE, "--yes"])
        .assert()
        .success();
    assert!(stdout(&assert).contains(&format!("Admitted phone ({OTHER_DEVICE})")));

    let assert = server.killjoy().arg("devices").assert().success();
    let out = stdout(&assert);
    assert!(out.contains("NAME"), "{out}");
    assert!(out.contains("laptop") && out.contains("phone"), "{out}");
    assert!(out.contains("never"), "{out}");

    let assert = server
        .killjoy()
        .args(["--json", "devices"])
        .assert()
        .success();
    assert_eq!(json(&assert)["devices"].as_array().unwrap().len(), 2);

    let assert = server
        .killjoy()
        .args(["device", "revoke", OTHER_DEVICE])
        .assert()
        .success();
    assert!(stdout(&assert).contains(&format!("Revoked {OTHER_DEVICE}")));
    let assert = server.killjoy().arg("devices").assert().success();
    assert!(stdout(&assert).contains("revoked"));
    let assert = server
        .killjoy()
        .args(["device", "revoke", "c_nonsense"])
        .assert()
        .failure();
    assert!(!stderr(&assert).is_empty());
}

#[test]
fn account_create_in_json() {
    let server = Server::start();
    let assert = server
        .killjoy()
        .args([
            "--json",
            "account",
            "create",
            "--relay",
            "https://r.example",
            "--signup-token",
            "t",
            "--device-name",
            "laptop",
        ])
        .assert()
        .success();
    assert_eq!(json(&assert)["account"], testing::ACCOUNT);
    let assert = server.killjoy().arg("status").assert().success();
    assert!(stdout(&assert).contains("connected"));
}

#[test]
fn usage_summary_and_detail() {
    let server = Server::start();
    let now = testing::now();
    server.backend.add_usage(
        DEVICE,
        now.minus(60_000),
        usage("firefox", "youtube", "video", 4800),
    );
    server.backend.add_usage(
        DEVICE,
        now.minus(30_000),
        usage("code", "vscode", "work", 1800),
    );
    server.backend.add_usage(
        OTHER_DEVICE,
        now.minus(20_000),
        usage("yt", "youtube", "video", 600),
    );
    // Long ago: outside today.
    server
        .backend
        .add_usage(DEVICE, TimeMs(1_000_000), usage("x", "x", "social", 999));

    let assert = server
        .killjoy()
        .args(["usage", "--from", "-1h"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("Usage by category"), "{out}");
    assert!(out.contains("video     1h 30m  75%"), "{out}");
    assert!(out.contains("work      30m     25%"), "{out}");
    assert!(out.contains("Total     2h"), "{out}");
    assert!(!out.contains("social"), "{out}");

    let assert = server
        .killjoy()
        .args(["usage", "--from", "-1h", "--by", "service", "--json"])
        .assert()
        .success();
    let summary = json(&assert);
    assert_eq!(summary["group_by"], "service");
    assert_eq!(summary["groups"][0]["key"], "youtube");
    assert_eq!(summary["total_seconds"], 7200);

    server
        .killjoy()
        .args(["usage", "--by", "planet"])
        .assert()
        .failure();

    let assert = server
        .killjoy()
        .args(["usage", "detail", "--from", "-1h", "--service", "youtube"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("1h 20m"), "{out}");
    assert!(out.contains("10m"), "{out}");
    assert!(!out.contains("vscode"), "{out}");

    let assert = server
        .killjoy()
        .args([
            "--json",
            "usage",
            "detail",
            "--from",
            "-1h",
            "--device",
            OTHER_DEVICE,
        ])
        .assert()
        .success();
    let detail = json(&assert);
    assert_eq!(detail["intervals"].as_array().unwrap().len(), 1);
    assert_eq!(detail["intervals"][0]["app"], "yt");
}

#[test]
fn events_and_event_add() {
    let server = Server::start();
    let assert = server
        .killjoy()
        .args([
            "event",
            "add",
            "app.focus/session",
            "--data",
            r#"{"minutes":25}"#,
        ])
        .assert()
        .success();
    assert!(stdout(&assert).starts_with("Added event "));

    let assert = server
        .killjoy()
        .args(["event", "add", "core/rule", "--data", "{}"])
        .assert()
        .failure();
    assert!(stderr(&assert).contains("not an app.<name>/<event> type"));

    server
        .killjoy()
        .args(["event", "add", "app.focus/session", "--data", "{oops"])
        .assert()
        .failure();

    let assert = server
        .killjoy()
        .args(["events", "--type", "app.focus/*"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("app.focus/session"), "{out}");
    assert!(out.contains("untrusted"), "{out}");
    assert!(out.contains(r#"{"minutes":25}"#), "{out}");

    let assert = server
        .killjoy()
        .args(["events", "--class", "ext", "--json"])
        .assert()
        .success();
    let events = json(&assert);
    assert_eq!(events["events"][0]["type"], "app.focus/session");
    assert_eq!(events["events"][0]["trusted"], false);

    let assert = server
        .killjoy()
        .args(["events", "--class", "rules"])
        .assert()
        .success();
    assert!(stdout(&assert).contains("No events."));
}

#[test]
fn templates_rules_and_retirement() {
    let server = Server::start();
    let assert = server.killjoy().arg("rules").assert().success();
    assert!(stdout(&assert).contains("No rules."));

    let assert = server
        .killjoy()
        .args([
            "limit",
            "--target",
            "category:video",
            "--per-day",
            "45m",
            "--action",
            "slow:150",
            "--action",
            "block",
            "--retire-delay",
            "24h",
        ])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("Added block r_"), "{out}");
    assert!(out.contains("(Daily limit)"), "{out}");
    assert!(
        out.contains("slow network to 150 kbps, then block"),
        "{out}"
    );
    assert!(out.contains("1d delay"), "{out}");

    let assert = server
        .killjoy()
        .args([
            "--json",
            "bedtime",
            "--start",
            "22:30",
            "--end",
            "06:00",
            "--days",
            "weekdays",
            "--allow",
            "app:dialer",
        ])
        .assert()
        .success();
    let bedtime = json(&assert);
    assert_eq!(bedtime["rule"]["when"]["schedule"]["start"], 22 * 60 + 30);
    assert_eq!(
        bedtime["rule"]["when"]["schedule"]["days"],
        serde_json::json!([1, 2, 3, 4, 5])
    );
    // A commitment can't be dropped at once unless asked for.
    assert_eq!(bedtime["rule"]["retire"]["delay_ms"], 86_400_000);
    let assert = server
        .killjoy()
        .args([
            "--json",
            "limit",
            "--target",
            "app:game",
            "--per-day",
            "1m",
            "--retire-delay",
            "0s",
            "--name",
            "Games",
        ])
        .assert()
        .success();
    let limit = json(&assert);
    assert_eq!(limit["rule"]["retire"]["delay_ms"], 0);
    assert_eq!(limit["rule"]["name"], "Games");
    assert_eq!(
        limit["rule"]["action"],
        serde_json::json!([{ "do": "block", "close": true }])
    );

    server
        .killjoy()
        .args(["focus", "--target", "domain:youtube.com", "--for", "90m"])
        .assert()
        .success();
    let assert = server
        .killjoy()
        .args([
            "--json",
            "loop",
            "--target",
            "service:instagram",
            "--opens",
            "3",
            "--within",
            "10m",
            "--action",
            "wait:30s",
        ])
        .assert()
        .success();
    assert_eq!(
        json(&assert)["rule"]["when"]["aggregate"]["window"]["rolling_ms"],
        600_000
    );
    let assert = server
        .killjoy()
        .args([
            "--json",
            "earn",
            "--target",
            "category:games",
            "--per-day",
            "30m",
            "--earned-type",
            "app.focus/session",
            "--earned-field",
            "minutes",
            "--at-least",
            "30",
            "--grants",
            "1h",
        ])
        .assert()
        .success();
    assert_eq!(json(&assert)["rule"]["unless"]["grants_ms"], 3_600_000);
    let assert = server
        .killjoy()
        .args(["lock", "--for", "2h", "--allow", "app:maps"])
        .assert()
        .success();
    assert!(stdout(&assert).contains("lock out except app:maps"));

    // A template needs a target.
    let assert = server
        .killjoy()
        .args(["limit", "--per-day", "45m"])
        .assert()
        .failure();
    assert!(stderr(&assert).contains("--target"));

    // A raw rule from stdin.
    let assert = server
        .killjoy()
        .args(["--json", "rule", "add", "-"])
        .write_stdin(r#"{"kind":"allow","target":{"any":[{"app":"dialer"}]}}"#)
        .assert()
        .success();
    let allow_id = json(&assert)["rule"]["id"].as_str().unwrap().to_owned();
    server
        .killjoy()
        .args(["rule", "add", "-"])
        .write_stdin(r#"{"kind":"block","target":{"any":[]}}"#)
        .assert()
        .failure();

    let assert = server
        .killjoy()
        .args(["--json", "rules"])
        .assert()
        .success();
    let rules = json(&assert);
    assert_eq!(rules["rules"].as_array().unwrap().len(), 8);
    let limit_id = rules["rules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["rule"]["name"] == "Daily limit")
        .unwrap()["rule"]["id"]
        .as_str()
        .unwrap()
        .to_owned();

    let assert = server.killjoy().arg("rules").assert().success();
    let out = stdout(&assert);
    for name in [
        "Daily limit",
        "Bedtime",
        "Focus session",
        "Break the loop",
        "Earn it",
        "Lock now",
    ] {
        assert!(out.contains(name), "{name} missing from\n{out}");
    }
    assert!(out.contains("in force"), "{out}");
    assert!(out.contains("everything"), "{out}");

    let assert = server
        .killjoy()
        .args(["rule", "retire", &limit_id])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(
        out.contains(&format!("Rule {limit_id} stops applying at ")),
        "{out}"
    );
    let cancel_line = out
        .lines()
        .find(|l| l.starts_with("To cancel: killjoy retirement cancel "))
        .unwrap();
    let retire_event = cancel_line.rsplit(' ').next().unwrap().to_owned();

    let assert = server.killjoy().arg("rules").assert().success();
    assert!(stdout(&assert).contains(&format!("{limit_id} retires at ")));

    let assert = server
        .killjoy()
        .args(["retirement", "cancel", &retire_event])
        .assert()
        .success();
    assert!(stdout(&assert).contains("Cancelled retirement"));
    let assert = server
        .killjoy()
        .args(["retirement", "cancel", &retire_event])
        .assert()
        .failure();
    assert!(stderr(&assert).contains("no pending retirement"));

    // Retiring an allow is instant.
    let assert = server
        .killjoy()
        .args(["--json", "rule", "retire", &allow_id])
        .assert()
        .success();
    assert_eq!(json(&assert)["needs_approval"], false);
    let assert = server.killjoy().arg("rules").assert().success();
    assert!(stdout(&assert).contains("retired "));

    server
        .killjoy()
        .args(["rule", "retire", "not-an-id"])
        .assert()
        .failure();
}

#[test]
fn mappings_decisions_and_attestations() {
    let server = Server::start();
    let assert = server
        .killjoy()
        .args(["map", "add", "domain:nebula.tv", "--category", "video"])
        .assert()
        .success();
    assert!(stdout(&assert).contains("Put domain:nebula.tv under category video"));
    let assert = server
        .killjoy()
        .args(["--json", "map", "remove", "app:chess", "--service", "games"])
        .assert()
        .success();
    assert!(json(&assert)["event"].is_string());
    server
        .killjoy()
        .args(["map", "add", "category:x", "--category", "video"])
        .assert()
        .failure();

    let assert = server
        .killjoy()
        .args(["decide", "--domain", "youtube.com"])
        .assert()
        .success();
    assert!(stdout(&assert).contains("youtube.com is allowed."));
    server
        .killjoy()
        .args(["focus", "--target", "domain:youtube.com", "--for", "1h"])
        .assert()
        .success();
    let assert = server
        .killjoy()
        .args(["decide", "--domain", "www.youtube.com"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("www.youtube.com is restricted:"), "{out}");
    assert!(out.contains("block and close"), "{out}");
    let assert = server
        .killjoy()
        .args(["--json", "decide", "--app", "firefox"])
        .assert()
        .success();
    assert_eq!(json(&assert)["allowed"], true);
    server.killjoy().arg("decide").assert().failure();

    // A use of a way through isn't a plain attestation.
    let assert = server
        .killjoy()
        .args(["attest", "earned", "--subject", "r_x"])
        .assert()
        .failure();
    assert!(stderr(&assert).contains("killjoy rule claim"));
    let assert = server
        .killjoy()
        .args(["attest", "task", "--subject", "desk-tag"])
        .assert()
        .success();
    assert!(stdout(&assert).starts_with("Recorded attestation "));
    let assert = server
        .killjoy()
        .args(["--json", "events", "--type", "core/attestation"])
        .assert()
        .success();
    assert_eq!(json(&assert)["events"][0]["data"]["subject"], "desk-tag");
}

#[test]
fn watch_prints_messages_as_they_arrive() {
    let server = Server::start();
    for json_mode in [true, false] {
        let mut command = server.killjoy_process();
        if json_mode {
            command.arg("--json");
        }
        let mut child = command
            .args(["watch", "--type", "app.focus/*"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();

        // Keep adding until the watcher has subscribed and printed one.
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = sender.send(lines.next());
        });
        let deadline = Instant::now() + Duration::from_secs(20);
        let line = loop {
            server
                .killjoy()
                .args(["event", "add", "app.other/x"])
                .assert()
                .success();
            server
                .killjoy()
                .args(["event", "add", "app.focus/session", "--data", r#"{"m":1}"#])
                .assert()
                .success();
            if let Ok(line) = receiver.recv_timeout(Duration::from_millis(300)) {
                break line.unwrap().unwrap();
            }
            assert!(Instant::now() < deadline, "watch printed nothing");
        };
        child.kill().unwrap();
        let _ = child.wait();
        if json_mode {
            let message: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(message["kind"], "event");
            assert_eq!(message["event"]["type"], "app.focus/session");
        } else {
            assert!(line.contains("app.focus/session"), "{line}");
            assert!(line.contains("(untrusted)"), "{line}");
            assert!(!line.contains("app.other"), "{line}");
        }
    }
    let _ = std::io::stdout().flush();
}

#[test]
fn service_install_writes_the_unit_and_uninstall_removes_it() {
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("service-unit");
    let _ = std::fs::remove_dir_all(&dir);
    let units = dir.join("units");
    let killjoyd = dir.join("bin/killjoyd");
    std::fs::create_dir_all(killjoyd.parent().unwrap()).unwrap();
    std::fs::write(&killjoyd, "").unwrap();
    let killjoy = || assert_cmd::Command::new(env!("CARGO_BIN_EXE_killjoy"));

    let assert = killjoy()
        .args(["service", "install", "--no-systemctl", "--unit-dir"])
        .arg(&units)
        .arg("--killjoyd")
        .arg(&killjoyd)
        .assert()
        .success();
    assert!(stdout(&assert).contains("killjoyd.service"));
    let unit = std::fs::read_to_string(units.join("killjoyd.service")).unwrap();
    let exec = format!(
        "ExecStart=\"{}\"",
        killjoyd.canonicalize().unwrap().display()
    );
    assert!(unit.contains(&exec), "{unit}");
    assert!(unit.contains("Restart=always"), "{unit}");

    // Status works whether or not a user manager or service is there.
    let assert = killjoy()
        .args([
            "--socket",
            "/nonexistent/killjoy.sock",
            "--json",
            "service",
            "status",
            "--unit-dir",
        ])
        .arg(&units)
        .assert()
        .success();
    let report = json(&assert);
    assert_eq!(report["installed"], true);
    assert!(report["api_error"]
        .as_str()
        .unwrap()
        .contains("isn't running"));

    let assert = killjoy()
        .args(["service", "uninstall", "--no-systemctl", "--unit-dir"])
        .arg(&units)
        .assert()
        .success();
    assert!(stdout(&assert).contains("Removed"));
    assert!(!units.join("killjoyd.service").exists());

    let assert = killjoy()
        .args(["service", "install", "--no-systemctl", "--unit-dir"])
        .arg(&units)
        .args(["--killjoyd", "/nonexistent/killjoyd"])
        .assert()
        .failure();
    assert!(stderr(&assert).contains("doesn't exist"));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn open_prints_the_dashboard_url_with_the_token() {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("open-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("killjoy.sock");

    let missing = assert_cmd::Command::new(env!("CARGO_BIN_EXE_killjoy"))
        .args(["--socket", socket.to_str().unwrap(), "open", "--print"])
        .assert()
        .failure();
    assert!(
        stderr(&missing).contains("isn't being served"),
        "{}",
        stderr(&missing)
    );

    std::fs::write(
        killjoy_api::loopback::address_path(&socket),
        "127.0.0.1:47310\n",
    )
    .unwrap();
    std::fs::write(killjoy_api::loopback::token_path(&socket), "t".repeat(64)).unwrap();
    let printed = assert_cmd::Command::new(env!("CARGO_BIN_EXE_killjoy"))
        .args(["--socket", socket.to_str().unwrap(), "open", "--print"])
        .assert()
        .success();
    assert_eq!(
        stdout(&printed).trim(),
        format!("http://127.0.0.1:47310/?token={}", "t".repeat(64))
    );
}

#[test]
fn pair_accept_agent_shows_statement_prompts_and_prints_grant_in_devices() {
    use killjoy_api::testing::{AGENT_CLIENT, AGENT_PAIRING_CODE};

    let server = Server::start();
    server
        .killjoy()
        .args([
            "account",
            "create",
            "--relay",
            "https://r.example",
            "--signup-token",
            "t",
            "--device-name",
            "laptop",
        ])
        .assert()
        .success();

    // Declining the prompt cancels without admitting.
    let assert = server
        .killjoy()
        .args([
            "pair",
            "accept",
            AGENT_PAIRING_CODE,
            "--kind",
            "agent",
            "--read",
            "summary,rules",
            "--rule-cap",
            "add-block:24h",
            "--expires",
            "30d",
        ])
        .write_stdin("n\n")
        .assert()
        .failure();
    let err = stderr(&assert);
    assert!(
        err.contains("Pairing request from agent \"coach\""),
        "{err}"
    );
    assert!(err.contains("summary, rules"), "{err}");
    assert!(err.contains("add-block<=1d"), "{err}");
    assert!(err.contains("cancelled"), "{err}");

    // Confirming with `y` admits the agent.
    let assert = server
        .killjoy()
        .args([
            "pair",
            "accept",
            AGENT_PAIRING_CODE,
            "--kind",
            "agent",
            "--read",
            "summary,rules",
            "--rule-cap",
            "add-block:24h",
            "--expires",
            "30d",
        ])
        .write_stdin("y\n")
        .assert()
        .success();
    assert!(stdout(&assert).contains(&format!("Admitted coach ({AGENT_CLIENT})")));

    // `killjoy devices` shows kind and grant summary.
    let assert = server.killjoy().arg("devices").assert().success();
    let out = stdout(&assert);
    assert!(out.contains("coach"), "{out}");
    assert!(out.contains("agent"), "{out}");
    assert!(out.contains("read:summary,rules"), "{out}");
    assert!(out.contains("add-block<=1d"), "{out}");
}

#[test]
fn proposals_cli_lists_accepts_and_declines() {
    let server = Server::start();
    assert!(
        stdout(&server.killjoy().arg("proposals").assert().success())
            .contains("No open proposals.")
    );

    // Add a block so we can propose retiring it.
    let block = json(
        &server
            .killjoy()
            .args([
                "--json",
                "limit",
                "--target",
                "category:games",
                "--per-day",
                "30m",
            ])
            .assert()
            .success(),
    );
    let block_id = block["rule"]["id"].as_str().unwrap();

    let p1 = json(
        &server
            .killjoy()
            .args([
                "--json",
                "event",
                "add",
                "core/proposal",
                "--data",
                &serde_json::json!({
                    "retire": block_id,
                    "reason": "Pause games limit",
                })
                .to_string(),
            ])
            .assert()
            .success(),
    );
    let p1_id = p1["event"].as_str().unwrap();

    let p2 = json(
        &server
            .killjoy()
            .args([
                "--json",
                "event",
                "add",
                "core/proposal",
                "--data",
                &serde_json::json!({
                    "retire": block_id,
                    "reason": "Duplicate suggestion",
                })
                .to_string(),
            ])
            .assert()
            .success(),
    );
    let p2_id = p2["event"].as_str().unwrap();

    let listed = stdout(&server.killjoy().arg("proposals").assert().success());
    assert!(listed.contains(p1_id), "{listed}");
    assert!(listed.contains("Pause games limit"), "{listed}");

    let declined = stdout(
        &server
            .killjoy()
            .args(["proposal", "decline", p2_id, "--reason", "not needed"])
            .assert()
            .success(),
    );
    assert!(declined.contains(&format!("Declined proposal {p2_id}.")));

    let accepted = stdout(
        &server
            .killjoy()
            .args(["proposal", "accept", p1_id])
            .assert()
            .success(),
    );
    assert!(accepted.contains(&format!("Accepted proposal {p1_id}.")));
    assert!(accepted.contains("Retirement starts;"));

    assert!(
        stdout(&server.killjoy().arg("proposals").assert().success())
            .contains("No open proposals.")
    );
}

#[test]
fn a_proposed_mapping_says_what_it_would_do_and_accepting_makes_it() {
    let server = Server::start();
    server
        .killjoy()
        .args(["limit", "--target", "category:games", "--per-day", "30m"])
        .assert()
        .success();
    let proposed = json(
        &server
            .killjoy()
            .args([
                "--json",
                "event",
                "add",
                "core/proposal",
                "--data",
                &serde_json::json!({
                    "mapping": { "op": "add", "member": { "app": "org.example.chess" }, "label": { "category": "games" } },
                    "reason": "Chess is a game",
                })
                .to_string(),
            ])
            .assert()
            .success(),
    );
    let id = proposed["event"].as_str().unwrap();
    let listed = stdout(&server.killjoy().arg("proposals").assert().success());
    assert!(
        listed.contains("put app:org.example.chess under category games (brings it under"),
        "{listed}"
    );

    let accepted = stdout(
        &server
            .killjoy()
            .args(["proposal", "accept", id])
            .assert()
            .success(),
    );
    assert!(
        accepted.contains("Changed a category or service"),
        "{accepted}"
    );
    assert_eq!(server.backend.calls().get("change_mapping"), Some(&1));

    // A mapping that names nothing isn't filed.
    server
        .killjoy()
        .args([
            "event",
            "add",
            "core/proposal",
            "--data",
            r#"{"mapping":{"op":"add","member":{"category":"video"},"label":{"category":"games"}}}"#,
        ])
        .assert()
        .failure();
}

#[test]
fn pair_cancel_stops_a_waiting_pairing() {
    use killjoy_api::Backend as _;
    let server = Server::start();
    let assert = server.killjoy().args(["pair", "cancel"]).assert().failure();
    assert!(stderr(&assert).contains("no pairing is waiting"));

    // A pairing started (here straight on the backend) and left waiting.
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(server.backend.start_pairing(killjoy_api::StartPairing {
        relay: "https://wrong.example".into(),
        device_name: "laptop".into(),
    }))
    .unwrap();
    let assert = server.killjoy().args(["pair", "cancel"]).assert().success();
    assert!(
        stdout(&assert).contains(&format!("Cancelled pairing {PAIRING_CODE}.")),
        "{}",
        stdout(&assert)
    );
    let assert = server
        .killjoy()
        .args(["--json", "pair", "cancel"])
        .assert()
        .failure();
    assert!(stderr(&assert).contains("no pairing is waiting"));
}

#[test]
fn time_relay_turns_keeping_time_on_and_off() {
    let server = Server::start();
    let assert = server
        .killjoy()
        .args(["time-relay", "https://relay.example"])
        .assert()
        .success();
    assert!(
        stdout(&assert).contains("asks https://relay.example the time, and nothing else"),
        "{}",
        stdout(&assert)
    );
    let assert = server.killjoy().arg("status").assert().success();
    assert!(
        stdout(&assert).contains("kept right by asking https://relay.example the time"),
        "{}",
        stdout(&assert)
    );
    let assert = server
        .killjoy()
        .args(["--json", "time-relay", "off"])
        .assert()
        .success();
    let clock = json(&assert);
    assert_eq!(clock["corrected"], false);
    assert!(clock.get("time_relay").is_none());
    assert!(server.backend.calls().contains_key("set_time_relay"));
}

#[test]
fn a_rule_someone_else_made_about_you_waits_for_you_to_accept_it() {
    let server = Server::start();
    // A partner's block on video about this device's person.
    let rule = format!(
        r#"{{"kind":"block","name":"Evenings off video","owner":"p_partneraaaaaaaaaaaaaaaaaa","subject":"{}","target":{{"any":[{{"category":"video"}}]}},"when":{{"schedule":{{"start":1080,"end":1320}}}},"action":[{{"do":"block"}}],"retire":{{"delay_ms":86400000}}}}"#,
        killjoy_api::testing::PERSON
    );
    let assert = server
        .killjoy()
        .args(["--json", "rule", "add", "-"])
        .write_stdin(rule)
        .assert()
        .success();
    let id = json(&assert)["rule"]["id"].as_str().unwrap().to_owned();

    let assert = server.killjoy().arg("rules").assert().success();
    let out = stdout(&assert);
    assert!(out.contains("waiting for you to accept"), "{out}");
    assert!(
        out.contains(
            "p_partneraaaaaaaaaaaaaaaaaa (from c_aaaaaaaaaaaaaaaaaaaaaaaaaa) asks you to accept"
        ),
        "{out}"
    );
    assert!(
        out.contains("Block category:video when every day 18:00-22:00; retiring takes 1d delay."),
        "{out}"
    );
    assert!(
        out.contains(&format!("Accept with: killjoy rule accept {id}")),
        "{out}"
    );

    let assert = server
        .killjoy()
        .args(["rule", "accept", &id])
        .assert()
        .success();
    assert!(stdout(&assert).contains(&format!("You accepted rule {id}.")));
    let assert = server.killjoy().arg("rules").assert().success();
    let out = stdout(&assert);
    assert!(!out.contains("asks you to accept"), "{out}");

    // Nothing is left to accept.
    server
        .killjoy()
        .args(["rule", "accept", &id])
        .assert()
        .failure();
}

#[test]
fn adding_a_rule_about_someone_else_says_it_waits_for_them() {
    let server = Server::start();
    let rule = format!(
        r#"{{"kind":"block","name":"Evenings off video","owner":"{}","subject":"p_partneraaaaaaaaaaaaaaaaaa","target":{{"any":[{{"category":"video"}}]}},"action":[{{"do":"block"}}],"retire":{{"delay_ms":86400000}}}}"#,
        killjoy_api::testing::PERSON
    );
    let assert = server
        .killjoy()
        .args(["rule", "add", "-"])
        .write_stdin(rule)
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(
        out.contains("It counts once p_partneraaaaaaaaaaaaaaaaaa accepts it"),
        "{out}"
    );
    assert!(!out.contains("applies at once"), "{out}");
}

#[test]
fn a_reader_that_goes_away_is_not_an_error() {
    let server = Server::start();
    let mut child = server
        .killjoy_process()
        .arg("status")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Close our end before the command has anything to print, as `| head`
    // does once it has read enough.
    drop(child.stdout.take());
    let output = child.wait_with_output().unwrap();
    let err = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{err}");
    assert!(!err.contains("panicked"), "{err}");
}

#[test]
fn a_blocks_way_through_is_shown_and_used() {
    use killjoy_api::{WayCap, WayHow, WayPer, WayState, WayThrough};
    use killjoy_model::{Rule, RuleId};
    let server = Server::start();
    let rule: Rule = serde_json::from_value(serde_json::json!({
        "id": "r_bbbbbbbbbbbbbbbbbbbbbbbbbb",
        "kind": "block",
        "name": "Video",
        "owner": killjoy_api::testing::PERSON,
        "subject": killjoy_api::testing::PERSON,
        "target": { "any": [{ "category": "video" }] },
        "action": [{ "do": "block" }],
    }))
    .unwrap();
    let id = RuleId::new_unchecked("r_bbbbbbbbbbbbbbbbbbbbbbbbbb");
    let now = server.backend.now();
    server.backend.insert_rule(rule, now, |state| {
        state.way_through = Some(WayState {
            way: WayThrough {
                how: WayHow::Ask { wait_minutes: 0 },
                opens_minutes: 10,
                cap: Some(WayCap {
                    count: 2,
                    per: WayPer::Day,
                }),
            },
            used: Some(0),
            opens_at: None,
            earned_seconds: None,
            arrived_late: false,
            waiting_for_relay: None,
            open_request: None,
            last_answer: None,
            approver_valid: None,
            retry_after: None,
        });
    });

    let assert = server.killjoy().arg("rules").assert().success();
    let out = stdout(&assert);
    assert!(
        out.contains(&format!(
            "{id} way through: 2 passes a day open it for 10 minutes each."
        )),
        "{out}"
    );
    assert!(out.contains("2 of 2 passes left today."), "{out}");
    let assert = server
        .killjoy()
        .args(["rule", "way", id.as_str()])
        .assert()
        .success();
    assert!(
        stdout(&assert).contains(&format!("Use one with: killjoy rule pass {id}")),
        "{}",
        stdout(&assert)
    );

    // Saying it is something else is refused.
    server
        .killjoy()
        .args(["rule", "claim", id.as_str()])
        .assert()
        .failure();
    let assert = server
        .killjoy()
        .args(["rule", "pass", id.as_str()])
        .assert()
        .success();
    assert!(
        stdout(&assert).contains("1 of 2 passes left today."),
        "{}",
        stdout(&assert)
    );
    let assert = server
        .killjoy()
        .args(["--json", "rule", "way", id.as_str()])
        .assert()
        .success();
    assert_eq!(json(&assert)["used"], 1);
}

#[test]
fn giving_up_a_lost_devices_missing_rules() {
    let server = Server::start();
    server.backend.set_account(Some(killjoy_api::AccountStatus {
        account: killjoy_model::AccountId::new_unchecked(testing::ACCOUNT),
        relay: "https://relay.example".into(),
        connected: true,
        last_heard: None,
        revoked: false,
    }));
    server.backend.add_device(OTHER_DEVICE, "old phone");
    let assert = server.killjoy().arg("releases").assert().success();
    assert!(stdout(&assert).contains("isn't missing rules from any device"));

    server.backend.set_missing(OTHER_DEVICE, false);
    let assert = server.killjoy().arg("releases").assert().success();
    let out = stdout(&assert);
    assert!(out.contains("everything is blocked because of it"), "{out}");
    assert!(
        out.contains(&format!("killjoy device release {OTHER_DEVICE}")),
        "{out}"
    );

    // Without --yes it asks, and a no changes nothing.
    let assert = server
        .killjoy()
        .args(["device", "release", OTHER_DEVICE])
        .write_stdin("n\n")
        .assert()
        .failure();
    let err = stderr(&assert);
    assert!(err.contains("seven days"), "{err}");
    assert!(err.contains("lost for good"), "{err}");
    assert_eq!(server.backend.calls().get("release_device"), None);

    let assert = server
        .killjoy()
        .args(["device", "release", OTHER_DEVICE, "--yes", "--json"])
        .assert()
        .success();
    let started = json(&assert);
    let event = started["event"].as_str().unwrap().to_owned();
    assert!(started["at"].is_number());

    let assert = server.killjoy().arg("releases").assert().success();
    let out = stdout(&assert);
    assert!(out.contains("A release lifts the block at "), "{out}");
    assert!(out.contains(&format!("Release {event} of ")), "{out}");
    assert!(out.contains("can be cancelled"), "{out}");

    let assert = server
        .killjoy()
        .args(["release", "cancel", &event])
        .assert()
        .success();
    assert!(stdout(&assert).contains(&format!("Cancelled release {event}.")));
    let assert = server.killjoy().arg("releases").assert().success();
    assert!(stdout(&assert).contains("(cancelled"));
}

#[test]
fn account_sign_in_attach_status_and_detach() {
    let server = Server::start();

    // Standalone: status says not signed in.
    let assert = server
        .killjoy()
        .args(["account", "status"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("not signed in (this computer only)"), "{out}");

    // Sign in from standalone with --no-open: prints URL + check code and waits until done.
    let assert = server
        .killjoy()
        .args([
            "account",
            "sign-in",
            "--accounts",
            "https://accounts.example",
            "--no-open",
        ])
        .timeout(Duration::from_secs(20))
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("https://accounts.example/link/"), "{out}");
    assert!(
        out.contains(&format!("Check code: {}", testing::ACCOUNT_LINK_CHECK_CODE)),
        "{out}"
    );
    assert!(
        out.contains("Signed in. This computer is now part of your Killjoy account."),
        "{out}"
    );

    // Now signed in: JSON status still exposes keeper; human output hides internal ids.
    let assert = server
        .killjoy()
        .args(["account", "status", "--json"])
        .assert()
        .success();
    let st = json(&assert);
    assert_eq!(st["has_account"], true);
    assert_eq!(st["signed_in"], true);
    assert_eq!(st["keeper"], testing::KEEPER);

    let assert = server
        .killjoy()
        .args(["account", "status"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("new devices can join by signing in"), "{out}");
    assert!(!out.contains("keeper"), "{out}");

    // Detach revokes the keeper; human output stays plain.
    let assert = server
        .killjoy()
        .args(["account", "detach"])
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(out.contains("Signed out of new-device sign-in."), "{out}");
    assert!(!out.contains("keeper"), "{out}");

    let assert = server
        .killjoy()
        .args(["account", "status"])
        .assert()
        .success();
    assert!(stdout(&assert).contains("not signed in (new devices join by pairing)"));

    // Re-attach on the existing account with --no-open.
    let assert = server
        .killjoy()
        .args(["account", "attach", "--no-open"])
        .timeout(Duration::from_secs(20))
        .assert()
        .success();
    let out = stdout(&assert);
    assert!(
        out.contains("Signed in. New devices can now join your Killjoy account by signing in."),
        "{out}"
    );
    assert!(!out.contains(testing::KEEPER), "{out}");
}
