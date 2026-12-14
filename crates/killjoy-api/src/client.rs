//! A typed client for the local API over its Unix socket or, on Windows,
//! its named pipe.

use std::io;
use std::path::{Path, PathBuf};

use futures_util::stream::{self, BoxStream, StreamExt};
use http_body_util::{BodyExt, Full};
use hyper::body::{Bytes, Incoming};
use hyper::{Method, Request, Response};
use hyper_util::rt::TokioIo;
use killjoy_model::{Attestation, ClientId, EventId, Mapping, Place, RuleId};
use serde::de::DeserializeOwned;
use serde::Serialize;
use thiserror::Error;

use crate::{
    AcceptPairing, AccountCreated, AccountDetached, AccountLinkCancelled, AccountLinkStarted,
    AccountLinkState, AccountSignInStatus, AdmitPerson, AnswerUnlock, ApiError, BrowserDecision,
    BrowserHeartbeat, BrowserHeartbeatAck, BrowserObservation, ClockStatus, CompleteAccountLink,
    ContextResponse, CreateAccount, DecideQuery, Decision, DeclineProposal, DeviceRevoked, Devices,
    ErrorBody, Events, EventsQuery, InspectPairing, JoinAsPerson, NewEvent, NewRule,
    PairingAccepted, PairingCancelled, PairingPreview, PairingStarted, PairingState, Places,
    ProposalAccepted, Proposals, Recorded, ReleaseStarted, Releases, RequestUnlock, RetireStarted,
    RuleAccepted, RuleAdded, RuleExplanation, Rules, SetTimeRelay, StartAccountLink, StartPairing,
    Status, Template, UnlockAnswered, UnlockRequestCreated, UnlockRequests, UnlockRequestsQuery,
    UsageDetail, UsageDetailQuery, UsageSummary, UsageSummaryQuery, UseWay, WatchMessage,
    WatchQuery, WayUse, WayUsed, PREFIX,
};

/// Environment variable that overrides the default socket path.
pub const SOCKET_ENV: &str = "KILLJOY_SOCKET";

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("{}", connect_message(socket, source))]
    Connect { socket: PathBuf, source: io::Error },
    #[error(transparent)]
    Api(#[from] ApiError),
    #[error("talking to the Killjoy service: {0}")]
    Http(String),
    #[error("unexpected response from the Killjoy service: {0}")]
    Decode(String),
    #[cfg_attr(
        unix,
        error("no socket path: set XDG_RUNTIME_DIR or {SOCKET_ENV}, or pass --socket")
    )]
    #[cfg_attr(
        windows,
        error("no pipe name: set USERNAME or {SOCKET_ENV}, or pass --socket")
    )]
    NoSocketPath,
}

fn connect_message(socket: &Path, source: &io::Error) -> String {
    match source.kind() {
        io::ErrorKind::NotFound | io::ErrorKind::ConnectionRefused => format!(
            "the Killjoy service isn't running (nothing is listening on {})",
            socket.display()
        ),
        _ => format!("can't connect to {}: {source}", socket.display()),
    }
}

/// `$KILLJOY_SOCKET` if set, otherwise `$XDG_RUNTIME_DIR/killjoy/killjoy.sock`.
#[cfg(unix)]
pub fn default_socket_path() -> Result<PathBuf, ClientError> {
    if let Some(path) = std::env::var_os(SOCKET_ENV).filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|p| !p.is_empty())
        .map(|dir| PathBuf::from(dir).join("killjoy").join("killjoy.sock"))
        .or_else(|| {
            crate::loopback::platform_socket(std::env::var_os("HOME").as_deref().map(Path::new))
        })
        .ok_or(ClientError::NoSocketPath)
}

/// `%KILLJOY_SOCKET%` if set, otherwise this user's named pipe
/// ([`crate::pipe::pipe_name`] of `%USERNAME%`).
#[cfg(windows)]
pub fn default_socket_path() -> Result<PathBuf, ClientError> {
    if let Some(path) = std::env::var_os(SOCKET_ENV).filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    std::env::var("USERNAME")
        .ok()
        .filter(|name| !name.is_empty())
        .map(|name| PathBuf::from(crate::pipe::pipe_name(&name)))
        .ok_or(ClientError::NoSocketPath)
}

/// One request per connection; the socket is local, so connecting is cheap.
#[derive(Debug, Clone)]
pub struct Client {
    socket: PathBuf,
}

/// The messages of `GET /watch`, in order. Ends when the server closes the stream.
pub type WatchMessages = BoxStream<'static, Result<WatchMessage, ClientError>>;

