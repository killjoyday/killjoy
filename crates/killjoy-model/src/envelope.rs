use serde::{Deserialize, Serialize};

use crate::{ClientId, EventId, ModelError, StreamId, TimeMs};

/// Domain separator for event signatures and the HPKE `info` for event bodies.
pub const EVENT_CONTEXT: &str = "killjoy/event/v1";

/// The longest slot, in characters.
pub const MAX_SLOT_LEN: usize = 64;

/// An event as the relay sees it. The body is encrypted.
///
/// Deserializing checks the form of `id`, `stream`, `sender` and `slot`. The
/// signing input joins these with line feeds, so a field that could hold a
/// line feed would let one signature stand for two different envelopes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "WireEnvelope")]
pub struct Envelope {
    pub id: EventId,
    pub stream: StreamId,
    pub sender: ClientId,
    /// Which version of the stream key encrypted the body.
    pub epoch: u32,
    /// For one stream and sender, a newer event with the same slot replaces the older one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    /// base64url of the HPKE output (`enc || ciphertext`).
    pub body: String,
    /// base64url of the sender's Ed25519 signature over [`Envelope::signing_input`].
    pub sig: String,
    /// Per-account counter, set by the relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// The relay's clock when it accepted the event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received: Option<TimeMs>,
}

/// An envelope as it arrives, before its fields are checked.
#[derive(Deserialize)]
struct WireEnvelope {
    id: String,
    stream: String,
    sender: String,
    epoch: u32,
    #[serde(default)]
    slot: Option<String>,
    body: String,
    sig: String,
    #[serde(default)]
    seq: Option<u64>,
    #[serde(default)]
    received: Option<TimeMs>,
}

impl TryFrom<WireEnvelope> for Envelope {
    type Error = ModelError;

    fn try_from(wire: WireEnvelope) -> Result<Self, ModelError> {
        if let Some(slot) = &wire.slot {
            // Base64url without padding. An empty slot is refused because it
            // signs the same as no slot at all.
            let well_formed = !slot.is_empty()
                && slot.len() <= MAX_SLOT_LEN
                && slot
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            if !well_formed {
                return Err(ModelError::Malformed {
                    what: "slot",
                    detail: "expected 1 to 64 base64url characters".into(),
                });
            }
        }
        Ok(Self {
            id: EventId::parse(wire.id)?,
            stream: StreamId::parse(wire.stream)?,
            sender: ClientId::parse(wire.sender)?,
            epoch: wire.epoch,
            slot: wire.slot,
            body: wire.body,
            sig: wire.sig,
            seq: wire.seq,
            received: wire.received,
        })
    }
}

impl Envelope {
    /// The HPKE associated data that binds a body to its envelope.
    pub fn aad(
        id: &EventId,
        stream: &StreamId,
        sender: &ClientId,
        epoch: u32,
        slot: Option<&str>,
    ) -> String {
        format!("{id}\n{stream}\n{sender}\n{epoch}\n{}", slot.unwrap_or(""))
    }

    /// The string the sender signs. `body_sha256_b64` is
    /// base64url(SHA-256(raw body bytes)), where the raw bytes are `body` decoded.
    pub fn signing_input(&self, body_sha256_b64: &str) -> String {
        format!(
            "{EVENT_CONTEXT}\n{}\n{body_sha256_b64}",
            Self::aad(
                &self.id,
                &self.stream,
                &self.sender,
                self.epoch,
                self.slot.as_deref()
            )
        )
    }
}

/// The readable content of an event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Body {
    /// Namespaced type: `core/…` or `app.<name>/…`.
    #[serde(rename = "type")]
    pub kind: String,
    /// When the thing happened, by the sender's clock.
    pub time: TimeMs,
    #[serde(default)]
    pub data: serde_json::Value,
}

/// An event after its signature has been checked and its body decrypted.
#[derive(Debug, Clone, PartialEq)]
pub struct Decoded {
    pub id: EventId,
    pub stream: StreamId,
    pub sender: ClientId,
    /// `None` for an event this device made and has not yet sent.
    pub seq: Option<u64>,
    /// `None` for an event this device made and has not yet sent.
    pub received: Option<TimeMs>,
    pub body: Body,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_signature_cannot_stand_for_two_envelopes() {
        let (stream, sender) = (
            "s_abcdefghijklmnopqrstuvwxyz",
            "c_abcdefghijklmnopqrstuvwxyz",
        );
        // A sender signs an event whose slot holds line feeds...
        let slot = format!("01JEF3K8Q2YYYYYYYYYYYYYYYY\n{stream}\n{sender}\n1\n");
        let as_signed = serde_json::json!({
            "id": "01JEF3K8Q2ZZZZZZZZZZZZZZZZ", "stream": stream, "sender": sender,
            "epoch": 1, "slot": slot, "body": "", "sig": "",
        });
        // ...so that the same signature also covers this envelope, which has
        // another id and no slot, and would be stored as a second event.
        let reread = serde_json::json!({
            "id": format!("01JEF3K8Q2ZZZZZZZZZZZZZZZZ\n{stream}\n{sender}\n1\n01JEF3K8Q2YYYYYYYYYYYYYYYY"),
            "stream": stream, "sender": sender, "epoch": 1, "body": "", "sig": "",
        });
        assert!(serde_json::from_value::<Envelope>(as_signed).is_err());
        assert!(serde_json::from_value::<Envelope>(reread).is_err());
    }

    #[test]
    fn envelopes_with_malformed_fields_do_not_parse() {
        let envelope = |field: &str, value: serde_json::Value| {
            let mut json = serde_json::json!({
                "id": "01JEF3K8Q2ZZZZZZZZZZZZZZZZ",
                "stream": "s_abcdefghijklmnopqrstuvwxyz",
                "sender": "c_abcdefghijklmnopqrstuvwxyz",
                "epoch": 1, "body": "", "sig": "",
            });
            json[field] = value;
            serde_json::from_value::<Envelope>(json)
        };
        assert!(envelope("slot", "q83vEjRWeJA".into()).is_ok());
        assert!(envelope("seq", 7.into()).is_ok());
        // An empty slot would sign the same as no slot.
        assert!(envelope("slot", "".into()).is_err());
        assert!(envelope("slot", "a b".into()).is_err());
        assert!(envelope("slot", "a".repeat(65).into()).is_err());
        assert!(envelope("id", "01jef3k8q2zzzzzzzzzzzzzzzz".into()).is_err());
        assert!(envelope("stream", "c_abcdefghijklmnopqrstuvwxyz".into()).is_err());
        assert!(envelope("sender", "c_short".into()).is_err());
    }

    #[test]
    fn signing_input_is_stable() {
        let envelope = Envelope {
            id: EventId::new_unchecked("01JEF3K8Q2ZZZZZZZZZZZZZZZZ"),
            stream: StreamId::new_unchecked("s_abcdefghijklmnopqrstuvwxyz"),
            sender: ClientId::new_unchecked("c_abcdefghijklmnopqrstuvwxyz"),
            epoch: 3,
            slot: None,
            body: String::new(),
            sig: String::new(),
            seq: None,
            received: None,
        };
        assert_eq!(
            envelope.signing_input("HASH"),
            "killjoy/event/v1\n01JEF3K8Q2ZZZZZZZZZZZZZZZZ\ns_abcdefghijklmnopqrstuvwxyz\nc_abcdefghijklmnopqrstuvwxyz\n3\n\nHASH"
        );
    }
}
