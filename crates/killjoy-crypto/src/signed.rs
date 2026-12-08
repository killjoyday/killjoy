//! Signed values carried as `payload_b64 + "." + sig_b64`: grants,
//! revocations, stream key records and prune records. A grant may carry a third part, the
//! person's signature.

use killjoy_model::{
    signed_input, split_grant, split_signed, AccountId, GrantPayload, PrunePayload,
    RevocationPayload, StreamKeyPayload, GRANT_CONTEXT, GRANT_V1_CONTEXT, GRANT_VERSION,
    PERSON_CONTEXT, PRUNE_CONTEXT, REVOKE_CONTEXT, STREAMKEY_CONTEXT,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::encoding::{b64, from_b64};
use crate::error::{malformed, CryptoError};
use crate::keys::{EncPublicKey, Identity, PersonKey, SignPublicKey};

/// The protocol version of revocations and stream key records. Grants are at
/// [`GRANT_VERSION`] and read version 1 too.
pub const PAYLOAD_VERSION: u32 = 1;

/// A payload that is carried signed. Implemented for [`GrantPayload`],
/// [`RevocationPayload`] and [`StreamKeyPayload`].
pub trait SignedPayload: Serialize + DeserializeOwned {
    /// Domain separator prefixed to the issuer's signing input.
    fn context(&self) -> &'static str;

    fn version(&self) -> u32;
    fn account(&self) -> &AccountId;
    fn issuer(&self) -> &killjoy_model::ClientId;

    /// Whether this build reads `version`.
    fn reads_version(version: u32) -> bool {
        version == PAYLOAD_VERSION
    }

    /// Checks on the payload as JSON, before it is read into the type.
    fn check_json(_json: &serde_json::Value) -> Result<(), CryptoError> {
        Ok(())
    }

    /// Checks that don't need any other key, made on every parse, given the
    /// person signature if the value has one.
    fn check(&self, _payload_b64: &str, person_sig: Option<&str>) -> Result<(), CryptoError> {
        match person_sig {
            None => Ok(()),
            Some(_) => Err(malformed("signed value", "expected payload.signature")),
        }
    }
}

impl SignedPayload for GrantPayload {
    fn context(&self) -> &'static str {
        if self.v == 1 {
            GRANT_V1_CONTEXT
        } else {
            GRANT_CONTEXT
        }
    }

    fn version(&self) -> u32 {
        self.v
    }
    fn account(&self) -> &AccountId {
        &self.account
    }
    fn issuer(&self) -> &killjoy_model::ClientId {
        &self.issuer
    }

    fn reads_version(version: u32) -> bool {
        version == 1 || version == GRANT_VERSION
    }

    /// A version 2 grant has no `name`: names are in the encrypted directory.
    fn check_json(json: &serde_json::Value) -> Result<(), CryptoError> {
        if json.get("v").and_then(|v| v.as_u64()) == Some(u64::from(GRANT_VERSION))
            && json.get("name").is_some()
        {
            return Err(malformed("grant", "a version 2 grant has no name"));
        }
        Ok(())
    }

    /// The client id must be derived from `sign_key`, `enc_key` must be
    /// 32 bytes, and only a device grant with every right may carry `issue`.
    /// For version 2: `person` must be derived from `person_key` if there is
    /// one, and a person signature needs a `person_key` and must verify under
    /// it. Version 1 has neither.
    fn check(&self, payload_b64: &str, person_sig: Option<&str>) -> Result<(), CryptoError> {
        SignPublicKey::from_b64(&self.sign_key)?.check_client(&self.client)?;
        EncPublicKey::from_b64(&self.enc_key)?;
        if self.issue && !self.has_every_right() {
            return Err(malformed(
                "grant",
                "only a device grant with every right may have issue",
            ));
        }
        if self.v == 1 {
            if self.person_key.is_some() || person_sig.is_some() {
                return Err(malformed("grant", "a version 1 grant has no person key"));
            }
            return Ok(());
        }
        match (&self.person_key, person_sig) {
            (None, None) => Ok(()),
            (None, Some(_)) => Err(malformed("grant", "a person signature needs a person_key")),
            (Some(key), sig) => {
                let key = SignPublicKey::from_b64(key)?;
                if key.person_id() != self.person {
                    return Err(malformed("grant", "person is not derived from person_key"));
                }
                match sig {
                    Some(sig) => key
                        .verify_b64(signed_input(PERSON_CONTEXT, payload_b64).as_bytes(), sig)
                        .map_err(|_| malformed("grant", "the person signature does not verify")),
                    None => Ok(()),
                }
            }
        }
    }
}

