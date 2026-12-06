//! An account's grants and revocations, and which grant a client holds at a
//! given time. See "Grants" in `docs/protocol.md`.

use mast_model::{
    AccountId, ClientId, ClientKind, Envelope, GrantPayload, RevocationPayload, StreamKeyPayload,
    StreamOp, TimeMs,
};

use crate::error::CryptoError;
use crate::event::verify_event;
use crate::keys::SignPublicKey;
use crate::signed::Signed;

/// The longest valid chain, counting the client's own grant and the root grant.
pub const MAX_CHAIN: usize = 4;

#[derive(Debug, Clone)]
struct Grant {
    payload: GrantPayload,
    key: SignPublicKey,
    registered_at: TimeMs,
}

#[derive(Debug, Clone)]
struct Revocation {
    payload: RevocationPayload,
    registered_at: TimeMs,
}

/// Everything needed to decide whether a client may act: the account's
/// root keys, its registered grants and its revocations, each with the
/// relay's `registered_at` time.
///
/// The rules, which `docs/protocol.md` states in full:
///
/// - A client's grant at time T is the most recently registered of its
///   grants that is valid at T. A grant registered after T is not valid at T.
/// - A root grant is valid if its key is one of the roots.
/// - Any other grant is valid if its issuer held a valid grant with
///   `issue: true` on a device when the grant was registered, so grants a
///   device issued stay valid after that device is revoked or expires.
/// - Only a root grant may issue a grant for another person. Any other
///   device issues for its own person only.
/// - A grant is not valid at or after its `expires_at`, nor once its client
///   has been revoked.
/// - A revocation takes effect when the relay registered it and never
///   earlier, whatever its `revoked_at` says: what a client sent while its
///   grant was valid stays valid. It counts if its issuer held a valid grant
///   with `issue: true` on a device when it was registered, judged with only
///   the revocations registered before it.
/// - A chain is at most [`MAX_CHAIN`] grants long.
#[derive(Debug, Clone)]
pub struct GrantSet {
    account: AccountId,
    roots: Vec<SignPublicKey>,
    grants: Vec<Grant>,
    revocations: Vec<Revocation>,
}

fn can_issue(grant: &GrantPayload) -> bool {
    grant.issue && grant.kind == ClientKind::Device
}

impl GrantSet {
    pub fn new(account: AccountId, roots: Vec<SignPublicKey>) -> Self {
        Self {
            account,
            roots,
            grants: Vec::new(),
            revocations: Vec::new(),
        }
    }

    pub fn account(&self) -> &AccountId {
        &self.account
    }

    /// Adds a grant as the relay lists it. Add grants in registration order:
    /// a grant's issuer must already have one, because the signature is
    /// checked here against the issuer's key.
    pub fn add_grant(&mut self, value: &str, registered_at: TimeMs) -> Result<(), CryptoError> {
        let signed = Signed::<GrantPayload>::parse(value, &self.account)?;
        // `parse` checked that the key is valid and matches the client id.
        let key = SignPublicKey::from_b64(&signed.payload.sign_key)?;
        let issuer_key = if signed.payload.is_root() {
            key
        } else {
            self.sign_key(&signed.payload.issuer)
                .ok_or_else(|| CryptoError::UnknownIssuer(signed.payload.issuer.clone()))?
        };
        signed.verify(&issuer_key)?;
        self.grants.push(Grant {
            payload: signed.payload,
            key,
            registered_at,
        });
        Ok(())
    }

    /// Adds a revocation as the relay lists it. Its issuer must already have
    /// a grant.
    pub fn add_revocation(
        &mut self,
        value: &str,
        registered_at: TimeMs,
    ) -> Result<(), CryptoError> {
        let signed = Signed::<RevocationPayload>::parse(value, &self.account)?;
        let issuer_key = self
            .sign_key(&signed.payload.issuer)
            .ok_or_else(|| CryptoError::UnknownIssuer(signed.payload.issuer.clone()))?;
        signed.verify(&issuer_key)?;
        self.revocations.push(Revocation {
            payload: signed.payload,
            registered_at,
        });
        Ok(())
    }

