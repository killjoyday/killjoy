//! What a client of a Killjoy account makes of the events it holds: the
//! account's clients ([`Roster`]), the checks an event passes before it
//! counts ([`ingest`]), labels from the catalogue and mappings
//! ([`Labeler`]), usage derived from observed intervals ([`usage`]), and the
//! local API's read views ([`Reader`]): rules with their state, progress and
//! explanation, usage, devices and events.
//!
//! The device node (`killjoy-node`) and the web app (`killjoy-web`, compiled to
//! WebAssembly) both use it, so the dashboard shows the same answers
//! wherever it runs. It does no I/O: events come through [`History`].

pub mod history;
pub mod ingest;
pub mod labels;
pub mod places;
pub mod releases;
pub mod roster;
pub mod unlock;
pub mod usage;
pub mod view;
pub mod ways;

pub use history::{History, MemoryHistory, Query};
pub use labels::{Labeler, Labels};
pub use roster::Roster;
pub use usage::Used;
pub use view::{
    block_ends, block_next_start, first_aggregate, is_shared_aggregate, one_off_end, Reader,
};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ViewError {
    /// The question is malformed, such as a window that ends before it starts.
    #[error("{0}")]
    BadRequest(String),
    /// The events couldn't be read.
    #[error("history: {0}")]
    History(String),
    #[error("crypto: {0}")]
    Crypto(#[from] killjoy_crypto::CryptoError),
}
