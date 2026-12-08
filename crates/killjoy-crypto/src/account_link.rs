//! Account links, bundles and signup ticket parsing (`docs/accounts.md`).
//!
//! A client links with the accounts service using an ephemeral X25519 key pair
//! and a random 16-byte link id. Boxes use the protocol's HPKE suite
//! (base mode, DHKEM(X25519, HKDF-SHA256), HKDF-SHA256, ChaCha20-Poly1305)
//! carried as `enc || ciphertext`, base64url without padding.
//!
//! Secret material in [`AccountBundle`] and [`KeeperBundle`] is zeroized on
//! drop and redacted from `Debug` output.

use hpke::rand_core::CryptoRng;
use killjoy_model::{
    split_signed, AccountId, AttachAnswer, AttachOffer, ClientId, ClientKind, GrantPayload,
    PersonId, SignupTicketPayload, TimeMs, ACCOUNT_BUNDLE_CONTEXT, ACCOUNT_LINK_CONTEXT,
    BUNDLE_VERSION,
};
use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, Zeroizing};

use crate::encoding::{
    b64, base32, from_b64, from_b64_array, from_base32, random, sha256, system_rng,
};
use crate::error::{malformed, CryptoError};
use crate::hpke_box;
use crate::keys::{AccountSecret, EncKeyPair, EncPublicKey, Identity};
use crate::signed::Signed;

/// Random 16-byte identifier for one link with the accounts service, shown as
/// lower-case RFC 4648 base32 without padding (26 characters).
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct LinkId([u8; 16]);

impl LinkId {
    pub fn generate() -> Self {
        Self(random())
    }

    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }

    pub fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    pub fn to_base32(&self) -> String {
        base32(&self.0)
    }

    pub fn from_base32(value: &str) -> Result<Self, CryptoError> {
        let bytes = from_base32(value)?;
        let arr: [u8; 16] = bytes
            .try_into()
            .map_err(|_| malformed("link id", "expected 16 bytes of base32"))?;
        Ok(Self(arr))
    }
}

impl std::fmt::Display for LinkId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_base32())
    }
}

impl std::fmt::Debug for LinkId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "LinkId({})", self.to_base32())
    }
}

/// The keeper's identity and grant inside an [`AccountBundle`].
///
/// Secrets are zeroized on drop and never shown by `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeeperBundle {
    pub client: ClientId,
    /// base64url Ed25519 secret key seed (32 bytes).
    pub sign_key: String,
    /// base64url X25519 secret key (32 bytes, clamped as stream keys are).
    pub enc_key: String,
    /// The keeper's own grant (`payload.sig`).
    pub grant: String,
}

impl Drop for KeeperBundle {
    fn drop(&mut self) {
        self.sign_key.zeroize();
        self.enc_key.zeroize();
        self.grant.zeroize();
    }
}

impl std::fmt::Debug for KeeperBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeeperBundle")
            .field("client", &self.client)
            .field("sign_key", &"..")
            .field("enc_key", &"..")
            .field("grant", &"..")
            .finish()
    }
}

/// Everything a device needs to admit itself to an account as the keeper
/// would (`docs/accounts.md`, "Bundle").
///
/// Never written to disk or logged; secrets are zeroized on drop.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountBundle {
    pub v: u32,
    pub relay: String,
    pub account: AccountId,
    pub roots: Vec<String>,
    /// base64url of the 32-byte account secret.
    pub account_secret: String,
    pub person: PersonId,
    /// The cut-off for version 1 grants, as in a pairing answer; absent if
    /// the device that built the bundle held none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_v2: Option<TimeMs>,
    pub keeper: KeeperBundle,
}

impl Drop for AccountBundle {
    fn drop(&mut self) {
        self.account_secret.zeroize();
    }
}

impl std::fmt::Debug for AccountBundle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountBundle")
            .field("v", &self.v)
            .field("relay", &self.relay)
            .field("account", &self.account)
            .field("roots", &self.roots)
            .field("account_secret", &"..")
            .field("person", &self.person)
            .field("first_v2", &self.first_v2)
            .field("keeper", &self.keeper)
            .finish()
    }
}

