//! Sealing, signing, verifying and opening events. See "Events" in
//! `docs/protocol.md`.

use hpke::rand_core::CryptoRng;
use killjoy_model::{Body, Decoded, Envelope, EventId, StreamId, EVENT_CONTEXT};

use crate::encoding::{b64, from_b64, sha256_b64, system_rng};
use crate::error::{malformed, CryptoError};
use crate::hpke_box;
use crate::keys::{EncKeyPair, EncPublicKey, Identity, SignPublicKey};

/// Encrypts `body` to the stream key for `epoch` and signs the envelope.
/// `slot_key` is the logical key of a replaceable event; the envelope carries
/// [`Identity::slot`] of it. `seq` and `received` are left for the relay.
pub fn seal_event(
    sender: &Identity,
    stream: &StreamId,
    epoch: u32,
    stream_key: &EncPublicKey,
    id: EventId,
    slot_key: Option<&str>,
    body: &Body,
) -> Result<Envelope, CryptoError> {
    seal_event_with(
        sender,
        stream,
        epoch,
        stream_key,
        id,
        slot_key,
        body,
        &mut system_rng(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn seal_event_with(
    sender: &Identity,
    stream: &StreamId,
    epoch: u32,
    stream_key: &EncPublicKey,
    id: EventId,
    slot_key: Option<&str>,
    body: &Body,
    rng: &mut impl CryptoRng,
) -> Result<Envelope, CryptoError> {
    let slot = slot_key.map(|key| sender.slot(key));
    let aad = Envelope::aad(&id, stream, sender.client_id(), epoch, slot.as_deref());
    // A `Body` is plain JSON data and always serializes.
    let plaintext = serde_json::to_vec(body).expect("a body always serializes");
    let sealed = hpke_box::seal(
        &stream_key.0,
        EVENT_CONTEXT,
        aad.as_bytes(),
        &plaintext,
        rng,
    )?;
    let mut envelope = Envelope {
        id,
        stream: stream.clone(),
        sender: sender.client_id().clone(),
        epoch,
        slot,
        body: b64(&sealed),
        sig: String::new(),
        seq: None,
        received: None,
    };
    envelope.sig = sender.sign_b64(envelope.signing_input(&sha256_b64(&sealed)).as_bytes());
    Ok(envelope)
}

/// Checks the envelope's signature under `sender_key`, and that the
/// envelope's `sender` is the client id of that key. This is all the relay can
/// check; whether the sender may append to the stream is a grant question.
pub fn verify_event(envelope: &Envelope, sender_key: &SignPublicKey) -> Result<(), CryptoError> {
    sender_key.check_client(&envelope.sender)?;
    let body = from_b64(&envelope.body)?;
    let input = envelope.signing_input(&sha256_b64(&body));
    sender_key.verify_b64(input.as_bytes(), &envelope.sig)
}

/// Decrypts an envelope's body with the stream key of its epoch. This does
/// not check the signature; use [`decode_event`] unless that was done already.
pub fn open_event(envelope: &Envelope, stream_key: &EncKeyPair) -> Result<Body, CryptoError> {
    let aad = Envelope::aad(
        &envelope.id,
        &envelope.stream,
        &envelope.sender,
        envelope.epoch,
        envelope.slot.as_deref(),
    );
    let plaintext = hpke_box::open(
        stream_key.secret(),
        EVENT_CONTEXT,
        aad.as_bytes(),
        &from_b64(&envelope.body)?,
    )?;
    serde_json::from_slice(&plaintext).map_err(|error| malformed("event body", error))
}

/// [`verify_event`] then [`open_event`].
pub fn decode_event(
    envelope: &Envelope,
    sender_key: &SignPublicKey,
    stream_key: &EncKeyPair,
) -> Result<Decoded, CryptoError> {
    verify_event(envelope, sender_key)?;
    let body = open_event(envelope, stream_key)?;
    Ok(Decoded {
        id: envelope.id.clone(),
        stream: envelope.stream.clone(),
        sender: envelope.sender.clone(),
        seq: envelope.seq,
        received: envelope.received,
        body,
    })
}

#[cfg(test)]
mod tests {
    use killjoy_model::TimeMs;

    use super::*;
    use crate::ids::{new_event_id, new_ext_stream_id};

    fn body() -> Body {
        Body {
            kind: "core/heartbeat".into(),
            time: TimeMs(1_796_500_000_000),
            data: serde_json::json!({ "version": "0.1.0" }),
        }
    }

    fn sealed(slot_key: Option<&str>) -> (Identity, EncKeyPair, Envelope) {
        let sender = Identity::generate();
        let key = EncKeyPair::generate();
        let envelope = seal_event(
            &sender,
            &new_ext_stream_id(),
            2,
            key.public_key(),
            new_event_id(TimeMs(1_796_500_000_000)),
            slot_key,
            &body(),
        )
        .unwrap();
        (sender, key, envelope)
    }

    #[test]
    fn sealed_events_verify_and_open() {
        for slot_key in [None, Some("heartbeat")] {
            let (sender, key, envelope) = sealed(slot_key);
            assert_eq!(envelope.slot, slot_key.map(|k| sender.slot(k)));
            let decoded = decode_event(&envelope, sender.sign_key(), &key).unwrap();
            assert_eq!(decoded.body, body());
            assert_eq!(decoded.sender, *sender.client_id());
        }
    }

    #[test]
    fn wrong_keys_are_rejected() {
        let (sender, key, envelope) = sealed(None);
        let other = Identity::generate();
        assert_eq!(
            verify_event(&envelope, other.sign_key()),
            Err(CryptoError::ClientMismatch(sender.client_id().clone()))
        );
        assert_eq!(
            open_event(&envelope, &EncKeyPair::generate()),
            Err(CryptoError::Decrypt)
        );
        assert!(open_event(&envelope, &key).is_ok());
    }

    #[test]
    fn tampering_with_the_envelope_is_detected() {
        let (sender, key, envelope) = sealed(Some("x"));

        let mut moved = envelope.clone();
        moved.stream = new_ext_stream_id();
        assert_eq!(
            verify_event(&moved, sender.sign_key()),
            Err(CryptoError::BadSignature)
        );
        // Even with the signature ignored, the body is bound to its envelope.
        assert_eq!(open_event(&moved, &key), Err(CryptoError::Decrypt));

        let mut reslotted = envelope.clone();
        reslotted.slot = Some(sender.slot("y"));
        assert_eq!(
            verify_event(&reslotted, sender.sign_key()),
            Err(CryptoError::BadSignature)
        );

        let mut rebodied = envelope.clone();
        let mut raw = from_b64(&rebodied.body).unwrap();
        raw[40] ^= 1;
        rebodied.body = b64(&raw);
        assert_eq!(
            verify_event(&rebodied, sender.sign_key()),
            Err(CryptoError::BadSignature)
        );
        assert_eq!(open_event(&rebodied, &key), Err(CryptoError::Decrypt));

        // `seq` and `received` are the relay's and are not signed.
        let mut relayed = envelope;
        relayed.seq = Some(7);
        relayed.received = Some(TimeMs(1));
        assert!(verify_event(&relayed, sender.sign_key()).is_ok());
    }
}
