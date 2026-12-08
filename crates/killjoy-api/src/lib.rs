//! Killjoy's local API: what a device's node serves to apps and agents on the
//! same device. `docs/local-api.md` is the contract.
//!
//! - The request and response types and [`ApiError`] are always built, so
//!   Android can use them without any I/O.
//! - [`Backend`] is what serves the API. The node implements it.
//! - The `server` feature adds an axum router over a backend and
//!   [`server::serve_unix`] (on Windows, `server::serve_pipe`), and
//!   [`tcp::serve_tcp`], the same API on `127.0.0.1` behind a bearer token,
//!   with the dashboard's files.
//! - The `client` feature adds [`client::Client`], a typed client over the
//!   Unix socket (on Windows, the named pipe; see [`pipe`]).
//! - The `testing` feature adds [`testing::FakeBackend`], an in-memory backend
//!   for tests of the server and its clients.

mod backend;
mod browser;
mod error;
pub mod pipe;
mod template;
mod types;

#[cfg(feature = "client")]
pub mod client;
#[cfg(all(feature = "testing", feature = "server"))]
pub mod demo;
#[cfg(any(feature = "client", feature = "server"))]
pub mod loopback;
#[cfg(feature = "router")]
pub mod server;
#[cfg(feature = "server")]
pub mod tcp;
#[cfg(feature = "testing")]
pub mod testing;

pub use backend::{Backend, WatchStream};
pub use browser::*;
pub use error::{ApiError, ErrorBody, ErrorCode};
pub use template::{
    AskSomeone, Bedtime, BlockWhen, BreakTheLoop, ContextScope, DailyLimit, EarnIt, FocusSession,
    LockNow, PlaceScope, Template, Terms, WhenScope,
};
pub use types::*;

/// Paths are under this prefix.
pub const PREFIX: &str = "/v1";