impl AccountBundle {
    /// Builds a version 1 bundle for `keeper` and `keeper_grant`.
    #[allow(clippy::too_many_arguments)]
    pub fn build(
        relay: String,
        account: AccountId,
        roots: Vec<String>,
        account_secret: &AccountSecret,
        person: PersonId,
        first_v2: Option<TimeMs>,
        keeper: &Identity,
        keeper_grant: String,
    ) -> Self {
        let raw = keeper.to_bytes();
        let sign_key = b64(&raw[..32]);
        let enc_key = b64(&raw[32..]);
        let secret_b64 = account_secret.to_b64();
        Self {
            v: BUNDLE_VERSION,
            relay,
            account,
            roots,
            account_secret: secret_b64.as_str().to_owned(),
            person,
            first_v2,
            keeper: KeeperBundle {
                client: keeper.client_id().clone(),
                sign_key,
                enc_key,
                grant: keeper_grant,
            },
        }
    }

    /// Checks the bundle's version, keys and keeper grant consistency, and
    /// returns the keeper's [`Identity`]. The caller must still check the
    /// grant against the relay's listing and pin `first_v2`.
    pub fn keeper_identity(&self) -> Result<Identity, CryptoError> {
        if self.v != BUNDLE_VERSION {
            return Err(malformed(
                "bundle",
                format!("unsupported bundle version {}", self.v),
            ));
        }
        let sign_seed = Zeroizing::new(from_b64_array::<32>(
            "keeper sign_key",
            &self.keeper.sign_key,
        )?);
        let enc_secret = Zeroizing::new(from_b64_array::<32>(
            "keeper enc_key",
            &self.keeper.enc_key,
        )?);
        let identity = Identity::from_seeds(&sign_seed, &enc_secret);
        if identity.client_id() != &self.keeper.client {
            return Err(CryptoError::ClientMismatch(self.keeper.client.clone()));
        }
        let parsed = Signed::<GrantPayload>::parse(&self.keeper.grant, &self.account)?;
        if parsed.payload.client != self.keeper.client {
            return Err(CryptoError::ClientMismatch(parsed.payload.client));
        }
        if parsed.payload.sign_key != identity.sign_key().to_b64()
            || parsed.payload.enc_key != identity.enc_key().to_b64()
        {
            return Err(malformed(
                "bundle",
                "keeper grant keys do not match keeper secret keys",
            ));
        }
        if parsed.payload.kind != ClientKind::Device || !parsed.payload.issue {
            return Err(malformed(
                "bundle",
                "keeper grant is not an issuing device grant",
            ));
        }
        if parsed.payload.person != self.person {
            return Err(malformed(
                "bundle",
                "keeper grant person does not match bundle person",
            ));
        }
        Ok(identity)
    }

    /// Decodes the bundle's 32-byte account secret.
    pub fn account_secret(&self) -> Result<AccountSecret, CryptoError> {
        AccountSecret::from_b64(&self.account_secret)
    }
}

/// What the accounts page sealed into `GET /v1/links/{id}/answer`.
#[derive(Debug)]
pub enum LinkAnswer {
    /// A bundle for joining an existing account.
    Join(Box<AccountBundle>),
    /// An attach offer carrying the page's public key (and a signup ticket if
    /// the sign-in has no Killjoy account yet).
    Attach(AttachOffer),
}

/// The check code shown on both the client and the accounts page:
/// first 6 characters of `base32(SHA-256("killjoy/account/link/v1\n" + id_bytes + device_pk))`,
/// uppercased and formatted as `ABC-DEF`.
pub fn link_check_code(id: &LinkId, device_pk: &EncPublicKey) -> String {
    let mut input = Vec::with_capacity(ACCOUNT_LINK_CONTEXT.len() + 1 + 16 + 32);
    input.extend_from_slice(ACCOUNT_LINK_CONTEXT.as_bytes());
    input.push(b'\n');
    input.extend_from_slice(id.as_bytes());
    input.extend_from_slice(&device_pk.to_bytes());
    let encoded = base32(&sha256(&input));
    let upper = encoded[..6].to_ascii_uppercase();
    format!("{}-{}", &upper[..3], &upper[3..6])
}

