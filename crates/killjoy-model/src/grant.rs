use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{AccountId, ClientId, ModelError, PersonId, StreamId, TimeMs};

/// What an issuer signs a version 2 grant under.
pub const GRANT_CONTEXT: &str = "killjoy/grant/v2";
/// What an issuer signed a version 1 grant under.
pub const GRANT_V1_CONTEXT: &str = "killjoy/grant/v1";
/// What a person key signs a grant under.
pub const PERSON_CONTEXT: &str = "killjoy/person/v2";
/// The grant format this build makes. It reads version 1 too.
pub const GRANT_VERSION: u32 = 2;
/// The invitation mailbox of "Adding a person".
pub const INVITE_CONTEXT: &str = "killjoy/invite/v2";
/// The mailbox the inviting root answers with the registered grant.
pub const INVITE_GRANT_CONTEXT: &str = "killjoy/invite/v2/grant";
pub const REVOKE_CONTEXT: &str = "killjoy/revoke/v1";
pub const STREAMKEY_CONTEXT: &str = "killjoy/streamkey/v1";
/// What a device signs a prune record under (`docs/protocol.md`, "Pruning").
pub const PRUNE_CONTEXT: &str = "killjoy/prune/v1";
/// The youngest event, by the relay's `received`, that a prune may delete:
/// 90 days, as long as devices keep their own history.
pub const PRUNE_MIN_AGE_MS: i64 = 90 * TimeMs::DAY;
pub const KEYWRAP_CONTEXT: &str = "killjoy/keywrap/v1";
pub const PAIRING_CONTEXT: &str = "killjoy/pairing/v1";
pub const SLOT_CONTEXT: &str = "killjoy/slot/v1";
/// HPKE info and check-code context for an account link (`docs/accounts.md`).
pub const ACCOUNT_LINK_CONTEXT: &str = "killjoy/account/link/v1";
/// HPKE info for sealing an account bundle back to the accounts page.
pub const ACCOUNT_BUNDLE_CONTEXT: &str = "killjoy/account/bundle/v1";
/// Signing context for a signup ticket from the accounts service.
pub const SIGNUP_TICKET_CONTEXT: &str = "killjoy/signup/v1";
/// Bundle format version (`docs/accounts.md`, "Bundle").
pub const BUNDLE_VERSION: u32 = 1;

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

/// What one client may do, and for whom. Carried as `payload_b64.sig_b64`,
/// with `.person_sig_b64` after it when the person signed it; see "Grants"
/// in `docs/protocol.md`. Version 1 grants read into the same type: their
/// `name` is dropped and they have no `person_key`.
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
    /// base64url Ed25519 public key of the person, from which `person` is
    /// derived. `None` for a person from before version 2, who has no key.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person_key: Option<String>,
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

/// Asks the relay to delete `client`'s events in `stream` whose `seq` is
/// below `before` (`docs/protocol.md`, "Pruning").
///
/// Without `issuer`, `client` asks for its own events, among those received
/// at least [`PRUNE_MIN_AGE_MS`] before the relay registers it, and signs the
/// record. With `issuer`, a device that may issue clears a revoked app's or
/// agent's events in that client's own `ext` stream, whatever their age, and
/// signs it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrunePayload {
    pub v: u32,
    pub account: AccountId,
    /// The client whose events go. It signs the record unless `issuer` is
    /// given.
    pub client: ClientId,
    pub stream: StreamId,
    pub before: u64,
    /// When the client made the record. The relay refuses one more than
    /// five minutes from its own clock, so a record can't be kept and
    /// registered later.
    pub issued_at: TimeMs,
    /// The device that signs a record clearing another client's `ext`
    /// stream. Absent when `client` prunes its own events; never `client`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<ClientId>,
}

impl PrunePayload {
    /// The client that signs the record.
    pub fn signer(&self) -> &ClientId {
        self.issuer.as_ref().unwrap_or(&self.client)
    }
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

/// Splits a grant into its payload, the issuer's signature and the person's
/// signature, if it has one.
pub fn split_grant(value: &str) -> Result<(&str, &str, Option<&str>), ModelError> {
    let mut parts = value.split('.');
    let malformed = || ModelError::Malformed {
        what: "grant",
        detail: "expected payload.signature or payload.signature.person_signature".into(),
    };
    let payload = parts
        .next()
        .filter(|p| !p.is_empty())
        .ok_or_else(malformed)?;
    let sig = parts
        .next()
        .filter(|p| !p.is_empty())
        .ok_or_else(malformed)?;
    let person = match parts.next() {
        None => None,
        Some(p) if !p.is_empty() => Some(p),
        Some(_) => return Err(malformed()),
    };
    if parts.next().is_some() {
        return Err(malformed());
    }
    Ok((payload, sig, person))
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

/// What a root puts in the invitation mailbox for a new person's first
/// device. See "Adding a person" in `docs/protocol.md`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonInvite {
    pub relay: String,
    pub account: AccountId,
    /// base64url Ed25519 public keys of the account's roots.
    pub roots: Vec<String>,
    /// base64url of the 32-byte account secret.
    pub account_secret: String,
    /// The inviting root, which will issue the grant.
    pub issuer: ClientId,
}

/// What the new person's device answers an invitation with: the payload of
/// its own grant, which it built, and its person key's signature over it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonAnswer {
    pub name: String,
    /// base64url JSON of the [`GrantPayload`].
    pub payload: String,
    /// base64url signature over `"killjoy/person/v2\n" + payload`.
    pub person_sig: String,
}

