use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::sync::{
    atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering},
    Arc, Mutex,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::{
    body::Bytes,
    extract::{
        ws::{Message as WsMessage, WebSocket, WebSocketUpgrade},
        Path, Query, State,
    },
    http::{HeaderMap, Method, StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::{get, post, put},
    Json, Router,
};
use killjoy_crypto::{strip_auth_query, verify_request, Identity, RequestAuth, SignPublicKey};
use killjoy_model::{AccountId, ClientId, Envelope, EventId, Signer, StreamId, TimeMs};
use killjoy_sync::{
    FetchEventsParams, RelayClient, RelayErrorCode, SubscribeConfig, SubscribeMessage, SyncError,
    HEADER_CLIENT, HEADER_SIGNATURE, HEADER_TIME,
};
use serde::{Deserialize, Serialize};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, Notify};

// --- Real Ed25519 test signer ---

fn test_identity(seed: u8) -> Arc<Identity> {
    Arc::new(Identity::from_seeds(&[seed; 32], &[seed; 32]))
}

/// A signer that produces a corrupted signature to test rejection.
struct BadSignatureSigner {
    client: ClientId,
}

impl Signer for BadSignatureSigner {
    fn client(&self) -> &ClientId {
        &self.client
    }

    fn sign(&self, _message: &[u8]) -> Vec<u8> {
        vec![0u8; 64]
    }
}

fn now_ms() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap()
}

// --- In-process mock relay ---

#[derive(Default)]
struct AccountData {
    roots: Vec<String>,
    created_at: TimeMs,
    grants: Vec<(String, TimeMs)>,
    revocations: Vec<(String, TimeMs)>,
    stream_keys: HashMap<(StreamId, u32), String>,
    wrapped_keys: HashMap<(StreamId, u32, ClientId), String>,
    events: Vec<Envelope>,
    event_seqs: HashMap<EventId, (u64, TimeMs)>,
    next_seq: u64,
}

struct MockRelayState {
    keys: Mutex<HashMap<ClientId, SignPublicKey>>,
    forbidden_clients: Mutex<HashSet<ClientId>>,
    accounts: Mutex<HashMap<AccountId, AccountData>>,
    pairing_requests: Mutex<HashMap<String, String>>,
    pairing_responses: Mutex<HashMap<String, String>>,
    signup_token: Mutex<Option<String>>,
    rate_limit_next: AtomicBool,
    retry_after_secs: AtomicU64,
    quota_exceeded_next: AtomicBool,
    clock_offset_ms: AtomicI64,
    /// Added to the `received` stamped on appended events, to play a relay
    /// that lies about when it received them.
    stamp_offset_ms: AtomicI64,
    time_delay_ms: AtomicU64,
    pings_received: AtomicU32,
    subscribe_afters: Mutex<Vec<u64>>,
    disconnect_ws: Arc<Notify>,
    live_tx: broadcast::Sender<(AccountId, Envelope)>,
}

impl MockRelayState {
    fn new() -> Arc<Self> {
        let (live_tx, _) = broadcast::channel(64);
        Arc::new(Self {
            keys: Mutex::new(HashMap::new()),
            forbidden_clients: Mutex::new(HashSet::new()),
            accounts: Mutex::new(HashMap::new()),
            pairing_requests: Mutex::new(HashMap::new()),
            pairing_responses: Mutex::new(HashMap::new()),
            signup_token: Mutex::new(None),
            rate_limit_next: AtomicBool::new(false),
            retry_after_secs: AtomicU64::new(0),
            quota_exceeded_next: AtomicBool::new(false),
            clock_offset_ms: AtomicI64::new(0),
            stamp_offset_ms: AtomicI64::new(0),
            time_delay_ms: AtomicU64::new(0),
            pings_received: AtomicU32::new(0),
            subscribe_afters: Mutex::new(Vec::new()),
            disconnect_ws: Arc::new(Notify::new()),
            live_tx,
        })
    }

    fn register_client(&self, signer: &Identity) {
        self.keys
            .lock()
            .unwrap()
            .insert(signer.client_id().clone(), *signer.sign_key());
    }

    fn relay_now(&self) -> TimeMs {
        TimeMs(now_ms() + self.clock_offset_ms.load(Ordering::Relaxed))
    }

    fn verify_request_auth(
        &self,
        auth: &RequestAuth,
        method: &str,
        path_and_query: &str,
        body: &[u8],
    ) -> Result<ClientId, (StatusCode, &'static str, String)> {
        if self.rate_limit_next.swap(false, Ordering::SeqCst) {
            return Err((
                StatusCode::TOO_MANY_REQUESTS,
                "rate_limited",
                "slow down".into(),
            ));
        }
        if self.quota_exceeded_next.swap(false, Ordering::SeqCst) {
            return Err((
                StatusCode::INSUFFICIENT_STORAGE,
                "quota_exceeded",
                "account storage quota exceeded".into(),
            ));
        }

        let verifying_key = self
            .keys
            .lock()
            .unwrap()
            .get(&auth.client)
            .copied()
            .ok_or_else(|| {
                (
                    StatusCode::UNAUTHORIZED,
                    "unauthenticated",
                    "unknown client".into(),
                )
            })?;

        verify_request(
            auth,
            &verifying_key,
            method,
            path_and_query,
            body,
            TimeMs(now_ms()),
        )
        .map_err(|err| (StatusCode::UNAUTHORIZED, "unauthenticated", err.to_string()))?;

        if self
            .forbidden_clients
            .lock()
            .unwrap()
            .contains(&auth.client)
        {
            return Err((
                StatusCode::FORBIDDEN,
                "forbidden",
                "client is forbidden".into(),
            ));
        }

        Ok(auth.client.clone())
    }

