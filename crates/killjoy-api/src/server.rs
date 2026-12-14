//! The HTTP server over a [`Backend`]: an axum router, and [`serve_unix`]
//! (or, on Windows, [`serve_pipe`]) to run it on the local socket.

use std::convert::Infallible;
#[cfg(all(feature = "server", unix))]
use std::future::Future;
#[cfg(all(feature = "server", unix))]
use std::io;
#[cfg(all(feature = "server", unix))]
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, PermissionsExt};
#[cfg(all(feature = "server", unix))]
use std::path::Path;
use std::sync::Arc;

#[cfg(all(feature = "server", windows))]
mod pipe;
#[cfg(all(feature = "server", windows))]
pub use pipe::{bind_pipe, plain_instances, serve_pipe, serve_pipe_listener, PipeListener};

use axum::body::Body;
use axum::extract::rejection::{JsonRejection, PathRejection, QueryRejection};
use axum::extract::{Path as UrlPath, Query, State};
use axum::http::{header, Method, Request, StatusCode};
#[cfg(feature = "server")]
use axum::response::sse::KeepAlive;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Json;
pub use axum::Router;
use futures_util::{Stream, StreamExt};
use http_body_util::BodyExt;
use killjoy_model::{Attestation, ClientId, EventId, Mapping, Place, RuleId};
use tokio::sync::watch;
use tower_service::Service;

use crate::{
    AcceptPairing, AccountCreated, AccountDetached, AccountLinkCancelled, AccountLinkStarted,
    AccountLinkState, AccountSignInStatus, AdmitPerson, AnswerUnlock, ApiError, Backend,
    BrowserDecision, BrowserHeartbeat, BrowserHeartbeatAck, BrowserObservation, ClockStatus,
    CompleteAccountLink, ContextResponse, CreateAccount, DecideQuery, Decision, DeclineProposal,
    DeviceRevoked, Devices, ErrorBody, Events, EventsQuery, InspectPairing, JoinAsPerson, NewEvent,
    NewRule, PairingAccepted, PairingCancelled, PairingPreview, PairingStarted, PairingState,
    Places, ProposalAccepted, Proposals, Recorded, ReleaseStarted, Releases, RequestUnlock,
    RetireStarted, RuleAccepted, RuleAdded, RuleExplanation, Rules, SetTimeRelay, StartAccountLink,
    StartPairing, Status, Template, UnlockAnswered, UnlockRequestCreated, UnlockRequests,
    UnlockRequestsQuery, UsageDetail, UsageDetailQuery, UsageSummary, UsageSummaryQuery, UseWay,
    WatchQuery, WayUsed, PREFIX,
};

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.code.http_status())
            .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        (status, Json(ErrorBody { error: self })).into_response()
    }
}

#[derive(Clone)]
struct AppState {
    backend: Arc<dyn Backend>,
    /// Becomes true when the server is shutting down, which ends open
    /// `/watch` streams so a graceful shutdown doesn't wait on them.
    shutdown: watch::Receiver<bool>,
    /// Keeps the channel open for routers that are never shut down.
    _sender: Arc<watch::Sender<bool>>,
}

/// The router for every endpoint, under `/v1`.
pub fn router(backend: Arc<dyn Backend>) -> Router {
    let (sender, shutdown) = watch::channel(false);
    router_with_shutdown(backend, Arc::new(sender), shutdown)
}

