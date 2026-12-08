//! Key types: a client's identity, public keys as other clients see them,
//! stream key pairs and the account secret.

use ed25519_dalek::{Signature, SigningKey, VerifyingKey};
use hpke::{Deserializable, Kem as _, Serializable};
use killjoy_model::{
    signed_input, stream_id_input, ClientId, PersonId, Signer, StreamClass, StreamId,
    PERSON_CONTEXT, SLOT_CONTEXT,
};
use zeroize::{Zeroize, ZeroizeOnDrop, Zeroizing};

use crate::encoding::{b64, base32, from_b64_array, hkdf32, hmac_sha256, random, sha256};
use crate::error::{malformed, CryptoError};
use crate::hpke_box;

/// An Ed25519 public key: a client's `sign_key`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SignPublicKey(VerifyingKey);

impl SignPublicKey {
    /// Fails for bytes that are not a valid curve point.
    pub fn from_bytes(bytes: &[u8; 32]) -> Result<Self, CryptoError> {
        VerifyingKey::from_bytes(bytes)
            .map(Self)
            .map_err(|_| malformed("signing key", "not a valid Ed25519 public key"))
    }

    pub fn from_b64(value: &str) -> Result<Self, CryptoError> {
        Self::from_bytes(&from_b64_array("signing key", value)?)
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes()
    }

    pub fn to_b64(&self) -> String {
        b64(self.0.as_bytes())
    }

    /// `c_` + base32(SHA-256(key)[0..16]).
    pub fn client_id(&self) -> ClientId {
        ClientId::new_unchecked(format!("c_{}", base32(&sha256(self.0.as_bytes())[..16])))
    }

    /// Checks a 64-byte Ed25519 signature, rejecting non-canonical encodings
    /// and small-order keys.
    pub fn verify(&self, message: &[u8], signature: &[u8]) -> Result<(), CryptoError> {
        let signature = Signature::from_slice(signature).map_err(|_| CryptoError::BadSignature)?;
        self.0
            .verify_strict(message, &signature)
            .map_err(|_| CryptoError::BadSignature)
    }

    /// [`SignPublicKey::verify`] with a base64url signature.
    pub fn verify_b64(&self, message: &[u8], signature_b64: &str) -> Result<(), CryptoError> {
        let signature: [u8; 64] =
            from_b64_array("signature", signature_b64).map_err(|_| CryptoError::BadSignature)?;
        self.verify(message, &signature)
    }

    /// `p_` + base32(SHA-256(key)[0..16]): the id of the person whose
    /// person key this is.
    pub fn person_id(&self) -> PersonId {
        PersonId::new_unchecked(format!("p_{}", base32(&sha256(self.0.as_bytes())[..16])))
    }

    /// Checks that `client` is the id derived from this key.
    pub(crate) fn check_client(&self, client: &ClientId) -> Result<(), CryptoError> {
        if self.client_id() == *client {
            Ok(())
        } else {
            Err(CryptoError::ClientMismatch(client.clone()))
        }
    }
}

impl std::fmt::Debug for SignPublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SignPublicKey({})", self.to_b64())
    }
}

/// An X25519 public key: a client's `enc_key`, or a stream epoch's key.
#[derive(Clone, PartialEq, Eq)]
pub struct EncPublicKey(pub(crate) hpke_box::PublicKey);

impl EncPublicKey {
    pub fn from_bytes(bytes: &[u8; 32]) -> Self {
        // Any 32 bytes are an X25519 public key; a length check is all
        // `from_bytes` does, and the length is fixed here.
        Self(hpke_box::PublicKey::from_bytes(bytes).expect("32 bytes is an X25519 public key"))
    }

    pub fn from_b64(value: &str) -> Result<Self, CryptoError> {
        Ok(Self::from_bytes(&from_b64_array("encryption key", value)?))
    }

    pub fn to_bytes(&self) -> [u8; 32] {
        self.0.to_bytes().into()
    }

    pub fn to_b64(&self) -> String {
        b64(&self.to_bytes())
    }
}

impl std::fmt::Debug for EncPublicKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EncPublicKey({})", self.to_b64())
    }
}

/// An X25519 key pair. Used for a client's encryption key and for each
/// stream epoch. The private key is zeroized on drop.
#[derive(Clone)]
pub struct EncKeyPair {
    secret: hpke_box::PrivateKey,
    public: EncPublicKey,
}

impl EncKeyPair {
    pub fn generate() -> Self {
        Self::from_bytes(&Zeroizing::new(random::<32>()))
    }