/// Seals a plaintext answer to `device_pk` under `killjoy/account/link/v1` with
/// `aad = id.as_bytes()`, returning base64url `enc || ciphertext`.
pub fn seal_link_answer(
    device_pk: &EncPublicKey,
    id: &LinkId,
    plaintext: &[u8],
) -> Result<String, CryptoError> {
    seal_link_answer_with(device_pk, id, plaintext, &mut system_rng())
}

pub(crate) fn seal_link_answer_with(
    device_pk: &EncPublicKey,
    id: &LinkId,
    plaintext: &[u8],
    rng: &mut impl CryptoRng,
) -> Result<String, CryptoError> {
    let sealed = hpke_box::seal(
        &device_pk.0,
        ACCOUNT_LINK_CONTEXT,
        id.as_bytes(),
        plaintext,
        rng,
    )?;
    Ok(b64(&sealed))
}

/// Opens an answer box sealed to `device_key` under `killjoy/account/link/v1`.
pub fn open_link_answer(
    device_key: &EncKeyPair,
    id: &LinkId,
    box_b64: &str,
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    let raw = from_b64(box_b64)?;
    let plain = hpke_box::open(
        device_key.secret(),
        ACCOUNT_LINK_CONTEXT,
        id.as_bytes(),
        &raw,
    )?;
    Ok(Zeroizing::new(plain))
}

/// Seals a bundle plaintext to `page_pk` under `killjoy/account/bundle/v1` with
/// `aad = id.as_bytes()`, returning base64url `enc || ciphertext`.
pub fn seal_link_bundle(
    page_pk: &EncPublicKey,
    id: &LinkId,
    plaintext: &[u8],
) -> Result<String, CryptoError> {
    seal_link_bundle_with(page_pk, id, plaintext, &mut system_rng())
}

pub(crate) fn seal_link_bundle_with(
    page_pk: &EncPublicKey,
    id: &LinkId,
    plaintext: &[u8],
    rng: &mut impl CryptoRng,
) -> Result<String, CryptoError> {
    let sealed = hpke_box::seal(
        &page_pk.0,
        ACCOUNT_BUNDLE_CONTEXT,
        id.as_bytes(),
        plaintext,
        rng,
    )?;
    Ok(b64(&sealed))
}

/// Opens a bundle box sealed to `page_key` under `killjoy/account/bundle/v1`.
pub fn open_link_bundle(
    page_key: &EncKeyPair,
    id: &LinkId,
    box_b64: &str,
) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
    let raw = from_b64(box_b64)?;
    let plain = hpke_box::open(
        page_key.secret(),
        ACCOUNT_BUNDLE_CONTEXT,
        id.as_bytes(),
        &raw,
    )?;
    Ok(Zeroizing::new(plain))
}

/// One in-flight client link with the accounts service. Holds the ephemeral
/// X25519 key pair (zeroized on drop) and link id.
#[derive(Clone)]
pub struct AccountLink {
    id: LinkId,
    key: EncKeyPair,
}

impl AccountLink {
    pub fn generate() -> Self {
        Self {
            id: LinkId::generate(),
            key: EncKeyPair::generate(),
        }
    }

    pub fn from_parts(id: LinkId, key: EncKeyPair) -> Self {
        Self { id, key }
    }

    pub fn id(&self) -> &LinkId {
        &self.id
    }

    pub fn public_key(&self) -> &EncPublicKey {
        self.key.public_key()
    }

    pub fn check_code(&self) -> String {
        link_check_code(&self.id, self.key.public_key())
    }

