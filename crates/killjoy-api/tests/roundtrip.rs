//! Runs the real server on a temporary Unix socket over the fake backend and
//! calls every endpoint through the real client.

#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use killjoy_api::client::{Client, ClientError};
use killjoy_api::server::serve_unix;
use killjoy_api::testing::{self, FakeBackend, DEVICE, OTHER_DEVICE, PAIRING_CODE};
use killjoy_api::*;
use killjoy_model::{
    Action, Attestation, Label, Mapping, MappingOp, Matcher, RetireTerms, RuleId, RuleKind,
    StreamClass, Target, TimeMs, Usage,
};
use serde_json::json;
use tokio::sync::oneshot;

/// A short directory for the socket: Unix socket paths are limited to about
/// 100 bytes, and the build machine's target directory is deep.
fn short_dir() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    std::env::temp_dir().join(format!(
        "mapi-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ))
}

struct Server {
    dir: PathBuf,
    socket: PathBuf,
    stop: Option<oneshot::Sender<()>>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Server {
    async fn start(backend: FakeBackend) -> Self {
        let dir = short_dir();
        let socket = dir.join("run").join("killjoy.sock");
        let (stop, stopped) = oneshot::channel::<()>();
        let task = tokio::spawn(serve_unix(socket.clone(), Arc::new(backend), async move {
            let _ = stopped.await;
        }));
        for _ in 0..200 {
            if socket.exists() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        Self {
            dir,
            socket,
            stop: Some(stop),
            task,
        }
    }

    fn client(&self) -> Client {
        Client::new(&self.socket)
    }

    async fn stop(mut self) -> std::io::Result<()> {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        let result = (&mut self.task).await.expect("server task panicked");
        let _ = std::fs::remove_dir_all(&self.dir);
        result
    }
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

#[tokio::test]
async fn socket_is_private_and_removed_on_shutdown() {
    let server = Server::start(FakeBackend::new()).await;
    let mode = std::fs::metadata(&server.socket)
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let dir_mode = std::fs::metadata(server.socket.parent().unwrap())
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(dir_mode & 0o777, 0o700);
    let socket = server.socket.clone();
    server.stop().await.unwrap();
    assert!(!socket.exists());
}

#[tokio::test]
async fn stale_sockets_are_replaced_and_live_ones_refused() {
    let dir = short_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("killjoy.sock");
    // A socket file nobody listens on, as a crashed server leaves behind.
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());

    let (stop, stopped) = oneshot::channel::<()>();
    let task = tokio::spawn(serve_unix(
        socket.clone(),
        Arc::new(FakeBackend::new()),
        async move {
            let _ = stopped.await;
        },
    ));
    let client = Client::new(&socket);
    let mut status = None;
    for _ in 0..200 {
        if let Ok(s) = client.status().await {
            status = Some(s);
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(
        status.is_some(),
        "server didn't come up over a stale socket"
    );

    // A second server on the same path must not steal it.
    let second = serve_unix(socket.clone(), Arc::new(FakeBackend::new()), async {}).await;
    assert_eq!(second.unwrap_err().kind(), std::io::ErrorKind::AddrInUse);

    // Something that isn't a socket is never deleted.
    let file = dir.join("file");
    std::fs::write(&file, "keep").unwrap();
    assert!(
        serve_unix(file.clone(), Arc::new(FakeBackend::new()), async {})
            .await
            .is_err()
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");

    stop.send(()).unwrap();
    task.await.unwrap().unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn a_missing_service_is_reported_as_not_running() {
    let client = Client::new(short_dir().join("nothing.sock"));
    let error = client.status().await.unwrap_err();
    assert!(matches!(error, ClientError::Connect { .. }));
    assert!(error.to_string().contains("isn't running"), "{error}");
}

#[tokio::test]
async fn status_and_setup() {
    let server = Server::start(FakeBackend::new()).await;
    let client = server.client();

    let status = client.status().await.unwrap();
    assert_eq!(status.device.as_str(), DEVICE);
    assert!(status.account.is_none());

    // Pairing: waiting, then done.
    assert_eq!(
        client.pairing().await.unwrap_err().to_string(),
        "no pairing started on this device (not_found)"
    );
    let started = client
        .start_pairing(&StartPairing {
            relay: "https://relay.example".into(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap();
    assert_eq!(started.code, PAIRING_CODE);
    assert!(matches!(
        client.pairing().await.unwrap(),
        PairingState::Waiting { .. }
    ));
    assert!(matches!(
        client.pairing().await.unwrap(),
        PairingState::Done { .. }
    ));

    // A fresh device: accepting needs an account.
    let server = {
        server.stop().await.unwrap();
        Server::start(FakeBackend::new()).await
    };
    let client = server.client();
    let error = client
        .accept_pairing(&AcceptPairing {
            code: PAIRING_CODE.into(),
            kind: None,
            grant: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(
        error,
        ClientError::Api(ApiError {
            code: ErrorCode::Unavailable,
            ..
        })
    ));

    let created = client
        .create_account(&CreateAccount {
            relay: "https://relay.example".into(),
            signup_token: "token".into(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap();
    assert_eq!(created.device.as_str(), DEVICE);
    assert!(client.status().await.unwrap().account.is_some());
    let again = client
        .create_account(&CreateAccount {
            relay: "https://relay.example".into(),
            signup_token: "token".into(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        again,
        ClientError::Api(ApiError {
            code: ErrorCode::Conflict,
            ..
        })
    ));

    let preview = client
        .inspect_pairing(&InspectPairing {
            code: PAIRING_CODE.into(),
        })
        .await
        .unwrap();
    assert_eq!(preview.client.as_str(), OTHER_DEVICE);
    assert_eq!(preview.name, "phone");
    assert_eq!(preview.kind, killjoy_model::ClientKind::Device);

    let accepted = client
        .accept_pairing(&AcceptPairing {
            code: PAIRING_CODE.into(),
            kind: None,
            grant: None,
        })
        .await
        .unwrap();
    assert_eq!(accepted.device.as_str(), OTHER_DEVICE);
    let devices = client.devices().await.unwrap().devices;
    assert_eq!(devices.len(), 2);
    assert!(devices.iter().any(|d| d.this_device));

    let revoked = client.revoke_device(&accepted.device).await.unwrap();
    assert_eq!(revoked.device, accepted.device);
    let devices = client.devices().await.unwrap().devices;
    assert!(devices.iter().any(|d| d.id == accepted.device && !d.valid));
    let this = devices.iter().find(|d| d.this_device).unwrap().id.clone();
    let error = client.revoke_device(&this).await.unwrap_err();
    assert!(matches!(error, ClientError::Api(e) if e.code == ErrorCode::BadRequest));

    // Account sign-in endpoints: status, start link, poll waiting -> done, cancel, detach.
    let sign_in = client.account_sign_in_status().await.unwrap();
    assert!(sign_in.has_account);
    assert!(!sign_in.signed_in);
    assert!(sign_in.can_attach);

    let started = client
        .start_account_link(&StartAccountLink {
            purpose: killjoy_model::LinkPurpose::Attach,
            accounts_url: Some("https://accounts.example".into()),
            device_name: String::new(),
            return_to: None,
        })
        .await
        .unwrap();
    assert_eq!(
        started.check_code.as_deref(),
        Some(testing::ACCOUNT_LINK_CHECK_CODE)
    );
    assert!(started.url.starts_with("https://accounts.example/link/"));

    let cancelled = client.cancel_account_link().await.unwrap();
    assert_eq!(cancelled.id, started.id);
    assert!(matches!(
        client.account_link().await.unwrap(),
        AccountLinkState::Cancelled
    ));

    // Same-device link omits check_code and settles only after complete_account_link.
    let same = client
        .start_account_link(&StartAccountLink {
            purpose: killjoy_model::LinkPurpose::Attach,
            accounts_url: None,
            device_name: String::new(),
            return_to: Some("http://127.0.0.1:47310/account/return".into()),
        })
        .await
        .unwrap();
    assert_eq!(same.check_code, None);
    assert!(matches!(
        client.account_link().await.unwrap(),
        AccountLinkState::Waiting {
            check_code: None,
            ..
        }
    ));
    assert!(matches!(
        client.account_link().await.unwrap(),
        AccountLinkState::Waiting {
            check_code: None,
            ..
        }
    ));
    client
        .complete_account_link(&CompleteAccountLink {
            id: same.id.clone(),
            code: "one-time-code".into(),
        })
        .await
        .unwrap();
    assert!(matches!(
        client.account_link().await.unwrap(),
        AccountLinkState::Done {
            purpose: killjoy_model::LinkPurpose::Attach,
            keeper: Some(_),
            ..
        }
    ));
    assert_eq!(same.id, testing::ACCOUNT_LINK_ID);

    let sign_in = client.account_sign_in_status().await.unwrap();
    assert!(sign_in.signed_in);
    assert_eq!(
        sign_in.keeper.as_ref().map(|c| c.as_str()),
        Some(testing::KEEPER)
    );

    let detached = client.detach_account().await.unwrap();
    assert_eq!(detached.revoked.len(), 1);
    assert_eq!(detached.revoked[0].as_str(), testing::KEEPER);
    assert!(!client.account_sign_in_status().await.unwrap().signed_in);

    server.stop().await.unwrap();
}

#[tokio::test]
async fn usage_and_events() {
    let backend = FakeBackend::new();
    let base = TimeMs(1_800_000_000_000);
    backend.add_usage(DEVICE, base, usage("firefox", "youtube", "video", 600));
    backend.add_usage(
        DEVICE,
        base.plus(1000),
        usage("firefox", "github", "work", 300),
    );
    backend.add_usage(
        OTHER_DEVICE,
        base.plus(2000),
        usage("yt", "youtube", "video", 120),
    );
    backend.add_usage(
        DEVICE,
        base.plus(TimeMs::DAY),
        usage("x", "x", "social", 999),
    );
    let server = Server::start(backend).await;
    let client = server.client();

    let summary = client
        .usage_summary(&UsageSummaryQuery {
            from: base,
            to: base.plus(TimeMs::HOUR),
            group_by: GroupBy::Category,
            active: false,
        })
        .await
        .unwrap();
    assert_eq!(summary.total_seconds, 1020);
    assert_eq!(summary.groups[0].key.as_deref(), Some("video"));
    assert_eq!(summary.groups[0].seconds, 720);

    let by_device = client
        .usage_summary(&UsageSummaryQuery {
            from: base,
            to: base.plus(TimeMs::HOUR),
            group_by: GroupBy::Device,
            active: false,
        })
        .await
        .unwrap();
    assert_eq!(by_device.groups[0].name.as_deref(), Some("laptop"));

    let backwards = client
        .usage_summary(&UsageSummaryQuery {
            from: base,
            to: base.minus(1),
            group_by: GroupBy::App,
            active: false,
        })
        .await
        .unwrap_err();
    assert!(matches!(
        backwards,
        ClientError::Api(ApiError {
            code: ErrorCode::BadRequest,
            ..
        })
    ));

    let detail = client
        .usage_detail(&UsageDetailQuery {
            from: base,
            to: base.plus(TimeMs::DAY * 2),
            service: Some("youtube".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(detail.intervals.len(), 2);
    assert_eq!(detail.intervals[0].usage.seconds, 600);

    let added = client
        .add_event(&NewEvent {
            kind: "app.focus/session".into(),
            time: Some(base.plus(5000)),
            data: json!({ "minutes": 25 }),
        })
        .await
        .unwrap();
    let refused = client
        .add_event(&NewEvent {
            kind: "core/rule".into(),
            time: None,
            data: json!({}),
        })
        .await
        .unwrap_err();
    assert!(matches!(
        refused,
        ClientError::Api(ApiError {
            code: ErrorCode::BadRequest,
            ..
        })
    ));

    let ext = client
        .events(&EventsQuery {
            kind: Some("app.focus/*".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(ext.len(), 1);
    assert_eq!(ext[0].id, added.event);
    assert_eq!(ext[0].stream_class, StreamClass::Ext);
    assert!(!ext[0].trusted);
    assert_eq!(ext[0].body.data["minutes"], 25);

    let latest = client
        .events(&EventsQuery {
            kind: Some("core/usage".into()),
            sender: Some(killjoy_model::ClientId::new_unchecked(DEVICE)),
            from: Some(base),
            limit: Some(1),
            order: Some(Order::Desc),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(latest.len(), 1);
    assert_eq!(latest[0].body.data["seconds"], 999);
    assert!(latest[0].trusted);

    let bad_query = client
        .events(&EventsQuery {
            stream_class: Some(StreamClass::Rules),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(bad_query.events.is_empty());

    server.stop().await.unwrap();
}

#[tokio::test]
async fn rules_retirements_mappings_decisions_and_attestations() {
    let server = Server::start(FakeBackend::new()).await;
    let client = server.client();

    let block = NewRule::from_value(json!({
        "kind": "block",
        "target": { "any": [{ "domain": "youtube.com" }] },
        "action": [{ "do": "block" }],
        "retire": { "delay_ms": 3_600_000 }
    }))
    .unwrap();
    let added = client.add_rule(&block).await.unwrap();
    assert_eq!(added.rule.kind, RuleKind::Block);
    assert_eq!(added.rule.owner.as_str(), testing::PERSON);

    let invalid = NewRule::from_value(json!({
        "kind": "block", "target": { "any": [] }
    }))
    .unwrap();
    let error = client.add_rule(&invalid).await.unwrap_err();
    assert!(matches!(
        error,
        ClientError::Api(ApiError {
            code: ErrorCode::BadRequest,
            ..
        })
    ));

    let template = Template::LockNow(LockNow {
        duration_ms: 2 * 3_600_000,
        allow: vec![Matcher::App("dialer".into())],
        terms: Terms::default(),
    });
    let lock = client.add_from_template(&template).await.unwrap();
    assert_eq!(
        lock.rule.target,
        Target::AllExcept(vec![Matcher::App("dialer".into())])
    );
    assert!(lock.rule.retire.not_before.is_some());

    let limit = client
        .add_from_template(&Template::DailyLimit(DailyLimit {
            target: Target::Any(vec![Matcher::Category("video".into())]),
            limit_seconds: 2700,
            action: vec![Action::Block { close: false }],
            terms: Terms {
                retire: Some(RetireTerms {
                    delay_ms: 60_000,
                    ..Default::default()
                }),
                ..Default::default()
            },
        }))
        .await
        .unwrap();

    let rules = client.rules().await.unwrap().rules;
    assert_eq!(rules.len(), 3);
    assert!(rules.iter().all(|r| r.in_force));

    let retiring = client.retire_rule(&added.rule.id).await.unwrap();
    assert!(retiring.at.is_some());
    let state = client
        .rules()
        .await
        .unwrap()
        .rules
        .into_iter()
        .find(|r| r.rule.id == added.rule.id)
        .unwrap();
    assert_eq!(state.retiring.len(), 1);
    assert_eq!(state.retiring[0].event, retiring.event);

    let missing = client
        .retire_rule(&RuleId::new_unchecked("r_zzzzzzzzzzzzzzzzzzzzzzzzzz"))
        .await
        .unwrap_err();
    assert!(matches!(
        missing,
        ClientError::Api(ApiError {
            code: ErrorCode::NotFound,
            ..
        })
    ));

    client.cancel_retirement(&retiring.event).await.unwrap();
    let again = client.cancel_retirement(&retiring.event).await.unwrap_err();
    assert!(matches!(
        again,
        ClientError::Api(ApiError {
            code: ErrorCode::NotFound,
            ..
        })
    ));
    let state = client
        .rules()
        .await
        .unwrap()
        .rules
        .into_iter()
        .find(|r| r.rule.id == added.rule.id)
        .unwrap();
    assert!(state.retiring.is_empty());
    assert!(limit.rule.retire.delay_ms == 60_000);

    client
        .change_mapping(&Mapping {
            op: MappingOp::Add,
            member: Matcher::Domain("nebula.tv".into()),
            label: Label::Category("video".into()),
        })
        .await
        .unwrap();

    let decision = client
        .decide(&DecideQuery {
            app: None,
            domain: Some("m.youtube.com".into()),
        })
        .await
        .unwrap();
    assert!(!decision.allowed);
    assert!(decision
        .restrictions
        .iter()
        .any(|r| r.rule == added.rule.id));
    let neither = client.decide(&DecideQuery::default()).await.unwrap_err();
    assert!(matches!(
        neither,
        ClientError::Api(ApiError {
            code: ErrorCode::BadRequest,
            ..
        })
    ));

    // The kinds a way through counts go only through POST /rules/{id}/way.
    let refused = client
        .attest(&Attestation {
            kind: "scan".into(),
            subject: Some("desk-tag".into()),
            value: None,
            detail: None,
            day: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(
        refused,
        ClientError::Api(ApiError {
            code: ErrorCode::BadRequest,
            ..
        })
    ));
    let attested = client
        .attest(&Attestation {
            kind: "task".into(),
            subject: Some("desk-tag".into()),
            value: None,
            detail: None,
            day: None,
        })
        .await
        .unwrap();
    let events = client
        .events(&EventsQuery {
            kind: Some("core/attestation".into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .events;
    assert_eq!(events[0].id, attested.event);

    server.stop().await.unwrap();
}

async fn next(stream: &mut killjoy_api::client::WatchMessages) -> WatchMessage {
    tokio::time::timeout(Duration::from_secs(5), stream.next())
        .await
        .expect("no watch message in time")
        .expect("stream ended")
        .unwrap()
}

#[tokio::test]
async fn watch_streams_events_and_notices_and_ends_on_shutdown() {
    let backend = FakeBackend::new();
    let server = Server::start(backend.clone()).await;
    let client = server.client();

    let mut all = client.watch(&WatchQuery::default()).await.unwrap();
    let mut focus_only = client
        .watch(&WatchQuery {
            kind: Some("app.focus/*".into()),
        })
        .await
        .unwrap();

    client
        .add_event(&NewEvent {
            kind: "app.other/thing".into(),
            time: None,
            data: json!({}),
        })
        .await
        .unwrap();
    client
        .add_event(&NewEvent {
            kind: "app.focus/session".into(),
            time: None,
            data: json!({ "minutes": 5 }),
        })
        .await
        .unwrap();
    backend.notify(WatchMessage::Rules);

    let first = next(&mut all).await;
    assert!(
        matches!(&first, WatchMessage::Event { event } if event.body.kind == "app.other/thing")
    );
    let second = next(&mut all).await;
    assert!(
        matches!(&second, WatchMessage::Event { event } if event.body.kind == "app.focus/session")
    );
    assert_eq!(next(&mut all).await, WatchMessage::Rules);

    let filtered = next(&mut focus_only).await;
    assert!(
        matches!(&filtered, WatchMessage::Event { event } if event.body.kind == "app.focus/session")
    );
    assert_eq!(next(&mut focus_only).await, WatchMessage::Rules);

    // Shutting down ends open streams instead of waiting on them.
    tokio::time::timeout(Duration::from_secs(10), server.stop())
        .await
        .expect("shutdown waited on an open watch")
        .unwrap();
    let end = tokio::time::timeout(Duration::from_secs(5), all.next())
        .await
        .expect("watch stream didn't end");
    assert!(end.is_none() || matches!(end, Some(Err(_))));
}

#[tokio::test]
async fn unknown_paths_and_bad_bodies_get_json_errors() {
    let server = Server::start(FakeBackend::new()).await;
    // Raw requests, to see the wire format of errors.
    let raw = |request: &'static str| {
        let socket = server.socket.clone();
        async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut stream = tokio::net::UnixStream::connect(socket).await.unwrap();
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut out = String::new();
            stream.read_to_string(&mut out).await.unwrap();
            out
        }
    };
    let not_found = raw("GET /v1/nope HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await;
    assert!(not_found.starts_with("HTTP/1.1 404"), "{not_found}");
    assert!(not_found.contains(r#"{"error":{"code":"not_found","message":"no such endpoint"}}"#));

    let bad_json = raw(
        "POST /v1/account HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
    )
    .await;
    assert!(bad_json.starts_with("HTTP/1.1 400"), "{bad_json}");
    assert!(bad_json.contains(r#""code":"bad_request""#));

    let bad_id = raw("POST /v1/rules/nonsense/retire HTTP/1.1\r\nHost: x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
    assert!(bad_id.starts_with("HTTP/1.1 400"), "{bad_id}");

    server.stop().await.unwrap();
}

#[tokio::test]
async fn agent_admission_and_proposals_roundtrip() {
    use killjoy_api::testing::{AGENT_CLIENT, AGENT_PAIRING_CODE};
    use killjoy_model::{AddBlockCap, ClientKind, RuleCaps};

    let server = Server::start(FakeBackend::new()).await;
    let client = server.client();

    client
        .create_account(&CreateAccount {
            relay: "https://relay.example".into(),
            signup_token: "token".into(),
            device_name: "laptop".into(),
        })
        .await
        .unwrap();

    // Inspect & admit an agent with limited grant.
    let preview = client
        .inspect_pairing(&InspectPairing {
            code: AGENT_PAIRING_CODE.into(),
        })
        .await
        .unwrap();
    assert_eq!(preview.kind, ClientKind::Agent);
    assert_eq!(preview.name, "coach");

    let expires_at = testing::now().plus(30 * TimeMs::DAY);
    let accepted = client
        .accept_pairing(&AcceptPairing {
            code: AGENT_PAIRING_CODE.into(),
            kind: Some(ClientKind::Agent),
            grant: Some(GrantSpec {
                read: vec![StreamClass::Summary, StreamClass::Rules],
                write: vec![],
                rules: Some(RuleCaps {
                    add_block: Some(AddBlockCap {
                        max_retire_ms: Some(24 * 3_600_000),
                    }),
                    add_allow: false,
                    retire: false,
                }),
                expires_at: Some(expires_at),
            }),
        })
        .await
        .unwrap();
    assert_eq!(accepted.device.as_str(), AGENT_CLIENT);
    assert_eq!(accepted.kind, Some(ClientKind::Agent));
    let summary = accepted.grant.unwrap();
    assert_eq!(summary.read, vec![StreamClass::Summary, StreamClass::Rules]);
    assert!(summary.write.contains(&StreamClass::Ext));
    assert!(summary.write.contains(&StreamClass::Rules));
    assert_eq!(summary.expires_at, Some(expires_at));

    // Proposals inbox: add two proposals, accept one, decline the other.
    let p1 = client
        .add_event(&NewEvent {
            kind: "core/proposal".into(),
            time: None,
            data: json!({
                "add": {
                    "id": "r_22222222222222222222222222",
                    "kind": "allow",
                    "owner": testing::PERSON,
                    "subject": testing::PERSON,
                    "name": "Weekend YouTube",
                    "target": { "any": [{ "service": "youtube" }] }
                },
                "reason": "Allow YouTube on Saturday"
            }),
        })
        .await
        .unwrap();
    let p2 = client
        .add_event(&NewEvent {
            kind: "core/proposal".into(),
            time: None,
            data: json!({
                "add": {
                    "id": "r_33333333333333333333333333",
                    "kind": "block",
                    "owner": testing::PERSON,
                    "subject": testing::PERSON,
                    "name": "Block games",
                    "target": { "any": [{ "category": "games" }] },
                    "action": [{ "do": "block" }]
                },
                "reason": "Too much gaming"
            }),
        })
        .await
        .unwrap();

    let open = client.proposals().await.unwrap().proposals;
    assert_eq!(open.len(), 2);

    let res = client.accept_proposal(&p1.event).await.unwrap();
    assert_eq!(res.proposal, p1.event);
    assert!(res.added.is_some());

    let declined = client
        .decline_proposal(
            &p2.event,
            &DeclineProposal {
                reason: Some("not right now".into()),
            },
        )
        .await
        .unwrap();
    assert!(!declined.event.as_str().is_empty());

    assert!(client.proposals().await.unwrap().proposals.is_empty());
    // Re-accepting is conflict.
    let again = client.accept_proposal(&p1.event).await.unwrap_err();
    assert!(matches!(
        again,
        ClientError::Api(ApiError {
            code: ErrorCode::Conflict,
            ..
        })
    ));

    server.stop().await.unwrap();
}

#[tokio::test]
async fn unlock_grants_roundtrip() {
    let backend = FakeBackend::new();
    let now = TimeMs(1_700_000_000_000);
    backend.set_now(Some(now));
    let added = backend
        .add_from_template(Template::AskSomeone(AskSomeone {
            target: Target::Any(vec![Matcher::Service("youtube".into())]),
            approver: killjoy_model::Approver::Client {
                client: killjoy_model::ClientId::new_unchecked(testing::DEVICE),
            },
            condition: Some("Show finished draft".into()),
            opens_minutes: 20,
            cap: Some(WayCap {
                count: 2,
                per: WayPer::Day,
            }),
            action: vec![Action::Block { close: true }],
            terms: Terms {
                name: Some("Draft gate".into()),
                ..Default::default()
            },
        }))
        .await
        .unwrap();
    // Wire the approval way_through onto FakeBackend's rule state.
    backend.insert_rule(added.rule.clone(), now, |s| {
        s.way_through = Some(WayState {
            way: WayThrough {
                how: WayHow::Approval {
                    approver: killjoy_model::Approver::Client {
                        client: killjoy_model::ClientId::new_unchecked(testing::DEVICE),
                    },
                    condition: Some("Show finished draft".into()),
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

    let server = Server::start(backend).await;
    let client = Client::new(&server.socket);

    let req = client
        .request_unlock(
            &added.rule.id,
            &RequestUnlock {
                note: Some("Draft is ready".into()),
                expires_in_ms: Some(1_800_000),
            },
        )
        .await
        .unwrap();
    assert_eq!(req.expires_at, now.plus(1_800_000));
    assert!(req.way.open_request.is_some());

    let list = client
        .unlock_requests(&UnlockRequestsQuery {
            status: Some(UnlockRequestStatus::Open),
            for_me: true,
            rule: Some(added.rule.id.clone()),
        })
        .await
        .unwrap();
    assert_eq!(list.requests.len(), 1);
    assert_eq!(list.requests[0].event, req.event);
    assert!(list.requests[0].can_answer);
    assert_eq!(
        list.requests[0].condition.as_deref(),
        Some("Show finished draft")
    );

    let ans = client
        .answer_unlock_request(
            &req.event,
            &AnswerUnlock {
                decision: killjoy_model::UnlockDecision::Grant,
                note: Some("Looks good".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(ans.request, req.event);
    assert_eq!(ans.decision, killjoy_model::UnlockDecision::Grant);
    assert_eq!(ans.lifted_until, Some(now.plus(20 * TimeMs::MINUTE)));

    let open = client
        .unlock_requests(&UnlockRequestsQuery {
            status: Some(UnlockRequestStatus::Open),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(open.requests.is_empty());

    server.stop().await.unwrap();
}

#[tokio::test]
async fn places_and_context_roundtrip() {
    let backend = FakeBackend::new();
    let server = Server::start(backend).await;
    let client = Client::new(&server.socket);

    assert!(client.places().await.unwrap().places.is_empty());

    let added = client
        .change_place(&killjoy_model::Place {
            op: killjoy_model::MappingOp::Add,
            name: "Office".into(),
            zone: killjoy_model::PlaceZone::Circle {
                lat: -33.8688,
                lon: 151.2093,
                radius_m: 150.0,
            },
        })
        .await
        .unwrap();
    assert!(!added.event.as_str().is_empty());

    let list = client.places().await.unwrap();
    assert_eq!(list.places.len(), 1);
    assert_eq!(list.places[0].name, "Office");
    assert_eq!(list.places[0].zones.len(), 1);

    let ctx = client.context().await.unwrap();
    assert!(!ctx.needs_location);

    server.stop().await.unwrap();
}
