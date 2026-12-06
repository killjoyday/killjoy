//! Signed values carried as `payload_b64 + "." + sig_b64`: grants,
//! revocations and stream key records.

use mast_model::{
    signed_input, split_signed, AccountId, GrantPayload, RevocationPayload, StreamKeyPayload,
    GRANT_CONTEXT, REVOKE_CONTEXT, STREAMKEY_CONTEXT,
};
use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::encoding::{b64, from_b64};
use crate::error::{malformed, CryptoError};
use crate::keys::{EncPublicKey, Identity, SignPublicKey};

/// The protocol version of every signed payload.
pub const PAYLOAD_VERSION: u32 = 1;

/// A payload that is carried signed. Implemented for [`GrantPayload`],
/// [`RevocationPayload`] and [`StreamKeyPayload`].
pub trait SignedPayload: Serialize + DeserializeOwned {
    /// Domain separator prefixed to the signing input.
    const CONTEXT: &'static str;

    fn version(&self) -> u32;
    fn account(&self) -> &AccountId;
    fn issuer(&self) -> &mast_model::ClientId;

    /// Checks that don't need any other key, made on every parse.
    fn check(&self) -> Result<(), CryptoError> {
        Ok(())
    }
}

impl SignedPayload for GrantPayload {
    const CONTEXT: &'static str = GRANT_CONTEXT;

    fn version(&self) -> u32 {
        self.v
    }
    fn account(&self) -> &AccountId {
        &self.account
    }
    fn issuer(&self) -> &mast_model::ClientId {
        &self.issuer
    }

    /// The client id must be derived from `sign_key`, `enc_key` must be
    /// 32 bytes, and only a device grant with every right may carry `issue`.
    fn check(&self) -> Result<(), CryptoError> {
        SignPublicKey::from_b64(&self.sign_key)?.check_client(&self.client)?;
        EncPublicKey::from_b64(&self.enc_key)?;
        if self.issue && !self.has_every_right() {
            return Err(malformed(
                "grant",
                "only a device grant with every right may have issue",
            ));
        }
        Ok(())
    }
}

impl SignedPayload for RevocationPayload {
    const CONTEXT: &'static str = REVOKE_CONTEXT;

    fn version(&self) -> u32 {
        self.v
    }
    fn account(&self) -> &AccountId {
        &self.account
    }
    fn issuer(&self) -> &mast_model::ClientId {
        &self.issuer
    }
}

impl SignedPayload for StreamKeyPayload {
    const CONTEXT: &'static str = STREAMKEY_CONTEXT;

    fn version(&self) -> u32 {
        self.v
    }
    fn account(&self) -> &AccountId {
        &self.account
    }
    fn issuer(&self) -> &mast_model::ClientId {
        &self.issuer
    }

    fn check(&self) -> Result<(), CryptoError> {
        EncPublicKey::from_b64(&self.enc_key)?;
        Ok(())
    }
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
    // The payloads are plain data and always serialize.
    let json = serde_json::to_vec(payload).expect("a signed payload always serializes");
    let payload_b64 = b64(&json);
    let sig = issuer.sign_b64(signed_input(T::CONTEXT, &payload_b64).as_bytes());
    format!("{payload_b64}.{sig}")
}

/// A parsed signed value whose signature has not been checked yet.
#[derive(Debug, Clone, PartialEq)]
pub struct Signed<T> {
    pub payload: T,
    payload_b64: String,
    sig_b64: String,
}

impl<T: SignedPayload> Signed<T> {
    /// Parses `payload_b64.sig_b64` and checks the payload's version, its
    /// account and anything else that needs no other key. The signature is
    /// checked by [`Signed::verify`].
    pub fn parse(value: &str, account: &AccountId) -> Result<Self, CryptoError> {
        let (payload_b64, sig_b64) = split_signed(value)?;
        let payload: T = serde_json::from_slice(&from_b64(payload_b64)?)
            .map_err(|error| malformed("signed payload", error))?;
        if payload.version() != PAYLOAD_VERSION {
            return Err(CryptoError::Version(payload.version()));
        }
        if payload.account() != account {
            return Err(CryptoError::WrongAccount {
                expected: account.clone(),
                found: payload.account().clone(),
            });
        }
        payload.check()?;
        Ok(Self {
            payload,
            payload_b64: payload_b64.to_owned(),
            sig_b64: sig_b64.to_owned(),
        })
    }

    /// Checks the signature under the issuer's key, and that the payload's
    /// `issuer` is that key's client id.
    pub fn verify(&self, issuer_key: &SignPublicKey) -> Result<(), CryptoError> {
        issuer_key.check_client(self.payload.issuer())?;
        issuer_key.verify_b64(
            signed_input(T::CONTEXT, &self.payload_b64).as_bytes(),
            &self.sig_b64,
        )
    }

    /// The value as it goes over the wire.
    pub fn to_wire(&self) -> String {
        format!("{}.{}", self.payload_b64, self.sig_b64)
    }
}

#[cfg(test)]
mod tests {
    use mast_model::{AddBlockCap, ClientKind, PersonId, RuleCaps, StreamOp, TimeMs, ALL_STREAMS};

    use super::*;
    use crate::ids::{new_account_id, new_person_id};

    fn grant(
        account: &AccountId,
        subject: &Identity,
        issuer: &Identity,
        person: &PersonId,
    ) -> GrantPayload {
        GrantPayload {
            v: 1,
            account: account.clone(),
            client: subject.client_id().clone(),
            sign_key: subject.sign_key().to_b64(),
            enc_key: subject.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: person.clone(),
            name: "test".into(),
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
        future.v = 2;
        let value = sign_payload(&root, &future);
        assert_eq!(
            Signed::<GrantPayload>::parse(&value, &account),
            Err(CryptoError::Version(2))
        );
    }

    #[test]
    fn a_changed_payload_fails_verification() {
        let account = new_account_id();
        let (root, device) = (Identity::generate(), Identity::generate());
        let value = sign_payload(&root, &grant(&account, &device, &root, &new_person_id()));
        let (_, sig) = value.split_once('.').unwrap();
        let mut changed = grant(&account, &device, &root, &new_person_id());
        changed.name = "other".into();
        let forged = format!("{}.{sig}", b64(&serde_json::to_vec(&changed).unwrap()));
        let signed = Signed::<GrantPayload>::parse(&forged, &account).unwrap();
        assert_eq!(
            signed.verify(root.sign_key()),
            Err(CryptoError::BadSignature)
        );
    }
}