/// Dispatches one HTTP request directly through an in-process [`Router`]
/// without a network socket (used by the browser extension in WebAssembly and
/// in-process callers).
///
/// Paths with or without the `/v1` prefix are accepted: `"/status"` and
/// `"/v1/status"` both route to `/v1/status`. Returns `(http_status, body_bytes)`.
pub async fn dispatch(
    router: &Router,
    method: &str,
    path: &str,
    body: Option<Vec<u8>>,
) -> (u16, Vec<u8>) {
    let Ok(method) = Method::from_bytes(method.trim().to_ascii_uppercase().as_bytes()) else {
        let err = ErrorBody {
            error: ApiError::bad_request("invalid HTTP method"),
        };
        return (400, serde_json::to_vec(&err).unwrap_or_default());
    };
    let normalized = if path == PREFIX
        || path.starts_with(&format!("{PREFIX}/"))
        || path.starts_with(&format!("{PREFIX}?"))
    {
        path.to_owned()
    } else if path.starts_with('/') {
        format!("{PREFIX}{path}")
    } else {
        format!("{PREFIX}/{path}")
    };
    let mut builder = Request::builder().method(method).uri(normalized);
    let payload = match body {
        Some(bytes) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(bytes)
        }
        None => Body::empty(),
    };
    let request = match builder.body(payload) {
        Ok(req) => req,
        Err(err) => {
            let body = ErrorBody {
                error: ApiError::bad_request(format!("invalid request URI: {err}")),
            };
            return (400, serde_json::to_vec(&body).unwrap_or_default());
        }
    };
    let mut svc = router.clone();
    let response = match svc.call(request).await {
        Ok(resp) => resp,
        Err(never) => match never {},
    };
    let status = response.status().as_u16();
    let bytes = response
        .into_body()
        .collect()
        .await
        .map(|collected| collected.to_bytes().to_vec())
        .unwrap_or_default();
    (status, bytes)
}

pub(crate) fn router_with_shutdown(
    backend: Arc<dyn Backend>,
    sender: Arc<watch::Sender<bool>>,
    shutdown: watch::Receiver<bool>,
) -> Router {
    let api = Router::new()
        .route("/status", get(status))
        .route("/account", post(create_account))
        .route("/account/status", get(account_sign_in_status))
        .route("/account/link", get(account_link))
        .route("/account/link/start", post(start_account_link))
        .route("/account/link/complete", post(complete_account_link))
        .route("/account/link/cancel", post(cancel_account_link))
        .route("/account/detach", post(detach_account))
        .route("/pairing", get(pairing))
        .route("/pairing/start", post(start_pairing))
        .route("/pairing/accept", post(accept_pairing))
        .route("/pairing/join", post(join_as_person))
        .route("/pairing/cancel", post(cancel_pairing))
        .route("/clock/relay", post(set_time_relay))
        .route("/persons/invite", post(invite_person))
        .route("/persons/admit", post(admit_person))
        .route("/devices", get(devices))
        .route("/devices/{id}/revoke", post(revoke_device))
        .route("/devices/{id}/release", post(release_device))
        .route("/releases", get(releases))
        .route("/releases/{event}/cancel", post(cancel_release))
        .route("/usage/summary", get(usage_summary))
        .route("/usage/detail", get(usage_detail))
        .route("/events", get(events).post(add_event))
        .route("/watch", get(watch_events))
        .route("/rules", get(rules).post(add_rule))
        .route("/rules/from-template", post(add_from_template))
        .route("/rules/{id}/retire", post(retire_rule))
        .route("/rules/{id}/accept", post(accept_rule))
        .route("/rules/{id}/way", post(use_way))
        .route("/rules/{id}/unlock-requests", post(request_unlock))
        .route("/rules/{id}/explain", get(explain_rule))
        .route("/unlock-requests", get(unlock_requests))
        .route(
            "/unlock-requests/{event}/answer",
            post(answer_unlock_request),
        )
        .route("/retirements/{event}/cancel", post(cancel_retirement))
        .route("/mappings", post(change_mapping))
        .route("/places", get(places).post(change_place))
        .route("/context", get(context))
        .route("/decide", get(decide))
        .route("/attestations", post(attest))
        .route("/browser/observation", post(browser_observation))
        .route("/browser/decide", post(browser_decide))
        .route("/browser/heartbeat", post(browser_heartbeat))
        .route("/pairing/inspect", post(inspect_pairing))
        .route("/proposals", get(proposals))
        .route("/proposals/{event}/accept", post(accept_proposal))
        .route("/proposals/{event}/decline", post(decline_proposal));
    Router::new()
        .nest(PREFIX, api)
        .fallback(|| async { ApiError::not_found("no such endpoint") })
        .method_not_allowed_fallback(|| async {
            ApiError::new(crate::ErrorCode::BadRequest, "method not allowed")
        })
        .with_state(AppState {
            backend,
            shutdown,
            _sender: sender,
        })
}

/// Serves the API on a Unix socket at `path` until `shutdown` completes.
///
/// Creates the socket's directory (mode 700) if it is missing, removes a
/// stale socket left by a previous run, and refuses to start if another
/// server answers on it or something other than a socket is there. The
/// socket gets mode 600 and is removed on a clean shutdown.
#[cfg(all(feature = "server", unix))]
pub async fn serve_unix(
    path: impl AsRef<Path>,
    backend: Arc<dyn Backend>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let path = path.as_ref();
    let listener = bind_unix(path).await?;
    serve_unix_listener(listener, path, backend, shutdown).await
}