    /// Opens the answer box from `GET /v1/links/{id}/answer` and parses it as
    /// either an [`AttachOffer`] or an [`AccountBundle`].
    pub fn open_answer(&self, box_b64: &str) -> Result<LinkAnswer, CryptoError> {
        let plain = open_link_answer(&self.key, &self.id, box_b64)?;
        if let Ok(answer) = serde_json::from_slice::<AttachAnswer>(&plain) {
            return Ok(LinkAnswer::Attach(answer.attach));
        }
        let bundle: AccountBundle =
            serde_json::from_slice(&plain).map_err(|e| malformed("account link answer", e))?;
        if bundle.v != BUNDLE_VERSION {
            return Err(malformed(
                "bundle",
                format!("unsupported bundle version {}", bundle.v),
            ));
        }
        Ok(LinkAnswer::Join(Box::new(bundle)))
    }

    /// Seals `bundle` to the accounts page's ephemeral X25519 key for
    /// `PUT /v1/links/{id}/bundle`.
    pub fn seal_bundle(
        &self,
        page_pk: &EncPublicKey,
        bundle: &AccountBundle,
    ) -> Result<String, CryptoError> {
        let plain = Zeroizing::new(serde_json::to_vec(bundle).map_err(|e| malformed("bundle", e))?);
        seal_link_bundle(page_pk, &self.id, &plain)
    }
}

impl std::fmt::Debug for AccountLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountLink")
            .field("id", &self.id)
            .field("public_key", self.key.public_key())
            .finish()
    }
}