/// What the root puts in the grant mailbox once the grant is registered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonAdmitted {
    /// The registered grant, `payload_b64.sig_b64.person_sig_b64`.
    pub grant: String,
    /// The root's cut-off for version 1 grants, as in
    /// [`PairingResponse::first_v2`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_v2: Option<TimeMs>,
}

/// What a device that stops waiting for a pairing writes in the side of the
/// mailbox the other device would answer in, so it can no longer be
/// answered. See "Withdrawing" in `docs/protocol.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PairingWithdrawn {
    /// Always `true`.
    pub withdrawn: bool,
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
    /// The admitting device's cut-off for version 1 grants: when the
    /// account's first version 2 grant was registered, as that device has it
    /// pinned. The new client pins it before it reads the relay's listing,
    /// which can't then move it (`docs/protocol.md`, "Pairing mailbox").
    /// Absent from a device that has none, and from builds before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_v2: Option<TimeMs>,
}

/// Why a client opened a link with the accounts service (`docs/accounts.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkPurpose {
    /// Ask for the sign-in's bundle so this client can join the account.
    Join,
    /// Offer a bundle to attach this device's account (or create a new one
    /// with a signup ticket) to a sign-in.
    Attach,
}

/// The payload inside a signup ticket (`payload_b64.sig_b64`) issued by the
/// accounts service (`docs/accounts.md`, "A new account"). The relay verifies
/// the signature; clients only read the payload to learn the relay address.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignupTicketPayload {
    pub v: u32,
    pub sub: String,
    pub relay: String,
    pub exp: TimeMs,
    pub jti: String,
}

/// The inner object of an `attach` answer from the accounts page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachOffer {
    /// base64url X25519 public key of the accounts page (`p_pk`).
    pub key: String,
    /// Present only when the sign-in has no Killjoy account yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signup_ticket: Option<String>,
}

/// The JSON sealed into the answer box for an `attach` link.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachAnswer {
    pub attach: AttachOffer,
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
    fn splits_grants() {
        assert_eq!(split_grant("a.b").unwrap(), ("a", "b", None));
        assert_eq!(split_grant("a.b.c").unwrap(), ("a", "b", Some("c")));
        for bad in ["a", "a.", ".b", "a.b.", "a.b.c.d", "a..c"] {
            assert!(split_grant(bad).is_err(), "{bad}");
        }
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

    /// The cut-off in a pairing answer between builds (`docs/protocol.md`,
    /// "Pairing mailbox"): an answer from a build before it reads as having
    /// none, and a build before it reads a newer answer as it always did.
    #[test]
    fn the_cut_off_in_a_pairing_answer_is_optional_both_ways() {
        let older = serde_json::json!({
            "relay": "https://relay.example", "account": "a_abcdefghijklmnopqrstuvwxyz",
            "person": "p_abcdefghijklmnopqrstuvwxyz", "grant": "e30.AA",
            "roots": ["AA"], "account_secret": "AA",
        });
        let read: PairingResponse = serde_json::from_value(older.clone()).unwrap();
        assert_eq!(read.first_v2, None);
        assert_eq!(
            serde_json::to_value(&read).unwrap(),
            older,
            "nothing is added"
        );
        let admitted: PersonAdmitted =
            serde_json::from_value(serde_json::json!({ "grant": "e30.AA.AA" })).unwrap();
        assert_eq!(admitted.first_v2, None);

        // What a build before the cut-off knew of the answer: serde ignores
        // the field it doesn't know, as it does for every message here.
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct BeforeTheCutOff {
            relay: String,
            account: AccountId,
            person: PersonId,
            grant: String,
            roots: Vec<String>,
            account_secret: String,
            ext_stream: Option<StreamId>,
        }
        let newer = PairingResponse {
            first_v2: Some(TimeMs(5_000)),
            ..read
        };
        let wire = serde_json::to_value(&newer).unwrap();
        assert_eq!(wire["first_v2"], 5_000);
        let old: BeforeTheCutOff = serde_json::from_value(wire).unwrap();
        assert_eq!(old.grant, "e30.AA");
        #[derive(Deserialize)]
        #[allow(dead_code)]
        struct AdmittedBefore {
            grant: String,
        }
        let wire = serde_json::to_value(PersonAdmitted {
            grant: "e30.AA.AA".into(),
            first_v2: Some(TimeMs(5_000)),
        })
        .unwrap();
        assert_eq!(
            serde_json::from_value::<AdmittedBefore>(wire)
                .unwrap()
                .grant,
            "e30.AA.AA"
        );
    }
}
