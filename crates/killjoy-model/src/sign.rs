use crate::{ClientId, TimeMs};

pub const REQUEST_CONTEXT: &str = "killjoy/request/v1";

/// Something that can sign as one client. The device node holds the key;
/// transport code only needs this.
pub trait Signer: Send + Sync {
    fn client(&self) -> &ClientId;
    /// An Ed25519 signature over `message`.
    fn sign(&self, message: &[u8]) -> Vec<u8>;
}

/// The string a client signs to authenticate one relay request.
/// `body_sha256_b64` is base64url(SHA-256(body bytes)); hash the empty string
/// when there is no body.
pub fn request_signing_input(
    method: &str,
    path_and_query: &str,
    time: TimeMs,
    body_sha256_b64: &str,
) -> String {
    format!(
        "{REQUEST_CONTEXT}\n{method}\n{path_and_query}\n{}\n{body_sha256_b64}",
        time.0
    )
}
