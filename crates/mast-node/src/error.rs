use mast_crypto::CryptoError;
use mast_engine::EngineError;
use mast_model::ModelError;
use mast_platform::PlatformError;
use mast_store::StoreError;
use mast_sync::SyncError;
use thiserror::Error;

/// Everything that can go wrong in a node operation.
#[derive(Debug, Error)]
pub enum NodeError {
    /// The caller asked for something malformed or not allowed.
    #[error("{0}")]
    BadRequest(String),
    #[error("{0} not found")]
    NotFound(String),
    /// The node isn't in a state where this makes sense, such as accepting a
    /// pairing on a device with no account.
    #[error("{0}")]
    Conflict(String),
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("crypto: {0}")]
    Crypto(#[from] CryptoError),
    #[error("relay: {0}")]
    Sync(#[from] SyncError),
    #[error("engine: {0}")]
    Engine(#[from] EngineError),
    #[error("model: {0}")]
    Model(#[from] ModelError),
    #[error("platform: {0}")]
    Platform(#[from] PlatformError),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// The node is shutting down or a lock was poisoned by a panic.
    #[error("{0}")]
    Internal(String),
}

impl NodeError {
    /// The error code the local API reports, as in `docs/local-api.md`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::BadRequest(_) | Self::Model(_) | Self::Json(_) => "bad_request",
            Self::NotFound(_) => "not_found",
            Self::Conflict(_) => "conflict",
            Self::Sync(error) if error.is_retryable() => "unavailable",
            Self::Sync(_) => "relay",
            _ => "internal",
        }
    }

    pub(crate) fn bad(message: impl Into<String>) -> Self {
        Self::BadRequest(message.into())
    }
}

pub type Result<T, E = NodeError> = std::result::Result<T, E>;
