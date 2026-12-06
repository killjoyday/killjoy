//! Relay request authentication. See "Request authentication" in
//! `docs/protocol.md`.

use mast_model::{request_signing_input, ClientId, Signer, TimeMs};

use crate::encoding::{b64, sha256_b64};
use crate::error::CryptoError;
use crate::keys::SignPublicKey;

pub const CLIENT_HEADER: &str = "Mast-Client";
pub const TIME_HEADER: &str = "Mast-Time";
pub const SIGNATURE_HEADER: &str = "Mast-Signature";

/// How far a request's time may be from the relay's clock.
pub const MAX_REQUEST_SKEW_MS: i64 = 5 * TimeMs::MINUTE;

/// The three `Mast-*` values that authenticate one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestAuth {
    pub client: ClientId,
    pub time: TimeMs,
    /// base64url Ed25519 signature.
    pub signature: String,
}

impl RequestAuth {
    /// Header names and values, in the order the protocol lists them.
    pub fn headers(&self) -> [(&'static str, String); 3] {
        [
            (CLIENT_HEADER, self.client.to_string()),
            (TIME_HEADER, self.time.0.to_string()),
            (SIGNATURE_HEADER, self.signature.clone()),
        ]
    }
}

/// Signs a request. `path_and_query` is exactly as sent, for example
/// `/v1/accounts/a_…/events?after=10`. `body` is empty when there is none.
pub fn sign_request(
    signer: &dyn Signer,
    method: &str,
    path_and_query: &str,
    time: TimeMs,
    body: &[u8],
) -> RequestAuth {
    let input = request_signing_input(method, path_and_query, time, &sha256_b64(body));
    RequestAuth {
        client: signer.client().clone(),
        time,
        signature: b64(&signer.sign(input.as_bytes())),
    }
}

/// Checks a request as the relay does: `key` belongs to the named client,
/// the time is within [`MAX_REQUEST_SKEW_MS`] of `now`, and the signature
/// verifies.
pub fn verify_request(
    auth: &RequestAuth,
    key: &SignPublicKey,
    method: &str,
    path_and_query: &str,
    body: &[u8],
    now: TimeMs,
) -> Result<(), CryptoError> {
    key.check_client(&auth.client)?;
    let skew_ms = auth.time.since(now);
    if skew_ms.abs() > MAX_REQUEST_SKEW_MS {
        return Err(CryptoError::ClockSkew { skew_ms });
    }
    let input = request_signing_input(method, path_and_query, auth.time, &sha256_b64(body));
    key.verify_b64(input.as_bytes(), &auth.signature)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keys::Identity;

    const NOW: TimeMs = TimeMs(1_796_500_000_000);

    #[test]
    fn signed_requests_verify() {
        let identity = Identity::generate();
        let auth = sign_request(&identity, "POST", "/v1/accounts/a_x/events", NOW, b"{}");
        let verify = |method, path, body: &[u8], now| {
            verify_request(&auth, identity.sign_key(), method, path, body, now)
        };
        assert!(verify("POST", "/v1/accounts/a_x/events", b"{}", NOW).is_ok());
        assert!(verify(
            "POST",
            "/v1/accounts/a_x/events",
            b"{}",
            NOW.plus(MAX_REQUEST_SKEW_MS)
        )
        .is_ok());
        assert_eq!(
            verify("GET", "/v1/accounts/a_x/events", b"{}", NOW),
            Err(CryptoError::BadSignature)
        );
        assert_eq!(
            verify("POST", "/v1/accounts/a_y/events", b"{}", NOW),
            Err(CryptoError::BadSignature)
        );
        assert_eq!(
            verify("POST", "/v1/accounts/a_x/events", b"{ }", NOW),
            Err(CryptoError::BadSignature)
        );
        assert_eq!(
            verify(
                "POST",
                "/v1/accounts/a_x/events",
                b"{}",
                NOW.minus(MAX_REQUEST_SKEW_MS + 1)
            ),
            Err(CryptoError::ClockSkew {
                skew_ms: MAX_REQUEST_SKEW_MS + 1
            })
        );
        assert_eq!(
            verify_request(
                &auth,
                Identity::generate().sign_key(),
                "POST",
                "/v1/accounts/a_x/events",
                b"{}",
                NOW
            ),
            Err(CryptoError::ClientMismatch(identity.client_id().clone()))
        );
    }

    #[test]
    fn headers_carry_the_three_values() {
        let identity = Identity::generate();
        let auth = sign_request(&identity, "GET", "/v1/time", NOW, b"");
        let headers = auth.headers();
        assert_eq!(
            headers[0],
            (CLIENT_HEADER, identity.client_id().to_string())
        );
        assert_eq!(headers[1], (TIME_HEADER, "1796500000000".to_owned()));
        assert_eq!(headers[2].1, auth.signature);
    }
}
