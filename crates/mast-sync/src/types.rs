use std::time::Duration;

use mast_model::{AccountId, Envelope, EventId, StreamId, TimeMs};
use serde::{Deserialize, Serialize};

/// Response from `GET /v1/time`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimeResponse {
    pub now: TimeMs,
}

/// Estimated difference between the relay's clock and the local clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClockOffset {
    /// Estimated `relay_time - local_time` in milliseconds.
    /// Positive means the relay's clock is ahead of the local clock.
    pub offset_ms: i64,
    /// Round-trip time of the `GET /v1/time` request in milliseconds.
    pub rtt_ms: u64,
    /// The timestamp reported by the relay.
    pub relay_now: TimeMs,
    /// Local midpoint timestamp (`local_before + rtt_ms / 2`).
    pub local_midpoint: TimeMs,
}

/// Response from `GET /v1/accounts/{a}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountResponse {
    pub account: AccountId,
    /// base64url Ed25519 public keys of the account's roots.
    pub roots: Vec<String>,
    pub created_at: TimeMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredGrant {
    pub grant: String,
    pub registered_at: TimeMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredRevocation {
    pub revocation: String,
    pub registered_at: TimeMs,
}

/// Response from `GET /v1/accounts/{a}/grants`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantsResponse {
    pub grants: Vec<RegisteredGrant>,
    pub revocations: Vec<RegisteredRevocation>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamKeyRecord {
    pub stream: StreamId,
    pub epoch: u32,
    pub record: String,
}

/// Response from `GET /v1/accounts/{a}/streams`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamsResponse {
    pub streams: Vec<StreamKeyRecord>,
}

/// Response from `GET /v1/accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WrappedKeyResponse {
    pub wrapped: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcceptedEvent {
    pub id: EventId,
    pub seq: u64,
    pub received: TimeMs,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RejectedEvent {
    pub id: EventId,
    pub code: String,
}

/// Response from `POST /v1/accounts/{a}/events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendResponse {
    pub accepted: Vec<AcceptedEvent>,
    pub rejected: Vec<RejectedEvent>,
}

/// Query parameters for `GET /v1/accounts/{a}/events`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchEventsParams {
    pub after: u64,
    pub limit: Option<u32>,
    pub streams: Vec<StreamId>,
}

/// Response from `GET /v1/accounts/{a}/events`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FetchEventsResponse {
    pub events: Vec<Envelope>,
    pub next: u64,
    pub more: bool,
}

/// Response from `GET /v1/pairings/{id}/request` and `GET /v1/pairings/{id}/response`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingBoxResponse {
    #[serde(rename = "box")]
    pub data: String,
}

/// Messages delivered by a relay WebSocket subscription.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubscribeMessage {
    Hello { now: TimeMs, head: u64 },
    Events(Vec<Envelope>),
}

/// Settings for [`crate::RelayClient::subscribe_resuming`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscribeConfig {
    pub ping_interval: Duration,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for SubscribeConfig {
    fn default() -> Self {
        Self {
            ping_interval: Duration::from_secs(30),
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(60),
        }
    }
}
