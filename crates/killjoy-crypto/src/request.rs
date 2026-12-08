//! Relay request authentication. See "Request authentication" in
//! `docs/protocol.md`.

use killjoy_model::{request_signing_input, ClientId, Signer, TimeMs};

use crate::encoding::{b64, sha256_b64};
use crate::error::{malformed, CryptoError};
use crate::keys::SignPublicKey;

pub const CLIENT_HEADER: &str = "Killjoy-Client";
pub const TIME_HEADER: &str = "Killjoy-Time";
pub const SIGNATURE_HEADER: &str = "Killjoy-Signature";

pub const CLIENT_QUERY: &str = "killjoy_client";
pub const TIME_QUERY: &str = "killjoy_time";
pub const SIGNATURE_QUERY: &str = "killjoy_sig";

/// How far a request's time may be from the relay's clock.
pub const MAX_REQUEST_SKEW_MS: i64 = 5 * TimeMs::MINUTE;

/// The three `Killjoy-*` values that authenticate one request.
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

    /// Query parameter names and values for WebSocket upgrades, in the order
    /// the protocol lists them.
    pub fn query_params(&self) -> [(&'static str, String); 3] {
        [
            (CLIENT_QUERY, self.client.to_string()),
            (TIME_QUERY, self.time.0.to_string()),
            (SIGNATURE_QUERY, self.signature.clone()),
        ]
    }

    /// Appends `killjoy_client`, `killjoy_time` and `killjoy_sig` to `path_and_query`.
    /// The existing parameters keep their order and encoding.
    pub fn append_query(&self, path_and_query: &str) -> String {
        let sep = if path_and_query.contains('?') {
            if path_and_query.ends_with('?') || path_and_query.ends_with('&') {
                ""
            } else {
                "&"
            }
        } else {
            "?"
        };
        format!(
            "{path_and_query}{sep}{CLIENT_QUERY}={}&{TIME_QUERY}={}&{SIGNATURE_QUERY}={}",
            self.client, self.time.0, self.signature
        )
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

/// Signs a WebSocket upgrade `GET` request (empty body) and returns
/// `path_and_query` with `killjoy_client`, `killjoy_time` and `killjoy_sig` appended.
pub fn sign_websocket_request(signer: &dyn Signer, path_and_query: &str, time: TimeMs) -> String {
    sign_request(signer, "GET", path_and_query, time, b"").append_query(path_and_query)
}

/// Splits a WebSocket upgrade `path_and_query` into the signed path (with
/// `killjoy_client`, `killjoy_time` and `killjoy_sig` removed, keeping the other
/// parameters in their original order and encoding, and dropping `?` if none
/// remain) and the extracted [`RequestAuth`].
pub fn strip_auth_query(path_and_query: &str) -> Result<(String, RequestAuth), CryptoError> {
    let (path, query) = path_and_query
        .split_once('?')
        .ok_or_else(|| malformed("websocket auth", "missing query string"))?;
    let mut client = None;
    let mut time = None;
    let mut signature = None;
    let mut kept = Vec::new();
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (key, value) = match part.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (part, None),
        };
        match key {
            CLIENT_QUERY => {
                if client.is_none() {
                    client = value;
                }
            }
            TIME_QUERY => {
                if time.is_none() {
                    time = value;
                }
            }
            SIGNATURE_QUERY => {
                if signature.is_none() {
                    signature = value;
                }
            }
            _ => kept.push(part),
        }
    }
    let client_str = client.ok_or_else(|| malformed("websocket auth", "missing killjoy_client"))?;
    let time_str = time.ok_or_else(|| malformed("websocket auth", "missing killjoy_time"))?;
    let sig_str = signature.ok_or_else(|| malformed("websocket auth", "missing killjoy_sig"))?;
    let client = ClientId::parse(client_str)?;
    if time_str.is_empty() || !time_str.bytes().all(|b| b.is_ascii_digit()) {
        return Err(malformed("websocket auth", "bad killjoy_time"));
    }
    let time_ms = time_str
        .parse::<i64>()
        .map(TimeMs)
        .map_err(|_| malformed("websocket auth", "bad killjoy_time"))?;
    let signed_path = if kept.is_empty() {
        path.to_owned()
    } else {
        format!("{path}?{}", kept.join("&"))
    };
    Ok((
        signed_path,
        RequestAuth {
            client,
            time: time_ms,
            signature: sig_str.to_owned(),
        },
    ))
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

/// Checks a WebSocket upgrade request authenticated via query parameters and
/// returns the signed `path_and_query` with the auth parameters removed.
pub fn verify_websocket_request(
    path_and_query: &str,
    key: &SignPublicKey,
    now: TimeMs,
) -> Result<String, CryptoError> {
    let (signed_path, auth) = strip_auth_query(path_and_query)?;
    verify_request(&auth, key, "GET", &signed_path, b"", now)?;
    Ok(signed_path)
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

    #[test]
    fn websocket_query_auth_round_trips_with_and_without_params() {
        let identity = Identity::generate();

        let with_after = "/v1/accounts/a_x/subscribe?after=5";
        let signed = sign_websocket_request(&identity, with_after, NOW);
        assert!(signed.starts_with("/v1/accounts/a_x/subscribe?after=5&killjoy_client="));
        assert_eq!(
            verify_websocket_request(&signed, identity.sign_key(), NOW).unwrap(),
            with_after
        );

        let bare = "/v1/accounts/a_x/subscribe";
        let signed_bare = sign_websocket_request(&identity, bare, NOW);
        assert!(signed_bare.starts_with("/v1/accounts/a_x/subscribe?killjoy_client="));
        assert_eq!(
            verify_websocket_request(&signed_bare, identity.sign_key(), NOW).unwrap(),
            bare
        );

        // Other parameters keep their order and encoding, even if auth params
        // appear in the middle.
        let encoded = "/v1/accounts/a_x/subscribe?a=1%202&b=3";
        let auth = sign_request(&identity, "GET", encoded, NOW, b"");
        let interleaved = format!(
            "/v1/accounts/a_x/subscribe?a=1%202&killjoy_client={}&killjoy_time={}&b=3&killjoy_sig={}",
            auth.client, auth.time.0, auth.signature
        );
        assert_eq!(
            verify_websocket_request(&interleaved, identity.sign_key(), NOW).unwrap(),
            encoded
        );

        // Tampering with another query parameter fails verification.
        let tampered = signed.replace("after=5", "after=6");
        assert_eq!(
            verify_websocket_request(&tampered, identity.sign_key(), NOW),
            Err(CryptoError::BadSignature)
        );
    }
}