    /// Imports a private key. X25519 clamps the bytes, so [`EncKeyPair::to_bytes`]
    /// may return different bytes for the same key.
    pub fn from_bytes(secret: &[u8; 32]) -> Self {
        // A length check is all `from_bytes` does, and the length is fixed here.
        let secret =
            hpke_box::PrivateKey::from_bytes(secret).expect("32 bytes is an X25519 private key");
        let public = EncPublicKey(hpke_box::Kem::sk_to_pk(&secret));
        Self { secret, public }
    }

    /// The clamped private key.
    pub fn to_bytes(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(self.secret.to_bytes().into())
    }

    pub fn public_key(&self) -> &EncPublicKey {
        &self.public
    }

    pub(crate) fn secret(&self) -> &hpke_box::PrivateKey {
        &self.secret
    }
}

impl std::fmt::Debug for EncKeyPair {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "EncKeyPair({})", self.public.to_b64())
    }
}

/// A client's own keys: an Ed25519 signing key pair and an X25519
/// encryption key pair. Secrets are zeroized on drop.
#[derive(Clone)]
pub struct Identity {
    signing: SigningKey,
    enc: EncKeyPair,
    sign_key: SignPublicKey,
    client: ClientId,
}

impl Identity {
    /// Length of [`Identity::to_bytes`].
    pub const BYTES: usize = 64;

    pub fn generate() -> Self {
        Self::from_seeds(&Zeroizing::new(random()), &Zeroizing::new(random()))
    }

    /// Builds an identity from a 32-byte Ed25519 seed and a 32-byte X25519
    /// private key.
    pub fn from_seeds(sign_seed: &[u8; 32], enc_secret: &[u8; 32]) -> Self {
        let signing = SigningKey::from_bytes(sign_seed);
        let sign_key = SignPublicKey(signing.verifying_key());
        Self {
            client: sign_key.client_id(),
            sign_key,
            signing,
            enc: EncKeyPair::from_bytes(enc_secret),
        }
    }

    /// The Ed25519 seed followed by the X25519 private key, for storage.
    pub fn to_bytes(&self) -> Zeroizing<[u8; Self::BYTES]> {
        let mut out = Zeroizing::new([0u8; Self::BYTES]);
        out[..32].copy_from_slice(self.signing.as_bytes());
        out[32..].copy_from_slice(self.enc.to_bytes().as_ref());
        out
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, CryptoError> {
        if bytes.len() != Self::BYTES {
            return Err(malformed(
                "identity",
                format!("expected {} bytes, got {}", Self::BYTES, bytes.len()),
            ));
        }
        let mut sign_seed = Zeroizing::new([0u8; 32]);
        let mut enc_secret = Zeroizing::new([0u8; 32]);
        sign_seed.copy_from_slice(&bytes[..32]);
        enc_secret.copy_from_slice(&bytes[32..]);
        Ok(Self::from_seeds(&sign_seed, &enc_secret))
    }

    pub fn client_id(&self) -> &ClientId {
        &self.client
    }

    pub fn sign_key(&self) -> &SignPublicKey {
        &self.sign_key
    }

    pub fn enc_key(&self) -> &EncPublicKey {
        self.enc.public_key()
    }

    pub(crate) fn enc_pair(&self) -> &EncKeyPair {
        &self.enc
    }

    /// base64url Ed25519 signature over `message`.
    pub fn sign_b64(&self, message: &[u8]) -> String {
        use ed25519_dalek::Signer as _;
        b64(&self.signing.sign(message).to_bytes())
    }

    /// The `slot` for a logical key: base64url(HMAC-SHA256(slot_secret,
    /// logical_key)[0..16]), where slot_secret is HKDF-SHA256 of the signing
    /// seed with info `killjoy/slot/v1`.
    pub fn slot(&self, logical_key: &str) -> String {
        let slot_secret = hkdf32(self.signing.as_bytes(), SLOT_CONTEXT);
        b64(&hmac_sha256(slot_secret.as_ref(), logical_key.as_bytes())[..16])
    }
}

impl Signer for Identity {
    fn client(&self) -> &ClientId {
        &self.client
    }

    fn sign(&self, message: &[u8]) -> Vec<u8> {
        use ed25519_dalek::Signer as _;
        self.signing.sign(message).to_bytes().to_vec()
    }
}

impl std::fmt::Debug for Identity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Identity({})", self.client)
    }
}

/// A person key: an Ed25519 key pair whose public half the person's id is
/// derived from. It signs the grant of the person's first device and is then
/// dropped, which zeroizes it; nothing stores it. See "Persons" in
/// `docs/protocol.md`.
pub struct PersonKey {
    signing: SigningKey,
    public: SignPublicKey,
}

impl PersonKey {
    pub fn generate() -> Self {
        Self::from_seed(&Zeroizing::new(random()))
    }