    /// The signing key of a client that has any registered grant, valid or
    /// not. Every grant of one client has the same key, because the client
    /// id is derived from it.
    pub fn sign_key(&self, client: &ClientId) -> Option<SignPublicKey> {
        self.grants
            .iter()
            .find(|grant| grant.payload.client == *client)
            .map(|grant| grant.key)
    }

    /// The grant `client` holds at time `at`, or `None` if it holds none.
    pub fn grant_at(&self, client: &ClientId, at: TimeMs) -> Option<&GrantPayload> {
        self.valid_at(client, at, None, 1)
            .map(|grant| &grant.payload)
    }

    /// Checks an envelope as a device does before trusting it: the sender
    /// holds a grant at `at` (normally the event's `received` time) that
    /// allows appending to the stream, and the signature verifies.
    pub fn verify_event(
        &self,
        envelope: &Envelope,
        at: TimeMs,
    ) -> Result<&GrantPayload, CryptoError> {
        let grant = self
            .valid_at(&envelope.sender, at, None, 1)
            .filter(|grant| grant.payload.allows(&envelope.stream, StreamOp::Append))
            .ok_or_else(|| CryptoError::NotAuthorized(envelope.sender.clone()))?;
        verify_event(envelope, &grant.key)?;
        Ok(&grant.payload)
    }

    /// Parses and checks a stream key record: its issuer holds a grant at
    /// `at` that may issue, and the signature verifies.
    pub fn verify_stream_key(
        &self,
        record: &str,
        at: TimeMs,
    ) -> Result<StreamKeyPayload, CryptoError> {
        let signed = Signed::<StreamKeyPayload>::parse(record, &self.account)?;
        let issuer = &signed.payload.issuer;
        let grant = self
            .valid_at(issuer, at, None, 1)
            .filter(|grant| can_issue(&grant.payload))
            .ok_or_else(|| CryptoError::NotAuthorized(issuer.clone()))?;
        signed.verify(&grant.key)?;
        Ok(signed.payload)
    }

    /// The newest grant of `client` valid at `at`. `known_before` limits the
    /// revocations considered to those registered strictly before it, which
    /// is how a revocation's own issuer is judged. `depth` is the position of
    /// this grant in the chain, starting at 1.
    fn valid_at(
        &self,
        client: &ClientId,
        at: TimeMs,
        known_before: Option<TimeMs>,
        depth: usize,
    ) -> Option<&Grant> {
        if depth > MAX_CHAIN {
            return None;
        }
        if self
            .revoked_from(client, known_before)
            .is_some_and(|revoked| revoked <= at)
        {
            return None;
        }
        self.grants
            .iter()
            .filter(|grant| grant.payload.client == *client && grant.registered_at <= at)
            .filter(|grant| grant.payload.expires_at.is_none_or(|expiry| at < expiry))
            .filter(|grant| {
                if grant.payload.is_root() {
                    self.roots.contains(&grant.key)
                } else if self.roots.contains(&grant.key) {
                    // A root holds its root grant and no other. Otherwise any
                    // device could register a narrower grant for the root,
                    // and as the newest it would apply.
                    false
                } else {
                    self.valid_at(
                        &grant.payload.issuer,
                        grant.registered_at,
                        known_before,
                        depth + 1,
                    )
                    .is_some_and(|issuer| {
                        can_issue(&issuer.payload)
                            && (issuer.payload.is_root()
                                || issuer.payload.person == grant.payload.person)
                    })
                }
            })
            .max_by_key(|grant| grant.registered_at)
    }

    fn is_root_client(&self, client: &ClientId) -> bool {
        self.sign_key(client)
            .is_some_and(|key| self.roots.contains(&key))
    }

