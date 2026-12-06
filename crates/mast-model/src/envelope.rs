use serde::{Deserialize, Serialize};

use crate::{ClientId, EventId, StreamId, TimeMs};

/// Domain separator for event signatures and the HPKE `info` for event bodies.
pub const EVENT_CONTEXT: &str = "mast/event/v1";

/// An event as the relay sees it. The body is encrypted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
            "mast/event/v1\n01JEF3K8Q2ZZZZZZZZZZZZZZZZ\ns_abcdefghijklmnopqrstuvwxyz\nc_abcdefghijklmnopqrstuvwxyz\n3\n\nHASH"
        );
    }
}
