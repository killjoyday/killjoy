//! Killjoy wire and rule types.
//!
//! This crate is the shared vocabulary of every Killjoy component. It has no I/O,
//! no randomness and no clock, so it compiles everywhere the core goes,
//! including WebAssembly. `docs/protocol.md` describes the wire format these
//! types serialize to.

mod earned;
mod envelope;
mod error;
mod event;
mod grant;
mod ids;
pub mod observe;
mod rule;
mod sign;
mod socket;
mod stream;
pub mod summary;
mod time;

pub use earned::{earlier_earned_exit, earn_detail, earned_exit, WAY_TRIGGER_MS};
pub use envelope::{Body, Decoded, Envelope, EVENT_CONTEXT, MAX_SLOT_LEN};
pub use error::ModelError;
pub use event::*;
pub use grant::*;
pub use ids::{AccountId, ClientId, EventId, PersonId, RuleId, StreamId};
pub use rule::*;
pub use sign::{request_signing_input, Signer, REQUEST_CONTEXT};
pub use socket::{SocketOp, SocketRequest, SocketResult, SOCKET_REQUESTS, SOCKET_REQUEST_LIMIT};
pub use stream::{stream_id_input, StreamClass, STREAM_CONTEXT};
pub use time::TimeMs;

/// Version of the rule model this build understands. A rule whose
/// `min_version` is higher can't be evaluated and fails closed.
pub const MODEL_VERSION: u32 = 4;
