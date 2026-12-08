//! Tests for keepers, bundles, chain-length limits, stream-key repair,
//! detaching, and the accounts-service link client (`join`, `attach`, and
//! creating a new account with a `signup_ticket`).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use killjoy_api::{
    AccountLinkState, CompleteAccountLink, CreateAccount, DailyLimit, StartAccountLink, Template,
    Terms,
};
use killjoy_crypto::{b64, open_link_bundle, seal_link_answer, EncKeyPair, EncPublicKey, LinkId};
use killjoy_model::{
    AccountId, Action, AttachAnswer, AttachOffer, ClientId, Envelope, LinkPurpose, Matcher,
    SignupTicketPayload, Silence, SilencePolicy, StreamId, Target, TimeMs,
};
use killjoy_sync::{RegisteredGrant, RegisteredRevocation, StreamKeyRecord};

use super::*;
use crate::clock::FakeClock;
use crate::testing::FakePlatform;

const START: TimeMs = TimeMs(1_796_119_200_000);
const APP_X: &str = "com.example.blocked";

// ---- Tiny in-process fake relay (HTTP only, enough for full node flows) ----

#[derive(Default)]
struct RelayStore {
    now_ms: i64,
    grants: BTreeMap<String, Vec<RegisteredGrant>>,
    revocations: BTreeMap<String, Vec<RegisteredRevocation>>,
    stream_keys: BTreeMap<String, Vec<StreamKeyRecord>>,
    wrapped: BTreeMap<(String, String, u32, String), String>,
    events: BTreeMap<String, Vec<Envelope>>,
    next_seq: BTreeMap<String, u64>,
    signup_tickets_seen: Vec<String>,
}

#[derive(Clone)]
struct FakeRelay {
    url: String,
    store: Arc<Mutex<RelayStore>>,
}

impl FakeRelay {
    async fn start() -> Self {
        let store = Arc::new(Mutex::new(RelayStore {
            now_ms: START.0,
            ..RelayStore::default()
        }));
        let url = spawn_http_server(store.clone(), |store, method, path, body| {
            handle_relay(store, method, path, body)
        })
        .await;
        Self { url, store }
    }

    fn delete_wrapped(
        &self,
        account: &AccountId,
        stream: &StreamId,
        epoch: u32,
        client: &ClientId,
    ) {
        self.store.lock().unwrap().wrapped.remove(&(
            account.to_string(),
            stream.to_string(),
            epoch,
            client.to_string(),
        ));
    }

    fn has_wrapped(
        &self,
        account: &AccountId,
        stream: &StreamId,
        epoch: u32,
        client: &ClientId,
    ) -> bool {
        self.store.lock().unwrap().wrapped.contains_key(&(
            account.to_string(),
            stream.to_string(),
            epoch,
            client.to_string(),
        ))
    }

    fn tickets_seen(&self) -> Vec<String> {
        self.store.lock().unwrap().signup_tickets_seen.clone()
    }
}