impl SignedPayload for RevocationPayload {
    fn context(&self) -> &'static str {
        REVOKE_CONTEXT
    }

    fn version(&self) -> u32 {
        self.v
    }
    fn account(&self) -> &AccountId {
        &self.account
    }
    fn issuer(&self) -> &killjoy_model::ClientId {
        &self.issuer
    }
}

/// A prune record is signed by the client whose events it deletes, or by its
/// `issuer` when a device clears a revoked client's `ext` stream.
impl SignedPayload for PrunePayload {
    fn context(&self) -> &'static str {
        PRUNE_CONTEXT
    }

    fn version(&self) -> u32 {
        self.v
    }
    fn account(&self) -> &AccountId {
        &self.account
    }
    fn issuer(&self) -> &killjoy_model::ClientId {
        self.signer()
    }

    fn check(&self, _payload_b64: &str, person_sig: Option<&str>) -> Result<(), CryptoError> {
        if person_sig.is_some() {
            return Err(malformed("prune", "expected payload.signature"));
        }
        // A record for one's own events has no issuer, so each has one form.
        if self.issuer.as_ref() == Some(&self.client) {
            return Err(malformed("prune", "issuer names the client itself"));
        }
        Ok(())
    }
}

impl SignedPayload for StreamKeyPayload {
    fn context(&self) -> &'static str {
        STREAMKEY_CONTEXT
    }

    fn version(&self) -> u32 {
        self.v
    }
    fn account(&self) -> &AccountId {
        &self.account
    }
    fn issuer(&self) -> &killjoy_model::ClientId {
        &self.issuer
    }

    fn check(&self, _payload_b64: &str, person_sig: Option<&str>) -> Result<(), CryptoError> {
        if person_sig.is_some() {
            return Err(malformed("record", "expected payload.signature"));
        }
        EncPublicKey::from_b64(&self.enc_key)?;
        Ok(())
    }
}

/// base64url of the payload's JSON, as it is signed and sent.
pub fn encode_payload<T: SignedPayload>(payload: &T) -> String {
    // The payloads are plain data and always serialize.
    b64(&serde_json::to_vec(payload).expect("a signed payload always serializes"))
}

/// Signs `payload` as `payload_b64.sig_b64`.
///
/// # Panics
///
/// If `payload`'s issuer is not `issuer`: that is a bug in the caller.
pub fn sign_payload<T: SignedPayload>(issuer: &Identity, payload: &T) -> String {
    assert_eq!(
        payload.issuer(),
        issuer.client_id(),
        "a payload must name its signer as issuer"
    );
    let payload_b64 = encode_payload(payload);
    let sig = issuer.sign_b64(signed_input(payload.context(), &payload_b64).as_bytes());
    format!("{payload_b64}.{sig}")
}

/// Signs a grant as its issuer and, when `person` is given, as its person:
/// `payload_b64.sig_b64.person_sig_b64`.
///
/// # Panics
///
/// If `payload`'s issuer is not `issuer`: that is a bug in the caller.
pub fn sign_grant(issuer: &Identity, payload: &GrantPayload, person: Option<&PersonKey>) -> String {
    let grant = sign_payload(issuer, payload);
    match person {
        Some(person) => {
            let payload_b64 = grant.split_once('.').map_or("", |(p, _)| p);
            let person_sig = person.sign_grant(payload_b64);
            format!("{grant}.{person_sig}")
        }
        None => grant,
    }
}

/// Adds the issuer's signature to a grant payload someone else built and the
/// person signed, as the inviting root does in "Adding a person". Checks the
/// payload as [`Signed::parse`] does, including the person signature, and
/// that it names `issuer` as issuer.
pub fn countersign_grant(
    issuer: &Identity,
    account: &AccountId,
    payload_b64: &str,
    person_sig: &str,
) -> Result<Signed<GrantPayload>, CryptoError> {
    let unsigned = format!("{payload_b64}.{}.{person_sig}", b64(&[0u8; 64]));
    let parsed = Signed::<GrantPayload>::parse(&unsigned, account)?;
    if parsed.payload.issuer != *issuer.client_id() {
        return Err(malformed("grant", "the payload names another issuer"));
    }
    let sig = issuer.sign_b64(signed_input(parsed.payload.context(), payload_b64).as_bytes());
    Ok(Signed {
        sig_b64: sig,
        ..parsed
    })
}