/// Decodes the JSON payload of a signup ticket (`payload_b64.sig_b64`)
/// without verifying its signature (the relay verifies it against
/// `SIGNUP_TICKET_KEYS`).
pub fn parse_signup_ticket_payload(ticket: &str) -> Result<SignupTicketPayload, CryptoError> {
    let (payload_b64, _sig_b64) = split_signed(ticket)?;
    let bytes = from_b64(payload_b64)?;
    let payload: SignupTicketPayload =
        serde_json::from_slice(&bytes).map_err(|e| malformed("signup ticket", e))?;
    if payload.v != 1 {
        return Err(malformed(
            "signup ticket",
            format!("unsupported signup ticket version {}", payload.v),
        ));
    }
    if payload.relay.trim().is_empty() {
        return Err(malformed("signup ticket", "missing relay address"));
    }
    Ok(payload)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use killjoy_model::{AddBlockCap, RuleCaps, StreamOp, ALL_STREAMS, GRANT_VERSION};

    use super::*;
    use crate::ids::new_account_id;
    use crate::keys::PersonKey;
    use crate::signed::sign_grant;

    fn sample_bundle() -> (AccountBundle, Identity) {
        let account = new_account_id();
        let person_key = PersonKey::generate();
        let root = Identity::generate();
        let keeper = Identity::generate();
        let secret = AccountSecret::generate();
        let payload = GrantPayload {
            v: GRANT_VERSION,
            account: account.clone(),
            client: keeper.client_id().clone(),
            sign_key: keeper.sign_key().to_b64(),
            enc_key: keeper.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: person_key.person_id(),
            person_key: Some(person_key.public_key().to_b64()),
            streams: BTreeMap::from([(
                ALL_STREAMS.to_owned(),
                vec![StreamOp::Append, StreamOp::Read],
            )]),
            rules: Some(RuleCaps {
                add_block: Some(AddBlockCap {
                    max_retire_ms: None,
                }),
                add_allow: true,
                retire: true,
            }),
            issue: true,
            issued_at: TimeMs(1_000),
            expires_at: None,
            issuer: root.client_id().clone(),
        };
        let grant = sign_grant(&root, &payload, None);
        let bundle = AccountBundle::build(
            "https://relay.killjoy.day".into(),
            account,
            vec![root.sign_key().to_b64()],
            &secret,
            person_key.person_id(),
            Some(TimeMs(1_000)),
            &keeper,
            grant,
        );
        (bundle, keeper)
    }

    #[test]
    fn check_code_is_formatted_abc_def() {
        let link = AccountLink::generate();
        let code = link.check_code();
        assert_eq!(code.len(), 7);
        assert_eq!(&code[3..4], "-");
        assert!(code
            .chars()
            .enumerate()
            .all(|(i, c)| i == 3 || matches!(c, 'A'..='Z' | '2'..='7')));
        assert_eq!(
            link.check_code(),
            link_check_code(link.id(), link.public_key())
        );
    }

    #[test]
    fn bundle_round_trips_through_link_and_extracts_keeper() {
        let link = AccountLink::generate();
        let (bundle, keeper) = sample_bundle();
        let plain = serde_json::to_vec(&bundle).unwrap();
        let boxed = seal_link_answer(link.public_key(), link.id(), &plain).unwrap();
        let opened = match link.open_answer(&boxed).unwrap() {
            LinkAnswer::Join(b) => *b,
            LinkAnswer::Attach(_) => panic!("expected join bundle"),
        };
        assert_eq!(opened, bundle);
        let extracted = opened.keeper_identity().unwrap();
        assert_eq!(extracted.client_id(), keeper.client_id());
        assert_eq!(extracted.sign_key(), keeper.sign_key());
        assert_eq!(extracted.enc_key(), keeper.enc_key());

        // Sealing back to the page opens only for the page key and same link id.
        let page = EncKeyPair::generate();
        let bundle_box = link.seal_bundle(page.public_key(), &bundle).unwrap();
        let page_plain = open_link_bundle(&page, link.id(), &bundle_box).unwrap();
        assert_eq!(page_plain.as_slice(), plain.as_slice());
        assert_eq!(
            open_link_bundle(&page, &LinkId::generate(), &bundle_box),
            Err(CryptoError::Decrypt)
        );
        assert_eq!(
            open_link_bundle(&EncKeyPair::generate(), link.id(), &bundle_box),
            Err(CryptoError::Decrypt)
        );
    }

    #[test]
    fn attach_answer_parses_with_and_without_ticket() {
        let link = AccountLink::generate();
        let page = EncKeyPair::generate();
        let offer = AttachAnswer {
            attach: AttachOffer {
                key: page.public_key().to_b64(),
                signup_ticket: Some("eyJ2IjoxLCJzdWIiOiJ1XzEiLCJyZWxheSI6Imh0dHBzOi8vcmVsYXkua2lsbGpveS5kYXkiLCJleHAiOjIwMDAsImp0aSI6ImoxIn0.AAAA".into()),
            },
        };
        let boxed = seal_link_answer(
            link.public_key(),
            link.id(),
            &serde_json::to_vec(&offer).unwrap(),
        )
        .unwrap();
        match link.open_answer(&boxed).unwrap() {
            LinkAnswer::Attach(got) => {
                assert_eq!(got.key, page.public_key().to_b64());
                let ticket = got.signup_ticket.as_deref().unwrap();
                let payload = parse_signup_ticket_payload(ticket).unwrap();
                assert_eq!(payload.relay, "https://relay.killjoy.day");
                assert_eq!(payload.sub, "u_1");
            }
            LinkAnswer::Join(_) => panic!("expected attach offer"),
        }
    }

    #[test]
    fn bundle_rejects_mismatched_keeper_keys() {
        let (mut bundle, _) = sample_bundle();
        let other = Identity::generate();
        bundle.keeper.client = other.client_id().clone();
        assert!(matches!(
            bundle.keeper_identity(),
            Err(CryptoError::ClientMismatch(_))
        ));
    }

    #[test]
    fn bundle_debug_redacts_secrets() {
        let (bundle, _) = sample_bundle();
        let dbg = format!("{bundle:?}");
        assert!(!dbg.contains(&bundle.account_secret));
        assert!(!dbg.contains(&bundle.keeper.sign_key));
        assert!(!dbg.contains(&bundle.keeper.enc_key));
        assert!(!dbg.contains(&bundle.keeper.grant));
    }
}
