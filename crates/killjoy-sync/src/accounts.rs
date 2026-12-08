//! Async HTTP client for the Killjoy accounts service (`docs/accounts.md`).
//!
//! Handles only the three unauthenticated link endpoints:
//! - `POST /v1/links`
//! - `GET /v1/links/{id}/answer`
//! - `PUT /v1/links/{id}/bundle`

use std::sync::Arc;
use std::time::Duration;

use killjoy_model::{ClientKind, LinkPurpose};
use serde::Serialize;
use url::Url;

use crate::auth::join_api_url;
use crate::client::{DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT};
use crate::error::{error_from_http, parse_retry_after};
#[cfg(not(target_arch = "wasm32"))]
use crate::transport::NativeTransport;
use crate::transport::{default_transport, HttpMethod, HttpRequest, Transport};
use crate::types::PairingBoxResponse;
use crate::SyncError;

/// Default address of the Killjoy accounts service (`docs/accounts.md`).
pub const DEFAULT_ACCOUNTS_URL: &str = "https://accounts.killjoy.day";

/// Client for the accounts service's device-link endpoints.
#[derive(Clone)]
pub struct AccountsClient {
    base_url: Url,
    transport: Arc<dyn Transport>,
    connect_timeout: Duration,
    read_timeout: Duration,
}

impl AccountsClient {
    /// Creates a new accounts client targeting `base_url` (for example
    /// [`DEFAULT_ACCOUNTS_URL`]).
    pub fn new(base_url: &str) -> Result<Self, SyncError> {
        Self::with_timeouts(base_url, DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT)
    }

    pub fn with_timeouts(
        base_url: &str,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<Self, SyncError> {
        let transport = default_transport(connect_timeout, read_timeout)?;
        Self::with_transport_and_timeouts(base_url, transport, connect_timeout, read_timeout)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub fn with_http_client(base_url: &str, http: reqwest::Client) -> Result<Self, SyncError> {
        Self::with_transport(base_url, Arc::new(NativeTransport::with_http_client(http)))
    }

    /// Creates a new accounts client using a caller-supplied [`Transport`].
    pub fn with_transport(
        base_url: &str,
        transport: Arc<dyn Transport>,
    ) -> Result<Self, SyncError> {
        Self::with_transport_and_timeouts(
            base_url,
            transport,
            DEFAULT_CONNECT_TIMEOUT,
            DEFAULT_READ_TIMEOUT,
        )
    }

    fn with_transport_and_timeouts(
        base_url: &str,
        transport: Arc<dyn Transport>,
        connect_timeout: Duration,
        read_timeout: Duration,
    ) -> Result<Self, SyncError> {
        let url = Url::parse(base_url.trim()).map_err(|e| SyncError::InvalidUrl(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(SyncError::InvalidUrl(format!(
                "accounts service URL must be http or https, got {}",
                url.scheme()
            )));
        }
        Ok(Self {
            base_url: url,
            transport,
            connect_timeout,
            read_timeout,
        })
    }

    pub fn base_url(&self) -> &Url {
        &self.base_url
    }

    /// The browser URL to open or show for link `id`: `{base}/link/{id}`.
    pub fn link_url(&self, id: &str) -> Result<String, SyncError> {
        join_api_url(&self.base_url, &format!("link/{id}")).map(|u| u.to_string())
    }

    /// `POST /v1/links`
    pub async fn create_link(
        &self,
        id: &str,
        key_b64: &str,
        name: &str,
        kind: ClientKind,
        purpose: LinkPurpose,
        return_to: Option<&str>,
    ) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
            key: &'a str,
            name: &'a str,
            kind: ClientKind,
            purpose: LinkPurpose,
            #[serde(rename = "return", skip_serializing_if = "Option::is_none")]
            return_to: Option<&'a str>,
        }
        let url = join_api_url(&self.base_url, "v1/links")?;
        let body = serde_json::to_vec(&Body {
            id,
            key: key_b64,
            name,
            kind,
            purpose,
            return_to,
        })
        .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_raw(HttpMethod::Post, url, Some(body)).await?;
        Ok(())
    }

    /// `GET /v1/links/{id}/answer` (with `?code=...` for same-device links)
    pub async fn get_link_answer(
        &self,
        id: &str,
        code: Option<&str>,
    ) -> Result<PairingBoxResponse, SyncError> {
        let mut url = join_api_url(&self.base_url, &format!("v1/links/{id}/answer"))?;
        if let Some(code) = code {
            url.query_pairs_mut().append_pair("code", code);
        }
        let bytes = self.send_raw(HttpMethod::Get, url, None).await?;
        serde_json::from_slice(&bytes)
            .map_err(|e| SyncError::InvalidResponse(format!("malformed link answer response: {e}")))
    }

    /// `PUT /v1/links/{id}/bundle`
    pub async fn put_link_bundle(&self, id: &str, box_b64: &str) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(rename = "box")]
            data: &'a str,
        }
        let url = join_api_url(&self.base_url, &format!("v1/links/{id}/bundle"))?;
        let body = serde_json::to_vec(&Body { data: box_b64 })
            .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_raw(HttpMethod::Put, url, Some(body)).await?;
        Ok(())
    }

    async fn send_raw(
        &self,
        method: HttpMethod,
        url: Url,
        body: Option<Vec<u8>>,
    ) -> Result<Vec<u8>, SyncError> {
        let mut headers = Vec::new();
        if body.is_some() {
            headers.push(("content-type".to_owned(), "application/json".to_owned()));
        }
        let resp = self
            .transport
            .http(HttpRequest {
                method,
                url: url.into(),
                headers,
                body,
                connect_timeout: self.connect_timeout,
                read_timeout: self.read_timeout,
            })
            .await?;
        let retry_after = parse_retry_after(resp.retry_after.as_deref());
        if (200..300).contains(&resp.status) {
            return Ok(resp.body);
        }
        Err(error_from_http(resp.status, retry_after, &resp.body))
    }
}