/// A parsed signed value whose issuer's signature has not been checked yet.
/// A grant's person signature, if it has one, has been.
#[derive(Debug, Clone, PartialEq)]
pub struct Signed<T> {
    pub payload: T,
    payload_b64: String,
    sig_b64: String,
    person_sig_b64: Option<String>,
}

impl<T: SignedPayload> Signed<T> {
    /// Parses the value and checks the payload's version, its account and
    /// anything else that needs no other key, including a grant's person
    /// signature. The issuer's signature is checked by [`Signed::verify`].
    pub fn parse(value: &str, account: &AccountId) -> Result<Self, CryptoError> {
        let (payload_b64, sig_b64, person_sig) = match split_grant(value) {
            Ok(parts) => parts,
            Err(_) => {
                let (payload, sig) = split_signed(value)?;
                (payload, sig, None)
            }
        };
        let json: serde_json::Value = serde_json::from_slice(&from_b64(payload_b64)?)
            .map_err(|error| malformed("signed payload", error))?;
        T::check_json(&json)?;
        let payload: T =
            serde_json::from_value(json).map_err(|error| malformed("signed payload", error))?;
        if !T::reads_version(payload.version()) {
            return Err(CryptoError::Version(payload.version()));
        }
        if payload.account() != account {
            return Err(CryptoError::WrongAccount {
                expected: account.clone(),
                found: payload.account().clone(),
            });
        }
        payload.check(payload_b64, person_sig)?;
        Ok(Self {
            payload,
            payload_b64: payload_b64.to_owned(),
            sig_b64: sig_b64.to_owned(),
            person_sig_b64: person_sig.map(str::to_owned),
        })
    }

    /// Checks the signature under the issuer's key, and that the payload's
    /// `issuer` is that key's client id.
    pub fn verify(&self, issuer_key: &SignPublicKey) -> Result<(), CryptoError> {
        issuer_key.check_client(self.payload.issuer())?;
        issuer_key.verify_b64(
            signed_input(self.payload.context(), &self.payload_b64).as_bytes(),
            &self.sig_b64,
        )
    }

    /// Whether the value carries a person signature. [`Signed::parse`] has
    /// checked that it verifies.
    pub fn person_signed(&self) -> bool {
        self.person_sig_b64.is_some()
    }

    /// The payload as base64url, as it was signed.
    pub fn payload_b64(&self) -> &str {
        &self.payload_b64
    }

    /// The value as it goes over the wire.
    pub fn to_wire(&self) -> String {
        match &self.person_sig_b64 {
            Some(person) => format!("{}.{}.{person}", self.payload_b64, self.sig_b64),
            None => format!("{}.{}", self.payload_b64, self.sig_b64),
        }
    }
}

#[cfg(test)]
mod tests {
    use killjoy_model::{
        AddBlockCap, ClientKind, PersonId, RuleCaps, StreamOp, TimeMs, ALL_STREAMS,
    };

    use super::*;
    use crate::ids::{new_account_id, new_person_id};
    use crate::keys::PersonKey;