impl Client {
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
        }
    }

    /// A client for [`default_socket_path`].
    pub fn from_env() -> Result<Self, ClientError> {
        default_socket_path().map(Self::new)
    }

    pub fn socket(&self) -> &Path {
        &self.socket
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<Response<Incoming>, ClientError> {
        #[cfg(unix)]
        let connecting = tokio::net::UnixStream::connect(&self.socket);
        #[cfg(windows)]
        let connecting = crate::pipe::connect(&self.socket);
        let stream = connecting.await.map_err(|source| ClientError::Connect {
            socket: self.socket.clone(),
            source,
        })?;
        let (mut sender, connection) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .map_err(|e| ClientError::Http(e.to_string()))?;
        tokio::spawn(async move {
            // Errors here also surface on the request, where they are reported.
            let _ = connection.await;
        });
        let mut request = Request::builder()
            .method(method)
            .uri(format!("{PREFIX}{path}"))
            .header(hyper::header::HOST, "localhost");
        if body.is_some() {
            request = request.header(hyper::header::CONTENT_TYPE, "application/json");
        }
        let request = request
            .body(Full::new(Bytes::from(body.unwrap_or_default())))
            .map_err(|e| ClientError::Http(e.to_string()))?;
        sender
            .send_request(request)
            .await
            .map_err(|e| ClientError::Http(e.to_string()))
    }

    async fn call<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
    ) -> Result<T, ClientError> {
        let response = self.send(method, path, body).await?;
        let status = response.status();
        let bytes = response
            .into_body()
            .collect()
            .await
            .map_err(|e| ClientError::Http(e.to_string()))?
            .to_bytes();
        if !status.is_success() {
            return Err(error_from(status.as_u16(), &bytes));
        }
        serde_json::from_slice(&bytes).map_err(|e| ClientError::Decode(e.to_string()))
    }

    async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ClientError> {
        self.call(Method::GET, path, None).await
    }

    async fn get_query<Q: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        query: &Q,
    ) -> Result<T, ClientError> {
        let query =
            serde_urlencoded::to_string(query).map_err(|e| ClientError::Http(e.to_string()))?;
        let path = if query.is_empty() {
            path.to_owned()
        } else {
            format!("{path}?{query}")
        };
        self.get(&path).await
    }

    async fn post<B: Serialize, T: DeserializeOwned>(
        &self,
        path: &str,
        body: &B,
    ) -> Result<T, ClientError> {
        let body = serde_json::to_vec(body).map_err(|e| ClientError::Http(e.to_string()))?;
        self.call(Method::POST, path, Some(body)).await
    }

    pub async fn status(&self) -> Result<Status, ClientError> {
        self.get("/status").await
    }

    pub async fn create_account(
        &self,
        request: &CreateAccount,
    ) -> Result<AccountCreated, ClientError> {
        self.post("/account", request).await
    }

    pub async fn account_sign_in_status(&self) -> Result<AccountSignInStatus, ClientError> {
        self.get("/account/status").await
    }

    pub async fn account_link(&self) -> Result<AccountLinkState, ClientError> {
        self.get("/account/link").await
    }

    pub async fn start_account_link(
        &self,
        request: &StartAccountLink,
    ) -> Result<AccountLinkStarted, ClientError> {
        self.post("/account/link/start", request).await
    }

    pub async fn complete_account_link(
        &self,
        request: &CompleteAccountLink,
    ) -> Result<(), ClientError> {
        let _: serde_json::Value = self.post("/account/link/complete", request).await?;
        Ok(())
    }

    pub async fn cancel_account_link(&self) -> Result<AccountLinkCancelled, ClientError> {
        self.post("/account/link/cancel", &serde_json::json!({}))
            .await
    }

    pub async fn detach_account(&self) -> Result<AccountDetached, ClientError> {
        self.post("/account/detach", &serde_json::json!({})).await
    }

    pub async fn start_pairing(
        &self,
        request: &StartPairing,
    ) -> Result<PairingStarted, ClientError> {
        self.post("/pairing/start", request).await
    }

    pub async fn pairing(&self) -> Result<PairingState, ClientError> {
        self.get("/pairing").await
    }

    pub async fn cancel_pairing(&self) -> Result<PairingCancelled, ClientError> {
        self.post("/pairing/cancel", &serde_json::json!({})).await
    }

    /// `POST /clock/relay`.
    pub async fn set_time_relay(&self, request: &SetTimeRelay) -> Result<ClockStatus, ClientError> {
        self.post("/clock/relay", request).await
    }

    pub async fn inspect_pairing(
        &self,
        request: &InspectPairing,
    ) -> Result<PairingPreview, ClientError> {
        self.post("/pairing/inspect", request).await
    }

    pub async fn accept_pairing(
        &self,
        request: &AcceptPairing,
    ) -> Result<PairingAccepted, ClientError> {
        self.post("/pairing/accept", request).await
    }

    pub async fn join_as_person(
        &self,
        request: &JoinAsPerson,
    ) -> Result<PairingStarted, ClientError> {
        self.post("/pairing/join", request).await
    }

    pub async fn invite_person(&self) -> Result<PairingStarted, ClientError> {
        self.post("/persons/invite", &serde_json::json!({})).await
    }

    pub async fn admit_person(
        &self,
        request: &AdmitPerson,
    ) -> Result<PairingAccepted, ClientError> {
        self.post("/persons/admit", request).await
    }

    pub async fn devices(&self) -> Result<Devices, ClientError> {
        self.get("/devices").await
    }

    pub async fn revoke_device(&self, device: &ClientId) -> Result<DeviceRevoked, ClientError> {
        self.post(&format!("/devices/{device}/revoke"), &serde_json::json!({}))
            .await
    }

    pub async fn releases(&self) -> Result<Releases, ClientError> {
        self.get("/releases").await
    }

    pub async fn release_device(&self, device: &ClientId) -> Result<ReleaseStarted, ClientError> {
        self.post(
            &format!("/devices/{device}/release"),
            &serde_json::json!({}),
        )
        .await
    }

    pub async fn cancel_release(&self, event: &EventId) -> Result<Recorded, ClientError> {
        self.post(&format!("/releases/{event}/cancel"), &serde_json::json!({}))
            .await
    }

    pub async fn usage_summary(
        &self,
        query: &UsageSummaryQuery,
    ) -> Result<UsageSummary, ClientError> {
        self.get_query("/usage/summary", query).await
    }

    pub async fn usage_detail(&self, query: &UsageDetailQuery) -> Result<UsageDetail, ClientError> {
        self.get_query("/usage/detail", query).await
    }

    pub async fn events(&self, query: &EventsQuery) -> Result<Events, ClientError> {
        self.get_query("/events", query).await
    }

    pub async fn add_event(&self, event: &NewEvent) -> Result<Recorded, ClientError> {
        self.post("/events", event).await
    }

    pub async fn rules(&self) -> Result<Rules, ClientError> {
        self.get("/rules").await
    }

    pub async fn add_rule(&self, rule: &NewRule) -> Result<RuleAdded, ClientError> {
        self.post("/rules", rule).await
    }

    pub async fn add_from_template(&self, template: &Template) -> Result<RuleAdded, ClientError> {
        self.post("/rules/from-template", template).await
    }

    pub async fn accept_rule(&self, rule: &RuleId) -> Result<RuleAccepted, ClientError> {
        self.post(&format!("/rules/{rule}/accept"), &serde_json::json!({}))
            .await
    }

    pub async fn use_way(&self, rule: &RuleId, use_: WayUse) -> Result<WayUsed, ClientError> {
        self.post(&format!("/rules/{rule}/way"), &UseWay { use_ })
            .await
    }

    pub async fn request_unlock(
        &self,
        rule: &RuleId,
        request: &RequestUnlock,
    ) -> Result<UnlockRequestCreated, ClientError> {
        self.post(&format!("/rules/{rule}/unlock-requests"), request)
            .await
    }

    pub async fn unlock_requests(
        &self,
        query: &UnlockRequestsQuery,
    ) -> Result<UnlockRequests, ClientError> {
        self.get_query("/unlock-requests", query).await
    }

    pub async fn answer_unlock_request(
        &self,
        event: &EventId,
        answer: &AnswerUnlock,
    ) -> Result<UnlockAnswered, ClientError> {
        self.post(&format!("/unlock-requests/{event}/answer"), answer)
            .await
    }

    pub async fn retire_rule(&self, rule: &RuleId) -> Result<RetireStarted, ClientError> {
        self.post(&format!("/rules/{rule}/retire"), &serde_json::json!({}))
            .await
    }

    pub async fn explain_rule(&self, rule: &RuleId) -> Result<RuleExplanation, ClientError> {
        self.get(&format!("/rules/{rule}/explain")).await
    }

    pub async fn cancel_retirement(&self, event: &EventId) -> Result<Recorded, ClientError> {
        self.post(
            &format!("/retirements/{event}/cancel"),
            &serde_json::json!({}),
        )
        .await
    }

    pub async fn change_mapping(&self, mapping: &Mapping) -> Result<Recorded, ClientError> {
        self.post("/mappings", mapping).await
    }

    pub async fn places(&self) -> Result<Places, ClientError> {
        self.get("/places").await
    }

    pub async fn change_place(&self, place: &Place) -> Result<Recorded, ClientError> {
        self.post("/places", place).await
    }

    pub async fn context(&self) -> Result<ContextResponse, ClientError> {
        self.get("/context").await
    }

    pub async fn decide(&self, query: &DecideQuery) -> Result<Decision, ClientError> {
        self.get_query("/decide", query).await
    }

    pub async fn attest(&self, attestation: &Attestation) -> Result<Recorded, ClientError> {
        self.post("/attestations", attestation).await
    }

    pub async fn browser_observation(
        &self,
        observation: &BrowserObservation,
    ) -> Result<BrowserDecision, ClientError> {
        self.post("/browser/observation", observation).await
    }

    pub async fn browser_decide(
        &self,
        observation: &BrowserObservation,
    ) -> Result<BrowserDecision, ClientError> {
        self.post("/browser/decide", observation).await
    }

    pub async fn browser_heartbeat(
        &self,
        heartbeat: &BrowserHeartbeat,
    ) -> Result<BrowserHeartbeatAck, ClientError> {
        self.post("/browser/heartbeat", heartbeat).await
    }

    pub async fn proposals(&self) -> Result<Proposals, ClientError> {
        self.get("/proposals").await
    }

    pub async fn accept_proposal(&self, event: &EventId) -> Result<ProposalAccepted, ClientError> {
        self.post(
            &format!("/proposals/{event}/accept"),
            &serde_json::json!({}),
        )
        .await
    }

    pub async fn decline_proposal(
        &self,
        event: &EventId,
        request: &DeclineProposal,
    ) -> Result<Recorded, ClientError> {
        self.post(&format!("/proposals/{event}/decline"), request)
            .await
    }

    /// Opens `GET /watch`. Returns once the server has accepted the
    /// subscription, so anything stored after this returns is delivered.
    pub async fn watch(&self, query: &WatchQuery) -> Result<WatchMessages, ClientError> {
        let query =
            serde_urlencoded::to_string(query).map_err(|e| ClientError::Http(e.to_string()))?;
        let path = if query.is_empty() {
            "/watch".to_owned()
        } else {
            format!("/watch?{query}")
        };
        let response = self.send(Method::GET, &path, None).await?;
        let status = response.status();
        if !status.is_success() {
            let bytes = response
                .into_body()
                .collect()
                .await
                .map_err(|e| ClientError::Http(e.to_string()))?
                .to_bytes();
            return Err(error_from(status.as_u16(), &bytes));
        }
        let state = (response.into_body(), SseParser::default());
        Ok(stream::unfold(state, |(mut body, mut parser)| async move {
            loop {
                if let Some(data) = parser.next_data() {
                    let message = serde_json::from_str::<WatchMessage>(&data)
                        .map_err(|e| ClientError::Decode(e.to_string()));
                    return Some((message, (body, parser)));
                }
                match body.frame().await {
                    Some(Ok(frame)) => {
                        if let Ok(data) = frame.into_data() {
                            parser.push(&data);
                        }
                    }
                    Some(Err(e)) => {
                        return Some((Err(ClientError::Http(e.to_string())), (body, parser)))
                    }
                    None => return None,
                }
            }
        })
        .boxed())
    }
}