    fn verify_headers(
        &self,
        headers: &HeaderMap,
        method: &Method,
        uri: &Uri,
        body: &[u8],
    ) -> Result<ClientId, Response> {
        let get_hdr = |name: &str| {
            headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .ok_or_else(|| {
                    relay_err(
                        StatusCode::UNAUTHORIZED,
                        "unauthenticated",
                        format!("missing {name}"),
                    )
                })
        };
        let client_str = get_hdr(HEADER_CLIENT)?;
        let time_str = get_hdr(HEADER_TIME)?;
        let sig_str = get_hdr(HEADER_SIGNATURE)?;
        let client = ClientId::parse(client_str)
            .map_err(|_| relay_err(StatusCode::UNAUTHORIZED, "unauthenticated", "bad client id"))?;
        let time = time_str.parse::<i64>().map(TimeMs).map_err(|_| {
            relay_err(
                StatusCode::UNAUTHORIZED,
                "unauthenticated",
                "bad time header",
            )
        })?;
        let auth = RequestAuth {
            client,
            time,
            signature: sig_str.to_owned(),
        };
        let target = uri
            .path_and_query()
            .map(|pq| pq.as_str())
            .unwrap_or_else(|| uri.path());
        self.verify_request_auth(&auth, method.as_str(), target, body)
            .map_err(|(status, code, msg)| self.relay_err_response(status, code, msg))
    }

    fn relay_err_response(
        &self,
        status: StatusCode,
        code: &str,
        message: impl Into<String>,
    ) -> Response {
        let mut resp = relay_err(status, code, message);
        if status == StatusCode::TOO_MANY_REQUESTS {
            let secs = self.retry_after_secs.load(Ordering::SeqCst);
            if secs > 0 {
                if let Ok(val) = axum::http::HeaderValue::from_str(&secs.to_string()) {
                    resp.headers_mut()
                        .insert(axum::http::header::RETRY_AFTER, val);
                }
            }
        }
        resp
    }
}

fn relay_err(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    let body = serde_json::json!({
        "error": {
            "code": code,
            "message": message.into(),
        }
    });
    (status, Json(body)).into_response()
}

async fn start_mock_relay(state: Arc<MockRelayState>) -> String {
    let app = Router::new()
        .route("/v1/time", get(handle_time))
        .route("/v1/accounts", post(handle_create_account))
        .route("/v1/accounts/{a}", get(handle_get_account))
        .route(
            "/v1/accounts/{a}/grants",
            post(handle_register_grant).get(handle_get_grants),
        )
        .route(
            "/v1/accounts/{a}/revocations",
            post(handle_register_revocation),
        )
        .route(
            "/v1/accounts/{a}/streams/{s}/keys/{epoch}",
            put(handle_put_stream_key),
        )
        .route("/v1/accounts/{a}/streams", get(handle_list_streams))
        .route(
            "/v1/accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}",
            put(handle_put_wrapped_key).get(handle_get_wrapped_key),
        )
        .route(
            "/v1/accounts/{a}/events",
            post(handle_append_events).get(handle_fetch_events),
        )
        .route("/v1/accounts/{a}/subscribe", get(handle_subscribe))
        .route(
            "/v1/pairings/{id}/request",
            put(handle_put_pairing_request).get(handle_get_pairing_request),
        )
        .route(
            "/v1/pairings/{id}/response",
            put(handle_put_pairing_response).get(handle_get_pairing_response),
        )
        .with_state(state);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    format!("http://{addr}")
}

async fn handle_time(State(state): State<Arc<MockRelayState>>, headers: HeaderMap) -> Response {
    assert!(headers.get(HEADER_CLIENT).is_none());
    assert!(headers.get(HEADER_SIGNATURE).is_none());
    let delay = state.time_delay_ms.load(Ordering::Relaxed);
    if delay > 0 {
        tokio::time::sleep(Duration::from_millis(delay)).await;
    }
    Json(serde_json::json!({ "now": state.relay_now() })).into_response()
}

async fn handle_create_account(
    State(state): State<Arc<MockRelayState>>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let client = match state.verify_headers(&headers, &Method::POST, &uri, &body) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    #[derive(Deserialize)]
    struct Req {
        account: AccountId,
        root_grant: String,
        signup_token: Option<String>,
        signup_ticket: Option<String>,
    }
    let req: Req = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return relay_err(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
    };
    if let Some(expected) = state.signup_token.lock().unwrap().as_deref() {
        let ok_token = req.signup_token.as_deref() == Some(expected);
        let ok_ticket = req.signup_ticket.as_deref() == Some(expected);
        if !ok_token && !ok_ticket {
            return relay_err(StatusCode::FORBIDDEN, "forbidden", "bad signup token");
        }
    }
    let mut accounts = state.accounts.lock().unwrap();
    if accounts.contains_key(&req.account) {
        return relay_err(StatusCode::CONFLICT, "conflict", "account already exists");
    }
    let root_pk = state.keys.lock().unwrap()[&client].to_b64();
    let created_at = state.relay_now();
    let mut data = AccountData {
        roots: vec![root_pk],
        created_at,
        ..AccountData::default()
    };
    data.grants.push((req.root_grant, created_at));
    accounts.insert(req.account, data);
    StatusCode::CREATED.into_response()
}

async fn handle_get_account(
    State(state): State<Arc<MockRelayState>>,
    Path(account): Path<AccountId>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(resp) = state.verify_headers(&headers, &Method::GET, &uri, b"") {
        return resp;
    }
    let accounts = state.accounts.lock().unwrap();
    let Some(data) = accounts.get(&account) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
    };
    Json(serde_json::json!({
        "account": account,
        "roots": data.roots,
        "created_at": data.created_at,
    }))
    .into_response()
}

async fn handle_register_grant(
    State(state): State<Arc<MockRelayState>>,
    Path(account): Path<AccountId>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.verify_headers(&headers, &Method::POST, &uri, &body) {
        return resp;
    }
    #[derive(Deserialize)]
    struct Req {
        grant: String,
    }
    let req: Req = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return relay_err(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
    };
    let mut accounts = state.accounts.lock().unwrap();
    let Some(data) = accounts.get_mut(&account) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
    };
    data.grants.push((req.grant, state.relay_now()));
    StatusCode::CREATED.into_response()
}

async fn handle_get_grants(
    State(state): State<Arc<MockRelayState>>,
    Path(account): Path<AccountId>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(resp) = state.verify_headers(&headers, &Method::GET, &uri, b"") {
        return resp;
    }
    let accounts = state.accounts.lock().unwrap();
    let Some(data) = accounts.get(&account) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
    };
    let grants: Vec<_> = data
        .grants
        .iter()
        .map(|(g, t)| serde_json::json!({ "grant": g, "registered_at": t }))
        .collect();
    let revocations: Vec<_> = data
        .revocations
        .iter()
        .map(|(r, t)| serde_json::json!({ "revocation": r, "registered_at": t }))
        .collect();
    Json(serde_json::json!({
        "grants": grants,
        "revocations": revocations,
    }))
    .into_response()
}

