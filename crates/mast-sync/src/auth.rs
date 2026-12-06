use std::time::{SystemTime, UNIX_EPOCH};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use mast_model::{request_signing_input, Signer, TimeMs};
use sha2::{Digest, Sha256};
use url::Url;

use crate::SyncError;

pub const HEADER_CLIENT: &str = "Mast-Client";
pub const HEADER_TIME: &str = "Mast-Time";
pub const HEADER_SIGNATURE: &str = "Mast-Signature";

pub(crate) fn local_now_ms() -> TimeMs {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => TimeMs(i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
        Err(err) => {
            let ms = i64::try_from(err.duration().as_millis()).unwrap_or(i64::MAX);
            TimeMs(ms.saturating_neg())
        }
    }
}

pub(crate) fn sha256_b64(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    URL_SAFE_NO_PAD.encode(digest)
}

pub(crate) fn path_and_query(url: &Url) -> String {
    match url.query() {
        Some(q) => format!("{}?{q}", url.path()),
        None => url.path().to_owned(),
    }
}

pub(crate) struct AuthHeaders {
    pub client: String,
    pub time: String,
    pub signature: String,
}

pub(crate) fn sign_request(
    signer: &dyn Signer,
    method: &str,
    path_and_query: &str,
    time: TimeMs,
    body: &[u8],
) -> AuthHeaders {
    let body_hash = sha256_b64(body);
    let input = request_signing_input(method, path_and_query, time, &body_hash);
    let sig = signer.sign(input.as_bytes());
    AuthHeaders {
        client: signer.client().as_str().to_owned(),
        time: time.0.to_string(),
        signature: URL_SAFE_NO_PAD.encode(sig),
    }
}

/// Builds a WebSocket URL for `GET /v1/accounts/{a}/subscribe?after={seq}` with
/// `mast_client`, `mast_time` and `mast_sig` query parameters.
///
/// The three auth query parameters are excluded from the signed `path_and_query`,
/// per `docs/protocol.md`.
pub(crate) fn build_signed_ws_url(
    base_url: &Url,
    signer: &dyn Signer,
    relative_path: &str,
    after: u64,
    time: TimeMs,
) -> Result<Url, SyncError> {
    let mut url = join_api_url(base_url, relative_path)?;
    let ws_scheme = match url.scheme() {
        "http" => "ws",
        "https" => "wss",
        "ws" => "ws",
        "wss" => "wss",
        other => {
            return Err(SyncError::InvalidUrl(format!(
                "unsupported relay scheme: {other}"
            )));
        }
    };
    url.set_scheme(ws_scheme)
        .map_err(|()| SyncError::InvalidUrl("failed to switch scheme to ws/wss".into()))?;

    url.query_pairs_mut()
        .append_pair("after", &after.to_string());
    let signed_target = path_and_query(&url);
    let auth = sign_request(signer, "GET", &signed_target, time, b"");

    url.query_pairs_mut()
        .append_pair("mast_client", &auth.client)
        .append_pair("mast_time", &auth.time)
        .append_pair("mast_sig", &auth.signature);

    Ok(url)
}

pub(crate) fn join_api_url(base_url: &Url, relative_path: &str) -> Result<Url, SyncError> {
    let mut url = base_url.clone();
    let base_path = url.path().trim_end_matches('/');
    let rel = relative_path.trim_start_matches('/');
    url.set_path(&format!("{base_path}/{rel}"));
    url.set_query(None);
    url.set_fragment(None);
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use mast_model::ClientId;

    struct DummySigner(ClientId);

    impl Signer for DummySigner {
        fn client(&self) -> &ClientId {
            &self.0
        }

        fn sign(&self, message: &[u8]) -> Vec<u8> {
            message.to_vec()
        }
    }

    #[test]
    fn join_api_url_handles_trailing_slash_and_prefix() {
        let base = Url::parse("https://relay.example.com").unwrap();
        assert_eq!(
            join_api_url(&base, "v1/time").unwrap().as_str(),
            "https://relay.example.com/v1/time"
        );

        let slash = Url::parse("https://relay.example.com/").unwrap();
        assert_eq!(
            join_api_url(&slash, "v1/time").unwrap().as_str(),
            "https://relay.example.com/v1/time"
        );

        let prefixed = Url::parse("https://relay.example.com/mast/").unwrap();
        assert_eq!(
            join_api_url(&prefixed, "v1/time").unwrap().as_str(),
            "https://relay.example.com/mast/v1/time"
        );
    }

    #[test]
    fn build_signed_ws_url_uses_wss_and_excludes_auth_params_from_signing_input() {
        let base = Url::parse("https://relay.example.com").unwrap();
        let signer = DummySigner(ClientId::parse("c_abcdefghijklmnopqrstuvwxyz").unwrap());
        let url = build_signed_ws_url(
            &base,
            &signer,
            "v1/accounts/a_abcdefghijklmnopqrstuvwxyz/subscribe",
            42,
            TimeMs(1_796_500_000_000),
        )
        .unwrap();

        assert_eq!(url.scheme(), "wss");
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();
        assert_eq!(pairs[0], ("after".into(), "42".into()));
        assert_eq!(
            pairs[1],
            ("mast_client".into(), "c_abcdefghijklmnopqrstuvwxyz".into())
        );
        assert_eq!(pairs[2], ("mast_time".into(), "1796500000000".into()));

        // DummySigner echoes the signing input as its signature bytes.
        let signed_bytes = URL_SAFE_NO_PAD.decode(&pairs[3].1).unwrap();
        let signed_str = String::from_utf8(signed_bytes).unwrap();
        assert_eq!(
            signed_str,
            format!(
                "mast/request/v1\nGET\n/v1/accounts/a_abcdefghijklmnopqrstuvwxyz/subscribe?after=42\n1796500000000\n{}",
                sha256_b64(b"")
            )
        );
    }
}
