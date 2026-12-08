//! HPKE as the protocol uses it: base mode, DHKEM(X25519, HKDF-SHA256),
//! HKDF-SHA256 and ChaCha20-Poly1305, carried as `enc || ciphertext`.

use hpke::aead::ChaCha20Poly1305;
use hpke::kdf::HkdfSha256;
use hpke::kem::X25519HkdfSha256;
use hpke::rand_core::CryptoRng;
use hpke::{Deserializable, OpModeR, OpModeS, Serializable};

use crate::error::CryptoError;

pub(crate) type Kem = X25519HkdfSha256;
pub(crate) type PublicKey = <Kem as hpke::Kem>::PublicKey;
pub(crate) type PrivateKey = <Kem as hpke::Kem>::PrivateKey;
type EncappedKey = <Kem as hpke::Kem>::EncappedKey;

/// Length of `enc` for X25519.
const ENC_LEN: usize = 32;

pub(crate) fn seal(
    recipient: &PublicKey,
    info: &str,
    aad: &[u8],
    plaintext: &[u8],
    rng: &mut impl CryptoRng,
) -> Result<Vec<u8>, CryptoError> {
    let (enc, ciphertext) = hpke::single_shot_seal_with_rng::<ChaCha20Poly1305, HkdfSha256, Kem>(
        &OpModeS::Base,
        recipient,
        info.as_bytes(),
        plaintext,
        aad,
        rng,
    )
    // Fails only for a low-order public key, which no honest client publishes.
    .map_err(|_| CryptoError::Encrypt)?;
    let mut out = enc.to_bytes().to_vec();
    out.extend_from_slice(&ciphertext);
    Ok(out)
}

pub(crate) fn open(
    recipient: &PrivateKey,
    info: &str,
    aad: &[u8],
    sealed: &[u8],
) -> Result<Vec<u8>, CryptoError> {
    if sealed.len() < ENC_LEN {
        return Err(CryptoError::Decrypt);
    }
    let (enc, ciphertext) = sealed.split_at(ENC_LEN);
    let enc = EncappedKey::from_bytes(enc).map_err(|_| CryptoError::Decrypt)?;
    hpke::single_shot_open::<ChaCha20Poly1305, HkdfSha256, Kem>(
        &OpModeR::Base,
        recipient,
        &enc,
        info.as_bytes(),
        ciphertext,
        aad,
    )
    .map_err(|_| CryptoError::Decrypt)
}
