//! Integration tests for `killjoy native-host` and `killjoy browser` against the
//! real `killjoy-api` server with `FakeBackend` on a temporary short socket path.

// The CLI's integration harness serves the local API over a Unix socket;
// on Windows the CLI is exercised over its named pipe (see killjoy-windows).
#![cfg(unix)]

mod common;

use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use killjoy_api::testing::PERSON;
use killjoy_api::{Activity, Backend, BrowserDecision, BrowserRestriction, NewRule, WatchMessage};
use killjoy_model::{Action, Matcher, PersonId, Rule, RuleId, RuleKind, Target, TimeMs};
use serde_json::{json, Value};

use common::Server;

fn write_native_frame(writer: &mut impl Write, value: &Value) {
    let bytes = serde_json::to_vec(value).unwrap();
    let len = u32::try_from(bytes.len()).unwrap();
    writer.write_all(&len.to_le_bytes()).unwrap();
    writer.write_all(&bytes).unwrap();
    writer.flush().unwrap();
}

fn read_native_frame(reader: &mut impl Read) -> Value {
    let mut len_buf = [0u8; 4];
    reader.read_exact(&mut len_buf).unwrap();
    let len = u32::from_le_bytes(len_buf) as usize;
    let mut buf = vec![0u8; len];
    reader.read_exact(&mut buf).unwrap();
    serde_json::from_slice(&buf).unwrap()
}

/// Reads frames until a message matching `predicate` arrives (skipping
/// asynchronous `service_connected` notices when waiting for a response).
fn read_until(reader: &mut impl Read, predicate: impl Fn(&Value) -> bool) -> Value {
    for _ in 0..16 {
        let msg = read_native_frame(reader);
        if predicate(&msg) {
            return msg;
        }
    }
    panic!("did not receive expected native messaging frame");
}

