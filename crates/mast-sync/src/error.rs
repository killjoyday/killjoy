use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Error codes defined by the Mast relay API (`docs/protocol.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelayErrorCode {
    BadRequest,
    Unauthenticated,
    Forbidden,
    NotFound,
    Conflict,
    TooLarge,
    RateLimited,
}

#[derive(Debug, Error)]
pub enum SyncError {
    /// Network, TLS, timeout, or connection failure. Safe to retry.
    #[error("transport error: {0}")]
    Transport(String),
    /// An active WebSocket subscription closed or dropped. Safe to reconnect.
    #[error("websocket disconnected: {0}")]
    Disconnected(String),
    /// A structured protocol error returned by the relay.
    #[error("relay error ({code:?}, HTTP {status}): {message}")]
    Relay {
        code: RelayErrorCode,
        message: String,
        status: u16,
    },
    /// Non-2xx HTTP response whose body did not match the relay error format.
    #[error("unexpected HTTP status {status}: {body}")]
    UnexpectedStatus { status: u16, body: String },
    /// The relay returned malformed JSON or an unexpected frame.
    #[error("invalid response: {0}")]
    InvalidResponse(String),
    /// Invalid relay base URL or path construction.
    #[error("invalid url: {0}")]
    InvalidUrl(String),
}

impl SyncError {
    /// Returns `true` when the failure is transient and should be retried with backoff.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(_) | Self::Disconnected(_) => true,
            Self::Relay {
                code: RelayErrorCode::RateLimited,
                ..
            } => true,
            Self::UnexpectedStatus { status, .. } => *status >= 500 || *status == 429,
            Self::Relay { .. } | Self::InvalidResponse(_) | Self::InvalidUrl(_) => false,
        }
    }

    /// Returns the relay error code if this is a [`SyncError::Relay`].
    pub fn relay_code(&self) -> Option<RelayErrorCode> {
        match self {
            Self::Relay { code, .. } => Some(*code),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct ErrorEnvelope {
    error: ErrorBody,
}

#[derive(Deserialize)]
struct ErrorBody {
    code: RelayErrorCode,
    message: String,
}

pub(crate) fn error_from_http(status: u16, body: &[u8]) -> SyncError {
    if let Ok(parsed) = serde_json::from_slice::<ErrorEnvelope>(body) {
        return SyncError::Relay {
            code: parsed.error.code,
            message: parsed.error.message,
            status,
        };
    }
    SyncError::UnexpectedStatus {
        status,
        body: String::from_utf8_lossy(body).into_owned(),
    }
}

pub(crate) fn code_from_status(status: u16) -> Option<RelayErrorCode> {
    match status {
        400 => Some(RelayErrorCode::BadRequest),
        401 => Some(RelayErrorCode::Unauthenticated),
        403 => Some(RelayErrorCode::Forbidden),
        404 => Some(RelayErrorCode::NotFound),
        409 => Some(RelayErrorCode::Conflict),
        413 => Some(RelayErrorCode::TooLarge),
        429 => Some(RelayErrorCode::RateLimited),
        _ => None,
    }
}
