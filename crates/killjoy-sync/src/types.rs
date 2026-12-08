use std::time::Duration;

use killjoy_crypto::MAX_REQUEST_SKEW_MS;
use killjoy_model::{AccountId, Envelope, EventId, StreamId, TimeMs};
use serde::{Deserialize, Serialize};

use crate::SyncError;

/// Checks the `seq` and `received` the relay put on a run of events, which no
/// signature covers. Every delay in the rule model is counted from `received`,
/// so a relay that could stamp freely could put off a block by dating it in
/// the future, or cut a delay short by dating an allow in the past.
///
/// An honest relay numbers events in the order it accepts them and its clock
/// never goes back, so in the order delivered `seq` strictly rises from
/// `after` and `received` never falls. It also refuses requests whose time is
/// more than five minutes from its own, so a `received` more than that far
/// ahead of this device's clock can't be honest either.
///
/// Returns the last `seq` and `received`, for checking the next run. A relay
/// that fails this is treated as a relay that is down: the caller gets an
/// error and the events are not passed on.
pub(crate) fn check_stamps(
    events: &[Envelope],
    after: u64,
    newest: Option<TimeMs>,
    local_now: TimeMs,
) -> Result<(u64, Option<TimeMs>), SyncError> {
    let (mut after, mut newest) = (after, newest);
    for event in events {
        let (Some(seq), Some(received)) = (event.seq, event.received) else {
            return Err(SyncError::InvalidResponse(format!(
                "event {} has no seq or received",
                event.id
            )));
        };
        if seq <= after {
            return Err(SyncError::InvalidResponse(format!(
                "event {} has seq {seq}, not after {after}",
                event.id
            )));
        }
        if newest.is_some_and(|newest| received < newest) {
            return Err(SyncError::InvalidResponse(format!(
                "event {} (seq {seq}) is stamped earlier than the event before it",
                event.id
            )));
        }
        check_not_future(&event.id, received, local_now)?;
        after = seq;
        newest = Some(received);
    }
    Ok((after, newest))
}

/// Refuses a `received` further ahead of this device's clock than the relay
/// lets a request's time be from its own.
pub(crate) fn check_not_future(
    id: &EventId,
    received: TimeMs,
    local_now: TimeMs,
) -> Result<(), SyncError> {
    if received.since(local_now) > MAX_REQUEST_SKEW_MS {
        return Err(SyncError::InvalidResponse(format!(
            "event {id} is stamped {} s in the future",
            received.since(local_now) / 1000
        )));
    }
    Ok(())
}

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredPrune {
    pub prune: String,
    pub registered_at: TimeMs,
}

/// Response from `GET /v1/accounts/{a}/grants`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantsResponse {
    pub grants: Vec<RegisteredGrant>,
    pub revocations: Vec<RegisteredRevocation>,
    /// The newest prune record of each client and stream. A relay from
    /// before pruning lists none.
    #[serde(default)]
    pub prunes: Vec<RegisteredPrune>,
}

/// Response from `POST /v1/accounts/{a}/prunes`: what this request deleted,
/// and what the client and the account store afterwards, as the quotas count
/// it. Registering the same record again deletes nothing and gives zeros.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PruneResponse {
    pub registered_at: TimeMs,
    /// Events deleted.
    pub events: u64,
    /// Stored envelope bytes deleted.
    pub bytes: u64,
    /// Slot-replacement records deleted.
    pub tombstones: u64,
    pub client_bytes: u64,
    pub account_bytes: u64,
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
    Hello {
        now: TimeMs,
        head: u64,
    },
    Events(Vec<Envelope>),
    /// A [`crate::ResumingSubscription`] lost its connection (or failed to
    /// connect) with a retryable error and is backing off before retrying.
    Disconnected {
        reason: String,
    },
}

/// Default interval between WebSocket `{"t":"ping"}` keepalive frames.
pub const DEFAULT_PING_INTERVAL: Duration = Duration::from_secs(30);
/// Default deadline for any message or control frame from the relay after
/// sending a ping before treating the subscription as dead.
pub const DEFAULT_PONG_TIMEOUT: Duration = Duration::from_secs(10);
/// Default timeout for establishing the WebSocket connection and upgrade
/// handshake.
pub const DEFAULT_WS_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);

/// Settings for [`crate::RelayClient::subscribe`] and
/// [`crate::RelayClient::subscribe_resuming`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscribeConfig {
    pub ping_interval: Duration,
    /// How long to wait for any frame from the relay after sending a ping
    /// before ending the subscription with [`crate::SyncError::Transport`].
    pub pong_timeout: Duration,
    /// How long to wait for the WebSocket connect and upgrade handshake.
    pub connect_timeout: Duration,
    pub initial_backoff: Duration,
    pub max_backoff: Duration,
}

impl Default for SubscribeConfig {
    fn default() -> Self {
        Self {
            ping_interval: DEFAULT_PING_INTERVAL,
            pong_timeout: DEFAULT_PONG_TIMEOUT,
            connect_timeout: DEFAULT_WS_CONNECT_TIMEOUT,
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(60),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_grants_listing_from_a_relay_before_pruning_has_no_prunes() {
        let old: GrantsResponse =
            serde_json::from_str(r#"{"grants":[],"revocations":[]}"#).unwrap();
        assert!(old.prunes.is_empty());
        let new: GrantsResponse = serde_json::from_str(
            r#"{"grants":[],"revocations":[],"prunes":[{"prune":"e30.AA","registered_at":5}]}"#,
        )
        .unwrap();
        assert_eq!(
            new.prunes,
            vec![RegisteredPrune {
                prune: "e30.AA".into(),
                registered_at: TimeMs(5),
            }]
        );
    }
}