async fn handle_register_revocation(
    State(state): State<Arc<MockRelayState>>,
    Path(account): Path<AccountId>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.verify_headers(&headers, &Method::POST, &uri, &body) {
        return resp;
    }
    #[derive(Deserialize)]
    struct Req {
        revocation: String,
    }
    let req: Req = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return relay_err(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
    };
    let mut accounts = state.accounts.lock().unwrap();
    let Some(data) = accounts.get_mut(&account) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
    };
    data.revocations.push((req.revocation, state.relay_now()));
    StatusCode::CREATED.into_response()
}

async fn handle_put_stream_key(
    State(state): State<Arc<MockRelayState>>,
    Path((account, stream, epoch)): Path<(AccountId, StreamId, u32)>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.verify_headers(&headers, &Method::PUT, &uri, &body) {
        return resp;
    }
    #[derive(Deserialize)]
    struct Req {
        record: String,
    }
    let req: Req = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return relay_err(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
    };
    let mut accounts = state.accounts.lock().unwrap();
    let Some(data) = accounts.get_mut(&account) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
    };
    data.stream_keys.insert((stream, epoch), req.record);
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_list_streams(
    State(state): State<Arc<MockRelayState>>,
    Path(account): Path<AccountId>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(resp) = state.verify_headers(&headers, &Method::GET, &uri, b"") {
        return resp;
    }
    let accounts = state.accounts.lock().unwrap();
    let Some(data) = accounts.get(&account) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
    };
    let mut streams: Vec<_> = data
        .stream_keys
        .iter()
        .map(|((stream, epoch), record)| {
            serde_json::json!({
                "stream": stream,
                "epoch": epoch,
                "record": record,
            })
        })
        .collect();
    streams.sort_by(|a, b| a["stream"].as_str().cmp(&b["stream"].as_str()));
    Json(serde_json::json!({ "streams": streams })).into_response()
}

async fn handle_put_wrapped_key(
    State(state): State<Arc<MockRelayState>>,
    Path((account, stream, epoch, client)): Path<(AccountId, StreamId, u32, ClientId)>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    if let Err(resp) = state.verify_headers(&headers, &Method::PUT, &uri, &body) {
        return resp;
    }
    #[derive(Deserialize)]
    struct Req {
        wrapped: String,
    }
    let req: Req = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return relay_err(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
    };
    let mut accounts = state.accounts.lock().unwrap();
    let Some(data) = accounts.get_mut(&account) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
    };
    data.wrapped_keys
        .insert((stream, epoch, client), req.wrapped);
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_get_wrapped_key(
    State(state): State<Arc<MockRelayState>>,
    Path((account, stream, epoch, client)): Path<(AccountId, StreamId, u32, ClientId)>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(resp) = state.verify_headers(&headers, &Method::GET, &uri, b"") {
        return resp;
    }
    let accounts = state.accounts.lock().unwrap();
    let Some(data) = accounts.get(&account) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
    };
    let Some(wrapped) = data.wrapped_keys.get(&(stream, epoch, client)) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "wrapped key not found");
    };
    Json(serde_json::json!({ "wrapped": wrapped })).into_response()
}

async fn handle_append_events(
    State(state): State<Arc<MockRelayState>>,
    Path(account): Path<AccountId>,
    headers: HeaderMap,
    uri: Uri,
    body: Bytes,
) -> Response {
    let auth_client = match state.verify_headers(&headers, &Method::POST, &uri, &body) {
        Ok(c) => c,
        Err(resp) => return resp,
    };
    #[derive(Deserialize)]
    struct Req {
        events: Vec<Envelope>,
    }
    let req: Req = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(e) => return relay_err(StatusCode::BAD_REQUEST, "bad_request", e.to_string()),
    };
    if req.events.len() > 256 {
        return relay_err(
            StatusCode::PAYLOAD_TOO_LARGE,
            "too_large",
            "at most 256 events per batch",
        );
    }

    let mut accepted = Vec::new();
    let mut rejected = Vec::new();
    let mut to_broadcast = Vec::new();

    {
        let mut accounts = state.accounts.lock().unwrap();
        let Some(data) = accounts.get_mut(&account) else {
            return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
        };

        for mut env in req.events {
            if env.sender != auth_client {
                rejected.push(serde_json::json!({
                    "id": env.id,
                    "code": "forbidden",
                }));
                continue;
            }
            if let Some(&(seq, received)) = data.event_seqs.get(&env.id) {
                accepted.push(serde_json::json!({
                    "id": env.id,
                    "seq": seq,
                    "received": received,
                }));
                continue;
            }
            data.next_seq += 1;
            let seq = data.next_seq;
            let received = state
                .relay_now()
                .plus(state.stamp_offset_ms.load(Ordering::Relaxed));
            env.seq = Some(seq);
            env.received = Some(received);
            data.event_seqs.insert(env.id.clone(), (seq, received));
            data.events.push(env.clone());
            to_broadcast.push(env.clone());
            accepted.push(serde_json::json!({
                "id": env.id,
                "seq": seq,
                "received": received,
            }));
        }
    }

    for env in to_broadcast {
        let _ = state.live_tx.send((account.clone(), env));
    }

    Json(serde_json::json!({
        "accepted": accepted,
        "rejected": rejected,
    }))
    .into_response()
}