#[test]
fn native_host_bridges_observations_heartbeats_watch_and_exits_cleanly() {
    let server = Server::start();

    // Add a domain block rule and a section block rule on the fake backend.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        server
            .backend
            .add_rule(NewRule::from_rule(&Rule {
                id: RuleId::new_unchecked("r_bbbbbbbbbbbbbbbbbbbbbbbbbb"),
                kind: RuleKind::Block,
                owner: PersonId::new_unchecked(PERSON),
                subject: PersonId::new_unchecked(PERSON),
                name: "No Reddit".into(),
                target: Target::Any(vec![Matcher::Domain("reddit.com".into())]),
                when: Default::default(),
                unless: None,
                action: vec![Action::Block { close: false }],
                time: Default::default(),
                on_silence: Default::default(),
                min_version: 1,
                retire: Default::default(),
            }))
            .await
            .unwrap();
    });

    let mut child = server
        .killjoy_process()
        .arg("native-host")
        .arg("--browser")
        .arg("chromium")
        // Verify trailing Chromium-style origin arg is accepted.
        .arg("chrome-extension://fcogpoomfjeebnebnmddbbhcmgcnokhi/")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn killjoy native-host");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    // Wait for initial `service_connected` from the `/watch` subscriber.
    let connected = read_until(&mut stdout, |m| m["type"] == "service_connected");
    assert_eq!(connected["browser"], "chromium");

    // Send a heartbeat.
    write_native_frame(
        &mut stdin,
        &json!({
            "id": 1,
            "type": "heartbeat",
            "enabled": true,
            "incognito_allowed": true,
            "extension_version": "0.1.0",
            "at": 1_700_000_000_000i64
        }),
    );
    let hb = read_until(&mut stdout, |m| m["id"] == 1);
    assert_eq!(hb["type"], "heartbeat_ack");
    assert_eq!(hb["browser"], "chromium");
    assert_eq!(server.backend.browser_heartbeats().len(), 1);

    assert_eq!(hb["can_decide"], true);
    write_native_frame(
        &mut stdin,
        &json!({
            "id": 12, "type": "decide", "domain": "reddit.com", "section": null,
            "at": 1_700_000_000_000i64,
        }),
    );
    let check = read_until(&mut stdout, |m| m["id"] == 12);
    assert_eq!(check["decision"]["restrictions"][0]["name"], "No Reddit");
    assert!(server.backend.browser_observations().is_empty());

    // Send an observation for a blocked domain.
    write_native_frame(
        &mut stdin,
        &json!({
            "id": 2,
            "type": "observation",
            "domain": "reddit.com",
            "section": null,
            "title": "Reddit",
            "at": 1_700_000_001_000i64,
            "incognito": false
        }),
    );
    let dec = read_until(&mut stdout, |m| m["id"] == 2);
    assert_eq!(dec["type"], "decision");
    assert_eq!(dec["decision"]["allowed"], false);
    assert_eq!(dec["decision"]["restrictions"][0]["name"], "No Reddit");

    // Send an observation for an allowed domain.
    write_native_frame(
        &mut stdin,
        &json!({
            "id": 3,
            "type": "observation",
            "domain": "example.com",
            "at": 1_700_000_002_000i64,
            "incognito": false
        }),
    );
    let allowed = read_until(&mut stdout, |m| m["id"] == 3);
    assert_eq!(allowed["type"], "decision");
    assert_eq!(allowed["decision"]["allowed"], true);

    // Record an intent event.
    write_native_frame(
        &mut stdin,
        &json!({
            "id": 4,
            "type": "record_intent",
            "domain": "youtube.com",
            "section": "watch",
            "intent": "Watching a Rust talk",
            "at": 1_700_000_003_000i64
        }),
    );
    let intent = read_until(&mut stdout, |m| m["id"] == 4);
    assert_eq!(intent["type"], "intent_recorded");
    assert!(intent["event"].as_str().is_some());

    // Push a `rules` notice through `/watch` and verify the host sends `recheck`.
    server.backend.notify(WatchMessage::Rules);
    let recheck = read_until(&mut stdout, |m| m["type"] == "recheck");
    assert_eq!(recheck["reason"], "rules");

    // Push a `decision` notice through `/watch` and verify another `recheck`.
    server.backend.notify(WatchMessage::Decision {
        activity: Activity::default(),
        decision: killjoy_api::Decision::default(),
    });
    let recheck2 = read_until(&mut stdout, |m| m["type"] == "recheck");
    assert_eq!(recheck2["reason"], "decision");

    // Scripted decision check.
    server.backend.set_browser_decision(
        Some("youtube.com".into()),
        Some("shorts".into()),
        BrowserDecision {
            allowed: false,
            activity: Activity {
                app: Some("chromium".into()),
                domain: Some("youtube.com".into()),
                service: Some("youtube".into()),
                category: Some("video".into()),
                section: Some("shorts".into()),
                local: None,
            },
            restrictions: vec![BrowserRestriction {
                rule: RuleId::new_unchecked("r_cccccccccccccccccccccccccc"),
                name: "No Shorts".into(),
                reason: Some("Focus session".into()),
                action: vec![Action::Block { close: false }],
                ends_at: Some(TimeMs(1_700_003_600_000)),
            }],
            hidden_sections: vec!["shorts".into()],
        },
    );
    write_native_frame(
        &mut stdin,
        &json!({
            "id": 5,
            "type": "observation",
            "domain": "youtube.com",
            "section": "shorts",
            "at": 1_700_000_004_000i64,
            "incognito": false
        }),
    );
    let shorts = read_until(&mut stdout, |m| m["id"] == 5);
    assert_eq!(shorts["decision"]["allowed"], false);
    assert_eq!(shorts["decision"]["restrictions"][0]["name"], "No Shorts");

    // PopupInfo reports sign-in state and Account screen URL (without any token).
    std::fs::write(
        killjoy_api::loopback::address_path(&server.socket),
        "127.0.0.1:47310\n",
    )
    .unwrap();
    write_native_frame(
        &mut stdin,
        &json!({
            "id": 6,
            "type": "popup_info",
            "domain": "reddit.com",
            "section": null,
            "day_start": 1_700_000_000_000i64,
            "now": 1_700_000_005_000i64
        }),
    );
    let popup = read_until(&mut stdout, |m| m["id"] == 6);
    assert_eq!(popup["type"], "popup_info");
    assert_eq!(popup["signed_in"], false);
    assert_eq!(popup["account_url"], "http://127.0.0.1:47310/#/account");

    server
        .backend
        .set_keeper(Some(killjoy_api::testing::KEEPER));
    write_native_frame(
        &mut stdin,
        &json!({
            "id": 7,
            "type": "popup_info",
            "domain": "reddit.com",
            "section": null,
            "day_start": 1_700_000_000_000i64,
            "now": 1_700_000_006_000i64
        }),
    );
    let popup2 = read_until(&mut stdout, |m| m["id"] == 7);
    assert_eq!(popup2["signed_in"], true);

    // Closing stdin causes a clean exit with code 0.
    drop(stdin);
    let status = child.wait().expect("wait native-host");
    assert!(status.success(), "native-host exited with {status}");
    assert_eq!(server.backend.browser_observations().len(), 3);
}

