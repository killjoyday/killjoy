//! Wrapping a stream epoch's private key to each reader. The signed record
//! that announces the public key is a [`crate::Signed`]`<StreamKeyPayload>`,
//! checked with [`crate::GrantSet::verify_stream_key`].

use hpke::rand_core::CryptoRng;
use killjoy_model::{keywrap_aad, ClientId, StreamId, KEYWRAP_CONTEXT};
use zeroize::Zeroizing;

use crate::encoding::{b64, from_b64, system_rng};
use crate::error::CryptoError;
use crate::hpke_box;
use crate::keys::{EncKeyPair, EncPublicKey, Identity};

/// Encrypts a stream epoch's private key to one reader, as base64url.
pub fn wrap_stream_key(
    key: &EncKeyPair,
    stream: &StreamId,
    epoch: u32,
    reader: &ClientId,
    reader_key: &EncPublicKey,
) -> Result<String, CryptoError> {
    wrap_stream_key_with(key, stream, epoch, reader, reader_key, &mut system_rng())
}

pub(crate) fn wrap_stream_key_with(
    key: &EncKeyPair,
    stream: &StreamId,
    epoch: u32,
    reader: &ClientId,
    reader_key: &EncPublicKey,
    rng: &mut impl CryptoRng,
) -> Result<String, CryptoError> {
    let sealed = hpke_box::seal(
        &reader_key.0,
        KEYWRAP_CONTEXT,
        keywrap_aad(stream, epoch, reader).as_bytes(),
        key.to_bytes().as_ref(),
        rng,
    )?;
    Ok(b64(&sealed))
}

/// Decrypts a stream key wrapped to `reader`.
pub fn unwrap_stream_key(
    reader: &Identity,
    wrapped: &str,
    stream: &StreamId,
    epoch: u32,
) -> Result<EncKeyPair, CryptoError> {
    let secret = Zeroizing::new(hpke_box::open(
        reader.enc_pair().secret(),
        KEYWRAP_CONTEXT,
        keywrap_aad(stream, epoch, reader.client_id()).as_bytes(),
        &from_b64(wrapped)?,
    )?);
    let secret: Zeroizing<[u8; 32]> = Zeroizing::new(
        secret
            .as_slice()
            .try_into()
            .map_err(|_| CryptoError::Decrypt)?,
    );
    Ok(EncKeyPair::from_bytes(&secret))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ids::new_ext_stream_id;

    #[test]
    fn wrapped_keys_open_only_for_their_reader_stream_and_epoch() {
        let key = EncKeyPair::generate();
        let reader = Identity::generate();
        let stream = new_ext_stream_id();
        let wrapped =
            wrap_stream_key(&key, &stream, 3, reader.client_id(), reader.enc_key()).unwrap();

        let unwrapped = unwrap_stream_key(&reader, &wrapped, &stream, 3).unwrap();
        assert_eq!(unwrapped.public_key(), key.public_key());
        assert_eq!(unwrapped.to_bytes(), key.to_bytes());

        assert_eq!(
            unwrap_stream_key(&reader, &wrapped, &stream, 4).unwrap_err(),
            CryptoError::Decrypt
        );
        assert_eq!(
            unwrap_stream_key(&reader, &wrapped, &new_ext_stream_id(), 3).unwrap_err(),
            CryptoError::Decrypt
        );
        assert_eq!(
            unwrap_stream_key(&Identity::generate(), &wrapped, &stream, 3).unwrap_err(),
            CryptoError::Decrypt
        );
    }
}
