//! The device node: it observes the platform, records usage, evaluates and
//! enforces rules, and keeps the device in sync with its account through a
//! relay. See `docs/node.md`.

mod account;
pub mod api;
pub mod clock;
mod enforce;
pub mod error;
mod labels;
mod node;
mod state;
pub mod testing;
pub mod tracker;

pub use clock::{Clock, FakeClock, SystemClock};
pub use error::{NodeError, Result};
pub use node::{Node, NodeConfig, RevokeDevice};