async fn handle_fetch_events(
    State(state): State<Arc<MockRelayState>>,
    Path(account): Path<AccountId>,
    headers: HeaderMap,
    uri: Uri,
) -> Response {
    if let Err(resp) = state.verify_headers(&headers, &Method::GET, &uri, b"") {
        return resp;
    }

    let mut after: u64 = 0;
    let mut limit: usize = 1000;
    let mut streams: Vec<StreamId> = Vec::new();

    if let Some(q) = uri.query() {
        for (k, v) in url::form_urlencoded::parse(q.as_bytes()) {
            match k.as_ref() {
                "after" => {
                    after = match v.parse() {
                        Ok(n) => n,
                        Err(_) => {
                            return relay_err(
                                StatusCode::BAD_REQUEST,
                                "bad_request",
                                "invalid after",
                            );
                        }
                    };
                }
                "limit" => {
                    let parsed: usize = match v.parse::<usize>() {
                        Ok(n) if n >= 1 => n.min(1000),
                        _ => {
                            return relay_err(
                                StatusCode::BAD_REQUEST,
                                "bad_request",
                                "limit must be at least 1",
                            );
                        }
                    };
                    limit = parsed;
                }
                "stream" => {
                    let s = match StreamId::parse(v.as_ref()) {
                        Ok(s) => s,
                        Err(_) => {
                            return relay_err(
                                StatusCode::BAD_REQUEST,
                                "bad_request",
                                "invalid stream id",
                            );
                        }
                    };
                    streams.push(s);
                }
                _ => {}
            }
        }
    }

    let accounts = state.accounts.lock().unwrap();
    let Some(data) = accounts.get(&account) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
    };

    let mut matched: Vec<Envelope> = data
        .events
        .iter()
        .filter(|e| e.seq.unwrap_or(0) > after)
        .filter(|e| streams.is_empty() || streams.contains(&e.stream))
        .cloned()
        .collect();
    matched.sort_by_key(|e| e.seq.unwrap_or(0));

    let more = matched.len() > limit;
    matched.truncate(limit);
    let next = matched.last().and_then(|e| e.seq).unwrap_or(after);

    Json(serde_json::json!({
        "events": matched,
        "next": next,
        "more": more,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct SubscribeQuery {
    #[serde(default)]
    after: u64,
}

async fn handle_subscribe(
    State(state): State<Arc<MockRelayState>>,
    Path(account): Path<AccountId>,
    Query(query): Query<SubscribeQuery>,
    uri: Uri,
    ws: WebSocketUpgrade,
) -> Response {
    let target = uri
        .path_and_query()
        .map(|pq| pq.as_str())
        .unwrap_or_else(|| uri.path());
    let (signed_target, auth) = match strip_auth_query(target) {
        Ok(parts) => parts,
        Err(err) => return relay_err(StatusCode::UNAUTHORIZED, "unauthenticated", err.to_string()),
    };

    if let Err((status, code, msg)) = state.verify_request_auth(&auth, "GET", &signed_target, b"") {
        return state.relay_err_response(status, code, msg);
    }

    let (head, backlog) = {
        let accounts = state.accounts.lock().unwrap();
        let Some(data) = accounts.get(&account) else {
            return relay_err(StatusCode::NOT_FOUND, "not_found", "unknown account");
        };
        let backlog: Vec<Envelope> = data
            .events
            .iter()
            .filter(|e| e.seq.unwrap_or(0) > query.after)
            .cloned()
            .collect();
        (data.next_seq, backlog)
    };

    state.subscribe_afters.lock().unwrap().push(query.after);
    let live_rx = state.live_tx.subscribe();
    let disconnect_notify = Arc::clone(&state.disconnect_ws);

    ws.on_upgrade(move |socket| {
        run_ws_session(
            socket,
            state,
            account,
            head,
            backlog,
            live_rx,
            disconnect_notify,
        )
    })
}

async fn run_ws_session(
    mut socket: WebSocket,
    state: Arc<MockRelayState>,
    account: AccountId,
    head: u64,
    backlog: Vec<Envelope>,
    mut live_rx: broadcast::Receiver<(AccountId, Envelope)>,
    disconnect_notify: Arc<Notify>,
) {
    let hello = serde_json::json!({
        "t": "hello",
        "now": state.relay_now(),
        "head": head,
    });
    if socket
        .send(WsMessage::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }

    let mut sent_up_to = 0u64;
    if !backlog.is_empty() {
        sent_up_to = backlog.iter().filter_map(|e| e.seq).max().unwrap_or(0);
        let msg = serde_json::json!({
            "t": "events",
            "events": backlog,
        });
        if socket
            .send(WsMessage::Text(msg.to_string().into()))
            .await
            .is_err()
        {
            return;
        }
    }

    loop {
        tokio::select! {
            _ = disconnect_notify.notified() => {
                let _ = socket.send(WsMessage::Close(None)).await;
                break;
            }
            live = live_rx.recv() => {
                if let Ok((acc, env)) = live {
                    if acc == account && env.seq.unwrap_or(0) > sent_up_to {
                        sent_up_to = env.seq.unwrap_or(sent_up_to);
                        let msg = serde_json::json!({
                            "t": "events",
                            "events": [env],
                        });
                        if socket.send(WsMessage::Text(msg.to_string().into())).await.is_err() {
                            break;
                        }
                    }
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(WsMessage::Text(text))) => {
                        if let Ok(val) = serde_json::from_str::<serde_json::Value>(text.as_str()) {
                            if val.get("t").and_then(|v| v.as_str()) == Some("ping") {
                                state.pings_received.fetch_add(1, Ordering::SeqCst);
                                let pong = serde_json::json!({
                                    "t": "pong",
                                    "now": state.relay_now(),
                                });
                                if socket.send(WsMessage::Text(pong.to_string().into())).await.is_err() {
                                    break;
                                }
                            }
                        }
                    }
                    Some(Ok(WsMessage::Close(_))) | None | Some(Err(_)) => break,
                    _ => {}
                }
            }
        }
    }
}

#[derive(Deserialize, Serialize)]
struct PairingBoxWire {
    #[serde(rename = "box")]
    data: String,
}

async fn handle_put_pairing_request(
    State(state): State<Arc<MockRelayState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<PairingBoxWire>,
) -> Response {
    assert!(headers.get(HEADER_CLIENT).is_none());
    assert!(headers.get(HEADER_SIGNATURE).is_none());
    let mut map = state.pairing_requests.lock().unwrap();
    if map.contains_key(&id) {
        return relay_err(StatusCode::CONFLICT, "conflict", "already written");
    }
    map.insert(id, body.data);
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_get_pairing_request(
    State(state): State<Arc<MockRelayState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    assert!(headers.get(HEADER_CLIENT).is_none());
    let map = state.pairing_requests.lock().unwrap();
    let Some(data) = map.get(&id) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "no pairing request");
    };
    Json(PairingBoxWire { data: data.clone() }).into_response()
}

async fn handle_put_pairing_response(
    State(state): State<Arc<MockRelayState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(body): Json<PairingBoxWire>,
) -> Response {
    assert!(headers.get(HEADER_CLIENT).is_none());
    let mut map = state.pairing_responses.lock().unwrap();
    if map.contains_key(&id) {
        return relay_err(StatusCode::CONFLICT, "conflict", "already written");
    }
    map.insert(id, body.data);
    StatusCode::NO_CONTENT.into_response()
}

async fn handle_get_pairing_response(
    State(state): State<Arc<MockRelayState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    assert!(headers.get(HEADER_CLIENT).is_none());
    let map = state.pairing_responses.lock().unwrap();
    let Some(data) = map.get(&id) else {
        return relay_err(StatusCode::NOT_FOUND, "not_found", "no pairing response");
    };
    Json(PairingBoxWire { data: data.clone() }).into_response()
}

// --- Test helpers ---

fn make_account() -> AccountId {
    AccountId::parse("a_abcdefghijklmnopqrstuvwxyz").unwrap()
}

fn make_stream(ch: char) -> StreamId {
    let tail: String = std::iter::repeat_n(ch, 26).collect();
    StreamId::parse(format!("s_{tail}")).unwrap()
}

fn make_event_id(n: u32) -> EventId {
    EventId::parse(format!("01JEF3K8Q2000000000000{n:04}")).unwrap()
}

fn make_envelope(id: EventId, stream: &StreamId, sender: &ClientId) -> Envelope {
    Envelope {
        id,
        stream: stream.clone(),
        sender: sender.clone(),
        epoch: 1,
        slot: None,
        body: "ZW5jcnlwdGVk".into(),
        sig: "c2ln".into(),
        seq: None,
        received: None,
    }
}

// --- Integration tests ---

#[tokio::test]
async fn all_http_endpoints_round_trip_with_real_signatures() {
    let state = MockRelayState::new();
    let signer = test_identity(1);
    let other_signer = test_identity(2);
    state.register_client(&signer);
    state.register_client(&other_signer);
    *state.signup_token.lock().unwrap() = Some("secret-signup".into());

    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer.clone()).unwrap();
    let account = make_account();
    let s1 = make_stream('a');
    let s2 = make_stream('b');

    // GET /v1/time
    let time_resp = client.get_time().await.unwrap();
    assert!((time_resp.now.0 - now_ms()).abs() < 5_000);

    // POST /v1/accounts + GET /v1/accounts/{a}
    client
        .create_account(&account, "root_grant.sig", Some("secret-signup"))
        .await
        .unwrap();
    let acc = client.get_account(&account).await.unwrap();
    assert_eq!(acc.account, account);
    assert_eq!(acc.roots, vec![signer.sign_key().to_b64()]);

    // Grants & revocations
    client
        .register_grant(&account, "second_grant.sig")
        .await
        .unwrap();
    client
        .register_revocation(&account, "revoke_1.sig")
        .await
        .unwrap();
    let grants = client.get_grants(&account).await.unwrap();
    assert_eq!(grants.grants.len(), 2);
    assert_eq!(grants.grants[1].grant, "second_grant.sig");
    assert_eq!(grants.revocations.len(), 1);
    assert_eq!(grants.revocations[0].revocation, "revoke_1.sig");

    // Stream keys & wrapped keys
    client
        .put_stream_key(&account, &s1, 1, "sk_s1_e1.sig")
        .await
        .unwrap();
    client
        .put_stream_key(&account, &s2, 2, "sk_s2_e2.sig")
        .await
        .unwrap();
    let streams = client.list_streams(&account).await.unwrap();
    assert_eq!(streams.streams.len(), 2);
    assert_eq!(streams.streams[0].stream, s1);
    assert_eq!(streams.streams[0].epoch, 1);
    assert_eq!(streams.streams[0].record, "sk_s1_e1.sig");

    client
        .put_wrapped_key(&account, &s1, 1, other_signer.client_id(), "wrapped_b64")
        .await
        .unwrap();
    let wrapped = client
        .get_wrapped_key(&account, &s1, 1, other_signer.client_id())
        .await
        .unwrap();
    assert_eq!(wrapped.wrapped, "wrapped_b64");

    // Append events: 2 valid + 1 wrong sender (rejected) + duplicate id check
    let e1 = make_envelope(make_event_id(1), &s1, signer.client_id());
    let e2 = make_envelope(make_event_id(2), &s2, signer.client_id());
    let e_bad = make_envelope(make_event_id(3), &s1, other_signer.client_id());
    let append = client
        .append_events(&account, &[e1.clone(), e2.clone(), e_bad])
        .await
        .unwrap();
    assert_eq!(append.accepted.len(), 2);
    assert_eq!(append.accepted[0].id, e1.id);
    assert_eq!(append.accepted[0].seq, 1);
    assert_eq!(append.accepted[1].seq, 2);
    assert_eq!(append.rejected.len(), 1);
    assert_eq!(append.rejected[0].id, make_event_id(3));
    assert_eq!(append.rejected[0].code, "forbidden");

    // Re-appending e1 returns original seq 1.
    let dup = client
        .append_events(&account, std::slice::from_ref(&e1))
        .await
        .unwrap();
    assert_eq!(dup.accepted[0].seq, 1);

    // Fetch events: pagination & repeated stream filter
    let page1 = client
        .fetch_events(
            &account,
            &FetchEventsParams {
                after: 0,
                limit: Some(1),
                streams: vec![],
            },
        )
        .await
        .unwrap();
    assert_eq!(page1.events.len(), 1);
    assert_eq!(page1.events[0].id, e1.id);
    assert_eq!(page1.next, 1);
    assert!(page1.more);

    let filtered = client
        .fetch_events(
            &account,
            &FetchEventsParams {
                after: 0,
                limit: Some(10),
                streams: vec![s1.clone(), s2.clone()],
            },
        )
        .await
        .unwrap();
    assert_eq!(filtered.events.len(), 2);
    assert!(!filtered.more);

    let only_s2 = client
        .fetch_events(
            &account,
            &FetchEventsParams {
                after: 0,
                limit: None,
                streams: vec![s2.clone()],
            },
        )
        .await
        .unwrap();
    assert_eq!(only_s2.events.len(), 1);
    assert_eq!(only_s2.events[0].stream, s2);

    // Pairing mailbox (unauthenticated)
    client
        .put_pairing_request("pair1234567890ab", "req_box_b64")
        .await
        .unwrap();
    let req_box = client
        .get_pairing_request("pair1234567890ab")
        .await
        .unwrap();
    assert_eq!(req_box.data, "req_box_b64");

    client
        .put_pairing_response("pair1234567890ab", "resp_box_b64")
        .await
        .unwrap();
    let resp_box = client
        .get_pairing_response("pair1234567890ab")
        .await
        .unwrap();
    assert_eq!(resp_box.data, "resp_box_b64");
}

