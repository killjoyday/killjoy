//! The pairing mailbox. See "Pairing mailbox" in `docs/protocol.md`.

use chacha20poly1305::aead::Aead;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};
use mast_model::{PairingRequest, PairingResponse, PAIRING_CONTEXT};
use serde::de::DeserializeOwned;
use serde::Serialize;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::encoding::{b64, base32, from_b64, from_base32, hkdf32, random, sha256};
use crate::error::{malformed, CryptoError};

const SECRET_LEN: usize = 10;
const NONCE_LEN: usize = 12;

/// The 10-byte secret a new device shows as a 16-character code. Whoever
/// knows it can read and write the mailbox.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct PairingSecret([u8; SECRET_LEN]);

impl PairingSecret {
    pub fn generate() -> Self {
        Self(random())
    }

    pub fn from_bytes(bytes: [u8; SECRET_LEN]) -> Self {
        Self(bytes)
    }

    /// The 16 lower-case base32 characters a person reads or types.
    pub fn code(&self) -> Zeroizing<String> {
        Zeroizing::new(base32(&self.0))
    }

    /// Parses a typed code. Case, spaces and hyphens are ignored.
    pub fn from_code(code: &str) -> Result<Self, CryptoError> {
        let cleaned = Zeroizing::new(
            code.chars()
                .filter(|c| !c.is_whitespace() && *c != '-')
                .collect::<String>()
                .to_ascii_lowercase(),
        );
        let bytes = Zeroizing::new(from_base32(&cleaned)?);
        <[u8; SECRET_LEN]>::try_from(bytes.as_slice())
            .map(Self)
            .map_err(|_| malformed("pairing code", "expected 16 base32 characters"))
    }

    /// The mailbox id: base32(SHA-256("mast/pairing/v1\n" + secret)[0..10]).
    pub fn id(&self) -> String {
        let mut input = Zeroizing::new(format!("{PAIRING_CONTEXT}\n").into_bytes());
        input.extend_from_slice(&self.0);
        base32(&sha256(&input)[..10])
    }

    /// Encrypts the new device's request, as the base64url `box`.
    pub fn seal_request(&self, request: &PairingRequest) -> String {
        self.seal(request, random())
    }

    pub fn open_request(&self, sealed: &str) -> Result<PairingRequest, CryptoError> {
        self.open(sealed)
    }

    /// Encrypts the existing device's response, as the base64url `box`.
    pub fn seal_response(&self, response: &PairingResponse) -> String {
        self.seal(response, random())
    }

    pub fn open_response(&self, sealed: &str) -> Result<PairingResponse, CryptoError> {
        self.open(sealed)
    }

    fn cipher(&self) -> ChaCha20Poly1305 {
        let key = hkdf32(&self.0, PAIRING_CONTEXT);
        ChaCha20Poly1305::new(&(*key).into())
    }

    /// A box: a 12-byte nonce, then ChaCha20-Poly1305 of the JSON under the
    /// pairing key, with no associated data.
    pub(crate) fn seal(&self, message: &impl Serialize, nonce: [u8; NONCE_LEN]) -> String {
        // The pairing messages are plain data and always serialize.
        let plaintext =
            Zeroizing::new(serde_json::to_vec(message).expect("a pairing message serializes"));
        let ciphertext = self
            .cipher()
            .encrypt(&nonce.into(), plaintext.as_slice())
            // Fails only for messages far beyond ChaCha20's 256 GiB limit.
            .expect("a pairing message is small enough to encrypt");
        let mut sealed = nonce.to_vec();
        sealed.extend_from_slice(&ciphertext);
        b64(&sealed)
    }

    fn open<T: DeserializeOwned>(&self, sealed: &str) -> Result<T, CryptoError> {
        let sealed = from_b64(sealed)?;
        if sealed.len() < NONCE_LEN {
            return Err(CryptoError::Decrypt);
        }
        let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| CryptoError::Decrypt)?;
        let plaintext = Zeroizing::new(
            self.cipher()
                .decrypt(&nonce.into(), ciphertext)
                .map_err(|_| CryptoError::Decrypt)?,
        );
        serde_json::from_slice(&plaintext).map_err(|error| malformed("pairing message", error))
    }
}

impl std::fmt::Debug for PairingSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingSecret(..)")
    }
}

#[cfg(test)]
mod tests {
    use mast_model::ClientKind;

    use super::*;
    use crate::keys::Identity;

    fn request() -> PairingRequest {
        let identity = Identity::generate();
        PairingRequest {
            sign_key: identity.sign_key().to_b64(),
            enc_key: identity.enc_key().to_b64(),
            name: "Pixel 9".into(),
            kind: ClientKind::Device,
        }
    }

    #[test]
    fn codes_round_trip_loosely() {
        let secret = PairingSecret::generate();
        let code = secret.code();
        assert_eq!(code.len(), 16);
        assert_eq!(PairingSecret::from_code(&code).unwrap(), secret);
        let typed = format!(
            "{}-{} {}",
            &code[..4].to_uppercase(),
            &code[4..8],
            &code[8..]
        );
        assert_eq!(PairingSecret::from_code(&typed).unwrap(), secret);
        assert!(PairingSecret::from_code(&code[..15]).is_err());
        assert!(PairingSecret::from_code("0000000000000000").is_err());
    }

    #[test]
    fn ids_differ_per_secret() {
        let secret = PairingSecret::generate();
        assert_eq!(secret.id().len(), 16);
        assert_eq!(secret.id(), secret.id());
        assert_ne!(secret.id(), PairingSecret::generate().id());
    }

    #[test]
    fn boxes_open_only_with_the_same_secret() {
        let secret = PairingSecret::generate();
        let sealed = secret.seal_request(&request());
        assert_ne!(sealed, secret.seal_request(&request()));
        let opened = secret.open_request(&sealed).unwrap();
        assert_eq!(opened.name, "Pixel 9");
        assert_eq!(
            PairingSecret::generate().open_request(&sealed),
            Err(CryptoError::Decrypt)
        );
        assert_eq!(secret.open_request("AAAA"), Err(CryptoError::Decrypt));
        // A request box doesn't parse as a response.
        assert!(matches!(
            secret.open_response(&sealed),
            Err(CryptoError::Malformed { .. })
        ));
    }
}