    /// From a 32-byte Ed25519 seed, for test vectors.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let signing = SigningKey::from_bytes(seed);
        Self {
            public: SignPublicKey(signing.verifying_key()),
            signing,
        }
    }

    pub fn public_key(&self) -> &SignPublicKey {
        &self.public
    }

    pub fn person_id(&self) -> PersonId {
        self.public.person_id()
    }

    /// The person signature over a grant: base64url Ed25519 over
    /// `"killjoy/person/v2\n" + payload_b64`.
    pub fn sign_grant(&self, payload_b64: &str) -> String {
        use ed25519_dalek::Signer as _;
        b64(&self
            .signing
            .sign(signed_input(PERSON_CONTEXT, payload_b64).as_bytes())
            .to_bytes())
    }
}

impl std::fmt::Debug for PersonKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "PersonKey({})", self.person_id())
    }
}

/// The 32-byte secret shared by an account's devices. The relay never sees it.
#[derive(Clone, PartialEq, Eq, Zeroize, ZeroizeOnDrop)]
pub struct AccountSecret([u8; 32]);

impl AccountSecret {
    pub fn generate() -> Self {
        Self(random())
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    pub fn from_b64(value: &str) -> Result<Self, CryptoError> {
        Ok(Self(from_b64_array("account secret", value)?))
    }

    /// For [`killjoy_model::PairingResponse::account_secret`].
    pub fn to_b64(&self) -> Zeroizing<String> {
        Zeroizing::new(b64(&self.0))
    }

    /// The id of a core stream: `s_` + base32(HMAC-SHA256(account_secret,
    /// input)[0..16]). `owner` is the device for [`StreamClass::Detail`] and
    /// `None` for the others. `Ext` streams have random ids instead; see
    /// [`crate::new_ext_stream_id`].
    pub fn stream_id(&self, class: StreamClass, owner: Option<&ClientId>) -> StreamId {
        let mac = hmac_sha256(&self.0, stream_id_input(class, owner).as_bytes());
        StreamId::new_unchecked(format!("s_{}", base32(&mac[..16])))
    }
}

impl std::fmt::Debug for AccountSecret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AccountSecret(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_round_trips_through_bytes() {
        let identity = Identity::generate();
        let restored = Identity::from_bytes(identity.to_bytes().as_ref()).unwrap();
        assert_eq!(restored.client_id(), identity.client_id());
        assert_eq!(restored.enc_key(), identity.enc_key());
        assert_eq!(restored.to_bytes(), identity.to_bytes());
        assert!(Identity::from_bytes(&[0u8; 63]).is_err());
    }

    #[test]
    fn client_id_is_derived_from_the_signing_key() {
        let identity = Identity::generate();
        let id = identity.client_id();
        assert!(ClientId::parse(id.as_str()).is_ok());
        assert_eq!(
            SignPublicKey::from_b64(&identity.sign_key().to_b64())
                .unwrap()
                .client_id(),
            *id
        );
    }

    #[test]
    fn signatures_verify_only_for_their_message_and_key() {
        let identity = Identity::generate();
        let signature = identity.sign_b64(b"hello");
        assert!(identity.sign_key().verify_b64(b"hello", &signature).is_ok());
        assert_eq!(
            identity.sign_key().verify_b64(b"hullo", &signature),
            Err(CryptoError::BadSignature)
        );
        assert_eq!(
            Identity::generate()
                .sign_key()
                .verify_b64(b"hello", &signature),
            Err(CryptoError::BadSignature)
        );
    }

    #[test]
    fn slots_depend_on_key_and_logical_key() {
        let identity = Identity::generate();
        assert_eq!(identity.slot("a"), identity.slot("a"));
        assert_ne!(identity.slot("a"), identity.slot("b"));
        assert_ne!(identity.slot("a"), Identity::generate().slot("a"));
        assert_eq!(identity.slot("a").len(), 22);
    }

    #[test]
    fn core_stream_ids_are_derived_and_well_formed() {
        let secret = AccountSecret::generate();
        let device = Identity::generate();
        let rules = secret.stream_id(StreamClass::Rules, None);
        assert!(StreamId::parse(rules.as_str()).is_ok());
        assert_eq!(rules, secret.stream_id(StreamClass::Rules, None));
        assert_ne!(rules, secret.stream_id(StreamClass::State, None));
        assert_ne!(
            secret.stream_id(StreamClass::Detail, Some(device.client_id())),
            secret.stream_id(StreamClass::Detail, None)
        );
        assert_ne!(
            rules,
            AccountSecret::generate().stream_id(StreamClass::Rules, None)
        );
    }
}
