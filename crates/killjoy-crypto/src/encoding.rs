//! Encodings, hashes and randomness, as "Conventions" in `docs/protocol.md`
//! defines them.

use data_encoding::{BASE32_NOPAD, BASE64URL_NOPAD};
use hkdf::Hkdf;
use hmac::{Hmac, KeyInit, Mac};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use crate::error::{malformed, CryptoError};

/// base64url without padding.
pub fn b64(bytes: &[u8]) -> String {
    BASE64URL_NOPAD.encode(bytes)
}

/// Decodes base64url without padding. Padding, the standard alphabet and
/// non-zero trailing bits are rejected, so every value has one encoding.
pub fn from_b64(value: &str) -> Result<Vec<u8>, CryptoError> {
    BASE64URL_NOPAD
        .decode(value.as_bytes())
        .map_err(|error| malformed("base64url", error))
}

pub(crate) fn from_b64_array<const N: usize>(
    what: &'static str,
    value: &str,
) -> Result<[u8; N], CryptoError> {
    let bytes = Zeroizing::new(from_b64(value)?);
    <[u8; N]>::try_from(bytes.as_slice())
        .map_err(|_| malformed(what, format!("expected {N} bytes, got {}", bytes.len())))
}

/// RFC 4648 base32, lower case, without padding.
pub fn base32(bytes: &[u8]) -> String {
    BASE32_NOPAD.encode(bytes).to_ascii_lowercase()
}

/// Decodes lower-case base32 without padding.
pub fn from_base32(value: &str) -> Result<Vec<u8>, CryptoError> {
    if value.bytes().any(|b| b.is_ascii_uppercase()) {
        return Err(malformed("base32", "must be lower case"));
    }
    BASE32_NOPAD
        .decode(value.to_ascii_uppercase().as_bytes())
        .map_err(|error| malformed("base32", error))
}

pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

/// base64url(SHA-256(bytes)), the form signing inputs use for bodies.
pub fn sha256_b64(bytes: &[u8]) -> String {
    b64(&sha256(bytes))
}

pub(crate) fn hmac_sha256(key: &[u8], message: &[u8]) -> [u8; 32] {
    // HMAC accepts keys of any length.
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(message);
    mac.finalize().into_bytes().into()
}

/// HKDF-SHA256 with no salt and a 32-byte output.
pub(crate) fn hkdf32(ikm: &[u8], info: &str) -> Zeroizing<[u8; 32]> {
    let mut okm = Zeroizing::new([0u8; 32]);
    Hkdf::<Sha256>::new(None, ikm)
        .expand(info.as_bytes(), okm.as_mut())
        // 32 bytes is far below HKDF-SHA256's limit of 255 * 32.
        .expect("32 bytes is a valid HKDF-SHA256 output length");
    okm
}

/// Bytes from the operating system's random source.
pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut bytes = [0u8; N];
    // Without a random source no key or id can be made safely, so there is
    // nothing better to do than stop.
    getrandom::fill(&mut bytes).expect("the system random source failed");
    bytes
}

/// The operating system's random source as an RNG, for HPKE. It panics if
/// the source fails, for the reason [`random`] gives.
pub(crate) fn system_rng() -> hpke::rand_core::UnwrapErr<getrandom::SysRng> {
    hpke::rand_core::UnwrapErr(getrandom::SysRng)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64url_is_unpadded_and_strict() {
        assert_eq!(b64(&[0xfb, 0xff]), "-_8");
        assert_eq!(from_b64("-_8").unwrap(), vec![0xfb, 0xff]);
        assert!(from_b64("-_8=").is_err());
        assert!(from_b64("+/8").is_err());
        // Non-zero trailing bits would give a second encoding of the same bytes.
        assert!(from_b64("-_9").is_err());
    }

    #[test]
    fn base32_is_lower_case_and_unpadded() {
        assert_eq!(base32(b"hello"), "nbswy3dp");
        assert_eq!(from_base32("nbswy3dp").unwrap(), b"hello");
        assert!(from_base32("NBSWY3DP").is_err());
        assert_eq!(base32(&[0u8; 16]).len(), 26);
    }

    #[test]
    fn sha256_matches_known_value() {
        assert_eq!(
            sha256_b64(b""),
            "47DEQpj8HBSa-_TImW-5JCeuQeRkm5NMpJWZG3hSuFU"
        );
    }
}
