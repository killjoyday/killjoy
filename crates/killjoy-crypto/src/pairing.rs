//! The pairing mailbox. See "Pairing mailbox" in `docs/protocol.md`.

use chacha20poly1305::aead::Aead;
use chacha20poly1305::{ChaCha20Poly1305, KeyInit};
use killjoy_model::{
    PairingRequest, PairingResponse, PairingWithdrawn, PersonAdmitted, PersonAnswer, PersonInvite,
    INVITE_CONTEXT, INVITE_GRANT_CONTEXT, PAIRING_CONTEXT,
};
use serde::de::DeserializeOwned;
use serde::Serialize;
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::encoding::{b64, base32, from_b64, from_base32, hkdf32, random, sha256};
use crate::error::{malformed, CryptoError};

const SECRET_LEN: usize = 10;
const NONCE_LEN: usize = 12;

/// The 10-byte secret a new device shows as a 16-character code. Whoever
/// knows it can read and write the mailbox.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct PairingSecret([u8; SECRET_LEN]);

impl PairingSecret {
    pub fn generate() -> Self {
        Self(random())
    }

    pub fn from_bytes(bytes: [u8; SECRET_LEN]) -> Self {
        Self(bytes)
    }

    /// The 16 lower-case base32 characters a person reads or types.
    pub fn code(&self) -> Zeroizing<String> {
        Zeroizing::new(base32(&self.0))
    }

    /// Parses a typed code. Case, spaces and hyphens are ignored.
    pub fn from_code(code: &str) -> Result<Self, CryptoError> {
        let cleaned = Zeroizing::new(
            code.chars()
                .filter(|c| !c.is_whitespace() && *c != '-')
                .collect::<String>()
                .to_ascii_lowercase(),
        );
        let bytes = Zeroizing::new(from_base32(&cleaned)?);
        <[u8; SECRET_LEN]>::try_from(bytes.as_slice())
            .map(Self)
            .map_err(|_| malformed("pairing code", "expected 16 base32 characters"))
    }

    /// The mailbox id: base32(SHA-256("killjoy/pairing/v1\n" + secret)[0..10]).
    pub fn id(&self) -> String {
        self.id_in(PAIRING_CONTEXT)
    }

    /// The invitation mailbox of "Adding a person":
    /// base32(SHA-256("killjoy/invite/v2\n" + secret)[0..10]).
    pub fn invite_id(&self) -> String {
        self.id_in(INVITE_CONTEXT)
    }

    /// The mailbox the inviting root answers with the grant:
    /// base32(SHA-256("killjoy/invite/v2/grant\n" + secret)[0..10]).
    pub fn invite_grant_id(&self) -> String {
        self.id_in(INVITE_GRANT_CONTEXT)
    }

    fn id_in(&self, context: &str) -> String {
        let mut input = Zeroizing::new(format!("{context}\n").into_bytes());
        input.extend_from_slice(&self.0);
        base32(&sha256(&input)[..10])
    }

    /// Encrypts the new device's request, as the base64url `box`.
    pub fn seal_request(&self, request: &PairingRequest) -> String {
        self.seal(PAIRING_CONTEXT, request, random())
    }

    pub fn open_request(&self, sealed: &str) -> Result<PairingRequest, CryptoError> {
        self.open(PAIRING_CONTEXT, sealed)
    }

    /// Encrypts the existing device's response, as the base64url `box`.
    pub fn seal_response(&self, response: &PairingResponse) -> String {
        self.seal(PAIRING_CONTEXT, response, random())
    }

    pub fn open_response(&self, sealed: &str) -> Result<PairingResponse, CryptoError> {
        self.open(PAIRING_CONTEXT, sealed)
    }

    /// Encrypts a root's invitation, for the invitation mailbox's request side.
    pub fn seal_invite(&self, invite: &PersonInvite) -> String {
        self.seal(INVITE_CONTEXT, invite, random())
    }

    pub fn open_invite(&self, sealed: &str) -> Result<PersonInvite, CryptoError> {
        self.open(INVITE_CONTEXT, sealed)
    }

    /// Encrypts the new person's answer, for the invitation mailbox's
    /// response side.
    pub fn seal_answer(&self, answer: &PersonAnswer) -> String {
        self.seal(INVITE_CONTEXT, answer, random())
    }

