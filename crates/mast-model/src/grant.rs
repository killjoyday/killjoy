use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{AccountId, ClientId, ModelError, PersonId, StreamId, TimeMs};

pub const GRANT_CONTEXT: &str = "mast/grant/v1";
pub const REVOKE_CONTEXT: &str = "mast/revoke/v1";
pub const STREAMKEY_CONTEXT: &str = "mast/streamkey/v1";
pub const KEYWRAP_CONTEXT: &str = "mast/keywrap/v1";
pub const PAIRING_CONTEXT: &str = "mast/pairing/v1";
pub const SLOT_CONTEXT: &str = "mast/slot/v1";

/// The key in [`GrantPayload::streams`] that covers every stream.
pub const ALL_STREAMS: &str = "*";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Device,
    App,
    Agent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamOp {
    Append,
    Read,
}

/// What one client may do. Carried as `payload_b64.sig_b64`; see "Grants" in
/// `docs/protocol.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantPayload {
    pub v: u32,
    pub account: AccountId,
    pub client: ClientId,
    /// base64url Ed25519 public key.
    pub sign_key: String,
    /// base64url X25519 public key.
    pub enc_key: String,
    pub kind: ClientKind,
    /// Whose client this is.
    pub person: PersonId,
    #[serde(default)]
    pub name: String,
    /// Stream id, or [`ALL_STREAMS`], to the operations allowed on it.
    #[serde(default)]
    pub streams: BTreeMap<String, Vec<StreamOp>>,
    /// Absent for clients that may not touch rules. Enforced by devices, not the relay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<RuleCaps>,
    /// May issue grants and stream key records. Devices only.
    #[serde(default)]
    pub issue: bool,
    pub issued_at: TimeMs,
    #[serde(default)]
    pub expires_at: Option<TimeMs>,
    pub issuer: ClientId,
}

impl GrantPayload {
    pub fn allows(&self, stream: &StreamId, op: StreamOp) -> bool {
        [ALL_STREAMS, stream.as_str()]
            .iter()
            .any(|key| self.streams.get(*key).is_some_and(|ops| ops.contains(&op)))
    }

    pub fn is_root(&self) -> bool {
        self.issuer == self.client
    }

    /// Whether this is a device grant with every right: both operations on
    /// every stream and every rule capability without a cap. Only such a
    /// grant may carry `issue`, so a grant can never be wider than the grant
    /// of the device that issued it.
    pub fn has_every_right(&self) -> bool {
        self.kind == ClientKind::Device
            && self
                .streams
                .get(ALL_STREAMS)
                .is_some_and(|ops| ops.contains(&StreamOp::Append) && ops.contains(&StreamOp::Read))
            && self.rules.as_ref().is_some_and(|rules| {
                rules.add_allow
                    && rules.retire
                    && rules
                        .add_block
                        .as_ref()
                        .is_some_and(|cap| cap.max_retire_ms.is_none())
            })
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleCaps {
    /// Present if the client may add blocks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add_block: Option<AddBlockCap>,
    #[serde(default)]
    pub add_allow: bool,
    /// May start retiring rules owned by the grant's person.
    #[serde(default)]
    pub retire: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AddBlockCap {
    /// The longest retirement delay a block from this client may carry.
    /// `None` means no cap. A block with a fixed end or an approver counts as
    /// exceeding any cap.
    #[serde(default)]
    pub max_retire_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevocationPayload {
    pub v: u32,
    pub account: AccountId,
    /// The client being revoked.
    pub client: ClientId,
    /// When the issuer made the revocation, for people to read. It decides
    /// nothing: a revocation takes effect when the relay registers it.
    pub revoked_at: TimeMs,
    pub issuer: ClientId,
}

/// Announces the public key of one stream epoch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamKeyPayload {
    pub v: u32,
    pub account: AccountId,
    pub stream: StreamId,
    pub epoch: u32,
    /// base64url X25519 public key.
    pub enc_key: String,
    pub issued_at: TimeMs,
    pub issuer: ClientId,
}

/// The string signed for a `payload_b64.sig_b64` value.
pub fn signed_input(context: &str, payload_b64: &str) -> String {
    format!("{context}\n{payload_b64}")
}

/// Splits `payload_b64.sig_b64` into its two parts.
pub fn split_signed(value: &str) -> Result<(&str, &str), ModelError> {
    match value.split_once('.') {
        Some((payload, sig)) if !payload.is_empty() && !sig.is_empty() && !sig.contains('.') => {
            Ok((payload, sig))
        }
        _ => Err(ModelError::Malformed {
            what: "signed value",
            detail: "expected payload.signature".into(),
        }),
    }
}

/// HPKE associated data for a wrapped stream private key.
pub fn keywrap_aad(stream: &StreamId, epoch: u32, reader: &ClientId) -> String {
    format!("{stream}\n{epoch}\n{reader}")
}

/// What a new device puts in the pairing mailbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingRequest {
    pub sign_key: String,
    pub enc_key: String,
    pub name: String,
    pub kind: ClientKind,
}

/// What an existing device answers with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingResponse {
    /// Base URL of the relay.
    pub relay: String,
    pub account: AccountId,
    pub person: PersonId,
    /// The new device's grant, as `payload_b64.sig_b64`.
    pub grant: String,
    /// base64url Ed25519 public keys of the account's roots.
    pub roots: Vec<String>,
    /// base64url of the 32-byte account secret.
    pub account_secret: String,
    /// For an app or agent, the `ext` stream its own events go to, which its
    /// grant lets it append to. A device makes its own `ext` stream when it
    /// joins, so the answer to a device has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ext_stream: Option<StreamId>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_signed_values() {
        assert_eq!(split_signed("abc.def").unwrap(), ("abc", "def"));
        assert!(split_signed("abc").is_err());
        assert!(split_signed("abc.").is_err());
        assert!(split_signed("a.b.c").is_err());
    }

    #[test]
    fn wildcard_and_named_streams_allow() {
        let stream = StreamId::new_unchecked("s_abcdefghijklmnopqrstuvwxyz");
        let mut grant: GrantPayload = serde_json::from_value(serde_json::json!({
            "v": 1, "account": "a_abcdefghijklmnopqrstuvwxyz", "client": "c_abcdefghijklmnopqrstuvwxyz",
            "sign_key": "", "enc_key": "", "kind": "app", "person": "p_abcdefghijklmnopqrstuvwxyz",
            "streams": { "s_abcdefghijklmnopqrstuvwxyz": ["append"] },
            "issued_at": 0, "issuer": "c_22222222222222222222222222"
        }))
        .unwrap();
        assert!(grant.allows(&stream, StreamOp::Append));
        assert!(!grant.allows(&stream, StreamOp::Read));
        grant
            .streams
            .insert(ALL_STREAMS.into(), vec![StreamOp::Read]);
        assert!(grant.allows(&stream, StreamOp::Read));
    }
}