fn handle_relay(
    store: &Arc<Mutex<RelayStore>>,
    method: &str,
    path_and_query: &str,
    body: &str,
) -> (u16, String) {
    let err = |status: u16, code: &str, msg: &str| {
        (
            status,
            serde_json::json!({ "error": { "code": code, "message": msg } }).to_string(),
        )
    };
    let (path, query) = path_and_query
        .split_once('?')
        .unwrap_or((path_and_query, ""));
    let mut st = store.lock().unwrap();
    st.now_ms += 10;
    let now = st.now_ms;

    if method == "GET" && path == "/v1/time" {
        return (200, serde_json::json!({ "now": now }).to_string());
    }
    if method == "POST" && path == "/v1/accounts" {
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        let account = v["account"].as_str().unwrap().to_owned();
        let root_grant = v["root_grant"].as_str().unwrap().to_owned();
        if let Some(ticket) = v.get("signup_ticket").and_then(|t| t.as_str()) {
            st.signup_tickets_seen.push(ticket.to_owned());
        }
        st.grants
            .entry(account.clone())
            .or_default()
            .push(RegisteredGrant {
                grant: root_grant,
                registered_at: TimeMs(now),
            });
        return (201, "{}".into());
    }
    let Some(rest) = path.strip_prefix("/v1/accounts/") else {
        return err(404, "not_found", "no route");
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let account = parts[0].to_owned();
    match (method, parts.as_slice()) {
        ("GET", [_, "grants"]) => {
            let grants = st.grants.get(&account).cloned().unwrap_or_default();
            let revocations = st.revocations.get(&account).cloned().unwrap_or_default();
            (
                200,
                serde_json::json!({
                    "grants": grants,
                    "revocations": revocations,
                    "prunes": [],
                })
                .to_string(),
            )
        }
        ("POST", [_, "grants"]) => {
            let v: serde_json::Value = serde_json::from_str(body).unwrap();
            let grant = v["grant"].as_str().unwrap().to_owned();
            st.grants.entry(account).or_default().push(RegisteredGrant {
                grant,
                registered_at: TimeMs(now),
            });
            (201, serde_json::json!({ "registered_at": now }).to_string())
        }
        ("POST", [_, "revocations"]) => {
            let v: serde_json::Value = serde_json::from_str(body).unwrap();
            let revocation = v["revocation"].as_str().unwrap().to_owned();
            st.revocations
                .entry(account)
                .or_default()
                .push(RegisteredRevocation {
                    revocation,
                    registered_at: TimeMs(now),
                });
            (201, serde_json::json!({ "registered_at": now }).to_string())
        }
        ("GET", [_, "streams"]) => {
            let streams = st.stream_keys.get(&account).cloned().unwrap_or_default();
            (200, serde_json::json!({ "streams": streams }).to_string())
        }
        ("PUT", [_, "streams", stream_id, "keys", epoch]) => {
            let v: serde_json::Value = serde_json::from_str(body).unwrap();
            let record = v["record"].as_str().unwrap().to_owned();
            let epoch: u32 = epoch.parse().unwrap();
            let stream = StreamId::parse(*stream_id).unwrap();
            let list = st.stream_keys.entry(account).or_default();
            if list.iter().any(|k| k.stream == stream && k.epoch == epoch) {
                return err(409, "conflict", "epoch already announced");
            }
            list.push(StreamKeyRecord {
                stream,
                epoch,
                record,
            });
            (201, serde_json::json!({ "registered_at": now }).to_string())
        }
        ("PUT", [_, "streams", stream_id, "keys", epoch, "wrapped", client]) => {
            let v: serde_json::Value = serde_json::from_str(body).unwrap();
            let wrapped = v["wrapped"].as_str().unwrap().to_owned();
            let epoch: u32 = epoch.parse().unwrap();
            st.wrapped.insert(
                (
                    account,
                    (*stream_id).to_owned(),
                    epoch,
                    (*client).to_owned(),
                ),
                wrapped,
            );
            (200, "{}".into())
        }
        ("GET", [_, "streams", stream_id, "keys", epoch, "wrapped", client]) => {
            let epoch: u32 = epoch.parse().unwrap();
            match st.wrapped.get(&(
                account,
                (*stream_id).to_owned(),
                epoch,
                (*client).to_owned(),
            )) {
                Some(wrapped) => (200, serde_json::json!({ "wrapped": wrapped }).to_string()),
                None => err(404, "not_found", "no wrapped key"),
            }
        }
        ("POST", [_, "events"]) => {
            let v: serde_json::Value = serde_json::from_str(body).unwrap();
            let incoming: Vec<Envelope> = serde_json::from_value(v["events"].clone()).unwrap();
            let mut accepted = Vec::new();
            let seq = st.next_seq.entry(account.clone()).or_insert(0);
            let mut batch = Vec::new();
            for mut ev in incoming {
                *seq += 1;
                ev.seq = Some(*seq);
                ev.received = Some(TimeMs(now));
                accepted.push(serde_json::json!({
                    "id": ev.id,
                    "seq": *seq,
                    "received": now,
                }));
                batch.push(ev);
            }
            st.events.entry(account).or_default().extend(batch);
            (
                200,
                serde_json::json!({ "accepted": accepted, "rejected": [] }).to_string(),
            )
        }
        ("GET", [_, "events"]) => {
            let mut after = 0u64;
            let mut streams = Vec::new();
            for pair in query.split('&').filter(|p| !p.is_empty()) {
                if let Some((k, v)) = pair.split_once('=') {
                    if k == "after" {
                        after = v.parse().unwrap_or(0);
                    } else if k == "stream" {
                        streams.push(v.to_owned());
                    }
                }
            }
            let events: Vec<Envelope> = st
                .events
                .get(&account)
                .into_iter()
                .flatten()
                .filter(|e| e.seq.unwrap_or(0) > after)
                .filter(|e| streams.is_empty() || streams.iter().any(|s| s == e.stream.as_str()))
                .cloned()
                .collect();
            let next = events.last().and_then(|e| e.seq).unwrap_or(after);
            (
                200,
                serde_json::json!({ "events": events, "next": next, "more": false }).to_string(),
            )
        }
        _ => err(404, "not_found", "unhandled relay route"),
    }
}

// ---- Tiny in-process fake accounts service (the 3 link endpoints) ----

#[derive(Clone)]
struct FakeLinkRecord {
    key_b64: String,
    name: String,
    kind: String,
    purpose: String,
    return_to: Option<String>,
    expected_code: Option<String>,
    code_used: bool,
    answer_box: Option<String>,
    bundle_box: Option<String>,
}

#[derive(Default)]
struct AccountsStore {
    links: BTreeMap<String, FakeLinkRecord>,
    fail_bundle_put: bool,
}

#[derive(Clone)]
struct FakeAccounts {
    url: String,
    store: Arc<Mutex<AccountsStore>>,
}

impl FakeAccounts {
    async fn start() -> Self {
        let store = Arc::new(Mutex::new(AccountsStore::default()));
        let url = spawn_http_server(store.clone(), |store, method, path, body| {
            handle_accounts(store, method, path, body)
        })
        .await;
        Self { url, store }
    }

    fn link(&self, id: &str) -> FakeLinkRecord {
        self.store.lock().unwrap().links[id].clone()
    }

    fn answer_join(&self, id: &str, bundle_json: &str) -> Option<String> {
        let rec = self.link(id);
        let link_id = LinkId::from_base32(id).unwrap();
        let pk = EncPublicKey::from_b64(&rec.key_b64).unwrap();
        let boxed = seal_link_answer(&pk, &link_id, bundle_json.as_bytes()).unwrap();
        let mut st = self.store.lock().unwrap();
        let entry = st.links.get_mut(id).unwrap();
        entry.answer_box = Some(boxed);
        if entry.return_to.is_some() {
            let code = format!("code_{id}");
            entry.expected_code = Some(code.clone());
            entry.code_used = false;
            Some(code)
        } else {
            None
        }
    }

    fn answer_attach(
        &self,
        id: &str,
        signup_ticket: Option<String>,
    ) -> (EncKeyPair, Option<String>) {
        let rec = self.link(id);
        let link_id = LinkId::from_base32(id).unwrap();
        let pk = EncPublicKey::from_b64(&rec.key_b64).unwrap();
        let page = EncKeyPair::generate();
        let plain = serde_json::to_vec(&AttachAnswer {
            attach: AttachOffer {
                key: page.public_key().to_b64(),
                signup_ticket,
            },
        })
        .unwrap();
        let boxed = seal_link_answer(&pk, &link_id, &plain).unwrap();
        let mut st = self.store.lock().unwrap();
        let entry = st.links.get_mut(id).unwrap();
        entry.answer_box = Some(boxed);
        let code = if entry.return_to.is_some() {
            let c = format!("code_{id}");
            entry.expected_code = Some(c.clone());
            entry.code_used = false;
            Some(c)
        } else {
            None
        };
        (page, code)
    }

    fn answer_raw_box(&self, id: &str, box_b64: String) {
        self.store
            .lock()
            .unwrap()
            .links
            .get_mut(id)
            .unwrap()
            .answer_box = Some(box_b64);
    }

    fn bundle_box(&self, id: &str) -> Option<String> {
        self.store
            .lock()
            .unwrap()
            .links
            .get(id)
            .and_then(|r| r.bundle_box.clone())
    }
}

fn handle_accounts(
    store: &Arc<Mutex<AccountsStore>>,
    method: &str,
    path_and_query: &str,
    body: &str,
) -> (u16, String) {
    let err = |status: u16, code: &str, msg: &str| {
        (
            status,
            serde_json::json!({ "error": { "code": code, "message": msg } }).to_string(),
        )
    };
    let (path, query) = path_and_query
        .split_once('?')
        .unwrap_or((path_and_query, ""));
    let query_code = query.split('&').filter(|p| !p.is_empty()).find_map(|pair| {
        pair.split_once('=')
            .and_then(|(k, v)| (k == "code").then_some(v))
    });
    let mut st = store.lock().unwrap();
    if method == "POST" && path == "/v1/links" {
        let v: serde_json::Value = serde_json::from_str(body).unwrap();
        let id = v["id"].as_str().unwrap().to_owned();
        if st.links.contains_key(&id) {
            return err(409, "conflict", "link already exists");
        }
        st.links.insert(
            id,
            FakeLinkRecord {
                key_b64: v["key"].as_str().unwrap().to_owned(),
                name: v["name"].as_str().unwrap().to_owned(),
                kind: v["kind"].as_str().unwrap().to_owned(),
                purpose: v["purpose"].as_str().unwrap().to_owned(),
                return_to: v.get("return").and_then(|r| r.as_str()).map(str::to_owned),
                expected_code: None,
                code_used: false,
                answer_box: None,
                bundle_box: None,
            },
        );
        return (201, "{}".into());
    }
    let Some(rest) = path.strip_prefix("/v1/links/") else {
        return err(404, "not_found", "no route");
    };
    let parts: Vec<&str> = rest.split('/').collect();
    match (method, parts.as_slice()) {
        ("GET", [id, "answer"]) => {
            let Some(link) = st.links.get_mut(*id) else {
                return err(404, "not_found", "answer not written yet");
            };
            let Some(boxed) = link.answer_box.clone() else {
                return err(404, "not_found", "answer not written yet");
            };
            if link.return_to.is_some() {
                if link.code_used || link.expected_code.as_deref() != query_code {
                    return err(404, "not_found", "nothing here yet");
                }
                link.code_used = true;
            }
            (200, serde_json::json!({ "box": boxed }).to_string())
        }
        ("PUT", [id, "bundle"]) => {
            if st.fail_bundle_put {
                return err(409, "conflict", "bundle slot closed");
            }
            let Some(link) = st.links.get_mut(*id) else {
                return err(404, "not_found", "link not found");
            };
            if link.bundle_box.is_some() {
                return err(409, "conflict", "bundle already written");
            }
            let v: serde_json::Value = serde_json::from_str(body).unwrap();
            link.bundle_box = Some(v["box"].as_str().unwrap().to_owned());
            (200, "{}".into())
        }
        _ => err(404, "not_found", "no route"),
    }
}

async fn spawn_http_server<S: Clone + Send + Sync + 'static>(
    state: S,
    handler: fn(&S, &str, &str, &str) -> (u16, String),
) -> String {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = listener.accept().await {
            let state = state.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 8192];
                let (head, body) = loop {
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    if n == 0 {
                        return;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..pos]).into_owned();
                        let len = head
                            .lines()
                            .find_map(|l| {
                                let low = l.to_ascii_lowercase();
                                low.strip_prefix("content-length:")
                                    .and_then(|v| v.trim().parse::<usize>().ok())
                            })
                            .unwrap_or(0);
                        if raw.len() >= pos + 4 + len {
                            let body =
                                String::from_utf8_lossy(&raw[pos + 4..pos + 4 + len]).into_owned();
                            break (head, body);
                        }
                    }
                };
                let mut words = head.split_whitespace();
                let method = words.next().unwrap_or("");
                let path = words.next().unwrap_or("");
                let (status, reply) = handler(&state, method, path, &body);
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            });
        }
    });
    format!("http://{addr}")
}

