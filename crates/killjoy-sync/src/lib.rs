//! Async transport client for the Killjoy relay.
//!
//! Signs requests with a [`killjoy_model::Signer`] and exposes typed methods for
//! every endpoint in `docs/protocol.md`, including WebSocket subscriptions and
//! the pairing mailbox. This crate does not encrypt, decrypt, or verify events.

mod accounts;
mod auth;
mod client;
mod error;
pub mod runtime;
mod socket;
mod subscribe;
pub mod transport;
mod types;

pub use accounts::{AccountsClient, DEFAULT_ACCOUNTS_URL};
pub use auth::{HEADER_CLIENT, HEADER_SIGNATURE, HEADER_TIME};
pub use client::{
    compute_clock_offset, RelayClient, DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT,
};
pub use error::{RelayErrorCode, SyncError};
pub use subscribe::{ResumingSubscription, Subscription};
#[cfg(target_arch = "wasm32")]
pub use transport::BrowserTransport;
#[cfg(not(target_arch = "wasm32"))]
pub use transport::NativeTransport;
pub use transport::{
    default_transport, HttpMethod, HttpRequest, HttpResponse, Transport, TransportFuture,
    WsConnection, WsIncoming, WsOutgoing,
};
pub use types::{
    AcceptedEvent, AccountResponse, AppendResponse, ClockOffset, FetchEventsParams,
    FetchEventsResponse, GrantsResponse, PairingBoxResponse, PruneResponse, RegisteredGrant,
    RegisteredPrune, RegisteredRevocation, RejectedEvent, StreamKeyRecord, StreamsResponse,
    SubscribeConfig, SubscribeMessage, TimeResponse, WrappedKeyResponse, DEFAULT_PING_INTERVAL,
    DEFAULT_PONG_TIMEOUT, DEFAULT_WS_CONNECT_TIMEOUT,
};

#[cfg(test)]
mod tests {
    use super::*;
    use killjoy_model::TimeMs;

    #[test]
    fn compute_clock_offset_accounts_for_half_rtt() {
        // Local before = 10_000, RTT = 200ms -> midpoint = 10_100.
        // Relay says 10_600 -> relay is 500ms ahead.
        let est = compute_clock_offset(TimeMs(10_000), 200, TimeMs(10_600));
        assert_eq!(est.local_midpoint, TimeMs(10_100));
        assert_eq!(est.offset_ms, 500);
        assert_eq!(est.rtt_ms, 200);
        assert_eq!(est.relay_now, TimeMs(10_600));

        // Relay behind local clock by 350ms.
        let est = compute_clock_offset(TimeMs(10_000), 100, TimeMs(9_700));
        assert_eq!(est.local_midpoint, TimeMs(10_050));
        assert_eq!(est.offset_ms, -350);
    }
}