fn error_from(status: u16, bytes: &[u8]) -> ClientError {
    match serde_json::from_slice::<ErrorBody>(bytes) {
        Ok(body) => ClientError::Api(body.error),
        Err(_) => ClientError::Http(format!(
            "status {status}: {}",
            String::from_utf8_lossy(bytes).trim()
        )),
    }
}

/// Splits a server-sent event stream into the `data` of each event.
/// Comments (keep-alives) and events without data are skipped.
#[derive(Debug, Default)]
struct SseParser {
    /// Bytes received and not yet parsed, without carriage returns. Kept as
    /// bytes so a character split across two frames isn't damaged.
    buffer: Vec<u8>,
}

impl SseParser {
    fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend(bytes.iter().filter(|b| **b != b'\r'));
    }

    fn next_data(&mut self) -> Option<String> {
        while let Some(end) = self.buffer.windows(2).position(|w| w == b"\n\n") {
            let block: Vec<u8> = self.buffer.drain(..end + 2).collect();
            let block = String::from_utf8_lossy(&block);
            let data: Vec<&str> = block
                .lines()
                .filter_map(|line| line.strip_prefix("data:"))
                .map(|rest| rest.strip_prefix(' ').unwrap_or(rest))
                .collect();
            if !data.is_empty() {
                return Some(data.join("\n"));
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sse_parser_splits_events_and_skips_comments() {
        let mut parser = SseParser::default();
        parser.push(b": keep-alive\n\nevent: rules\ndata: {\"kind\":");
        assert_eq!(parser.next_data(), None);
        parser.push(b"\"rules\"}\r\n\r\nevent: x\ndata: a\ndata: b\n\n");
        assert_eq!(parser.next_data().as_deref(), Some("{\"kind\":\"rules\"}"));
        assert_eq!(parser.next_data().as_deref(), Some("a\nb"));
        assert_eq!(parser.next_data(), None);
    }
}