    /// When `client` was revoked, if a valid revocation registered before
    /// `known_before` (or at any time, if `None`) says so.
    fn revoked_from(&self, client: &ClientId, known_before: Option<TimeMs>) -> Option<TimeMs> {
        self.revocations
            .iter()
            .filter(|revocation| {
                revocation.payload.client == *client
                    && known_before.is_none_or(|limit| revocation.registered_at < limit)
            })
            .filter(|revocation| {
                // Judging the issuer only by earlier revocations ends the
                // recursion, and stops two devices from revoking each other
                // into a loop.
                self.valid_at(
                    &revocation.payload.issuer,
                    revocation.registered_at,
                    Some(revocation.registered_at),
                    1,
                )
                .is_some_and(|issuer| {
                    // Only a root may revoke a root, so a stolen device
                    // can't take the account from its owner.
                    can_issue(&issuer.payload)
                        && (!self.is_root_client(client) || self.roots.contains(&issuer.key))
                })
            })
            // `revoked_at` is the issuer's claim and decides nothing. If it
            // could move the cut-off back, revoking the device that made a
            // block would unmake the block.
            .map(|revocation| revocation.registered_at)
            .min()
    }
}

#[cfg(test)]
mod tests {
    use mast_model::{AddBlockCap, Body, PersonId, RuleCaps, StreamClass, ALL_STREAMS};

    use super::*;
    use crate::event::seal_event;
    use crate::ids::{new_account_id, new_event_id, new_person_id};
    use crate::keys::{AccountSecret, EncKeyPair, Identity};
    use crate::signed::sign_payload;

    struct Account {
        id: AccountId,
        person: PersonId,
        root: Identity,
        set: GrantSet,
    }

    impl Account {
        fn new() -> Self {
            let id = new_account_id();
            let root = Identity::generate();
            let mut account = Self {
                set: GrantSet::new(id.clone(), vec![*root.sign_key()]),
                id,
                person: new_person_id(),
                root,
            };
            let grant = account.payload(&account.root, &account.root, ClientKind::Device);
            account.add(&account.root.clone(), grant, 0);
            account
        }

        fn payload(&self, subject: &Identity, issuer: &Identity, kind: ClientKind) -> GrantPayload {
            GrantPayload {
                v: 1,
                account: self.id.clone(),
                client: subject.client_id().clone(),
                sign_key: subject.sign_key().to_b64(),
                enc_key: subject.enc_key().to_b64(),
                kind,
                person: self.person.clone(),
                name: String::new(),
                streams: [(
                    ALL_STREAMS.to_owned(),
                    vec![StreamOp::Append, StreamOp::Read],
                )]
                .into(),
                rules: (kind == ClientKind::Device).then(|| RuleCaps {
                    add_block: Some(AddBlockCap::default()),
                    add_allow: true,
                    retire: true,
                }),
                issue: kind == ClientKind::Device,
                issued_at: TimeMs(0),
                expires_at: None,
                issuer: issuer.client_id().clone(),
            }
        }

        fn add(&mut self, issuer: &Identity, payload: GrantPayload, at: i64) {
            self.set
                .add_grant(&sign_payload(issuer, &payload), TimeMs(at))
                .unwrap();
        }

        /// A new client granted by `issuer` at time `at`.
        fn grant(&mut self, issuer: &Identity, kind: ClientKind, at: i64) -> Identity {
            let client = Identity::generate();
            let payload = self.payload(&client, issuer, kind);
            self.add(issuer, payload, at);
            client
        }

        fn revoke(&mut self, issuer: &Identity, client: &Identity, revoked_at: i64, at: i64) {
            let payload = RevocationPayload {
                v: 1,
                account: self.id.clone(),
                client: client.client_id().clone(),
                revoked_at: TimeMs(revoked_at),
                issuer: issuer.client_id().clone(),
            };
            self.set
                .add_revocation(&sign_payload(issuer, &payload), TimeMs(at))
                .unwrap();
        }

        fn valid(&self, client: &Identity, at: i64) -> bool {
            self.set.grant_at(client.client_id(), TimeMs(at)).is_some()
        }
    }