#[test]
fn native_host_reports_service_unavailable_when_socket_is_absent() {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let missing_sock = std::env::temp_dir().join(format!(
        "mnh-missing-{}-{}.sock",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));

    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_killjoy"))
        .arg("--socket")
        .arg(&missing_sock)
        .arg("native-host")
        .arg("--browser")
        .arg("firefox")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn killjoy native-host");

    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = child.stdout.take().unwrap();

    write_native_frame(
        &mut stdin,
        &json!({
            "id": 10,
            "type": "observation",
            "domain": "example.com",
            "at": 1_700_000_000_000i64,
            "incognito": false
        }),
    );
    let resp = read_until(&mut stdout, |m| m["id"] == 10);
    assert_eq!(resp["type"], "service_unavailable");
    assert!(resp["message"]
        .as_str()
        .unwrap_or("")
        .contains("isn't running"));

    drop(stdin);
    let status = child.wait().expect("wait native-host");
    assert!(status.success(), "native-host exited with {status}");
}

#[test]
fn browser_install_status_and_uninstall_use_isolated_user_dirs() {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let root: PathBuf = std::env::temp_dir().join(format!(
        "mbrowser-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let home = root.join("home");
    let xdg_config = root.join("config");
    let xdg_data = root.join("data");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg_config).unwrap();
    std::fs::create_dir_all(&xdg_data).unwrap();

    let run = |args: &[&str]| {
        let mut cmd = assert_cmd::Command::new(env!("CARGO_BIN_EXE_killjoy"));
        cmd.env("HOME", &home)
            .env("XDG_CONFIG_HOME", &xdg_config)
            .env("XDG_DATA_HOME", &xdg_data)
            .arg("--json")
            .args(args);
        let output = cmd.assert().success().get_output().stdout.clone();
        serde_json::from_slice::<Value>(&output).unwrap()
    };

    let installed = run(&["browser", "install", "--firefox", "--chromium", "--brave"]);
    assert_eq!(installed["action"], "install");
    assert_eq!(installed["browsers"].as_array().unwrap().len(), 3);

    let ff_manifest = home.join(".mozilla/native-messaging-hosts/day.killjoy.native_host.json");
    let cr_manifest = xdg_config.join("chromium/NativeMessagingHosts/day.killjoy.native_host.json");
    let br_manifest = xdg_config
        .join("BraveSoftware/Brave-Browser/NativeMessagingHosts/day.killjoy.native_host.json");
    assert!(ff_manifest.exists());
    assert!(cr_manifest.exists());
    assert!(br_manifest.exists());

    let ff_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&ff_manifest).unwrap()).unwrap();
    assert_eq!(
        ff_json["allowed_extensions"][0],
        "killjoy-extension@killjoy.day"
    );
    let cr_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&cr_manifest).unwrap()).unwrap();
    assert!(cr_json["allowed_origins"][0]
        .as_str()
        .unwrap()
        .starts_with("chrome-extension://"));

    let st = run(&["browser", "status", "--firefox", "--chromium"]);
    assert_eq!(st["browsers"][0]["installed"], true);
    assert_eq!(st["browsers"][0]["host_exists"], true);
    assert_eq!(st["browsers"][1]["installed"], true);

    let un = run(&["browser", "uninstall", "--firefox", "--chromium", "--brave"]);
    assert_eq!(un["action"], "uninstall");
    assert!(!ff_manifest.exists());
    assert!(!cr_manifest.exists());
    assert!(!br_manifest.exists());

    // Keep cleanup tidy.
    let _ = std::fs::remove_dir_all(&root);
    let _ = Duration::from_millis(0);
}