/// Serves the API on an already-bound Unix socket listener until `shutdown`
/// completes, then removes `path`.
#[cfg(all(feature = "server", unix))]
pub async fn serve_unix_listener(
    listener: tokio::net::UnixListener,
    path: impl AsRef<Path>,
    backend: Arc<dyn Backend>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    let path = path.as_ref();
    let (sender, receiver) = watch::channel(false);
    let sender = Arc::new(sender);
    let app = router_with_shutdown(backend, sender.clone(), receiver);
    let result = axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown.await;
            sender.send_replace(true);
        })
        .await;
    let _ = std::fs::remove_file(path);
    result
}

/// Prepares the directory and binds the socket with mode 600.
#[cfg(all(feature = "server", unix))]
pub async fn bind_unix(path: &Path) -> io::Result<tokio::net::UnixListener> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_socket() => {
            if tokio::net::UnixStream::connect(path).await.is_ok() {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("another server is listening on {}", path.display()),
                ));
            }
            std::fs::remove_file(path)?;
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("{} exists and is not a socket", path.display()),
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = tokio::net::UnixListener::bind(path)?;
    // The directory is private to this user, so nobody else can reach the
    // socket in the moment before its own mode is set.
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(listener)
}

type ApiResult<T> = Result<Json<T>, ApiError>;

fn body<T>(input: Result<Json<T>, JsonRejection>) -> Result<T, ApiError> {
    input
        .map(|Json(value)| value)
        .map_err(|e| ApiError::bad_request(e.body_text()))
}

fn query<T>(input: Result<Query<T>, QueryRejection>) -> Result<T, ApiError> {
    input
        .map(|Query(value)| value)
        .map_err(|e| ApiError::bad_request(e.body_text()))
}

fn path_param(input: Result<UrlPath<String>, PathRejection>) -> Result<String, ApiError> {
    input
        .map(|UrlPath(value)| value)
        .map_err(|e| ApiError::bad_request(e.body_text()))
}

/// A rule id from the path. The block standing for another device's
/// missing rules has an id of its own form (`m_`), which names no rule
/// anyone can retire, accept, use or explain: say what lifts it instead.
fn rule_param(input: Result<UrlPath<String>, PathRejection>) -> Result<RuleId, ApiError> {
    let id = path_param(input)?;
    if id.starts_with("m_") {
        return Err(ApiError::bad_request(
            "this block stands for rules this device is missing from another device: \
             it lifts when they arrive, or when a release of that device takes effect \
             (GET /releases)",
        ));
    }
    RuleId::parse(id).map_err(|e| ApiError::bad_request(e.to_string()))
}

async fn status(State(s): State<AppState>) -> ApiResult<Status> {
    s.backend.status().await.map(Json)
}

async fn create_account(
    State(s): State<AppState>,
    input: Result<Json<CreateAccount>, JsonRejection>,
) -> ApiResult<AccountCreated> {
    s.backend.create_account(body(input)?).await.map(Json)
}

async fn account_sign_in_status(State(s): State<AppState>) -> ApiResult<AccountSignInStatus> {
    s.backend.account_sign_in_status().await.map(Json)
}

async fn account_link(State(s): State<AppState>) -> ApiResult<AccountLinkState> {
    s.backend.account_link().await.map(Json)
}

async fn start_account_link(
    State(s): State<AppState>,
    input: Result<Json<StartAccountLink>, JsonRejection>,
) -> ApiResult<AccountLinkStarted> {
    s.backend.start_account_link(body(input)?).await.map(Json)
}

async fn complete_account_link(
    State(s): State<AppState>,
    input: Result<Json<CompleteAccountLink>, JsonRejection>,
) -> ApiResult<serde_json::Value> {
    s.backend.complete_account_link(body(input)?).await?;
    Ok(Json(serde_json::json!({})))
}

async fn cancel_account_link(State(s): State<AppState>) -> ApiResult<AccountLinkCancelled> {
    s.backend.cancel_account_link().await.map(Json)
}