    pub fn open_answer(&self, sealed: &str) -> Result<PersonAnswer, CryptoError> {
        self.open(INVITE_CONTEXT, sealed)
    }

    /// Encrypts the registered grant, for the grant mailbox's request side.
    pub fn seal_admitted(&self, admitted: &PersonAdmitted) -> String {
        self.seal(INVITE_GRANT_CONTEXT, admitted, random())
    }

    pub fn open_admitted(&self, sealed: &str) -> Result<PersonAdmitted, CryptoError> {
        self.open(INVITE_GRANT_CONTEXT, sealed)
    }

    /// Encrypts a withdrawal for the pairing mailbox's response side: the
    /// new device has stopped waiting, so nobody may answer.
    pub fn seal_withdrawn_pairing(&self) -> String {
        self.seal(
            PAIRING_CONTEXT,
            &PairingWithdrawn { withdrawn: true },
            random(),
        )
    }

    /// Whether a box from the pairing mailbox's response side is a
    /// withdrawal.
    pub fn is_withdrawn_pairing(&self, sealed: &str) -> bool {
        self.open::<PairingWithdrawn>(PAIRING_CONTEXT, sealed)
            .is_ok_and(|w| w.withdrawn)
    }

    /// Encrypts a withdrawal for the grant mailbox's request side: the new
    /// person's device has stopped waiting, so the root may not admit it.
    pub fn seal_withdrawn_admission(&self) -> String {
        self.seal(
            INVITE_GRANT_CONTEXT,
            &PairingWithdrawn { withdrawn: true },
            random(),
        )
    }

    /// Whether a box from the grant mailbox's request side is a withdrawal.
    pub fn is_withdrawn_admission(&self, sealed: &str) -> bool {
        self.open::<PairingWithdrawn>(INVITE_GRANT_CONTEXT, sealed)
            .is_ok_and(|w| w.withdrawn)
    }

    fn cipher(&self, context: &str) -> ChaCha20Poly1305 {
        let key = hkdf32(&self.0, context);
        ChaCha20Poly1305::new(&(*key).into())
    }

    /// A box: a 12-byte nonce, then ChaCha20-Poly1305 of the JSON under the
    /// key HKDF-SHA256(secret, info = `context`), with no associated data.
    pub(crate) fn seal(
        &self,
        context: &str,
        message: &impl Serialize,
        nonce: [u8; NONCE_LEN],
    ) -> String {
        // The pairing messages are plain data and always serialize.
        let plaintext =
            Zeroizing::new(serde_json::to_vec(message).expect("a pairing message serializes"));
        let ciphertext = self
            .cipher(context)
            .encrypt(&nonce.into(), plaintext.as_slice())
            // Fails only for messages far beyond ChaCha20's 256 GiB limit.
            .expect("a pairing message is small enough to encrypt");
        let mut sealed = nonce.to_vec();
        sealed.extend_from_slice(&ciphertext);
        b64(&sealed)
    }

    fn open<T: DeserializeOwned>(&self, context: &str, sealed: &str) -> Result<T, CryptoError> {
        let sealed = from_b64(sealed)?;
        if sealed.len() < NONCE_LEN {
            return Err(CryptoError::Decrypt);
        }
        let (nonce, ciphertext) = sealed.split_at(NONCE_LEN);
        let nonce: [u8; NONCE_LEN] = nonce.try_into().map_err(|_| CryptoError::Decrypt)?;
        let plaintext = Zeroizing::new(
            self.cipher(context)
                .decrypt(&nonce.into(), ciphertext)
                .map_err(|_| CryptoError::Decrypt)?,
        );
        serde_json::from_slice(&plaintext).map_err(|error| malformed("pairing message", error))
    }
}

impl std::fmt::Debug for PairingSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PairingSecret(..)")
    }
}

#[cfg(test)]
mod tests {
    use killjoy_model::ClientKind;

    use super::*;
    use crate::keys::Identity;

    fn request() -> PairingRequest {
        let identity = Identity::generate();
        PairingRequest {
            sign_key: identity.sign_key().to_b64(),
            enc_key: identity.enc_key().to_b64(),
            name: "Pixel 9".into(),
            kind: ClientKind::Device,
        }
    }