    #[test]
    fn root_and_issued_grants_are_valid_from_registration() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 10);
        let app = account.grant(&device, ClientKind::App, 20);
        assert!(account.valid(&root, 0));
        assert!(!account.valid(&device, 9));
        assert!(account.valid(&device, 10));
        assert!(!account.valid(&app, 19));
        assert!(account.valid(&app, 20));
        assert!(!account.valid(&Identity::generate(), 20));
    }

    #[test]
    fn a_self_issued_grant_needs_a_root_key() {
        let mut account = Account::new();
        let impostor = Identity::generate();
        let payload = account.payload(&impostor, &impostor, ClientKind::Device);
        account.add(&impostor, payload, 5);
        assert!(!account.valid(&impostor, 5));
    }

    #[test]
    fn only_devices_with_issue_may_issue() {
        let mut account = Account::new();
        let root = account.root.clone();
        let app = account.grant(&root, ClientKind::App, 1);
        let from_app = account.grant(&app, ClientKind::App, 2);
        assert!(account.valid(&app, 2));
        assert!(!account.valid(&from_app, 2));

        let device = Identity::generate();
        let mut payload = account.payload(&device, &root, ClientKind::Device);
        payload.issue = false;
        account.add(&root, payload, 3);
        let from_device = account.grant(&device, ClientKind::App, 4);
        assert!(account.valid(&device, 4));
        assert!(!account.valid(&from_device, 4));

        // An agent grant that claims `issue` isn't a grant at all.
        let agent = Identity::generate();
        let mut payload = account.payload(&agent, &root, ClientKind::Agent);
        payload.issue = true;
        assert!(matches!(
            account
                .set
                .add_grant(&sign_payload(&root, &payload), TimeMs(5)),
            Err(CryptoError::Malformed { what: "grant", .. })
        ));
    }

    #[test]
    fn only_the_root_may_issue_for_another_person() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 1);
        let partner = new_person_id();

        // A device makes itself a client that claims to be the partner, to
        // sign the partner's approvals or retire the partner's rules.
        let forged = Identity::generate();
        let mut payload = account.payload(&forged, &device, ClientKind::Device);
        payload.person = partner.clone();
        account.add(&device, payload, 2);
        assert!(!account.valid(&forged, 2));

        // The root grant is where people are added to the account.
        let partner_phone = Identity::generate();
        let mut payload = account.payload(&partner_phone, &root, ClientKind::Device);
        payload.person = partner.clone();
        account.add(&root, payload, 3);
        assert!(account.valid(&partner_phone, 3));

        // The partner's phone issues for the partner, and for nobody else.
        let partner_app = Identity::generate();
        let mut payload = account.payload(&partner_app, &partner_phone, ClientKind::App);
        payload.person = partner;
        account.add(&partner_phone, payload, 4);
        assert!(account.valid(&partner_app, 4));
        let forged = account.grant(&partner_phone, ClientKind::App, 5);
        assert!(!account.valid(&forged, 5));
    }

    #[test]
    fn grants_expire() {
        let mut account = Account::new();
        let root = account.root.clone();
        let app = Identity::generate();
        let mut payload = account.payload(&app, &root, ClientKind::App);
        payload.expires_at = Some(TimeMs(100));
        account.add(&root, payload, 1);
        assert!(account.valid(&app, 99));
        assert!(!account.valid(&app, 100));
    }

    #[test]
    fn grants_issued_before_the_issuer_expired_stay_valid() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = Identity::generate();
        let mut payload = account.payload(&device, &root, ClientKind::Device);
        payload.expires_at = Some(TimeMs(100));
        account.add(&root, payload, 1);
        let before = account.grant(&device, ClientKind::App, 50);
        let after = account.grant(&device, ClientKind::App, 150);
        assert!(account.valid(&before, 200));
        assert!(!account.valid(&after, 200));
    }

    #[test]
    fn chains_are_at_most_four_long() {
        let mut account = Account::new();
        let mut issuer = account.root.clone();
        let mut chain = Vec::new();
        for at in 1..=4 {
            issuer = account.grant(&issuer, ClientKind::Device, at);
            chain.push(issuer.clone());
        }
        // root, then chain[0] (length 2), chain[1] (3), chain[2] (4), chain[3] (5).
        assert!(account.valid(&chain[2], 10));
        assert!(!account.valid(&chain[3], 10));
    }

    #[test]
    fn revocation_ends_a_grant_but_not_the_grants_it_issued_before() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 10);
        let before = account.grant(&device, ClientKind::App, 20);
        account.revoke(&root, &device, 40, 40);
        let after = account.grant(&device, ClientKind::App, 50);

        assert!(account.valid(&device, 39));
        assert!(!account.valid(&device, 40));
        assert!(account.valid(&before, 100));
        assert!(!account.valid(&after, 100));
    }

    #[test]
    fn a_revocation_takes_effect_when_it_is_registered() {
        let mut account = Account::new();
        let root = account.root.clone();
        // A later `revoked_at` doesn't put it off.
        let device = account.grant(&root, ClientKind::Device, 10);
        account.revoke(&root, &device, 1_000, 40);
        assert!(account.valid(&device, 39));
        assert!(!account.valid(&device, 40));
    }

    #[test]
    fn only_a_root_may_revoke_or_regrant_a_root() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 1);

        // A device that may issue can't revoke the root.
        account.revoke(&device, &root, 2, 2);
        assert!(account.valid(&root, 3));

        // Nor can it replace the root's grant with a narrower one.
        let mut narrower = account.payload(&root, &device, ClientKind::Device);
        narrower.issue = false;
        account.add(&device, narrower, 4);
        assert!(account
            .set
            .grant_at(root.client_id(), TimeMs(5))
            .is_some_and(|grant| grant.issue));

        // The root can still revoke the device.
        account.revoke(&root, &device, 6, 6);
        assert!(!account.valid(&device, 6));
    }

    #[test]
    fn a_backdated_revocation_does_not_reach_into_the_past() {
        let mut account = Account::new();
        let root = account.root.clone();
        let secret = AccountSecret::generate();
        let rules = secret.stream_id(StreamClass::Rules, None);
        let phone = account.grant(&root, ClientKind::Device, 10);
        let key = EncKeyPair::generate();
        // The phone adds a block, received at 20.
        let block = seal_event(
            &phone,
            &rules,
            1,
            key.public_key(),
            new_event_id(TimeMs(20)),
            None,
            &Body {
                kind: "core/rule".into(),
                time: TimeMs(20),
                data: serde_json::Value::Null,
            },
        )
        .unwrap();
        assert!(account.set.verify_event(&block, TimeMs(20)).is_ok());

        // Its owner revokes the phone from another device and dates the
        // revocation before the block, hoping the block stops counting.
        account.revoke(&root, &phone, 0, 40);
        assert!(account.set.verify_event(&block, TimeMs(20)).is_ok());
        assert!(account.valid(&phone, 39));
        assert!(!account.valid(&phone, 40));
        // Grants the phone issued before the registration stay valid too.
        let mut account = Account::new();
        let root = account.root.clone();
        let phone = account.grant(&root, ClientKind::Device, 10);
        let app = account.grant(&phone, ClientKind::App, 30);
        account.revoke(&root, &phone, 0, 40);
        assert!(account.valid(&app, 50));
    }

    #[test]
    fn revocations_from_clients_that_may_not_issue_are_ignored() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 1);
        let app = account.grant(&root, ClientKind::App, 2);
        account.revoke(&app, &device, 3, 3);
        assert!(account.valid(&device, 10));
    }

    #[test]
    fn a_revoked_device_cannot_revoke_afterwards() {
        let mut account = Account::new();
        let root = account.root.clone();
        let phone = account.grant(&root, ClientKind::Device, 1);
        let laptop = account.grant(&root, ClientKind::Device, 2);
        account.revoke(&laptop, &phone, 10, 10);
        // The stolen phone tries to revoke the laptop, backdated.
        account.revoke(&phone, &laptop, 0, 20);
        assert!(!account.valid(&phone, 30));
        assert!(account.valid(&laptop, 30));
    }

    #[test]
    fn devices_revoking_each_other_resolve_by_registration_order() {
        let mut account = Account::new();
        let root = account.root.clone();
        let a = account.grant(&root, ClientKind::Device, 1);
        let b = account.grant(&root, ClientKind::Device, 2);
        account.revoke(&a, &b, 0, 10);
        account.revoke(&b, &a, 0, 11);
        assert!(account.valid(&a, 20));
        assert!(!account.valid(&b, 20));
    }

    #[test]
    fn the_newest_valid_grant_wins() {
        let mut account = Account::new();
        let root = account.root.clone();
        let app = Identity::generate();
        let mut first = account.payload(&app, &root, ClientKind::App);
        first.name = "first".into();
        account.add(&root, first, 1);
        let mut second = account.payload(&app, &root, ClientKind::App);
        second.name = "second".into();
        second.expires_at = Some(TimeMs(100));
        account.add(&root, second, 2);
        let name = |at| {
            account
                .set
                .grant_at(app.client_id(), TimeMs(at))
                .map(|grant| grant.name.clone())
        };
        assert_eq!(name(1).as_deref(), Some("first"));
        assert_eq!(name(50).as_deref(), Some("second"));
        // Once the newer grant expires the older one applies again.
        assert_eq!(name(100).as_deref(), Some("first"));
    }

    #[test]
    fn grants_from_unknown_issuers_or_with_bad_signatures_are_refused() {
        let mut account = Account::new();
        let stranger = Identity::generate();
        let client = Identity::generate();
        let payload = account.payload(&client, &stranger, ClientKind::App);
        assert_eq!(
            account
                .set
                .add_grant(&sign_payload(&stranger, &payload), TimeMs(1)),
            Err(CryptoError::UnknownIssuer(stranger.client_id().clone()))
        );

        // Signed by someone else under the root's name.
        let root = account.root.clone();
        let payload = account.payload(&client, &root, ClientKind::App);
        let honest = sign_payload(&root, &payload);
        let mut forged_payload = payload.clone();
        forged_payload.issuer = stranger.client_id().clone();
        let forged = sign_payload(&stranger, &forged_payload);
        let spliced = format!(
            "{}.{}",
            honest.split_once('.').unwrap().0,
            forged.split_once('.').unwrap().1
        );
        assert_eq!(
            account.set.add_grant(&spliced, TimeMs(1)),
            Err(CryptoError::BadSignature)
        );
    }

    #[test]
    fn events_need_a_grant_that_allows_append() {
        let mut account = Account::new();
        let root = account.root.clone();
        let secret = AccountSecret::generate();
        let rules = secret.stream_id(StreamClass::Rules, None);
        let summary = secret.stream_id(StreamClass::Summary, None);
        let app = Identity::generate();
        let mut payload = account.payload(&app, &root, ClientKind::App);
        payload.streams = [(summary.as_str().to_owned(), vec![StreamOp::Append])].into();
        account.add(&root, payload, 1);

        let key = EncKeyPair::generate();
        let body = Body {
            kind: "app.test/x".into(),
            time: TimeMs(5),
            data: serde_json::Value::Null,
        };
        let seal = |stream| {
            seal_event(
                &app,
                stream,
                1,
                key.public_key(),
                new_event_id(TimeMs(5)),
                None,
                &body,
            )
            .unwrap()
        };
        assert!(account.set.verify_event(&seal(&summary), TimeMs(5)).is_ok());
        assert_eq!(
            account.set.verify_event(&seal(&rules), TimeMs(5)),
            Err(CryptoError::NotAuthorized(app.client_id().clone()))
        );
        assert_eq!(
            account.set.verify_event(&seal(&summary), TimeMs(0)),
            Err(CryptoError::NotAuthorized(app.client_id().clone()))
        );
    }

    #[test]
    fn stream_key_records_need_an_issuing_device() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 1);
        let app = account.grant(&root, ClientKind::App, 1);
        let stream = AccountSecret::generate().stream_id(StreamClass::State, None);
        let record = |issuer: &Identity| {
            sign_payload(
                issuer,
                &StreamKeyPayload {
                    v: 1,
                    account: account.id.clone(),
                    stream: stream.clone(),
                    epoch: 1,
                    enc_key: EncKeyPair::generate().public_key().to_b64(),
                    issued_at: TimeMs(2),
                    issuer: issuer.client_id().clone(),
                },
            )
        };
        assert_eq!(
            account
                .set
                .verify_stream_key(&record(&device), TimeMs(2))
                .unwrap()
                .stream,
            stream
        );
        assert_eq!(
            account.set.verify_stream_key(&record(&app), TimeMs(2)),
            Err(CryptoError::NotAuthorized(app.client_id().clone()))
        );
    }
}