#[tokio::test]
async fn relay_error_codes_and_transport_errors() {
    let state = MockRelayState::new();
    let signer = test_identity(3);
    state.register_client(&signer);
    *state.signup_token.lock().unwrap() = Some("good-token".into());

    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer.clone()).unwrap();
    let account = make_account();
    let s1 = make_stream('a');

    // Unauthenticated (bad signature)
    let bad_client = RelayClient::new(
        &base_url,
        Arc::new(BadSignatureSigner {
            client: signer.client_id().clone(),
        }),
    )
    .unwrap();
    let err = bad_client.get_account(&account).await.unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::Unauthenticated));
    assert!(!err.is_retryable());

    // Forbidden (wrong signup token)
    let err = client
        .create_account(&account, "rg.sig", Some("wrong"))
        .await
        .unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::Forbidden));
    assert!(!err.is_retryable());

    // NotFound
    let err = client.get_account(&account).await.unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::NotFound));
    assert!(!err.is_retryable());

    // Create account, then Conflict on duplicate
    client
        .create_account(&account, "rg.sig", Some("good-token"))
        .await
        .unwrap();
    let err = client
        .create_account(&account, "rg.sig", Some("good-token"))
        .await
        .unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::Conflict));
    assert!(!err.is_retryable());

    // TooLarge (>256 events)
    let big_batch: Vec<Envelope> = (0..257)
        .map(|i| make_envelope(make_event_id(i), &s1, signer.client_id()))
        .collect();
    let err = client
        .append_events(&account, &big_batch)
        .await
        .unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::TooLarge));
    assert!(!err.is_retryable());

    // BadRequest (limit = 0)
    let err = client
        .fetch_events(
            &account,
            &FetchEventsParams {
                after: 0,
                limit: Some(0),
                streams: vec![],
            },
        )
        .await
        .unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::BadRequest));
    assert!(!err.is_retryable());

    // RateLimited (retryable!) with Retry-After header
    state.retry_after_secs.store(7, Ordering::SeqCst);
    state.rate_limit_next.store(true, Ordering::SeqCst);
    let err = client.get_account(&account).await.unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::RateLimited));
    assert_eq!(err.retry_after(), Some(Duration::from_secs(7)));
    assert!(err.is_retryable());
    state.retry_after_secs.store(0, Ordering::SeqCst);

    // QuotaExceeded (HTTP 507, non-retryable structured error)
    state.quota_exceeded_next.store(true, Ordering::SeqCst);
    let err = client.get_account(&account).await.unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::QuotaExceeded));
    assert!(!err.is_retryable());

    // Transport error (unreachable port, retryable!)
    let dead_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener);
    let dead_client = RelayClient::new(&format!("http://{dead_addr}"), signer).unwrap();
    let err = dead_client.get_time().await.unwrap_err();
    assert!(matches!(err, SyncError::Transport(_)));
    assert!(err.is_retryable());
}

