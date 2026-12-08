use killjoy_api::{ApiError, ErrorCode};
use killjoy_crypto::CryptoError;
use killjoy_engine::EngineError;
use killjoy_model::ModelError;
use killjoy_platform::PlatformError;
use killjoy_store::StoreError;
use killjoy_sync::{RelayErrorCode, SyncError};
use killjoy_view::ViewError;
use thiserror::Error;

/// Everything that can go wrong in a node operation.
#[derive(Debug, Error)]
pub enum NodeError {
    /// The caller asked for something malformed or not allowed.
    #[error("{0}")]
    BadRequest(String),
    /// The caller may not do this, such as retiring someone else's rule.
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    NotFound(String),
    /// The request clashes with the node's state, such as creating an
    /// account on a device that has one.
    #[error("{0}")]
    Conflict(String),
    /// The node can't do it now, such as accepting a pairing on a device with
    /// no account.
    #[error("{0}")]
    Unavailable(String),
    #[error("store: {0}")]
    Store(#[from] StoreError),
    #[error("crypto: {0}")]
    Crypto(#[from] CryptoError),
    #[error("relay: {0}")]
    Sync(#[from] SyncError),
    #[error("engine: {0}")]
    Engine(#[from] EngineError),
    #[error("{0}")]
    View(#[from] ViewError),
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
    /// The local API error code, as in `docs/local-api.md`.
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::BadRequest(_)
            | Self::Model(_)
            | Self::Json(_)
            | Self::View(ViewError::BadRequest(_)) => ErrorCode::BadRequest,
            Self::Forbidden(_) => ErrorCode::Forbidden,
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::Conflict(_) => ErrorCode::Conflict,
            Self::Unavailable(_) => ErrorCode::Unavailable,
            Self::Sync(error) if error.is_retryable() => ErrorCode::Unavailable,
            Self::Sync(error) => match error.relay_code() {
                Some(RelayErrorCode::Unauthenticated | RelayErrorCode::Forbidden) => {
                    ErrorCode::Forbidden
                }
                Some(RelayErrorCode::NotFound) => ErrorCode::NotFound,
                Some(RelayErrorCode::Conflict) => ErrorCode::Conflict,
                Some(RelayErrorCode::BadRequest | RelayErrorCode::TooLarge) => {
                    ErrorCode::BadRequest
                }
                _ => ErrorCode::Unavailable,
            },
            _ => ErrorCode::Internal,
        }
    }

    pub(crate) fn bad(message: impl Into<String>) -> Self {
        Self::BadRequest(message.into())
    }
}

impl From<NodeError> for ApiError {
    fn from(error: NodeError) -> Self {
        ApiError::new(error.code(), error.to_string())
    }
}

impl From<ApiError> for NodeError {
    fn from(error: ApiError) -> Self {
        match error.code {
            ErrorCode::BadRequest => Self::BadRequest(error.message),
            ErrorCode::Forbidden => Self::Forbidden(error.message),
            ErrorCode::NotFound => Self::NotFound(error.message),
            ErrorCode::Conflict => Self::Conflict(error.message),
            ErrorCode::Unavailable => Self::Unavailable(error.message),
            ErrorCode::Internal => Self::Internal(error.message),
        }
    }
}

pub type Result<T, E = NodeError> = std::result::Result<T, E>;