    fn grant(
        account: &AccountId,
        subject: &Identity,
        issuer: &Identity,
        person: &PersonId,
    ) -> GrantPayload {
        GrantPayload {
            v: 2,
            account: account.clone(),
            client: subject.client_id().clone(),
            sign_key: subject.sign_key().to_b64(),
            enc_key: subject.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: person.clone(),
            person_key: None,
            streams: [(
                ALL_STREAMS.to_owned(),
                vec![StreamOp::Append, StreamOp::Read],
            )]
            .into(),
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap::default()),
                add_allow: true,
                retire: true,
            }),
            issue: true,
            issued_at: TimeMs(0),
            expires_at: None,
            issuer: issuer.client_id().clone(),
        }
    }

    #[test]
    fn only_a_device_grant_with_every_right_may_issue() {
        let account = new_account_id();
        let (root, device) = (Identity::generate(), Identity::generate());
        let full = grant(&account, &device, &root, &new_person_id());
        let parse = |payload: &GrantPayload| {
            Signed::<GrantPayload>::parse(&sign_payload(&root, payload), &account)
        };
        assert!(parse(&full).is_ok());

        // Each of these would let a narrower grant hand out wider ones.
        let mut agent = full.clone();
        agent.kind = ClientKind::Agent;
        let mut one_stream = full.clone();
        one_stream.streams = [(ALL_STREAMS.to_owned(), vec![StreamOp::Append])].into();
        let mut capped = full.clone();
        capped.rules = Some(RuleCaps {
            add_block: Some(AddBlockCap {
                max_retire_ms: Some(1),
            }),
            add_allow: true,
            retire: true,
        });
        let mut no_rules = full.clone();
        no_rules.rules = None;
        for narrower in [agent, one_stream, capped, no_rules] {
            assert!(matches!(
                parse(&narrower),
                Err(CryptoError::Malformed { what: "grant", .. })
            ));
            // Without `issue` the same grant is fine.
            assert!(parse(&GrantPayload {
                issue: false,
                ..narrower
            })
            .is_ok());
        }
    }

    #[test]
    fn signed_grants_parse_and_verify() {
        let account = new_account_id();
        let (root, device) = (Identity::generate(), Identity::generate());
        let value = sign_payload(&root, &grant(&account, &device, &root, &new_person_id()));
        let signed = Signed::<GrantPayload>::parse(&value, &account).unwrap();
        assert_eq!(signed.to_wire(), value);
        assert!(signed.verify(root.sign_key()).is_ok());
        assert_eq!(
            signed.verify(device.sign_key()),
            Err(CryptoError::ClientMismatch(root.client_id().clone()))
        );
        // A grant signed under one context can't pass as another kind of value.
        assert!(Signed::<RevocationPayload>::parse(&value, &account).is_err());
    }

    #[test]
    fn grants_with_a_wrong_account_client_or_version_are_rejected() {
        let account = new_account_id();
        let (root, device) = (Identity::generate(), Identity::generate());
        let person = new_person_id();

        let value = sign_payload(&root, &grant(&account, &device, &root, &person));
        assert!(matches!(
            Signed::<GrantPayload>::parse(&value, &new_account_id()),
            Err(CryptoError::WrongAccount { .. })
        ));

        let mut stolen = grant(&account, &device, &root, &person);
        stolen.client = root.client_id().clone();
        let value = sign_payload(&root, &stolen);
        assert_eq!(
            Signed::<GrantPayload>::parse(&value, &account),
            Err(CryptoError::ClientMismatch(root.client_id().clone()))
        );

        let mut future = grant(&account, &device, &root, &person);
        future.v = 3;
        let value = sign_payload(&root, &future);
        assert_eq!(
            Signed::<GrantPayload>::parse(&value, &account),
            Err(CryptoError::Version(3))
        );
    }

    #[test]
    fn a_changed_payload_fails_verification() {
        let account = new_account_id();
        let (root, device) = (Identity::generate(), Identity::generate());
        let value = sign_payload(&root, &grant(&account, &device, &root, &new_person_id()));
        let (_, sig) = value.split_once('.').unwrap();
        let mut changed = grant(&account, &device, &root, &new_person_id());
        changed.issued_at = TimeMs(1);
        let forged = format!("{}.{sig}", b64(&serde_json::to_vec(&changed).unwrap()));
        let signed = Signed::<GrantPayload>::parse(&forged, &account).unwrap();
        assert_eq!(
            signed.verify(root.sign_key()),
            Err(CryptoError::BadSignature)
        );
    }

    fn keyed(
        account: &AccountId,
        subject: &Identity,
        issuer: &Identity,
        person: &PersonKey,
    ) -> GrantPayload {
        GrantPayload {
            person: person.person_id(),
            person_key: Some(person.public_key().to_b64()),
            ..grant(account, subject, issuer, &person.person_id())
        }
    }

    #[test]
    fn a_person_signature_binds_the_whole_payload() {
        let account = new_account_id();
        let (root, device) = (Identity::generate(), Identity::generate());
        let person = PersonKey::generate();
        let payload = keyed(&account, &device, &root, &person);
        let value = sign_grant(&root, &payload, Some(&person));
        let signed = Signed::<GrantPayload>::parse(&value, &account).unwrap();
        assert!(signed.person_signed());
        assert_eq!(signed.to_wire(), value);
        assert!(signed.verify(root.sign_key()).is_ok());

        // The same person signature on another client's, a wider or another
        // account's payload doesn't verify.
        let person_sig = value.rsplit_once('.').unwrap().1;
        let other_account = new_account_id();
        let variants = [
            keyed(&account, &Identity::generate(), &root, &person),
            GrantPayload {
                expires_at: Some(TimeMs(5)),
                ..payload.clone()
            },
            GrantPayload {
                issued_at: TimeMs(9),
                ..payload.clone()
            },
            GrantPayload {
                account: other_account.clone(),
                ..payload.clone()
            },
        ];
        for variant in variants {
            let reused = format!("{}.{person_sig}", sign_payload(&root, &variant));
            assert!(matches!(
                Signed::<GrantPayload>::parse(&reused, &variant.account),
                Err(CryptoError::Malformed { what: "grant", .. })
            ));
        }
    }

    #[test]
    fn a_person_key_must_match_the_person() {
        let account = new_account_id();
        let (root, device) = (Identity::generate(), Identity::generate());
        let person = PersonKey::generate();
        // Another key in the payload: the id no longer matches, which is how
        // a relay swapping the key in a grant is caught.
        let mut swapped = keyed(&account, &device, &root, &person);
        swapped.person_key = Some(PersonKey::generate().public_key().to_b64());
        let parse = |payload: &GrantPayload, person_key: Option<&PersonKey>| {
            Signed::<GrantPayload>::parse(&sign_grant(&root, payload, person_key), &account)
        };
        assert!(matches!(
            parse(&swapped, None),
            Err(CryptoError::Malformed { what: "grant", .. })
        ));
        // Signed by a key that isn't the payload's.
        let payload = keyed(&account, &device, &root, &person);
        assert!(matches!(
            parse(&payload, Some(&PersonKey::generate())),
            Err(CryptoError::Malformed { what: "grant", .. })
        ));
        // A person signature with no person key.
        let keyless = grant(&account, &device, &root, &new_person_id());
        assert!(matches!(
            parse(&keyless, Some(&person)),
            Err(CryptoError::Malformed { what: "grant", .. })
        ));
        // Version 1 had neither.
        let mut v1 = keyed(&account, &device, &root, &person);
        v1.v = 1;
        assert!(parse(&v1, None).is_err());
        v1.person_key = None;
        assert!(parse(&v1, None).is_ok());
        assert!(parse(&v1, Some(&person)).is_err());
    }

    #[test]
    fn a_version_2_grant_has_no_name() {
        let account = new_account_id();
        let root = Identity::generate();
        let mut json =
            serde_json::to_value(grant(&account, &root, &root, &new_person_id())).unwrap();
        json["name"] = "Pixel 9".into();
        let payload_b64 = b64(&serde_json::to_vec(&json).unwrap());
        let sig = root.sign_b64(signed_input(GRANT_CONTEXT, &payload_b64).as_bytes());
        assert!(matches!(
            Signed::<GrantPayload>::parse(&format!("{payload_b64}.{sig}"), &account),
            Err(CryptoError::Malformed { what: "grant", .. })
        ));
        // A version 1 grant had one, and it is read without it.
        json["v"] = 1.into();
        let payload_b64 = b64(&serde_json::to_vec(&json).unwrap());
        let sig = root.sign_b64(signed_input(GRANT_V1_CONTEXT, &payload_b64).as_bytes());
        let signed =
            Signed::<GrantPayload>::parse(&format!("{payload_b64}.{sig}"), &account).unwrap();
        assert!(signed.verify(root.sign_key()).is_ok());
    }

    #[test]
    fn a_root_countersigns_what_the_person_signed() {
        let account = new_account_id();
        let (root, device) = (Identity::generate(), Identity::generate());
        let person = PersonKey::generate();
        let payload = keyed(&account, &device, &root, &person);
        let payload_b64 = encode_payload(&payload);
        let person_sig = person.sign_grant(&payload_b64);
        let signed = countersign_grant(&root, &account, &payload_b64, &person_sig).unwrap();
        assert!(signed.verify(root.sign_key()).is_ok());
        assert_eq!(signed.payload, payload);
        // Not for a payload naming another issuer, nor without the person's
        // signature.
        assert!(countersign_grant(&device, &account, &payload_b64, &person_sig).is_err());
        assert!(countersign_grant(&root, &account, &payload_b64, &b64(&[0; 64])).is_err());
    }
}