#[tokio::test]
async fn clock_offset_estimation_accounts_for_rtt() {
    let state = MockRelayState::new();
    state.clock_offset_ms.store(5_000, Ordering::Relaxed);
    state.time_delay_ms.store(40, Ordering::Relaxed);

    let signer = test_identity(4);
    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer).unwrap();

    let est = client.estimate_clock_offset().await.unwrap();
    assert!(est.rtt_ms >= 35, "expected rtt >= 35ms, got {}", est.rtt_ms);
    assert!(
        (est.offset_ms - 5_000).abs() < 200,
        "expected offset near +5000ms, got {}",
        est.offset_ms
    );
}

#[tokio::test]
async fn subscribe_streams_hello_backlog_live_pings_and_disconnect() {
    let state = MockRelayState::new();
    let signer = test_identity(5);
    state.register_client(&signer);

    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer.clone()).unwrap();
    let account = make_account();
    let s1 = make_stream('a');

    client
        .create_account(&account, "rg.sig", None)
        .await
        .unwrap();
    let e1 = make_envelope(make_event_id(1), &s1, signer.client_id());
    client
        .append_events(&account, std::slice::from_ref(&e1))
        .await
        .unwrap();

    let mut sub = client
        .subscribe(
            &account,
            0,
            SubscribeConfig {
                ping_interval: Duration::from_millis(40),
                ..SubscribeConfig::default()
            },
        )
        .await
        .unwrap();

    // 1. Hello
    let msg = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(msg, SubscribeMessage::Hello { head: 1, .. }));

    // 2. Backlog event
    let msg = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match msg {
        SubscribeMessage::Events(events) => {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].id, e1.id);
            assert_eq!(events[0].seq, Some(1));
        }
        other => panic!("expected events, got {other:?}"),
    }

    // 3. Live event
    let e2 = make_envelope(make_event_id(2), &s1, signer.client_id());
    client
        .append_events(&account, std::slice::from_ref(&e2))
        .await
        .unwrap();
    let msg = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match msg {
        SubscribeMessage::Events(events) => {
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].id, e2.id);
            assert_eq!(events[0].seq, Some(2));
        }
        other => panic!("expected live events, got {other:?}"),
    }

    // 4. Wait long enough for at least one periodic JSON ping.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(
        state.pings_received.load(Ordering::SeqCst) >= 1,
        "expected at least 1 ping"
    );

    // 5. Forced server disconnect surfaces as SyncError::Disconnected.
    state.disconnect_ws.notify_waiters();
    let err = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(matches!(err, SyncError::Disconnected(_)));
    assert!(err.is_retryable());
}

