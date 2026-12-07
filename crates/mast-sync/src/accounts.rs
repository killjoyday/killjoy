//! Async HTTP client for the Mast accounts service (`docs/accounts.md`).
//!
//! Handles only the three unauthenticated link endpoints:
//! - `POST /v1/links`
//! - `GET /v1/links/{id}/answer`
//! - `PUT /v1/links/{id}/bundle`

use std::time::Duration;

use mast_model::{ClientKind, LinkPurpose};
use reqwest::Method;
use serde::Serialize;
use url::Url;

use crate::auth::join_api_url;
use crate::client::{DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT};
use crate::error::{error_from_http, parse_retry_after};
use crate::types::PairingBoxResponse;
use crate::SyncError;

/// Default address of the Mast accounts service (`docs/accounts.md`).
pub const DEFAULT_ACCOUNTS_URL: &str = "https://accounts.mast.day";

/// Client for the accounts service's device-link endpoints.
#[derive(Clone)]
pub struct AccountsClient {
    base_url: Url,
    http: reqwest::Client,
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
        let http = reqwest::Client::builder()
            .connect_timeout(connect_timeout)
            .read_timeout(read_timeout)
            .build()
            .map_err(|e| SyncError::Transport(e.to_string()))?;
        Self::with_http_client(base_url, http)
    }

    pub fn with_http_client(base_url: &str, http: reqwest::Client) -> Result<Self, SyncError> {
        let url = Url::parse(base_url.trim()).map_err(|e| SyncError::InvalidUrl(e.to_string()))?;
        if !matches!(url.scheme(), "http" | "https") {
            return Err(SyncError::InvalidUrl(format!(
                "accounts service URL must be http or https, got {}",
                url.scheme()
            )));
        }
        Ok(Self {
            base_url: url,
            http,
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
    ) -> Result<(), SyncError> {
        #[derive(Serialize)]
        struct Body<'a> {
            id: &'a str,
            key: &'a str,
            name: &'a str,
            kind: ClientKind,
            purpose: LinkPurpose,
        }
        let url = join_api_url(&self.base_url, "v1/links")?;
        let body = serde_json::to_vec(&Body {
            id,
            key: key_b64,
            name,
            kind,
            purpose,
        })
        .map_err(|e| SyncError::InvalidResponse(e.to_string()))?;
        self.send_raw(Method::POST, url, Some(body)).await?;
        Ok(())
    }

    /// `GET /v1/links/{id}/answer`
    pub async fn get_link_answer(&self, id: &str) -> Result<PairingBoxResponse, SyncError> {
        let url = join_api_url(&self.base_url, &format!("v1/links/{id}/answer"))?;
        let bytes = self.send_raw(Method::GET, url, None).await?;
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
        self.send_raw(Method::PUT, url, Some(body)).await?;
        Ok(())
    }

    async fn send_raw(
        &self,
        method: Method,
        url: Url,
        body: Option<Vec<u8>>,
    ) -> Result<Vec<u8>, SyncError> {
        let label = format!("{method} {}", url.path());
        let mut req = self.http.request(method, url);
        if let Some(bytes) = body {
            req = req
                .header(reqwest::header::CONTENT_TYPE, "application/json")
                .body(bytes);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| SyncError::Transport(format!("{label}: {e}")))?;
        let status = resp.status().as_u16();
        let retry_after = parse_retry_after(
            resp.headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|v| v.to_str().ok()),
        );
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| SyncError::Transport(format!("{label}: {e}")))?;
        if (200..300).contains(&status) {
            return Ok(bytes.to_vec());
        }
        Err(error_from_http(status, retry_after, &bytes))
    }
}
