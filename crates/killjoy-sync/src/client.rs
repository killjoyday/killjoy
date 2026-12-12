use std::sync::Arc;
use std::time::Duration;

use killjoy_crypto::sign_request;
use killjoy_model::{AccountId, ClientId, Envelope, Signer, StreamId, TimeMs};
use serde::{de::DeserializeOwned, Serialize};
use url::Url;

#[cfg(not(target_arch = "wasm32"))]
use crate::transport::NativeTransport;
use crate::{
    auth::{join_api_url, local_now_ms, path_and_query},
    error::{error_from_http, parse_retry_after},
    runtime::MonotonicInstant,
    subscribe::{connect_subscription, ResumingSubscription, Subscription},
    transport::{default_transport, HttpMethod, HttpRequest, Transport},
    types::{
        check_not_future, check_stamps, AccountResponse, AppendResponse, ClockOffset,
        FetchEventsParams, FetchEventsResponse, GrantsResponse, PairingBoxResponse, PruneResponse,
        StreamsResponse, SubscribeConfig, TimeResponse, WrappedKeyResponse,
    },
    SyncError,
};

/// Default timeout for establishing an HTTP connection (DNS, TCP, TLS).
pub const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Default read-idle timeout for HTTP requests. Applies while waiting for
/// response headers (including sending the request body) and between response
/// body chunks, resetting on every chunk received so slow but steady transfers
/// can finish.
pub const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// Async client for the Killjoy relay HTTP and WebSocket API.
///
/// Transport only: callers encrypt, decrypt and verify events using `killjoy-crypto`.
#[derive(Clone)]
pub struct RelayClient {
    requests: crate::socket::Requests,
    base_url: Url,
    transport: Arc<dyn Transport>,
    connect_timeout: Duration,
    read_timeout: Duration,
    signer: Arc<dyn Signer>,
}

impl RelayClient {
    /// Creates a new relay client targeting `base_url` (e.g. `https://relay.example.com`)
    /// and authenticating requests with `signer`, using [`DEFAULT_CONNECT_TIMEOUT`]
    /// and [`DEFAULT_READ_TIMEOUT`].
    pub fn new(base_url: &str, signer: Arc<dyn Signer>) -> Result<Self, SyncError> {
        Self::with_timeouts(
            base_url,
            signer,
            DEFAULT_CONNECT_TIMEOUT,
            DEFAULT_READ_TIMEOUT,
        )
    }

    /// Creates a new relay client with explicit HTTP connect and read-idle
    /// timeouts.
    pub fn with_timeouts(
        base_url: &str,
        signer: Arc<dyn Signer>,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<Self, SyncError> {
        let transport = default_transport(connect_timeout, read_timeout)?;
        Self::with_transport_and_timeouts(
            base_url,
            transport,
            signer,
            connect_timeout,
            read_timeout,
        )
    }

    /// Creates a new relay client using a custom `reqwest::Client`.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_http_client(
        base_url: &str,
        http: reqwest::Client,
        signer: Arc<dyn Signer>,
    ) -> Result<Self, SyncError> {
        Self::with_transport(
            base_url,
            Arc::new(NativeTransport::with_http_client(http)),
            signer,
        )
    }

    /// Creates a new relay client using a caller-supplied [`Transport`].
    pub fn with_transport(
        base_url: &str,
        transport: Arc<dyn Transport>,
        signer: Arc<dyn Signer>,
    ) -> Result<Self, SyncError> {
        Self::with_transport_and_timeouts(
            base_url,
            transport,
            signer,
            DEFAULT_CONNECT_TIMEOUT,
            DEFAULT_READ_TIMEOUT,
        )
    }