#[tokio::test]
async fn subscribe_resuming_reconnects_and_resumes_from_last_seq() {
    let state = MockRelayState::new();
    let signer = test_identity(6);
    state.register_client(&signer);

    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer.clone()).unwrap();
    let account = make_account();
    let s1 = make_stream('a');

    client
        .create_account(&account, "rg.sig", None)
        .await
        .unwrap();
    let e1 = make_envelope(make_event_id(1), &s1, signer.client_id());
    let e2 = make_envelope(make_event_id(2), &s1, signer.client_id());
    client
        .append_events(&account, &[e1.clone(), e2.clone()])
        .await
        .unwrap();

    let mut sub = client.subscribe_resuming(
        account.clone(),
        0,
        SubscribeConfig {
            ping_interval: Duration::from_secs(10),
            initial_backoff: Duration::from_millis(20),
            max_backoff: Duration::from_millis(100),
            ..SubscribeConfig::default()
        },
    );

    // Initial Hello + backlog (seq 1, 2)
    let first = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(matches!(first, SubscribeMessage::Hello { head: 2, .. }));

    let mut seen_seqs = Vec::new();
    let batch1 = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    if let SubscribeMessage::Events(events) = batch1 {
        seen_seqs.extend(events.into_iter().filter_map(|e| e.seq));
    } else {
        panic!("expected backlog events");
    }
    assert_eq!(seen_seqs, vec![1, 2]);
    assert_eq!(sub.last_seq(), 2);

    // Force disconnect, then append e3 so it must be caught up on resume.
    state.disconnect_ws.notify_waiters();
    let e3 = make_envelope(make_event_id(3), &s1, signer.client_id());
    client.append_events(&account, &[e3]).await.unwrap();

    // Wait for Disconnected notice, reconnected Hello and e3 (seq 3).
    let mut saw_disconnect = false;
    let mut saw_second_hello = false;
    while seen_seqs.len() < 3 {
        let msg = tokio::time::timeout(Duration::from_secs(3), sub.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        match msg {
            SubscribeMessage::Disconnected { .. } => saw_disconnect = true,
            SubscribeMessage::Hello { .. } => saw_second_hello = true,
            SubscribeMessage::Events(events) => {
                seen_seqs.extend(events.into_iter().filter_map(|e| e.seq));
            }
        }
    }
    assert!(
        saw_disconnect,
        "expected Disconnected notice before reconnect"
    );
    assert!(saw_second_hello, "expected a second Hello after reconnect");
    assert_eq!(seen_seqs, vec![1, 2, 3]);
    assert_eq!(sub.last_seq(), 3);

    // Append a live e4 on the resumed connection.
    let e4 = make_envelope(make_event_id(4), &s1, signer.client_id());
    client.append_events(&account, &[e4]).await.unwrap();
    let live = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    match live {
        SubscribeMessage::Events(events) => {
            seen_seqs.extend(events.into_iter().filter_map(|e| e.seq));
        }
        other => panic!("expected live event, got {other:?}"),
    }
    assert_eq!(seen_seqs, vec![1, 2, 3, 4]);
    assert_eq!(sub.last_seq(), 4);

    // Verify the relay received after=0 first, then after=2 on resume.
    let afters = state.subscribe_afters.lock().unwrap().clone();
    assert_eq!(afters, vec![0, 2]);
}

#[tokio::test]
async fn a_relay_that_stamps_an_event_in_the_future_is_refused() {
    let state = MockRelayState::new();
    let signer = test_identity(8);
    state.register_client(&signer);
    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer.clone()).unwrap();
    let account = make_account();
    let s1 = make_stream('a');
    client
        .create_account(&account, "rg.sig", None)
        .await
        .unwrap();

    // A block counts from its `received` time. A relay that answers with a
    // time a year ahead would switch the block off on the device that made it.
    state
        .stamp_offset_ms
        .store(365 * TimeMs::DAY, Ordering::Relaxed);
    let block = make_envelope(make_event_id(1), &s1, signer.client_id());
    let err = client
        .append_events(&account, std::slice::from_ref(&block))
        .await
        .unwrap_err();
    assert!(matches!(err, SyncError::InvalidResponse(_)), "{err:?}");

    // The same stamp is refused when it comes with the event.
    let err = client
        .fetch_events(&account, &FetchEventsParams::default())
        .await
        .unwrap_err();
    assert!(matches!(err, SyncError::InvalidResponse(_)), "{err:?}");
    let mut sub = client
        .subscribe(
            &account,
            0,
            SubscribeConfig {
                ping_interval: Duration::from_secs(10),
                ..SubscribeConfig::default()
            },
        )
        .await
        .unwrap();
    let hello = sub.next().await.unwrap().unwrap();
    assert!(matches!(hello, SubscribeMessage::Hello { .. }));
    let err = sub.next().await.unwrap().unwrap_err();
    assert!(matches!(err, SyncError::InvalidResponse(_)), "{err:?}");

    // A stamp within the skew the relay allows a request is fine.
    state
        .stamp_offset_ms
        .store(TimeMs::MINUTE, Ordering::Relaxed);
    let later = make_envelope(make_event_id(2), &s1, signer.client_id());
    client.append_events(&account, &[later]).await.unwrap();
}

#[tokio::test]
async fn a_relay_that_stamps_events_out_of_order_is_refused() {
    let state = MockRelayState::new();
    let signer = test_identity(9);
    state.register_client(&signer);
    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer.clone()).unwrap();
    let account = make_account();
    let s1 = make_stream('a');
    client
        .create_account(&account, "rg.sig", None)
        .await
        .unwrap();

    // The second event (say an allow) is stamped a day before the first, so
    // that a day's delay would count as already served.
    let first = make_envelope(make_event_id(1), &s1, signer.client_id());
    client.append_events(&account, &[first]).await.unwrap();
    state.stamp_offset_ms.store(-TimeMs::DAY, Ordering::Relaxed);
    let backdated = make_envelope(make_event_id(2), &s1, signer.client_id());
    client.append_events(&account, &[backdated]).await.unwrap();

    let err = client
        .fetch_events(&account, &FetchEventsParams::default())
        .await
        .unwrap_err();
    assert!(matches!(err, SyncError::InvalidResponse(_)), "{err:?}");

    let mut sub = client
        .subscribe(
            &account,
            0,
            SubscribeConfig {
                ping_interval: Duration::from_secs(10),
                ..SubscribeConfig::default()
            },
        )
        .await
        .unwrap();
    let hello = sub.next().await.unwrap().unwrap();
    assert!(matches!(hello, SubscribeMessage::Hello { .. }));
    let err = sub.next().await.unwrap().unwrap_err();
    assert!(matches!(err, SyncError::InvalidResponse(_)), "{err:?}");

    // From after the first event there is nothing to compare the backdated
    // one with on the wire; the store's floor catches that case.
    let page = client
        .fetch_events(
            &account,
            &FetchEventsParams {
                after: 1,
                ..FetchEventsParams::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.events.len(), 1);
}

