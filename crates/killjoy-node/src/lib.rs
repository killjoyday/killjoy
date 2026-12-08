//! The device node: it observes the platform, records usage, evaluates and
//! enforces rules, and keeps the device in sync with its account through a
//! relay. See `docs/node.md`.
//!
//! Its operations take and return the local API's types from `killjoy-api`
//! (re-exported as [`api`]), and [`Node`] implements [`killjoy_api::Backend`],
//! so the Linux service serves it as it is and Android calls it in-process.

mod account;
mod backend;
mod browser;
pub mod clock;
mod contribute;
mod enforce;
pub mod error;
mod node;
mod state;
pub mod testing;
pub mod tracker;

pub use killjoy_api as api;
pub use killjoy_store::{SecretStore, Store, StoreError};
pub use killjoy_sync::{PruneResponse, Transport, DEFAULT_ACCOUNTS_URL};

pub use clock::{Clock, FakeClock, SystemClock};
pub use error::{NodeError, Result};
pub use node::{Node, NodeConfig, DEFAULT_TIME_RELAY};
pub use state::PruneReport;
