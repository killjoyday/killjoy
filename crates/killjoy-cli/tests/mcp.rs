//! Drives `killjoy mcp` over stdio with JSON-RPC, against the real server over
//! the fake backend.

// The CLI's integration harness serves the local API over a Unix socket;
// on Windows the CLI is exercised over its named pipe (see killjoy-windows).
#![cfg(unix)]

mod common;

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::Server;
use killjoy_api::testing::{self, DEVICE};
use killjoy_model::Usage;
use serde_json::{json, Value};

struct Session {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    next_id: u64,
}

impl Session {
    fn start(server: &Server, extra: &[&str]) -> Self {
        let mut child = server
            .killjoy_process()
            .arg("mcp")
            .args(extra)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (sender, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let Ok(line) = line else { break };
                if sender.send(line).is_err() {
                    break;
                }
            }
        });
        let mut session = Self {
            child,
            stdin,
            lines,
            next_id: 1,
        };
        let init = session.request(
            "initialize",
            json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": { "name": "killjoy-test", "version": "0" }
            }),
        );
        assert_eq!(init["result"]["serverInfo"]["name"], "killjoy", "{init}");
        assert!(
            init["result"]["capabilities"]["tools"].is_object(),
            "{init}"
        );
        session.notify("notifications/initialized", json!({}));
        session
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin, "{message}").unwrap();
        self.stdin.flush().unwrap();
    }

    fn notify(&mut self, method: &str, params: Value) {
        self.send(json!({ "jsonrpc": "2.0", "method": method, "params": params }));
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        self.send(json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        loop {
            let line = self
                .lines
                .recv_timeout(Duration::from_secs(20))
                .expect("no response from killjoy mcp");
            let message: Value = serde_json::from_str(&line).expect("a JSON-RPC line");
            if message["id"] == json!(id) {
                return message;
            }
        }
    }

    /// Calls a tool and returns its result, which must not be a protocol error.
    fn call(&mut self, tool: &str, arguments: Value) -> Value {
        let response = self.request(
            "tools/call",
            json!({ "name": tool, "arguments": arguments }),
        );
        assert!(response.get("error").is_none(), "{response}");
        response["result"].clone()
    }

    fn ok(&mut self, tool: &str, arguments: Value) -> Value {
        let result = self.call(tool, arguments);
        assert_eq!(result["isError"], false, "{tool}: {result}");
        result["structuredContent"].clone()
    }

    fn refused(&mut self, tool: &str, arguments: Value) -> String {
        let result = self.call(tool, arguments);
        assert_eq!(
            result["isError"], true,
            "{tool} should be refused: {result}"
        );
        result["content"][0]["text"].as_str().unwrap().to_owned()
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn block(delay_ms: u64) -> Value {
    json!({
        "kind": "block",
        "target": { "any": [{ "service": "youtube" }] },
        "action": [{ "do": "block" }],
        "retire": { "delay_ms": delay_ms }
    })
}

#[test]
fn lists_tools_and_calls_each() {
    let server = Server::start();
    let now = testing::now();
    server.backend.add_usage(
        DEVICE,
        now.minus(1000),
        Usage {
            seconds: 300,
            app: Some("firefox".into()),
            service: Some("youtube".into()),
            category: Some("video".into()),
            ..Usage::default()
        },
    );
    let mut mcp = Session::start(&server, &[]);

    assert_eq!(mcp.request("ping", json!({}))["result"], json!({}));

    let tools = mcp.request("tools/list", json!({}));
    let mut names: Vec<String> = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "add_block",
            "add_block_from_template",
            "add_event",
            "answer_unlock_request",
            "change_place",
            "decide",
            "explain_rule",
            "get_context",
            "list_devices",
            "list_events",
            "list_places",
            "list_proposals",
            "list_rules",
            "list_unlock_requests",
            "lookup_catalog",
            "propose",
            "status",
            "usage_detail",
            "usage_summary"
        ]
    );
    let summary_tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "usage_summary")
        .unwrap()
        .clone();
    assert!(summary_tool["inputSchema"]["properties"]["from"].is_object());
    // `add_block` advertises the real Rule schema instead of an opaque value.
    let add_block_tool = tools["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == "add_block")
        .unwrap()
        .clone();
    assert!(
        add_block_tool["inputSchema"]["$defs"]["RuleInputSchema"]["properties"]["retire"]
            .is_object()
            || add_block_tool["inputSchema"]["properties"]["rule"]["properties"]["retire"]
                .is_object(),
        "add_block schema should describe Rule fields: {add_block_tool}"
    );

    let status = mcp.ok("status", json!({}));
    assert_eq!(status["person"], testing::PERSON);
    assert_eq!(status["device"], testing::DEVICE);

    let devices = mcp.ok("list_devices", json!({}));
    assert!(devices["devices"].is_array());
    assert_eq!(devices["devices"][0]["id"], testing::DEVICE);

    let open_proposals = mcp.ok("list_proposals", json!({}));
    assert!(open_proposals["proposals"].is_array());

    let ctx = mcp.ok("get_context", json!({}));
    assert!(ctx["entries"].is_array());
    let changed = mcp.ok(
        "change_place",
        json!({
            "op": "add",
            "name": "Office",
            "zone": { "kind": "circle", "lat": -33.8688, "lon": 151.2093, "radius_m": 200 }
        }),
    );
    assert!(changed["event"].is_string());
    let places = mcp.ok("list_places", json!({}));
    assert_eq!(places["places"][0]["name"], "Office");

    let catalog = mcp.ok("lookup_catalog", json!({ "query": "youtube" }));
    assert!(
        catalog["services"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["id"] == "youtube"),
        "expected youtube in catalog lookup: {catalog}"
    );

    let decision = mcp.ok("decide", json!({ "domain": "youtube.com" }));
    assert_eq!(decision["allowed"], true);

    let from = now.minus(3_600_000).0;
    let to = now.plus(1000).0;
    let summary = mcp.ok("usage_summary", json!({ "from": from, "to": to }));
    assert_eq!(summary["total_seconds"], 300);
    assert_eq!(summary["groups"][0]["key"], "video");
    let by_app = mcp.ok(
        "usage_summary",
        json!({ "from": from, "to": to, "group_by": "app" }),
    );
    assert_eq!(by_app["groups"][0]["key"], "firefox");
    mcp.refused(
        "usage_summary",
        json!({ "from": from, "to": to, "group_by": "planet" }),
    );

    let detail = mcp.ok(
        "usage_detail",
        json!({ "from": from, "to": to, "service": "youtube" }),
    );
    assert_eq!(detail["intervals"][0]["app"], "firefox");

    let added = mcp.ok(
        "add_event",
        json!({ "type": "app.coach/checkin", "data": { "mood": 3 } }),
    );
    assert!(added["event"].is_string());
    let events = mcp.ok(
        "list_events",
        json!({ "type": "app.coach/*", "from": from }),
    );
    assert_eq!(events["events"][0]["data"]["mood"], 3);
    assert_eq!(events["events"][0]["trusted"], false);

    let added = mcp.ok("add_block", json!({ "rule": block(3_600_000) }));
    assert_eq!(added["rule"]["kind"], "block");
    let rules = mcp.ok("list_rules", json!({}));
    assert_eq!(rules["rules"].as_array().unwrap().len(), 1);
    assert_eq!(rules["rules"][0]["in_force"], true);

    let rule_id = added["rule"]["id"].as_str().unwrap().to_owned();
    let explained = mcp.ok("explain_rule", json!({ "rule": rule_id }));
    assert_eq!(explained["rule"], rule_id);

    let from_tpl = mcp.ok(
        "add_block_from_template",
        json!({
            "template": "daily_limit",
            "params": {
                "target": { "any": [{ "category": "video" }] },
                "limit_seconds": 1800
            }
        }),
    );
    assert_eq!(from_tpl["rule"]["kind"], "block");

    let proposed = mcp.ok(
        "propose",
        json!({
            "add": { "kind": "allow", "target": { "any": [{ "app": "dialer" }] } },
            "retire": rule_id,
            "reason": "You asked to be able to call home during focus time."
        }),
    );
    assert!(proposed["event"].is_string());
    let proposals = mcp.ok("list_events", json!({ "type": "core/proposal", "from": 0 }));
    let data = &proposals["events"][0]["data"];
    assert_eq!(data["retire"], rule_id);
    assert_eq!(data["add"]["kind"], "allow");
    assert_eq!(data["add"]["owner"], testing::PERSON);
    assert!(data["add"]["id"].as_str().unwrap().starts_with("r_"));

    let mapping = json!({ "op": "add", "member": { "app": "org.example.chess" }, "label": { "category": "games" } });
    mcp.ok(
        "propose",
        json!({ "mapping": mapping, "reason": "This new app is a game." }),
    );
    let proposals = mcp.ok("list_events", json!({ "type": "core/proposal", "from": 0 }));
    let filed = proposals["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["data"]["mapping"].is_object())
        .unwrap();
    assert_eq!(filed["data"]["mapping"], mapping);
    assert_eq!(server.backend.calls().get("change_mapping"), None);

    // Nothing here retired a rule or added an allow.
    let calls = server.backend.calls();
    assert_eq!(calls.get("retire_rule"), None);
    let rules = mcp.ok("list_rules", json!({}));
    assert_eq!(rules["rules"].as_array().unwrap().len(), 2);
}

#[test]
fn refuses_what_agents_may_not_do() {
    let server = Server::start();
    let mut mcp = Session::start(&server, &[]);

    let text = mcp.refused(
        "add_block",
        json!({ "rule": { "kind": "allow", "target": { "any": [{ "app": "x" }] } } }),
    );
    assert!(text.contains("can't add allows"), "{text}");

    let text = mcp.refused("add_block", json!({ "rule": block(25 * 3_600_000) }));
    assert!(text.contains("24 hours"), "{text}");

    let mut fixed_end = block(0);
    fixed_end["retire"]["not_before"] = json!(4_000_000_000_000i64);
    let text = mcp.refused("add_block", json!({ "rule": fixed_end }));
    assert!(text.contains("not_before"), "{text}");

    let mut approver = block(0);
    approver["retire"]["approver"] = json!("p_bbbbbbbbbbbbbbbbbbbbbbbbbb");
    mcp.refused("add_block", json!({ "rule": approver }));

    let mut newer = block(0);
    newer["min_version"] = json!(99);
    mcp.refused("add_block", json!({ "rule": newer }));

    let text = mcp.refused("add_block", json!({ "rule": "not a rule" }));
    assert!(text.contains("object"), "{text}");
    mcp.refused(
        "add_block",
        json!({ "rule": { "kind": "block", "target": { "any": [] } } }),
    );

    let text = mcp.refused(
        "add_event",
        json!({ "type": "core/retire", "data": { "rule": "r_aaaaaaaaaaaaaaaaaaaaaaaaaa" } }),
    );
    assert!(text.contains("propose"), "{text}");
    mcp.refused("add_event", json!({ "type": "app.BAD/x", "data": {} }));

    mcp.refused("propose", json!({ "reason": "nothing" }));
    mcp.refused(
        "propose",
        json!({ "retire": "r_aaaaaaaaaaaaaaaaaaaaaaaaaa", "reason": " " }),
    );
    mcp.refused("propose", json!({ "retire": "bad", "reason": "x" }));
    let text = mcp.refused(
        "propose",
        json!({
            "mapping": { "op": "add", "member": { "category": "video" }, "label": { "category": "games" } },
            "reason": "x"
        }),
    );
    assert!(text.contains("member"), "{text}");
    mcp.refused(
        "propose",
        json!({ "mapping": { "op": "add" }, "reason": "x" }),
    );

    let text = mcp.refused(
        "add_block_from_template",
        json!({
            "template": "focus_session",
            "params": {
                "target": { "any": [{ "category": "video" }] },
                "duration_ms": 25 * 3_600_000i64
            }
        }),
    );
    assert!(text.contains("not_before"), "{text}");

    let text = mcp.refused("decide", json!({}));
    assert!(text.contains("app") || text.contains("domain"), "{text}");

    // Nothing reached the rules.
    let calls = server.backend.calls();
    assert_eq!(calls.get("add_rule"), None);
    assert_eq!(calls.get("add_from_template"), None);
    assert_eq!(calls.get("retire_rule"), None);
}

#[test]
fn a_higher_cap_allows_longer_blocks() {
    let server = Server::start();
    let mut mcp = Session::start(&server, &["--max-retire-hours", "72"]);
    let added = mcp.ok("add_block", json!({ "rule": block(48 * 3_600_000) }));
    assert_eq!(added["rule"]["retire"]["delay_ms"], 48 * 3_600_000);
    let text = mcp.refused("add_block", json!({ "rule": block(73 * 3_600_000) }));
    assert!(text.contains("72 hours"), "{text}");
}

#[test]
fn reports_a_missing_service_as_a_tool_error() {
    let server = Server::start();
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_killjoy"));
    let mut child = command
        .args(["--socket", "/nonexistent/killjoy.sock", "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    drop(server);
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = BufReader::new(child.stdout.take().unwrap());
    let mut send = |message: Value| {
        writeln!(stdin, "{message}").unwrap();
        stdin.flush().unwrap();
    };
    send(
        json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "protocolVersion": "2025-11-25", "capabilities": {},
        "clientInfo": { "name": "t", "version": "0" } } }),
    );
    let mut line = String::new();
    stdout.read_line(&mut line).unwrap();
    send(json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }));
    send(json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call",
        "params": { "name": "list_rules", "arguments": {} } }));
    line.clear();
    stdout.read_line(&mut line).unwrap();
    let response: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["result"]["isError"], true, "{response}");
    assert!(response["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("isn't running"));
    let _ = child.kill();
    let _ = child.wait();
}

#[test]
fn lists_and_answers_unlock_requests_through_mcp() {
    use killjoy_api::{
        AskSomeone, Backend, RequestUnlock, Template, Terms, WayCap, WayHow, WayPer, WayState,
        WayThrough,
    };
    use killjoy_model::{Action, Approver, ClientId, Matcher, Target};

    let server = Server::start();
    let now = server.backend.now();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let (rule_id, req_event) = rt.block_on(async {
        let added = server
            .backend
            .add_from_template(Template::AskSomeone(AskSomeone {
                target: Target::Any(vec![Matcher::Service("youtube".into())]),
                approver: Approver::Client {
                    client: ClientId::new_unchecked(testing::DEVICE),
                },
                condition: Some("Show finished essay".into()),
                opens_minutes: 20,
                cap: Some(WayCap {
                    count: 2,
                    per: WayPer::Day,
                }),
                action: vec![Action::Block { close: true }],
                terms: Terms {
                    name: Some("Essay gate".into()),
                    ..Default::default()
                },
            }))
            .await
            .unwrap();
        server.backend.insert_rule(added.rule.clone(), now, |s| {
            s.way_through = Some(WayState {
                way: WayThrough {
                    how: WayHow::Approval {
                        approver: Approver::Client {
                            client: ClientId::new_unchecked(testing::DEVICE),
                        },
                        condition: Some("Show finished essay".into()),
                    },
                    opens_minutes: 20,
                    cap: Some(WayCap {
                        count: 2,
                        per: WayPer::Day,
                    }),
                },
                used: Some(0),
                opens_at: None,
                earned_seconds: None,
                waiting_for_relay: None,
                arrived_late: false,
                open_request: None,
                last_answer: None,
                approver_valid: Some(true),
                retry_after: None,
            });
        });
        let req = server
            .backend
            .request_unlock(
                added.rule.id.clone(),
                RequestUnlock {
                    note: Some("Finished 3 pages".into()),
                    expires_in_ms: None,
                },
            )
            .await
            .unwrap();
        (added.rule.id, req.event)
    });

    let mut mcp = Session::start(&server, &[]);
    let listed = mcp.ok("list_unlock_requests", json!({}));
    assert_eq!(listed["requests"].as_array().unwrap().len(), 1);
    assert_eq!(listed["requests"][0]["rule"], rule_id.as_str());
    assert_eq!(listed["requests"][0]["condition"], "Show finished essay");
    assert_eq!(listed["requests"][0]["note"], "Finished 3 pages");

    let answered = mcp.ok(
        "answer_unlock_request",
        json!({
            "request": req_event.as_str(),
            "decision": "grant",
            "note": "Checked essay draft"
        }),
    );
    assert_eq!(answered["decision"], "grant");
    assert!(answered["lifted_until"].is_number());

    let listed_after = mcp.ok("list_unlock_requests", json!({}));
    assert!(listed_after["requests"].as_array().unwrap().is_empty());
}