fn open_node(name: &str, accounts_url: &str) -> (tempfile::TempDir, Node) {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::new(START));
    let platform = FakePlatform::new(&["block", "lock_out", "inform"]);
    let config = NodeConfig::new(dir.path(), name, "Etc/UTC", platform)
        .with_clock(clock)
        .with_accounts_url(accounts_url);
    let node = Node::open(config).unwrap();
    (dir, node)
}

async fn pull_all_events(node: &Node, relay: &FakeRelay) {
    let (client, account_id) = node.relay().unwrap().unwrap();
    let fetched = client
        .fetch_events(
            &account_id,
            &killjoy_sync::FetchEventsParams {
                after: 0,
                limit: Some(1000),
                streams: Vec::new(),
            },
        )
        .await
        .unwrap();
    let _ = relay;
    let mut st = node.state().unwrap();
    for env in &fetched.events {
        let _ = st.accept(env, true);
    }
    st.refresh_facts();
}

async fn wait_link_done(node: &Node) -> AccountLinkState {
    for _ in 0..80 {
        if let Ok(state) = node.account_link_state().await {
            if !matches!(state, AccountLinkState::Waiting { .. }) {
                return state;
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("timed out waiting for account link to settle");
}

#[tokio::test]
async fn keeper_bundle_join_invisibility_rotation_repair_and_detach() {
    let relay = FakeRelay::start().await;
    let accounts = FakeAccounts::start().await;

    let (_dir_a, a) = open_node("Laptop", &accounts.url);
    let created = a
        .create_account(CreateAccount {
            relay: relay.url.clone(),
            signup_token: String::new(),
            device_name: "Laptop".into(),
        })
        .await
        .unwrap();
    a.flush_outbox().await.unwrap();

    // Add a block with a 24h retirement delay and strict on_silence: Enforce.
    let mut rule = Template::DailyLimit(DailyLimit {
        target: Target::Any(vec![Matcher::App(APP_X.into())]),
        limit_seconds: 0,
        action: vec![Action::Block { close: true }],
        terms: Terms::default(),
    })
    .into_rule(killjoy_crypto::new_rule_id(), created.person.clone(), START)
    .unwrap();
    rule.when = killjoy_model::Condition::Always;
    rule.on_silence = Silence {
        policy: SilencePolicy::Enforce,
        after_ms: 15 * TimeMs::MINUTE as u64,
    };
    let rule_added = a
        .add_rule(killjoy_api::NewRule::from_value(serde_json::to_value(&rule).unwrap()).unwrap())
        .await
        .unwrap();
    a.flush_outbox().await.unwrap();

    // Make a keeper and bundle on A (depth 1 -> keeper depth 2).
    let bundle1 = a.make_keeper_bundle().await.unwrap();
    let keeper1 = bundle1.keeper.client.clone();

    let st_a = a.account_sign_in_status().await.unwrap();
    assert!(st_a.has_account);
    assert!(st_a.signed_in);
    assert_eq!(st_a.keeper.as_ref(), Some(&keeper1));
    assert!(st_a.can_attach);

    // Keeper is invisible in `devices()`, has no detail stream in facts, and
    // does not count in `devices_of` or trip silence lock-out.
    let devices_a = a.devices().await.unwrap();
    assert_eq!(devices_a.devices.len(), 1);
    assert!(!devices_a.devices.iter().any(|d| d.id == keeper1));
    assert!(a.facts().unwrap().clients[&keeper1].keeper);
    assert!(a.facts().unwrap().rules_missing.is_empty());

    // Simulate a missing wrap for the keeper on the relay and confirm
    // `repair_keeper_keys` restores it on refresh.
    let rules_stream = a.state().unwrap().account.stream(StreamClass::Rules, None);
    relay.delete_wrapped(&created.account, &rules_stream, 1, &keeper1);
    assert!(!relay.has_wrapped(&created.account, &rules_stream, 1, &keeper1));
    a.state().unwrap().keeper_keys_verified.clear();
    assert_eq!(a.repair_keeper_keys().await.unwrap(), 1);
    assert!(relay.has_wrapped(&created.account, &rules_stream, 1, &keeper1));
    // Second call is a no-op because the epoch is now verified.
    assert_eq!(a.repair_keeper_keys().await.unwrap(), 0);

    // Node B signs in from bundle1 (depth 3).
    let (_dir_b, b) = open_node("Phone", &accounts.url);
    let b_joined = b.join_from_bundle(bundle1.clone(), "Phone").await.unwrap();
    assert_eq!(b_joined.account, created.account);
    assert_eq!(b_joined.person, created.person);
    b.flush_outbox().await.unwrap();
    pull_all_events(&b, &relay).await;

    // B reads and enforces A's block, has no missing rules, and hides the keeper.
    assert!(b.facts().unwrap().rules_missing.is_empty());
    let b_decide = b
        .decide(killjoy_api::DecideQuery {
            app: Some(APP_X.into()),
            domain: None,
        })
        .await
        .unwrap();
    assert!(!b_decide.allowed);
    assert!(b_decide
        .restrictions
        .iter()
        .any(|r| r.rule == rule_added.rule.id));
    let devices_b = b.devices().await.unwrap();
    assert!(!devices_b.devices.iter().any(|d| d.id == keeper1));
    assert_eq!(devices_b.devices.len(), 2);

    // B's new detail stream was wrapped to the keeper as well!
    let b_detail = b.state().unwrap().account.detail_stream();
    assert!(relay.has_wrapped(&created.account, &b_detail, 1, &keeper1));

    // Bundle was never stored in B's store.
    assert_ne!(b.state().unwrap().account.identity.client_id(), &keeper1);

    // Chain-length rule: B is at depth 3 (root -> keeper1 -> B), so B MUST
    // refuse making a keeper and name Laptop (depth 1) in the message!
    let b_status = b.account_sign_in_status().await.unwrap();
    assert!(b_status.signed_in);
    assert!(!b_status.can_attach);
    let reason = b_status.attach_blocked_reason.as_deref().unwrap();
    assert!(
        reason.contains("Laptop"),
        "expected refusal to name Laptop, got: {reason}"
    );
    let err = b.make_keeper_bundle().await.unwrap_err().to_string();
    assert!(err.contains("Laptop"), "unexpected error: {err}");

    // Making a second keeper on A revokes keeper1 and rotates stream keys!
    let bundle2 = a.make_keeper_bundle().await.unwrap();
    let keeper2 = bundle2.keeper.client.clone();
    assert_ne!(keeper1, keeper2);
    assert_eq!(
        a.account_sign_in_status().await.unwrap().keeper.as_ref(),
        Some(&keeper2)
    );
    // Joining from the revoked keeper1 bundle must fail!
    let (_dir_c, c) = open_node("Tablet", &accounts.url);
    assert!(c.join_from_bundle(bundle1, "Tablet").await.is_err());

    // Joining from keeper2's bundle succeeds!
    c.join_from_bundle(bundle2.clone(), "Tablet").await.unwrap();
    pull_all_events(&c, &relay).await;
    assert!(
        !c.decide(killjoy_api::DecideQuery {
            app: Some(APP_X.into()),
            domain: None,
        })
        .await
        .unwrap()
        .allowed
    );

    // Detach on A revokes keeper2; signing in from bundle2 afterwards fails.
    let detached = a.detach_account().await.unwrap();
    assert_eq!(detached.revoked, vec![keeper2]);
    assert!(!a.account_sign_in_status().await.unwrap().signed_in);
    let (_dir_d, d) = open_node("Spare", &accounts.url);
    assert!(d.join_from_bundle(bundle2, "Spare").await.is_err());
}

#[tokio::test]
async fn link_client_creates_account_with_ticket_joins_and_attaches() {
    let relay = FakeRelay::start().await;
    let accounts = FakeAccounts::start().await;

    // 1. New account via `attach` link + `signup_ticket`.
    let (_dir_a, a) = open_node("Desktop", &accounts.url);
    let started = a
        .start_account_link(StartAccountLink {
            purpose: LinkPurpose::Attach,
            accounts_url: None,
            device_name: "Desktop".into(),
            return_to: None,
        })
        .await
        .unwrap();
    assert!(started.url.ends_with(&format!("/link/{}", started.id)));
    assert_eq!(started.check_code.as_deref().map(str::len), Some(7));

    // Verify what was posted to `POST /v1/links`.
    let posted = accounts.link(&started.id);
    assert_eq!(posted.purpose, "attach");
    assert_eq!(posted.kind, "device");
    assert_eq!(posted.name, "Desktop");
    assert_eq!(posted.return_to, None);

    // Fake accounts page answers with a signup ticket pointing at our FakeRelay.
    let ticket_payload = b64(&serde_json::to_vec(&SignupTicketPayload {
        v: 1,
        sub: "u_testuser".into(),
        relay: relay.url.clone(),
        exp: START.plus(TimeMs::HOUR),
        jti: "jti_1".into(),
    })
    .unwrap());
    let ticket = format!("{ticket_payload}.{}", b64(&[7u8; 64]));
    let (page_key, _) = accounts.answer_attach(&started.id, Some(ticket.clone()));

    let done = wait_link_done(&a).await;
    let (account_id, keeper_id) = match done {
        AccountLinkState::Done {
            purpose: LinkPurpose::Attach,
            account,
            keeper: Some(keeper),
            ..
        } => (account, keeper),
        other => panic!("expected Done attach, got {other:?}"),
    };
    assert_eq!(relay.tickets_seen(), vec![ticket]);
    assert!(a.account_sign_in_status().await.unwrap().signed_in);

    // Fake page opens the sealed bundle from `PUT /v1/links/{id}/bundle`.
    let link_id = LinkId::from_base32(&started.id).unwrap();
    let bundle_box = accounts.bundle_box(&started.id).expect("bundle uploaded");
    let bundle_bytes = open_link_bundle(&page_key, &link_id, &bundle_box).unwrap();
    let bundle_json = std::str::from_utf8(&bundle_bytes).unwrap().to_owned();

    // Add a block on A.
    a.add_rule_from_template(Template::DailyLimit(DailyLimit {
        target: Target::Any(vec![Matcher::App(APP_X.into())]),
        limit_seconds: 0,
        action: vec![Action::Block { close: true }],
        terms: Terms::default(),
    }))
    .await
    .unwrap();
    a.flush_outbox().await.unwrap();

    // 2. Second node signs in via `join` link.
    let (_dir_b, b) = open_node("Phone", &accounts.url);
    let join_started = b
        .start_account_link(StartAccountLink {
            purpose: LinkPurpose::Join,
            accounts_url: None,
            device_name: "Phone".into(),
            return_to: None,
        })
        .await
        .unwrap();
    accounts.answer_join(&join_started.id, &bundle_json);
    match wait_link_done(&b).await {
        AccountLinkState::Done {
            purpose: LinkPurpose::Join,
            account,
            ..
        } => assert_eq!(account, account_id),
        other => panic!("expected Done join, got {other:?}"),
    }
    pull_all_events(&b, &relay).await;
    assert_eq!(
        b.account_sign_in_status().await.unwrap().keeper,
        Some(keeper_id.clone())
    );

    // 3. Cancel a waiting link cleanly.
    let (_dir_c, c) = open_node("Spare", &accounts.url);
    let cancel_started = c
        .start_account_link(StartAccountLink {
            purpose: LinkPurpose::Join,
            accounts_url: None,
            device_name: "Spare".into(),
            return_to: None,
        })
        .await
        .unwrap();
    let cancelled = c.cancel_account_link().await.unwrap();
    assert_eq!(cancelled.id, cancel_started.id);
    assert_eq!(
        c.account_link_state().await.unwrap(),
        AccountLinkState::Cancelled
    );

    // 4. Bad answer box produces a clear failure state.
    let bad_started = c
        .start_account_link(StartAccountLink {
            purpose: LinkPurpose::Join,
            accounts_url: None,
            device_name: "Spare".into(),
            return_to: None,
        })
        .await
        .unwrap();
    accounts.answer_raw_box(&bad_started.id, b64(&[0u8; 64]));
    match wait_link_done(&c).await {
        AccountLinkState::Failed { reason } => {
            assert!(
                reason.contains("check code"),
                "expected clear error mentioning check code, got: {reason}"
            );
        }
        other => panic!("expected Failed, got {other:?}"),
    }

    // 5. Failed `PUT /bundle` takes back the newly created keeper.
    accounts.store.lock().unwrap().fail_bundle_put = true;
    let reattach = a
        .start_account_link(StartAccountLink {
            purpose: LinkPurpose::Attach,
            accounts_url: None,
            device_name: "Desktop".into(),
            return_to: None,
        })
        .await
        .unwrap();
    let (_page2, _) = accounts.answer_attach(&reattach.id, None);
    match wait_link_done(&a).await {
        AccountLinkState::Failed { reason } => {
            assert!(
                reason.contains("upload"),
                "expected clear upload failure, got: {reason}"
            );
        }
        other => panic!("expected Failed, got {other:?}"),
    }
    // Because the new keeper was revoked back, A has no lingering active keeper.
    assert!(!a.account_sign_in_status().await.unwrap().signed_in);
}

#[tokio::test]
async fn same_device_link_waits_for_return_code_and_rejects_wrong_code() {
    let relay = FakeRelay::start().await;
    let accounts = FakeAccounts::start().await;

    // 1. Same-device new-account sign-in (purpose=Join, answered with Attach + ticket).
    let (_dir_a, a) = open_node("Galaxy A56", &accounts.url);
    let started = a
        .start_account_link(StartAccountLink {
            purpose: LinkPurpose::Join,
            accounts_url: None,
            device_name: "Galaxy A56".into(),
            return_to: Some("https://accounts.killjoy.day/app/return".into()),
        })
        .await
        .unwrap();
    assert_eq!(started.check_code, None);
    assert_eq!(
        accounts.link(&started.id).return_to.as_deref(),
        Some("https://accounts.killjoy.day/app/return")
    );

    let ticket_payload = b64(&serde_json::to_vec(&SignupTicketPayload {
        v: 1,
        sub: "u_samedevice".into(),
        relay: relay.url.clone(),
        exp: START.plus(TimeMs::HOUR),
        jti: "jti_same".into(),
    })
    .unwrap());
    let ticket = format!("{ticket_payload}.{}", b64(&[9u8; 64]));
    let (page_key, code) = accounts.answer_attach(&started.id, Some(ticket));
    let code = code.expect("same-device link mints a code");

    // Before the return code is delivered, the node stays Waiting.
    tokio::time::sleep(std::time::Duration::from_millis(80)).await;
    assert!(matches!(
        a.account_link_state().await.unwrap(),
        AccountLinkState::Waiting {
            check_code: None,
            ..
        }
    ));

    // Delivering the return code fetches the answer and completes account creation.
    a.complete_account_link(CompleteAccountLink {
        id: started.id.clone(),
        code,
    })
    .await
    .unwrap();
    let account_id = match wait_link_done(&a).await {
        AccountLinkState::Done {
            purpose: LinkPurpose::Attach,
            account,
            keeper: Some(_),
            ..
        } => account,
        other => panic!("expected Done attach, got {other:?}"),
    };
    let link_id = LinkId::from_base32(&started.id).unwrap();
    let bundle_box = accounts.bundle_box(&started.id).expect("bundle uploaded");
    let bundle_bytes = open_link_bundle(&page_key, &link_id, &bundle_box).unwrap();
    let bundle_json = std::str::from_utf8(&bundle_bytes).unwrap().to_owned();

    // 2. Same-device join on a second device.
    let (_dir_b, b) = open_node("Laptop", &accounts.url);
    let join = b
        .start_account_link(StartAccountLink {
            purpose: LinkPurpose::Join,
            accounts_url: None,
            device_name: "Laptop".into(),
            return_to: Some("http://127.0.0.1:43210/return".into()),
        })
        .await
        .unwrap();
    assert_eq!(join.check_code, None);
    let join_code = accounts
        .answer_join(&join.id, &bundle_json)
        .expect("same-device join mints a code");
    b.complete_account_link(CompleteAccountLink {
        id: join.id.clone(),
        code: join_code,
    })
    .await
    .unwrap();
    match wait_link_done(&b).await {
        AccountLinkState::Done {
            purpose: LinkPurpose::Join,
            account,
            ..
        } => assert_eq!(account, account_id),
        other => panic!("expected Done join, got {other:?}"),
    }

    // 3. Delivering a wrong code fails cleanly.
    let (_dir_c, c) = open_node("Spare", &accounts.url);
    let bad = c
        .start_account_link(StartAccountLink {
            purpose: LinkPurpose::Join,
            accounts_url: None,
            device_name: "Spare".into(),
            return_to: Some("tab".into()),
        })
        .await
        .unwrap();
    let _real_code = accounts.answer_join(&bad.id, &bundle_json).unwrap();
    c.complete_account_link(CompleteAccountLink {
        id: bad.id.clone(),
        code: "wrong-code".into(),
    })
    .await
    .unwrap();
    assert!(matches!(
        wait_link_done(&c).await,
        AccountLinkState::Failed { .. }
    ));
}