    #[test]
    fn a_withdrawal_is_told_apart_from_an_answer() {
        let secret = PairingSecret::generate();
        let withdrawn = secret.seal_withdrawn_pairing();
        assert!(secret.is_withdrawn_pairing(&withdrawn));
        assert!(secret.open_response(&withdrawn).is_err());
        // Another mailbox's key, or another secret, doesn't read it.
        assert!(!secret.is_withdrawn_admission(&withdrawn));
        assert!(!PairingSecret::generate().is_withdrawn_pairing(&withdrawn));
        let admission = secret.seal_withdrawn_admission();
        assert!(secret.is_withdrawn_admission(&admission));
        assert!(secret.open_admitted(&admission).is_err());
        // A real answer isn't a withdrawal.
        let request = secret.seal_request(&request());
        assert!(!secret.is_withdrawn_pairing(&request));
    }

    #[test]
    fn codes_round_trip_loosely() {
        let secret = PairingSecret::generate();
        let code = secret.code();
        assert_eq!(code.len(), 16);
        assert_eq!(PairingSecret::from_code(&code).unwrap(), secret);
        let typed = format!(
            "{}-{} {}",
            &code[..4].to_uppercase(),
            &code[4..8],
            &code[8..]
        );
        assert_eq!(PairingSecret::from_code(&typed).unwrap(), secret);
        assert!(PairingSecret::from_code(&code[..15]).is_err());
        assert!(PairingSecret::from_code("0000000000000000").is_err());
    }

    #[test]
    fn ids_differ_per_secret() {
        let secret = PairingSecret::generate();
        assert_eq!(secret.id().len(), 16);
        assert_eq!(secret.id(), secret.id());
        assert_ne!(secret.id(), PairingSecret::generate().id());
    }

    #[test]
    fn boxes_open_only_with_the_same_secret() {
        let secret = PairingSecret::generate();
        let sealed = secret.seal_request(&request());
        assert_ne!(sealed, secret.seal_request(&request()));
        let opened = secret.open_request(&sealed).unwrap();
        assert_eq!(opened.name, "Pixel 9");
        assert_eq!(
            PairingSecret::generate().open_request(&sealed),
            Err(CryptoError::Decrypt)
        );
        assert_eq!(secret.open_request("AAAA"), Err(CryptoError::Decrypt));
        // A request box doesn't parse as a response.
        assert!(matches!(
            secret.open_response(&sealed),
            Err(CryptoError::Malformed { .. })
        ));
    }

    #[test]
    fn invitation_mailboxes_are_separate_from_pairing() {
        let secret = PairingSecret::generate();
        let ids = [secret.id(), secret.invite_id(), secret.invite_grant_id()];
        assert!(ids[0] != ids[1] && ids[1] != ids[2] && ids[0] != ids[2]);
        let answer = PersonAnswer {
            name: "Ana's phone".into(),
            payload: "cGF5bG9hZA".into(),
            person_sig: "c2ln".into(),
        };
        let sealed = secret.seal_answer(&answer);
        assert_eq!(secret.open_answer(&sealed).unwrap(), answer);
        // Each mailbox has its own key, so a relay can't move a box from one
        // to another.
        assert_eq!(secret.open_admitted(&sealed), Err(CryptoError::Decrypt));
        assert_eq!(secret.open_request(&sealed), Err(CryptoError::Decrypt));
    }

    #[test]
    fn a_relay_that_swaps_the_person_key_in_an_answer_is_detected() {
        let secret = PairingSecret::generate();
        let sealed = secret.seal_answer(&PersonAnswer {
            name: "Ana's phone".into(),
            payload: "cGF5bG9hZA".into(),
            person_sig: "c2ln".into(),
        });
        // Without the code the relay can only change bytes, which fails the
        // box's authentication, or seal a box of its own under another code.
        let mut bytes = from_b64(&sealed).unwrap();
        let last = bytes.len() - 1;
        bytes[last] ^= 1;
        assert_eq!(secret.open_answer(&b64(&bytes)), Err(CryptoError::Decrypt));
        let forged = PairingSecret::generate().seal_answer(&PersonAnswer {
            name: "Ana's phone".into(),
            payload: "b3RoZXI".into(),
            person_sig: "c2ln".into(),
        });
        assert_eq!(secret.open_answer(&forged), Err(CryptoError::Decrypt));
    }
}