async fn detach_account(State(s): State<AppState>) -> ApiResult<AccountDetached> {
    s.backend.detach_account().await.map(Json)
}

async fn start_pairing(
    State(s): State<AppState>,
    input: Result<Json<StartPairing>, JsonRejection>,
) -> ApiResult<PairingStarted> {
    s.backend.start_pairing(body(input)?).await.map(Json)
}

async fn pairing(State(s): State<AppState>) -> ApiResult<PairingState> {
    s.backend.pairing().await.map(Json)
}

async fn accept_pairing(
    State(s): State<AppState>,
    input: Result<Json<AcceptPairing>, JsonRejection>,
) -> ApiResult<PairingAccepted> {
    s.backend.accept_pairing(body(input)?).await.map(Json)
}

async fn devices(State(s): State<AppState>) -> ApiResult<Devices> {
    s.backend.devices().await.map(Json)
}

async fn revoke_device(
    State(s): State<AppState>,
    id: Result<UrlPath<String>, PathRejection>,
) -> ApiResult<DeviceRevoked> {
    let id = ClientId::parse(path_param(id)?).map_err(|e| ApiError::bad_request(e.to_string()))?;
    s.backend.revoke_device(id).await.map(Json)
}

async fn releases(State(s): State<AppState>) -> ApiResult<Releases> {
    s.backend.releases().await.map(Json)
}

async fn release_device(
    State(s): State<AppState>,
    id: Result<UrlPath<String>, PathRejection>,
) -> ApiResult<ReleaseStarted> {
    let id = ClientId::parse(path_param(id)?).map_err(|e| ApiError::bad_request(e.to_string()))?;
    s.backend.release_device(id).await.map(Json)
}

async fn cancel_release(
    State(s): State<AppState>,
    event: Result<UrlPath<String>, PathRejection>,
) -> ApiResult<Recorded> {
    let event =
        EventId::parse(path_param(event)?).map_err(|e| ApiError::bad_request(e.to_string()))?;
    s.backend.cancel_release(event).await.map(Json)
}

async fn usage_summary(
    State(s): State<AppState>,
    input: Result<Query<UsageSummaryQuery>, QueryRejection>,
) -> ApiResult<UsageSummary> {
    let q = query(input)?;
    if q.to < q.from {
        return Err(ApiError::bad_request("to is before from"));
    }
    s.backend.usage_summary(q).await.map(Json)
}

async fn usage_detail(
    State(s): State<AppState>,
    input: Result<Query<UsageDetailQuery>, QueryRejection>,
) -> ApiResult<UsageDetail> {
    let q = query(input)?;
    if q.to < q.from {
        return Err(ApiError::bad_request("to is before from"));
    }
    s.backend.usage_detail(q).await.map(Json)
}

async fn events(
    State(s): State<AppState>,
    input: Result<Query<EventsQuery>, QueryRejection>,
) -> ApiResult<Events> {
    s.backend.events(query(input)?).await.map(Json)
}

async fn add_event(
    State(s): State<AppState>,
    input: Result<Json<NewEvent>, JsonRejection>,
) -> ApiResult<Recorded> {
    let event = body(input)?;
    event.check()?;
    s.backend.add_event(event).await.map(Json)
}