    fn with_transport_and_timeouts(
        base_url: &str,
        transport: Arc<dyn Transport>,
        signer: Arc<dyn Signer>,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<Self, SyncError> {
        let url = Url::parse(base_url).map_err(|e| SyncError::InvalidUrl(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(SyncError::InvalidUrl(format!(
                "relay base URL must be http or https, got {}",
                url.scheme()
            )));
        }
        Ok(Self {
            requests: Default::default(),
            base_url: url,
            transport,
            connect_timeout,
            read_timeout,
            signer,
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    pub fn signer(&self) -> &Arc<dyn Signer> {
        &self.signer
    }

    pub fn transport(&self) -> &Arc<dyn Transport> {
        &self.transport
    }

    // --- Unauthenticated endpoints ---

    /// `GET /v1/time`
    pub async fn get_time(&self) -> Result<TimeResponse, SyncError> {
        let url = join_api_url(&self.base_url, "v1/time")?;
        self.send_json_response(HttpMethod::Get, url, None, false)
            .await
    }

    /// Estimates the clock offset between the relay and the local clock using
    /// `GET /v1/time`, correcting for half the measured round-trip time.
    pub async fn estimate_clock_offset(&self) -> Result<ClockOffset, SyncError> {
        let local_before = local_now_ms();
        let started = MonotonicInstant::now();
        let resp = self.get_time().await?;
        let rtt_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        Ok(compute_clock_offset(local_before, rtt_ms, resp.now))
    }

    /// `PUT /v1/pairings/{id}/request`
    pub async fn put_pairing_request(
        &self,
        pairing_id: &str,
        box_b64: &str,
    ) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(rename = "box")]
            data: &'a str,
        }
        let url = join_api_url(&self.base_url, &format!("v1/pairings/{pairing_id}/request"))?;
        let body = serde_json::to_vec(&Body { data: box_b64 })
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_empty_response(HttpMethod::Put, url, Some(body), false)
            .await
    }

    /// `GET /v1/pairings/{id}/request`
    pub async fn get_pairing_request(
        &self,
        pairing_id: &str,
    ) -> Result<PairingBoxResponse, SyncError> {
        let url = join_api_url(&self.base_url, &format!("v1/pairings/{pairing_id}/request"))?;
        self.send_json_response(HttpMethod::Get, url, None, false)
            .await
    }

    /// `PUT /v1/pairings/{id}/response`
    pub async fn put_pairing_response(
        &self,
        pairing_id: &str,
        box_b64: &str,
    ) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(rename = "box")]
            data: &'a str,
        }
        let url = join_api_url(
            &self.base_url,
            &format!("v1/pairings/{pairing_id}/response"),
        )?;
        let body = serde_json::to_vec(&Body { data: box_b64 })
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_empty_response(HttpMethod::Put, url, Some(body), false)
            .await
    }

    /// `GET /v1/pairings/{id}/response`
    pub async fn get_pairing_response(
        &self,
        pairing_id: &str,
    ) -> Result<PairingBoxResponse, SyncError> {
        let url = join_api_url(
            &self.base_url,
            &format!("v1/pairings/{pairing_id}/response"),
        )?;
        self.send_json_response(HttpMethod::Get, url, None, false)
            .await
    }

    // --- Authenticated account endpoints ---

    /// `POST /v1/accounts` with an optional operator `signup_token`.
    pub async fn create_account(
        &self,
        account: &AccountId,
        root_grant: &str,
        signup_token: Option<&str>,
    ) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            account: &'a AccountId,
            root_grant: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            signup_token: Option<&'a str>,
        }
        let url = join_api_url(&self.base_url, "v1/accounts")?;
        let body = serde_json::to_vec(&Body {
            account,
            root_grant,
            signup_token,
        })
        .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_empty_response(HttpMethod::Post, url, Some(body), true)
            .await
    }

    /// `POST /v1/accounts` with a `signup_ticket` issued by the accounts
    /// service (`docs/accounts.md`, "A new account").
    pub async fn create_account_with_ticket(
        &self,
        account: &AccountId,
        root_grant: &str,
        signup_ticket: &str,
    ) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            account: &'a AccountId,
            root_grant: &'a str,
            signup_ticket: &'a str,
        }
        let url = join_api_url(&self.base_url, "v1/accounts")?;
        let body = serde_json::to_vec(&Body {
            account,
            root_grant,
            signup_ticket,
        })
        .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_empty_response(HttpMethod::Post, url, Some(body), true)
            .await
    }

    /// `GET /v1/accounts/{a}`
    pub async fn get_account(&self, account: &AccountId) -> Result<AccountResponse, SyncError> {
        let url = join_api_url(&self.base_url, &format!("v1/accounts/{account}"))?;
        self.send_json_response(HttpMethod::Get, url, None, true)
            .await
    }

    /// `POST /v1/accounts/{a}/grants`
    pub async fn register_grant(&self, account: &AccountId, grant: &str) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            grant: &'a str,
        }
        let url = join_api_url(&self.base_url, &format!("v1/accounts/{account}/grants"))?;
        let body = serde_json::to_vec(&Body { grant })
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_empty_response(HttpMethod::Post, url, Some(body), true)
            .await
    }

    /// `GET /v1/accounts/{a}/grants`
    pub async fn get_grants(&self, account: &AccountId) -> Result<GrantsResponse, SyncError> {
        let url = join_api_url(&self.base_url, &format!("v1/accounts/{account}/grants"))?;
        self.send_json_response(HttpMethod::Get, url, None, true)
            .await
    }

    /// `POST /v1/accounts/{a}/revocations`
    pub async fn register_revocation(
        &self,
        account: &AccountId,
        revocation: &str,
    ) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            revocation: &'a str,
        }
        let url = join_api_url(
            &self.base_url,
            &format!("v1/accounts/{account}/revocations"),
        )?;
        let body = serde_json::to_vec(&Body { revocation })
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_empty_response(HttpMethod::Post, url, Some(body), true)
            .await
    }

    /// `POST /v1/accounts/{a}/prunes`: asks the relay to delete this client's
    /// own old events below a signed watermark (`docs/protocol.md`,
    /// "Pruning"). A relay from before pruning answers `not_found`.
    pub async fn register_prune(
        &self,
        account: &AccountId,
        prune: &str,
    ) -> Result<PruneResponse, SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            prune: &'a str,
        }
        let url = join_api_url(&self.base_url, &format!("v1/accounts/{account}/prunes"))?;
        let body = serde_json::to_vec(&Body { prune })
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_json_response(HttpMethod::Post, url, Some(body), true)
            .await
    }

    /// `PUT /v1/accounts/{a}/streams/{s}/keys/{epoch}`
    pub async fn put_stream_key(
        &self,
        account: &AccountId,
        stream: &StreamId,
        epoch: u32,
        record: &str,
    ) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            record: &'a str,
        }
        let url = join_api_url(
            &self.base_url,
            &format!("v1/accounts/{account}/streams/{stream}/keys/{epoch}"),
        )?;
        let body = serde_json::to_vec(&Body { record })
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_empty_response(HttpMethod::Put, url, Some(body), true)
            .await
    }

    /// `GET /v1/accounts/{a}/streams`
    pub async fn list_streams(&self, account: &AccountId) -> Result<StreamsResponse, SyncError> {
        let url = join_api_url(&self.base_url, &format!("v1/accounts/{account}/streams"))?;
        self.send_json_response(HttpMethod::Get, url, None, true)
            .await
    }

    /// `PUT /v1/accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}`
    pub async fn put_wrapped_key(
        &self,
        account: &AccountId,
        stream: &StreamId,
        epoch: u32,
        client: &ClientId,
        wrapped: &str,
    ) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            wrapped: &'a str,
        }
        let url = join_api_url(
            &self.base_url,
            &format!("v1/accounts/{account}/streams/{stream}/keys/{epoch}/wrapped/{client}"),
        )?;
        let body = serde_json::to_vec(&Body { wrapped })
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_empty_response(HttpMethod::Put, url, Some(body), true)
            .await
    }

    /// `GET /v1/accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}`
    pub async fn get_wrapped_key(
        &self,
        account: &AccountId,
        stream: &StreamId,
        epoch: u32,
        client: &ClientId,
    ) -> Result<WrappedKeyResponse, SyncError> {
        let url = join_api_url(
            &self.base_url,
            &format!("v1/accounts/{account}/streams/{stream}/keys/{epoch}/wrapped/{client}"),
        )?;
        self.send_json_response(HttpMethod::Get, url, None, true)
            .await
    }

    /// `POST /v1/accounts/{a}/events`
    pub async fn append_events(
        &self,
        account: &AccountId,
        events: &[Envelope],
    ) -> Result<AppendResponse, SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            events: &'a [Envelope],
        }
        let url = join_api_url(&self.base_url, &format!("v1/accounts/{account}/events"))?;
        let body = serde_json::to_vec(&Body { events })
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        let response: AppendResponse = self
            .send_json_response(HttpMethod::Post, url, Some(body), true)
            .await?;
        // A block counts from its `received` time, so a relay that answered
        // with a time far ahead would switch the block off on the device that
        // made it. See `check_stamps`.
        let now = local_now_ms();
        for accepted in &response.accepted {
            check_not_future(&accepted.id, accepted.received, now)?;
        }
        Ok(response)
    }

    /// `GET /v1/accounts/{a}/events?after={seq}&limit={n}&stream={s}`
    pub async fn fetch_events(
        &self,
        account: &AccountId,
        params: &FetchEventsParams,
    ) -> Result<FetchEventsResponse, SyncError> {
        let mut url = join_api_url(&self.base_url, &format!("v1/accounts/{account}/events"))?;
        {
            let mut pairs = url.query_pairs_mut();
            pairs.append_pair("after", &params.after.to_string());
            if let Some(limit) = params.limit {
                pairs.append_pair("limit", &limit.to_string());
            }
            for stream in &params.streams {
                pairs.append_pair("stream", stream.as_str());
            }
        }
        let response: FetchEventsResponse = self
            .send_json_response(HttpMethod::Get, url, None, true)
            .await?;
        check_stamps(&response.events, params.after, None, local_now_ms())?;
        Ok(response)
    }

    // --- WebSocket subscribe ---

    /// Opens one WebSocket subscription (`GET /v1/accounts/{a}/subscribe?after={seq}`),
    /// bounding the handshake by `config.connect_timeout`, sending `{ "t": "ping" }`
    /// every `config.ping_interval`, ending with [`SyncError::Transport`] if
    /// nothing arrives within `config.pong_timeout` of a ping, and surfacing
    /// disconnects as errors on the stream.
    pub async fn subscribe(
        &self,
        account: &AccountId,
        after: u64,
        config: SubscribeConfig,
    ) -> Result<Subscription, SyncError> {
        connect_subscription(
            self.requests.clone(),
            self.transport.as_ref(),
            &self.base_url,
            self.signer.as_ref(),
            account,
            after,
            config,
        )
        .await
    }

    /// Keeps a subscription alive across disconnects with capped exponential
    /// backoff and jitter, resuming from the last `seq` delivered.
    pub fn subscribe_resuming(
        &self,
        account: AccountId,
        after: u64,
        config: SubscribeConfig,
    ) -> ResumingSubscription {
        ResumingSubscription::new(self.clone(), account, after, config)
    }

    // --- Internal HTTP transport ---

    async fn send_raw(
        &self,
        method: HttpMethod,
        url: Url,
        body: Option<Vec<u8>>,
        authenticated: bool,
    ) -> Result<Vec<u8>, SyncError> {
        let target = path_and_query(&url);
        let body_bytes = body.as_deref().unwrap_or(&[]);

        let mut headers = Vec::new();
        if body.is_some() {
            headers.push(("content-type".to_owned(), "application/json".to_owned()));
        }
        let mut socket_response = None;
        if authenticated {
            let auth = sign_request(
                self.signer.as_ref(),
                method.as_str(),
                &target,
                local_now_ms(),
                body_bytes,
            );
            socket_response = self
                .requests
                .try_call(method, &target, &auth, body_bytes, self.read_timeout)
                .await;
            for (name, value) in auth.headers() {
                headers.push((name.to_owned(), value));
            }
        }

        let resp = if let Some(response) = socket_response {
            response
        } else {
            self.transport
                .http(HttpRequest {
                    method,
                    url: url.into(),
                    headers,
                    body,
                    connect_timeout: self.connect_timeout,
                    read_timeout: self.read_timeout,
                })
                .await?
        };
        let retry_after = parse_retry_after(resp.retry_after.as_deref());
        if !(200..300).contains(&resp.status) {
            return Err(error_from_http(resp.status, retry_after, &resp.body));
        }
        Ok(resp.body)
    }

    async fn send_json_response<T: DeserializeOwned>(
        &self,
        method: HttpMethod,
        url: Url,
        body: Option<Vec<u8>>,
        authenticated: bool,
    ) -> Result<T, SyncError> {
        let bytes = self.send_raw(method, url, body, authenticated).await?;
        serde_json::from_slice(&bytes).map_err(|e| SyncError::InvalidResponse(e.to_string()))
    }

    async fn send_empty_response(
        &self,
        method: HttpMethod,
        url: Url,
        body: Option<Vec<u8>>,
        authenticated: bool,
    ) -> Result<(), SyncError> {
        let _ = self.send_raw(method, url, body, authenticated).await?;
        Ok(())
    }
}

/// Computes clock offset from the local timestamp before the request, the
/// measured round-trip time, and the relay's reported timestamp.
pub fn compute_clock_offset(local_before: TimeMs, rtt_ms: u64, relay_now: TimeMs) -> ClockOffset {
    let half_rtt = i64::try_from(rtt_ms / 2).unwrap_or(i64::MAX);
    let local_midpoint = local_before.plus(half_rtt);
    let offset_ms = relay_now.since(local_midpoint);
    ClockOffset {
        offset_ms,
        rtt_ms,
        relay_now,
        local_midpoint,
    }
}
