use std::time::Duration;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Upper bound on an honoured `Retry-After` header so a misbehaving server
/// cannot stall a client indefinitely.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);

/// Error codes defined by the Killjoy relay API (`docs/protocol.md`).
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
    QuotaExceeded,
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
        retry_after: Option<Duration>,
    },
    /// Non-2xx HTTP response whose body did not match the relay error format.
    #[error("unexpected HTTP status {status}: {body}")]
    UnexpectedStatus {
        status: u16,
        body: String,
        retry_after: Option<Duration>,
    },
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

    /// Returns the parsed `Retry-After` wait duration if the response included one.
    pub fn retry_after(&self) -> Option<Duration> {
        match self {
            Self::Relay { retry_after, .. } | Self::UnexpectedStatus { retry_after, .. } => {
                *retry_after
            }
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

pub(crate) fn error_from_http(
    status: u16,
    retry_after: Option<Duration>,
    body: &[u8],
) -> SyncError {
    if let Ok(parsed) = serde_json::from_slice::<ErrorEnvelope>(body) {
        return SyncError::Relay {
            code: parsed.error.code,
            message: parsed.error.message,
            status,
            retry_after,
        };
    }
    SyncError::UnexpectedStatus {
        status,
        body: String::from_utf8_lossy(body).into_owned(),
        retry_after,
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn code_from_status(status: u16) -> Option<RelayErrorCode> {
    match status {
        400 => Some(RelayErrorCode::BadRequest),
        401 => Some(RelayErrorCode::Unauthenticated),
        403 => Some(RelayErrorCode::Forbidden),
        404 => Some(RelayErrorCode::NotFound),
        409 => Some(RelayErrorCode::Conflict),
        413 => Some(RelayErrorCode::TooLarge),
        429 => Some(RelayErrorCode::RateLimited),
        507 => Some(RelayErrorCode::QuotaExceeded),
        _ => None,
    }
}

/// Parses an HTTP `Retry-After` header value (delta-seconds or IMF-fixdate per
/// RFC 9110 §10.2.3), clamped to [`MAX_RETRY_AFTER`].
pub(crate) fn parse_retry_after(raw: Option<&str>) -> Option<Duration> {
    let value = raw?.trim();
    if value.is_empty() {
        return None;
    }
    if let Ok(secs) = value.parse::<u64>() {
        return Some(Duration::from_secs(secs).min(MAX_RETRY_AFTER));
    }
    let target_secs = parse_imf_fixdate(value)?;
    let now_secs = u64::try_from(crate::runtime::local_now_ms().0 / 1_000).ok()?;
    let delta = target_secs.saturating_sub(now_secs);
    Some(Duration::from_secs(delta).min(MAX_RETRY_AFTER))
}

/// Parses an RFC 9110 IMF-fixdate (`Sun, 06 Nov 1994 08:49:37 GMT`) into Unix
/// seconds.
fn parse_imf_fixdate(s: &str) -> Option<u64> {
    let (_, rest) = s.split_once(", ")?;
    let mut parts = rest.split_ascii_whitespace();
    let day: i64 = parts.next()?.parse().ok()?;
    let month: i64 = match parts.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = parts.next()?.parse().ok()?;
    let time = parts.next()?;
    if parts.next()? != "GMT" || parts.next().is_some() {
        return None;
    }
    let mut hms = time.split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;
    if hms.next().is_some()
        || !(1..=31).contains(&day)
        || !(1970..=9999).contains(&year)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    // Howard Hinnant's days-from-civil algorithm.
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let m = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + hour * 3_600 + minute * 60 + second;
    u64::try_from(secs).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_delta_seconds_and_caps_retry_after() {
        assert_eq!(parse_retry_after(Some("12")), Some(Duration::from_secs(12)));
        assert_eq!(parse_retry_after(Some(" 0 ")), Some(Duration::from_secs(0)));
        assert_eq!(parse_retry_after(Some("99999")), Some(MAX_RETRY_AFTER));
        assert_eq!(parse_retry_after(Some("")), None);
        assert_eq!(parse_retry_after(Some("not-a-number")), None);
        assert_eq!(parse_retry_after(None), None);
    }

    #[test]
    fn parses_imf_fixdate_retry_after() {
        assert_eq!(
            parse_imf_fixdate("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784_111_777)
        );
        // Past date clamps to 0 seconds.
        assert_eq!(
            parse_retry_after(Some("Sun, 06 Nov 1994 08:49:37 GMT")),
            Some(Duration::ZERO)
        );
    }
}