async fn watch_events(
    State(s): State<AppState>,
    input: Result<Query<WatchQuery>, QueryRejection>,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, ApiError> {
    let filter = query(input)?;
    let messages = s.backend.watch().await?;
    let mut shutdown = s.shutdown.clone();
    let stream = messages
        .filter(move |message| std::future::ready(filter.passes(message)))
        .map(|message| {
            // These types have only string map keys, so serializing can't fail.
            let data = serde_json::to_string(&message).unwrap_or_default();
            Ok(Event::default().event(message.kind()).data(data))
        })
        .take_until(async move {
            let _ = shutdown.wait_for(|stopping| *stopping).await;
        });
    let sse = Sse::new(stream);
    #[cfg(feature = "server")]
    let sse = sse.keep_alive(KeepAlive::default());
    Ok(sse)
}

async fn rules(State(s): State<AppState>) -> ApiResult<Rules> {
    s.backend.rules().await.map(Json)
}

async fn add_rule(
    State(s): State<AppState>,
    input: Result<Json<serde_json::Value>, JsonRejection>,
) -> ApiResult<RuleAdded> {
    let rule = NewRule::from_value(body(input)?)?;
    s.backend.add_rule(rule).await.map(Json)
}

async fn add_from_template(
    State(s): State<AppState>,
    input: Result<Json<Template>, JsonRejection>,
) -> ApiResult<RuleAdded> {
    s.backend.add_from_template(body(input)?).await.map(Json)
}

async fn accept_rule(
    State(s): State<AppState>,
    id: Result<UrlPath<String>, PathRejection>,
) -> ApiResult<RuleAccepted> {
    let id = rule_param(id)?;
    s.backend.accept_rule(id).await.map(Json)
}

async fn use_way(
    State(s): State<AppState>,
    id: Result<UrlPath<String>, PathRejection>,
    input: Result<Json<UseWay>, JsonRejection>,
) -> ApiResult<WayUsed> {
    let id = rule_param(id)?;
    s.backend.use_way(id, body(input)?.use_).await.map(Json)
}

async fn request_unlock(
    State(s): State<AppState>,
    id: Result<UrlPath<String>, PathRejection>,
    raw: axum::body::Bytes,
) -> ApiResult<UnlockRequestCreated> {
    let id = rule_param(id)?;
    let request = if raw.iter().all(|b| b.is_ascii_whitespace()) {
        RequestUnlock::default()
    } else {
        serde_json::from_slice(&raw)
            .map_err(|e| ApiError::bad_request(format!("malformed unlock request: {e}")))?
    };
    s.backend.request_unlock(id, request).await.map(Json)
}

async fn unlock_requests(
    State(s): State<AppState>,
    input: Result<Query<UnlockRequestsQuery>, QueryRejection>,
) -> ApiResult<UnlockRequests> {
    s.backend.unlock_requests(query(input)?).await.map(Json)
}

async fn answer_unlock_request(
    State(s): State<AppState>,
    event: Result<UrlPath<String>, PathRejection>,
    input: Result<Json<AnswerUnlock>, JsonRejection>,
) -> ApiResult<UnlockAnswered> {
    let event =
        EventId::parse(path_param(event)?).map_err(|e| ApiError::bad_request(e.to_string()))?;
    s.backend
        .answer_unlock_request(event, body(input)?)
        .await
        .map(Json)
}

async fn retire_rule(
    State(s): State<AppState>,
    id: Result<UrlPath<String>, PathRejection>,
) -> ApiResult<RetireStarted> {
    let id = rule_param(id)?;
    s.backend.retire_rule(id).await.map(Json)
}

async fn explain_rule(
    State(s): State<AppState>,
    id: Result<UrlPath<String>, PathRejection>,
) -> ApiResult<RuleExplanation> {
    let id = rule_param(id)?;
    s.backend.explain_rule(id).await.map(Json)
}

async fn cancel_retirement(
    State(s): State<AppState>,
    event: Result<UrlPath<String>, PathRejection>,
) -> ApiResult<Recorded> {
    let event =
        EventId::parse(path_param(event)?).map_err(|e| ApiError::bad_request(e.to_string()))?;
    s.backend.cancel_retirement(event).await.map(Json)
}

async fn change_mapping(
    State(s): State<AppState>,
    input: Result<Json<Mapping>, JsonRejection>,
) -> ApiResult<Recorded> {
    s.backend.change_mapping(body(input)?).await.map(Json)
}

async fn places(State(s): State<AppState>) -> ApiResult<Places> {
    s.backend.places().await.map(Json)
}

async fn change_place(
    State(s): State<AppState>,
    input: Result<Json<Place>, JsonRejection>,
) -> ApiResult<Recorded> {
    s.backend.change_place(body(input)?).await.map(Json)
}

async fn context(State(s): State<AppState>) -> ApiResult<ContextResponse> {
    s.backend.context().await.map(Json)
}

async fn decide(
    State(s): State<AppState>,
    input: Result<Query<DecideQuery>, QueryRejection>,
) -> ApiResult<Decision> {
    let q = query(input)?;
    q.check()?;
    s.backend.decide(q).await.map(Json)
}

async fn attest(
    State(s): State<AppState>,
    input: Result<Json<Attestation>, JsonRejection>,
) -> ApiResult<Recorded> {
    s.backend.attest(body(input)?).await.map(Json)
}

async fn browser_observation(
    State(s): State<AppState>,
    input: Result<Json<BrowserObservation>, JsonRejection>,
) -> ApiResult<BrowserDecision> {
    let obs = body(input)?;
    obs.check()?;
    s.backend.browser_observation(obs).await.map(Json)
}

async fn browser_decide(
    State(s): State<AppState>,
    input: Result<Json<BrowserObservation>, JsonRejection>,
) -> ApiResult<BrowserDecision> {
    let obs = body(input)?;
    obs.check()?;
    s.backend.browser_decide(obs).await.map(Json)
}

async fn browser_heartbeat(
    State(s): State<AppState>,
    input: Result<Json<BrowserHeartbeat>, JsonRejection>,
) -> ApiResult<BrowserHeartbeatAck> {
    let hb = body(input)?;
    hb.check()?;
    s.backend.browser_heartbeat(hb).await.map(Json)
}

async fn join_as_person(
    State(s): State<AppState>,
    input: Result<Json<JoinAsPerson>, JsonRejection>,
) -> ApiResult<PairingStarted> {
    s.backend.join_as_person(body(input)?).await.map(Json)
}

async fn cancel_pairing(State(s): State<AppState>) -> ApiResult<PairingCancelled> {
    s.backend.cancel_pairing().await.map(Json)
}

async fn set_time_relay(
    State(s): State<AppState>,
    input: Result<Json<SetTimeRelay>, JsonRejection>,
) -> ApiResult<ClockStatus> {
    s.backend.set_time_relay(body(input)?).await.map(Json)
}

async fn invite_person(State(s): State<AppState>) -> ApiResult<PairingStarted> {
    s.backend.invite_person().await.map(Json)
}

async fn admit_person(
    State(s): State<AppState>,
    input: Result<Json<AdmitPerson>, JsonRejection>,
) -> ApiResult<PairingAccepted> {
    s.backend.admit_person(body(input)?).await.map(Json)
}

async fn inspect_pairing(
    State(s): State<AppState>,
    input: Result<Json<InspectPairing>, JsonRejection>,
) -> ApiResult<PairingPreview> {
    s.backend.inspect_pairing(body(input)?).await.map(Json)
}

async fn proposals(State(s): State<AppState>) -> ApiResult<Proposals> {
    s.backend.proposals().await.map(Json)
}

async fn accept_proposal(
    State(s): State<AppState>,
    event: Result<UrlPath<String>, PathRejection>,
) -> ApiResult<ProposalAccepted> {
    let event =
        EventId::parse(path_param(event)?).map_err(|e| ApiError::bad_request(e.to_string()))?;
    s.backend.accept_proposal(event).await.map(Json)
}

async fn decline_proposal(
    State(s): State<AppState>,
    event: Result<UrlPath<String>, PathRejection>,
    raw: axum::body::Bytes,
) -> ApiResult<Recorded> {
    let event =
        EventId::parse(path_param(event)?).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let request = if raw.iter().all(|b| b.is_ascii_whitespace()) {
        DeclineProposal::default()
    } else {
        serde_json::from_slice(&raw)
            .map_err(|e| ApiError::bad_request(format!("malformed decline request: {e}")))?
    };
    s.backend.decline_proposal(event, request).await.map(Json)
}

#[cfg(all(test, feature = "testing"))]
mod dispatch_tests {
    use super::*;
    use crate::testing::FakeBackend;

    #[tokio::test]
    async fn dispatch_serves_routes_with_or_without_v1_prefix() {
        let backend = Arc::new(FakeBackend::new());
        // Status carries the time, so pin it: the two replies are compared byte for byte.
        backend.set_now(Some(crate::testing::now()));
        let app = router(backend);

        let (status, bytes) = dispatch(&app, "GET", "/status", None).await;
        assert_eq!(status, 200);
        let parsed: Status = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(parsed.device_name, "laptop");

        let (status_v1, bytes_v1) = dispatch(&app, "GET", "/v1/status", None).await;
        assert_eq!(status_v1, 200);
        assert_eq!(bytes, bytes_v1);

        let (not_found, err_bytes) = dispatch(&app, "GET", "/no-such-route", None).await;
        assert_eq!(not_found, 404);
        let err: ErrorBody = serde_json::from_slice(&err_bytes).unwrap();
        assert_eq!(err.error.code, crate::ErrorCode::NotFound);
    }
}