#[tokio::test]
async fn subscribe_resuming_stops_on_non_retryable_relay_error() {
    let state = MockRelayState::new();
    let signer = test_identity(7);
    state.register_client(&signer);
    state
        .forbidden_clients
        .lock()
        .unwrap()
        .insert(signer.client_id().clone());

    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer).unwrap();
    let account = make_account();

    let mut sub = client.subscribe_resuming(
        account,
        0,
        SubscribeConfig {
            ping_interval: Duration::from_secs(10),
            initial_backoff: Duration::from_millis(10),
            max_backoff: Duration::from_millis(50),
            ..SubscribeConfig::default()
        },
    );

    let err = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::Forbidden));

    // Stream terminates after non-retryable error.
    let end = tokio::time::timeout(Duration::from_secs(2), sub.next())
        .await
        .unwrap();
    assert!(end.is_none());
}

#[tokio::test]
async fn subscribe_resuming_honours_retry_after_on_429() {
    let state = MockRelayState::new();
    let signer = test_identity(8);
    state.register_client(&signer);
    let account = make_account();
    state
        .accounts
        .lock()
        .unwrap()
        .insert(account.clone(), AccountData::default());

    state.retry_after_secs.store(1, Ordering::SeqCst);
    state.rate_limit_next.store(true, Ordering::SeqCst);

    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer).unwrap();

    let started = std::time::Instant::now();
    let mut sub = client.subscribe_resuming(
        account,
        0,
        SubscribeConfig {
            ping_interval: Duration::from_secs(10),
            initial_backoff: Duration::from_millis(10),
            max_backoff: Duration::from_millis(50),
            ..SubscribeConfig::default()
        },
    );

    let mut saw_disconnect = false;
    let msg = loop {
        let msg = tokio::time::timeout(Duration::from_secs(5), sub.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        if matches!(msg, SubscribeMessage::Disconnected { .. }) {
            saw_disconnect = true;
            continue;
        }
        break msg;
    };
    assert!(saw_disconnect, "expected Disconnected notice on 429 retry");
    assert!(matches!(msg, SubscribeMessage::Hello { .. }));
    assert!(
        started.elapsed() >= Duration::from_millis(900),
        "expected ResumingSubscription to honour Retry-After: 1, elapsed {:?}",
        started.elapsed()
    );
}

#[tokio::test]
async fn create_account_with_ticket_sends_signup_ticket() {
    let state = MockRelayState::new();
    let signer = test_identity(9);
    state.register_client(&signer);
    *state.signup_token.lock().unwrap() = Some("ticket-payload.sig".into());

    let base_url = start_mock_relay(Arc::clone(&state)).await;
    let client = RelayClient::new(&base_url, signer).unwrap();
    let account = make_account();

    client
        .create_account_with_ticket(&account, "rg.sig", "ticket-payload.sig")
        .await
        .unwrap();
    let got = client.get_account(&account).await.unwrap();
    assert_eq!(got.account, account);
}

#[tokio::test]
async fn accounts_client_round_trips_links() {
    use axum::{
        extract::{Path, State},
        routing::{get, post, put},
        Json, Router,
    };
    use killjoy_model::{ClientKind, LinkPurpose};
    use killjoy_sync::AccountsClient;
    use std::collections::HashMap;

    #[derive(Default)]
    struct Links {
        answer: Option<String>,
        bundle: Option<String>,
    }
    let store: Arc<Mutex<HashMap<String, Links>>> = Arc::new(Mutex::new(HashMap::new()));

    let app =
        Router::new()
            .route(
                "/v1/links",
                post(
                    |State(s): State<Arc<Mutex<HashMap<String, Links>>>>,
                     Json(body): Json<serde_json::Value>| async move {
                        let id = body["id"].as_str().unwrap().to_owned();
                        s.lock().unwrap().insert(id, Links::default());
                        StatusCode::CREATED
                    },
                ),
            )
            .route(
                "/v1/links/{id}/answer",
                get(
                    |State(s): State<Arc<Mutex<HashMap<String, Links>>>>,
                     Path(id): Path<String>| async move {
                        match s.lock().unwrap().get(&id).and_then(|l| l.answer.clone()) {
                            Some(b) => (StatusCode::OK, Json(serde_json::json!({ "box": b })))
                                .into_response(),
                            None => relay_err(StatusCode::NOT_FOUND, "not_found", "waiting"),
                        }
                    },
                ),
            )
            .route(
                "/v1/links/{id}/bundle",
                put(
                    |State(s): State<Arc<Mutex<HashMap<String, Links>>>>,
                     Path(id): Path<String>,
                     Json(body): Json<serde_json::Value>| async move {
                        if let Some(link) = s.lock().unwrap().get_mut(&id) {
                            link.bundle = body["box"].as_str().map(str::to_owned);
                            StatusCode::OK.into_response()
                        } else {
                            relay_err(StatusCode::NOT_FOUND, "not_found", "missing")
                        }
                    },
                ),
            )
            .with_state(store.clone());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let accounts = AccountsClient::new(&format!("http://{addr}")).unwrap();
    assert_eq!(
        accounts.link_url("abc").unwrap(),
        format!("http://{addr}/link/abc")
    );
    accounts
        .create_link(
            "abc",
            "pk_b64",
            "Laptop",
            ClientKind::Device,
            LinkPurpose::Attach,
            None,
        )
        .await
        .unwrap();
    let err = accounts.get_link_answer("abc", None).await.unwrap_err();
    assert_eq!(err.relay_code(), Some(RelayErrorCode::NotFound));

    store.lock().unwrap().get_mut("abc").unwrap().answer = Some("ans_box".into());
    assert_eq!(
        accounts.get_link_answer("abc", None).await.unwrap().data,
        "ans_box"
    );

    accounts.put_link_bundle("abc", "bun_box").await.unwrap();
    assert_eq!(
        store.lock().unwrap().get("abc").unwrap().bundle.as_deref(),
        Some("bun_box")
    );
}
