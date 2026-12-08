//! An account's grants and revocations, and which grant a client holds at a
//! given time. See "Grants" in `docs/protocol.md`.

use killjoy_model::{
    AccountId, ClientId, ClientKind, Envelope, GrantPayload, PrunePayload, RevocationPayload,
    StreamId, StreamKeyPayload, StreamOp, TimeMs,
};

use crate::error::CryptoError;
use crate::event::verify_event;
use crate::ids::ext_stream_for;
use crate::keys::SignPublicKey;
use crate::signed::Signed;

/// The longest valid chain, counting the client's own grant and the root grant.
pub const MAX_CHAIN: usize = 4;

#[derive(Debug, Clone)]
struct Grant {
    payload: GrantPayload,
    key: SignPublicKey,
    registered_at: TimeMs,
    /// Whether it carries a person signature, which parsing verified.
    person_signed: bool,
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
/// - The person rule: a grant is valid only if its issuer's grant names the
///   same person and person key, or it carries the person's signature and is
///   a root grant or issued by one. A root grant always needs the person's
///   signature. Version 1 grants follow the version 1 rule instead (the
///   issuer's person, unless the issuer is a root), and only if registered
///   before the account's first version 2 grant.
/// - A grant is not valid at or after its `expires_at`, nor once its client
///   has been revoked.
/// - A revocation takes effect when the relay registered it and never
///   earlier, whatever its `revoked_at` says: what a client sent while its
///   grant was valid stays valid. It counts if its issuer held a valid grant
///   with `issue: true` on a device when it was registered, judged with only
///   the revocations registered before it.
/// - A chain is at most [`MAX_CHAIN`] grants long.
/// - A client's first grant fixes its kind and person: a grant that gives
///   it another is taken in, but is never valid ([`GrantSet::recasts`]).
#[derive(Debug, Clone)]
pub struct GrantSet {
    account: AccountId,
    roots: Vec<SignPublicKey>,
    grants: Vec<Grant>,
    revocations: Vec<Revocation>,
    /// When the account's first version 2 grant was registered. Version 1
    /// grants registered from then on are not valid. Once known it never
    /// moves: see [`GrantSet::add_grant`].
    first_v2: Option<TimeMs>,
    /// Listings that contradicted the registration order this set already
    /// held, not yet taken by [`GrantSet::take_disputes`].
    disputes: Vec<CutOffDispute>,
}

/// A grant the relay listed in an order an honest relay never gives, which
/// would have changed which version 1 grants count (`docs/protocol.md`,
/// "Grant version 1"). Recorded as tampering and not followed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CutOffDispute {
    /// A version 2 grant listed as registered at `listed_at`, before the
    /// cut-off this set holds (`cut_off`), which is where it stays. Listed
    /// before any cut-off was known, `cut_off` is just after the newest
    /// version 1 grant this set already held as valid.
    EarlierVersion2 {
        client: ClientId,
        listed_at: TimeMs,
        cut_off: TimeMs,
    },
    /// A version 1 grant listed as registered at `listed_at`, at or after
    /// the cut-off. It doesn't count. A set that learned the cut-off from
    /// the same listing can't tell whether the version 2 grant was backdated
    /// or this one was made up.
    LateVersion1 {
        client: ClientId,
        listed_at: TimeMs,
        cut_off: TimeMs,
    },
}

impl std::fmt::Display for CutOffDispute {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EarlierVersion2 {
                client,
                listed_at,
                cut_off,
            } => write!(
                f,
                "the relay listed {client}'s version 2 grant as registered at {}, \
                 before the cut-off for version 1 grants ({}); not followed",
                listed_at.0, cut_off.0
            ),
            Self::LateVersion1 {
                client,
                listed_at,
                cut_off,
            } => write!(
                f,
                "the relay listed {client}'s version 1 grant as registered at {}, \
                 after the first version 2 grant ({}); it doesn't count",
                listed_at.0, cut_off.0
            ),
        }
    }
}

fn can_issue(grant: &GrantPayload) -> bool {
    grant.issue && grant.kind == ClientKind::Device
}

/// The person rule: whether `issuer`'s grant may issue `grant`, as far as
/// whose client it is goes. See "Grants" in `docs/protocol.md`.
fn may_issue_for(issuer: &Grant, grant: &Grant) -> bool {
    let (issuer, payload) = (&issuer.payload, &grant.payload);
    if payload.v == 1 {
        // Version 1: a root could issue for anyone.
        return issuer.is_root() || issuer.person == payload.person;
    }
    let same_person = issuer.person == payload.person && issuer.person_key == payload.person_key;
    same_person || (issuer.is_root() && grant.person_signed)
}

impl GrantSet {
    pub fn new(account: AccountId, roots: Vec<SignPublicKey>) -> Self {
        Self {
            account,
            roots,
            grants: Vec::new(),
            revocations: Vec::new(),
            first_v2: None,
            disputes: Vec::new(),
        }
    }

    /// Starts from a cut-off learned before, so that a relay listing the
    /// grants again can move it neither earlier nor later. Call it before
    /// adding any grant.
    pub fn pin_first_v2(&mut self, first_v2: TimeMs) {
        self.first_v2 = Some(first_v2);
    }

    /// The listings that contradicted what this set held since the last
    /// call. Each was recorded and not followed.
    pub fn take_disputes(&mut self) -> Vec<CutOffDispute> {
        std::mem::take(&mut self.disputes)
    }

    pub fn account(&self) -> &AccountId {
        &self.account
    }

    /// When the account's first version 2 grant was registered, if it has
    /// one. Rules about someone else need their subject's acceptance from
    /// then on (`docs/protocol.md`, "Accepting a rule about you").
    pub fn first_v2(&self) -> Option<TimeMs> {
        self.first_v2
    }

    /// When the earliest version 2 grant this set took in was registered, as
    /// the relay listed it. A client joining with the cut-off handed over in
    /// the pairing answer checks that the listing puts the account's first
    /// version 2 grant exactly there (`docs/protocol.md`, "Pairing mailbox").
    pub fn earliest_version_2(&self) -> Option<TimeMs> {
        self.grants
            .iter()
            .filter(|grant| grant.payload.v != 1)
            .map(|grant| grant.registered_at)
            .min()
    }

    /// Adds a grant as the relay lists it. Add grants in registration order:
    /// a grant's issuer must already have one, because the signature is
    /// checked here against the issuer's key.
    ///
    /// The account's first version 2 grant sets the cut-off for version 1
    /// grants once, and later listings don't move it: what this set has once
    /// accepted stays accepted. A first version 2 grant listed before a
    /// version 1 grant already held as valid sets the cut-off just after that
    /// grant instead, so a relay can't make version 1 grants invalid by
    /// backdating it; one listed when the cut-off is already known leaves it
    /// where it is, so a relay can't move it later to let a version 1 grant
    /// it made count, or to change which rules about someone else need
    /// acceptance (`Facts::consent_from`). Both are recorded as disputes.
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
        let client = signed.payload.client.clone();
        if signed.payload.v != 1 {
            match self.first_v2 {
                Some(cut_off) if registered_at < cut_off => {
                    self.disputes.push(CutOffDispute::EarlierVersion2 {
                        client,
                        listed_at: registered_at,
                        cut_off,
                    });
                }
                Some(_) => {}
                None => {
                    let floor = self.newest_valid_v1().map(|at| TimeMs(at.0 + 1));
                    let cut_off = floor.map_or(registered_at, |floor| floor.max(registered_at));
                    if cut_off != registered_at {
                        self.disputes.push(CutOffDispute::EarlierVersion2 {
                            client,
                            listed_at: registered_at,
                            cut_off,
                        });
                    }
                    self.first_v2 = Some(cut_off);
                }
            }
        } else if let Some(cut_off) = self.first_v2.filter(|cut_off| registered_at >= *cut_off) {
            self.disputes.push(CutOffDispute::LateVersion1 {
                client,
                listed_at: registered_at,
                cut_off,
            });
        }
        self.grants.push(Grant {
            person_signed: signed.person_signed(),
            payload: signed.payload,
            key,
            registered_at,
        });
        Ok(())
    }

    /// When the newest version 1 grant this set holds as valid was
    /// registered: one whose client held it when it was registered.
    fn newest_valid_v1(&self) -> Option<TimeMs> {
        self.grants
            .iter()
            .filter(|grant| grant.payload.v == 1)
            .filter(|grant| {
                self.valid_at(&grant.payload.client, grant.registered_at, None, 1)
                    .is_some_and(|valid| valid.registered_at == grant.registered_at)
            })
            .map(|grant| grant.registered_at)
            .max()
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

    /// The length of the chain from `client`'s valid grant at `at` up to and
    /// including the root grant: `1` for a root grant, `2` for a client
    /// issued by a root, `3` for one issued by that client, `4` at
    /// [`MAX_CHAIN`], or `None` if `client` holds no valid grant at `at`.
    pub fn chain_depth(&self, client: &ClientId, at: TimeMs) -> Option<usize> {
        self.depth_at(client, at, None, 1)
    }

    fn depth_at(
        &self,
        client: &ClientId,
        at: TimeMs,
        known_before: Option<TimeMs>,
        depth: usize,
    ) -> Option<usize> {
        let grant = self.valid_at(client, at, known_before, depth)?;
        if grant.payload.is_root() {
            return Some(1);
        }
        let issuer_depth = self.depth_at(
            &grant.payload.issuer,
            grant.registered_at,
            known_before,
            depth + 1,
        )?;
        Some(issuer_depth + 1)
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

    /// Parses and checks a stream key record for reading what was sealed to
    /// it: its issuer held a device grant that may issue when one of its
    /// grants was registered, and the signature verifies. Unlike
    /// [`GrantSet::verify_stream_key`], which says whether to encrypt to the
    /// key now, this holds after the issuer is revoked or expires: what was
    /// sealed to the key while it was valid stays readable. A record never
    /// makes an event count; every event is judged by its own sender's grant
    /// (`docs/protocol.md`, "Stream keys").
    pub fn verify_stream_key_to_read(&self, record: &str) -> Result<StreamKeyPayload, CryptoError> {
        let signed = Signed::<StreamKeyPayload>::parse(record, &self.account)?;
        let issuer = &signed.payload.issuer;
        let grant = self
            .grants
            .iter()
            .filter(|grant| grant.payload.client == *issuer)
            .filter_map(|grant| self.valid_at(issuer, grant.registered_at, None, 1))
            .find(|grant| can_issue(&grant.payload))
            .ok_or_else(|| CryptoError::NotAuthorized(issuer.clone()))?;
        signed.verify(&grant.key)?;
        Ok(signed.payload)
    }

    /// Parses and checks a prune record as the relay lists it: its signer
    /// (its client, or its `issuer` when it clears another client's stream)
    /// held a grant that may issue (a device with every right) when the
    /// relay registered it, and the signature verifies under that key.
    /// Whether the stream it names is one it may name is for the caller to
    /// judge: with [`GrantSet::clearable`] for a record with an issuer, and
    /// from the account secret for one without.
    pub fn verify_prune(
        &self,
        record: &str,
        registered_at: TimeMs,
    ) -> Result<PrunePayload, CryptoError> {
        let signed = Signed::<PrunePayload>::parse(record, &self.account)?;
        let signer = signed.payload.signer();
        let grant = self
            .valid_at(signer, registered_at, None, 1)
            .filter(|grant| can_issue(&grant.payload))
            .ok_or_else(|| CryptoError::NotAuthorized(signer.clone()))?;
        signed.verify(&grant.key)?;
        Ok(signed.payload)
    }

    /// Whether a device may clear `client`'s events in `stream` at `at`: the
    /// client is an app or agent (it has grants, none of them a device's),
    /// it was revoked by then, and `stream` is its own `ext` stream, whose id
    /// is derived from it. The relay checks the same before it deletes
    /// anything (`docs/protocol.md`, "Clearing a revoked client's stream").
    pub fn clearable(&self, client: &ClientId, stream: &StreamId, at: TimeMs) -> bool {
        let mut grants = self
            .grants
            .iter()
            .filter(|grant| grant.payload.client == *client)
            .peekable();
        grants.peek().is_some()
            && grants.all(|grant| grant.payload.kind != ClientKind::Device)
            && self
                .revoked_from(client, None)
                .is_some_and(|revoked| revoked <= at)
            && *stream == ext_stream_for(&self.account, client)
    }

    /// Whether a record clearing `stream` of `client` names something no
    /// device may ever clear, whatever the relay says about when the client
    /// was revoked: a stream other than the client's derived `ext` stream,
    /// or a client that holds a device grant. Unlike [`GrantSet::clearable`]
    /// this depends only on what the issuer signed and on grants, which a
    /// relay can withhold but not change, so a relay can't use it to make an
    /// honest issuer look as if it had misused a record.
    pub fn never_clearable(&self, client: &ClientId, stream: &StreamId) -> bool {
        *stream != ext_stream_for(&self.account, client)
            || self.grants.iter().any(|grant| {
                grant.payload.client == *client && grant.payload.kind == ClientKind::Device
            })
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
            .filter(|grant| !self.recasts(&grant.payload))
            .filter(|grant| {
                if grant.payload.v == 1
                    && self
                        .first_v2
                        .is_some_and(|first| grant.registered_at >= first)
                {
                    // No version 1 grant counts from the account's first
                    // version 2 grant on: it could name any person.
                    return false;
                }
                if grant.payload.is_root() {
                    self.roots.contains(&grant.key) && (grant.payload.v == 1 || grant.person_signed)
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
                        can_issue(&issuer.payload) && may_issue_for(issuer, grant)
                    })
                }
            })
            .max_by_key(|grant| grant.registered_at)
    }

    /// Whether `grant` gives its client another kind or person than the
    /// client's first grant: the earliest registered of its grants this set
    /// holds, the first added among equals, whether or not that one is valid.
    /// Such a grant is never valid, so nothing can turn a device into an app
    /// or move a client to another person after the fact (`docs/protocol.md`,
    /// "Grants"; `docs/security.md`, third review, question B). The relay
    /// refuses to register one; a relay that lists one anyway changes
    /// nothing. A revoked client can't be granted again at all, so its
    /// grants before the revocation are the ones that count.
    pub fn recasts(&self, grant: &GrantPayload) -> bool {
        self.grants
            .iter()
            .filter(|first| first.payload.client == grant.client)
            .min_by_key(|first| first.registered_at)
            .is_some_and(|first| {
                first.payload.kind != grant.kind || first.payload.person != grant.person
            })
    }

    /// When `client` was revoked: the `registered_at` of the earliest valid
    /// revocation naming it, or `None` if it isn't revoked.
    pub fn revoked_at(&self, client: &ClientId) -> Option<TimeMs> {
        self.revoked_from(client, None)
    }

    /// Whether `client`'s signing key is one of the account's roots.
    pub fn is_root_client(&self, client: &ClientId) -> bool {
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
    use killjoy_model::{AddBlockCap, Body, PersonId, RuleCaps, StreamClass, ALL_STREAMS};

    use super::*;
    use crate::event::seal_event;
    use crate::ids::{new_account_id, new_event_id, new_person_id};
    use crate::keys::{AccountSecret, EncKeyPair, Identity, PersonKey};
    use crate::signed::{sign_grant, sign_payload};

    struct Account {
        id: AccountId,
        person: PersonId,
        person_key: Option<String>,
        root: Identity,
        set: GrantSet,
    }

    impl Account {
        fn new() -> Self {
            let id = new_account_id();
            let root = Identity::generate();
            let person = PersonKey::generate();
            let mut account = Self {
                set: GrantSet::new(id.clone(), vec![*root.sign_key()]),
                id,
                person: person.person_id(),
                person_key: Some(person.public_key().to_b64()),
                root,
            };
            let grant = account.payload(&account.root, &account.root, ClientKind::Device);
            account
                .set
                .add_grant(&sign_grant(&account.root, &grant, Some(&person)), TimeMs(0))
                .unwrap();
            account
        }

        /// An account made under version 1, whose root's person has no key.
        fn version_1() -> Self {
            let id = new_account_id();
            let root = Identity::generate();
            let mut account = Self {
                set: GrantSet::new(id.clone(), vec![*root.sign_key()]),
                id,
                person: new_person_id(),
                person_key: None,
                root,
            };
            let grant = account.v1(&account.root, &account.root, ClientKind::Device);
            account.add(&account.root.clone(), grant, 0);
            account
        }

        fn v1(&self, subject: &Identity, issuer: &Identity, kind: ClientKind) -> GrantPayload {
            GrantPayload {
                v: 1,
                person_key: None,
                ..self.payload(subject, issuer, kind)
            }
        }

        /// A grant for `subject` as the first device of a new person, made by
        /// `issuer`, with or without that person's signature.
        fn person(
            &mut self,
            issuer: &Identity,
            subject: &Identity,
            person: &PersonKey,
            signed: bool,
            at: i64,
        ) -> Result<(), CryptoError> {
            let payload = GrantPayload {
                person: person.person_id(),
                person_key: Some(person.public_key().to_b64()),
                ..self.payload(subject, issuer, ClientKind::Device)
            };
            self.set.add_grant(
                &sign_grant(issuer, &payload, signed.then_some(person)),
                TimeMs(at),
            )
        }

        fn payload(&self, subject: &Identity, issuer: &Identity, kind: ClientKind) -> GrantPayload {
            GrantPayload {
                v: 2,
                account: self.id.clone(),
                client: subject.client_id().clone(),
                sign_key: subject.sign_key().to_b64(),
                enc_key: subject.enc_key().to_b64(),
                kind,
                person: self.person.clone(),
                person_key: self.person_key.clone(),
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
        account
            .person(&impostor, &impostor, &PersonKey::generate(), true, 5)
            .unwrap();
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
    fn a_root_grant_needs_its_persons_signature() {
        let id = new_account_id();
        let root = Identity::generate();
        let person = PersonKey::generate();
        let mut set = GrantSet::new(id.clone(), vec![*root.sign_key()]);
        let mut account = Account {
            set: set.clone(),
            id: id.clone(),
            person: person.person_id(),
            person_key: Some(person.public_key().to_b64()),
            root: root.clone(),
        };
        let payload = account.payload(&root, &root, ClientKind::Device);
        set.add_grant(&sign_payload(&root, &payload), TimeMs(0))
            .unwrap();
        assert!(set.grant_at(root.client_id(), TimeMs(1)).is_none());
        account
            .set
            .add_grant(&sign_grant(&root, &payload, Some(&person)), TimeMs(0))
            .unwrap();
        assert!(account.valid(&root, 1));
    }

    #[test]
    fn a_root_cannot_make_a_client_for_another_person() {
        let mut account = Account::new();
        let root = account.root.clone();
        let partner = PersonKey::generate();
        let partner_phone = Identity::generate();
        let partner_id = partner.person_id();

        // Without the partner's signature the grant is never valid.
        let forged = Identity::generate();
        account.person(&root, &forged, &partner, false, 1).unwrap();
        assert!(!account.valid(&forged, 1));

        // With a key of the root's own, the id isn't the partner's: the
        // grant either doesn't parse or is for another person.
        let fake = PersonKey::generate();
        let mut payload = account.payload(&forged, &root, ClientKind::Device);
        payload.person = partner_id.clone();
        payload.person_key = Some(fake.public_key().to_b64());
        assert!(matches!(
            account
                .set
                .add_grant(&sign_grant(&root, &payload, Some(&fake)), TimeMs(2)),
            Err(CryptoError::Malformed { what: "grant", .. })
        ));
        // Without any key, as a person from version 1 would be.
        payload.person_key = None;
        account.add(&root, payload, 2);
        assert!(!account.valid(&forged, 2));

        // With the partner's signature it is the partner's first device.
        account
            .person(&root, &partner_phone, &partner, true, 3)
            .unwrap();
        let grant = account.set.grant_at(partner_phone.client_id(), TimeMs(3));
        assert_eq!(grant.map(|g| &g.person), Some(&partner_id));
    }

    #[test]
    fn only_a_root_adds_a_person_even_with_their_signature() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 1);
        let partner = PersonKey::generate();
        let partner_phone = Identity::generate();
        account
            .person(&device, &partner_phone, &partner, true, 2)
            .unwrap();
        assert!(!account.valid(&partner_phone, 2));
    }

    #[test]
    fn a_persons_devices_issue_for_that_person_and_nobody_else() {
        let mut account = Account::new();
        let root = account.root.clone();
        let partner = PersonKey::generate();
        let phone = Identity::generate();
        account.person(&root, &phone, &partner, true, 1).unwrap();
        let partner_grant =
            |account: &Account, subject: &Identity, issuer: &Identity, kind| GrantPayload {
                person: partner.person_id(),
                person_key: Some(partner.public_key().to_b64()),
                ..account.payload(subject, issuer, kind)
            };

        // A second device of the partner, from the first, needs no person
        // signature: the first device's grant is the person's delegation.
        let laptop = Identity::generate();
        let payload = partner_grant(&account, &laptop, &phone, ClientKind::Device);
        account.add(&phone, payload, 2);
        assert!(account.valid(&laptop, 2));

        // The second device admits an agent for the partner, after the first
        // device is gone.
        account.revoke(&root, &phone, 3, 3);
        let agent = Identity::generate();
        let payload = partner_grant(&account, &agent, &laptop, ClientKind::Agent);
        account.add(&laptop, payload, 4);
        assert!(account.valid(&agent, 4));

        // But not for the root's person, nor for the partner's id without
        // the partner's key.
        let forged = account.grant(&laptop, ClientKind::App, 5);
        assert!(!account.valid(&forged, 5));
        let forged = Identity::generate();
        let mut payload = partner_grant(&account, &forged, &laptop, ClientKind::App);
        payload.person_key = None;
        account.add(&laptop, payload, 6);
        assert!(!account.valid(&forged, 6));
    }

    #[test]
    fn version_1_grants_count_only_before_the_first_version_2_grant() {
        let mut account = Account::version_1();
        let root = account.root.clone();
        // Under version 1 a root could make a client for anyone.
        let partner = new_person_id();
        let partner_phone = Identity::generate();
        let mut payload = account.v1(&partner_phone, &root, ClientKind::Device);
        payload.person = partner.clone();
        account.add(&root, payload, 1);
        assert!(account.valid(&partner_phone, 1));
        assert_eq!(account.set.first_v2(), None);

        // The account's first version 2 grant: a device of the root's person.
        let laptop = account.grant(&root, ClientKind::Device, 10);
        assert!(account.valid(&laptop, 10));
        assert_eq!(account.set.first_v2(), Some(TimeMs(10)));

        // From then on a version 1 grant counts for nothing, but the ones
        // before stay valid, so no device loses what it sent.
        let late = Identity::generate();
        let mut payload = account.v1(&late, &root, ClientKind::Device);
        payload.person = partner.clone();
        account.add(&root, payload, 20);
        assert!(!account.valid(&late, 20));
        assert!(account.valid(&partner_phone, 20));
        assert!(account.valid(&root, 20));

        // The partner, who has no person key, can still add clients of
        // their own; the root can't add one for them in version 2.
        let partner_agent = Identity::generate();
        let mut payload = account.payload(&partner_agent, &partner_phone, ClientKind::Agent);
        payload.person = partner.clone();
        account.add(&partner_phone, payload, 30);
        assert!(account.valid(&partner_agent, 30));
        let forged = Identity::generate();
        let mut payload = account.payload(&forged, &root, ClientKind::Agent);
        payload.person = partner;
        account.add(&root, payload, 31);
        assert!(!account.valid(&forged, 31));
    }

    /// Second review, finding 4 (`docs/security.md`, 2026-12-07). An honest
    /// relay registers every version 1 grant before the first version 2
    /// grant, since from then on it registers version 2 only. A relay that
    /// listed the account's first version 2 grant as registered before
    /// version 1 grants a device already held made those grants invalid,
    /// and every device then dropped what their clients sent, blocks
    /// included. Now the cut-off never moves before a version 1 grant the
    /// set already holds as valid, and the listing is recorded.
    #[test]
    fn a_relay_cannot_cut_off_version_1_grants_by_backdating_a_version_2_grant() {
        let mut account = Account::version_1();
        let root = account.root.clone();
        let phone = Identity::generate();
        let payload = account.v1(&phone, &root, ClientKind::Device);
        account.add(&root, payload, 10);
        assert!(account.valid(&phone, 20));

        // The account upgrades at 30, and the relay lists the first version
        // 2 grant as registered at 5.
        let laptop = Identity::generate();
        let payload = account.payload(&laptop, &root, ClientKind::Device);
        account.add(&root, payload, 5);
        assert!(
            account.valid(&phone, 40),
            "the phone's version 1 grant, and everything it sent, stopped counting"
        );
        assert_eq!(account.set.first_v2(), Some(TimeMs(11)));
        assert_eq!(
            account.set.take_disputes(),
            vec![CutOffDispute::EarlierVersion2 {
                client: laptop.client_id().clone(),
                listed_at: TimeMs(5),
                cut_off: TimeMs(11),
            }]
        );
        assert!(account.set.take_disputes().is_empty());

        // Another version 2 grant listed still earlier leaves it where it is.
        let tablet = Identity::generate();
        let payload = account.payload(&tablet, &root, ClientKind::Device);
        account.add(&root, payload, 1);
        assert_eq!(account.set.first_v2(), Some(TimeMs(11)));
        assert!(account.valid(&phone, 40));
        assert_eq!(account.set.take_disputes().len(), 1);
    }

    /// The other direction: once a set has learned the cut-off it keeps it,
    /// so a relay that lists the first version 2 grant again as registered
    /// later (to a device that restarted with the pin it saved) can neither
    /// make a version 1 grant it made up count, nor move which rules about
    /// someone else need acceptance (`Facts::consent_from`).
    #[test]
    fn a_relay_cannot_move_a_learned_cut_off_later() {
        let mut honest = Account::version_1();
        let root = honest.root.clone();
        let laptop = Identity::generate();
        let first = honest.payload(&laptop, &root, ClientKind::Device);
        honest.add(&root, first.clone(), 30);
        assert_eq!(honest.set.first_v2(), Some(TimeMs(30)));

        // The device restarts with the pin it saved; the relay now lists the
        // same grant at 50 and a version 1 grant at 40.
        let mut relisted = GrantSet::new(honest.id.clone(), vec![*root.sign_key()]);
        relisted.pin_first_v2(TimeMs(30));
        let root_grant = honest.v1(&root, &root, ClientKind::Device);
        relisted
            .add_grant(&sign_payload(&root, &root_grant), TimeMs(0))
            .unwrap();
        let invented = Identity::generate();
        let payload = honest.v1(&invented, &root, ClientKind::Device);
        relisted
            .add_grant(&sign_payload(&root, &payload), TimeMs(40))
            .unwrap();
        relisted
            .add_grant(&sign_payload(&root, &first), TimeMs(50))
            .unwrap();
        assert_eq!(relisted.first_v2(), Some(TimeMs(30)));
        assert!(relisted
            .grant_at(invented.client_id(), TimeMs(60))
            .is_none());
        assert_eq!(
            relisted.take_disputes(),
            vec![CutOffDispute::LateVersion1 {
                client: invented.client_id().clone(),
                listed_at: TimeMs(40),
                cut_off: TimeMs(30),
            }]
        );
        // Without the pin, as on a device joining now, the relay's word goes.
        let mut fresh = GrantSet::new(honest.id.clone(), vec![*root.sign_key()]);
        fresh
            .add_grant(&sign_payload(&root, &root_grant), TimeMs(0))
            .unwrap();
        fresh
            .add_grant(&sign_payload(&root, &payload), TimeMs(40))
            .unwrap();
        fresh
            .add_grant(&sign_payload(&root, &first), TimeMs(50))
            .unwrap();
        assert_eq!(fresh.first_v2(), Some(TimeMs(50)));
        assert!(fresh.grant_at(invented.client_id(), TimeMs(60)).is_some());
        assert!(fresh.take_disputes().is_empty());
    }

    /// A set that learns the cut-off from the same listing as the version 1
    /// grants, as a device joining does, takes the relay's order: a version
    /// 1 grant listed after the first version 2 grant doesn't count. It
    /// notes the listing, since an honest relay never gives it, but can't
    /// tell which grant's time is the lie.
    #[test]
    fn a_fresh_set_notes_a_version_1_grant_listed_after_the_cut_off() {
        let mut account = Account::version_1();
        let root = account.root.clone();
        let laptop = Identity::generate();
        let payload = account.payload(&laptop, &root, ClientKind::Device);
        account.add(&root, payload, 5);
        let phone = Identity::generate();
        let payload = account.v1(&phone, &root, ClientKind::Device);
        account.add(&root, payload, 10);
        assert!(!account.valid(&phone, 20));
        assert!(matches!(
            account.set.take_disputes().as_slice(),
            [CutOffDispute::LateVersion1 {
                listed_at: TimeMs(10),
                cut_off: TimeMs(5),
                ..
            }]
        ));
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
        first.issued_at = TimeMs(1);
        account.add(&root, first, 1);
        let mut second = account.payload(&app, &root, ClientKind::App);
        second.issued_at = TimeMs(2);
        second.expires_at = Some(TimeMs(100));
        account.add(&root, second, 2);
        let issued = |at| {
            account
                .set
                .grant_at(app.client_id(), TimeMs(at))
                .map(|grant| grant.issued_at)
        };
        assert_eq!(issued(1), Some(TimeMs(1)));
        assert_eq!(issued(50), Some(TimeMs(2)));
        // Once the newer grant expires the older one applies again.
        assert_eq!(issued(100), Some(TimeMs(1)));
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

    /// A record its issuer made while it could issue still reads after the
    /// issuer is revoked, but is no longer one to encrypt to. One from a
    /// client that never could issue reads nothing.
    #[test]
    fn a_revoked_issuers_stream_key_records_read_but_take_no_new_events() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 1);
        let app = account.grant(&root, ClientKind::App, 1);
        let stranger = Identity::generate();
        let stream = AccountSecret::generate().stream_id(StreamClass::Rules, None);
        let id = account.id.clone();
        let record = |issuer: &Identity| {
            sign_payload(
                issuer,
                &StreamKeyPayload {
                    v: 1,
                    account: id.clone(),
                    stream: stream.clone(),
                    epoch: 2,
                    enc_key: EncKeyPair::generate().public_key().to_b64(),
                    issued_at: TimeMs(2),
                    issuer: issuer.client_id().clone(),
                },
            )
        };
        let made = record(&device);
        account.revoke(&root, &device, 3, 3);

        assert!(account.set.verify_stream_key(&made, TimeMs(2)).is_ok());
        assert_eq!(
            account.set.verify_stream_key(&made, TimeMs(3)),
            Err(CryptoError::NotAuthorized(device.client_id().clone()))
        );
        assert_eq!(
            account.set.verify_stream_key_to_read(&made).unwrap().epoch,
            2
        );
        for never in [&app, &stranger] {
            assert_eq!(
                account.set.verify_stream_key_to_read(&record(never)),
                Err(CryptoError::NotAuthorized(never.client_id().clone()))
            );
        }
        // A record whose signature isn't the issuer's reads nothing either.
        let (payload, _) = made.split_once('.').unwrap();
        let forged = format!("{payload}.{}", record(&app).split_once('.').unwrap().1);
        assert!(account.set.verify_stream_key_to_read(&forged).is_err());
    }

    #[test]
    fn prune_records_need_a_device_that_may_issue_when_registered() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 1);
        let app = account.grant(&root, ClientKind::App, 1);
        let stream =
            AccountSecret::generate().stream_id(StreamClass::Detail, Some(device.client_id()));
        let record = |client: &Identity| {
            sign_payload(
                client,
                &PrunePayload {
                    v: 1,
                    account: account.id.clone(),
                    client: client.client_id().clone(),
                    stream: stream.clone(),
                    before: 42,
                    issued_at: TimeMs(2),
                    issuer: None,
                },
            )
        };
        let verified = account
            .set
            .verify_prune(&record(&device), TimeMs(2))
            .unwrap();
        assert_eq!((verified.stream, verified.before), (stream.clone(), 42));
        // An app can't ask, and nobody can before their grant was registered.
        assert_eq!(
            account.set.verify_prune(&record(&app), TimeMs(2)),
            Err(CryptoError::NotAuthorized(app.client_id().clone()))
        );
        assert!(account
            .set
            .verify_prune(&record(&device), TimeMs(0))
            .is_err());
        // A record signed by one client in another's name doesn't verify.
        let forged = sign_payload(
            &device,
            &PrunePayload {
                v: 1,
                account: account.id.clone(),
                client: device.client_id().clone(),
                stream: stream.clone(),
                before: 42,
                issued_at: TimeMs(2),
                issuer: None,
            },
        );
        let (payload, _) = forged.split_once('.').unwrap();
        let resigned = format!("{payload}.{}", root.sign_b64(b"not the input"));
        assert!(account.set.verify_prune(&resigned, TimeMs(2)).is_err());
        // A revoked device's earlier record still verifies; one registered
        // after the revocation doesn't.
        let before_revocation = record(&device);
        account.revoke(&root, &device, 3, 3);
        let record = |_: &Identity| before_revocation.clone();
        assert!(account
            .set
            .verify_prune(&record(&device), TimeMs(2))
            .is_ok());
        assert!(account
            .set
            .verify_prune(&record(&device), TimeMs(3))
            .is_err());
    }

    #[test]
    fn a_device_may_clear_only_a_revoked_app_or_agents_own_stream() {
        let mut account = Account::new();
        let root = account.root.clone();
        let device = account.grant(&root, ClientKind::Device, 1);
        let app = account.grant(&root, ClientKind::App, 1);
        let tablet = account.grant(&root, ClientKind::Device, 1);
        let ext = ext_stream_for(&account.id, app.client_id());
        let record = |issuer: &Identity, stream: &StreamId| {
            sign_payload(
                issuer,
                &PrunePayload {
                    v: 1,
                    account: account.id.clone(),
                    client: app.client_id().clone(),
                    stream: stream.clone(),
                    before: 42,
                    issued_at: TimeMs(4),
                    issuer: Some(issuer.client_id().clone()),
                },
            )
        };
        // Signed by the issuer, which must be a device that may issue.
        let verified = account
            .set
            .verify_prune(&record(&device, &ext), TimeMs(4))
            .unwrap();
        assert_eq!(verified.signer(), device.client_id());
        assert!(account
            .set
            .verify_prune(&record(&app, &ext), TimeMs(4))
            .is_err());
        // Only once the app is revoked, and only its own stream.
        assert!(!account.set.clearable(app.client_id(), &ext, TimeMs(4)));
        account.revoke(&root, &app, 3, 3);
        assert!(account.set.clearable(app.client_id(), &ext, TimeMs(4)));
        assert!(!account.set.clearable(app.client_id(), &ext, TimeMs(2)));
        let rules = AccountSecret::generate().stream_id(StreamClass::Rules, None);
        assert!(!account.set.clearable(app.client_id(), &rules, TimeMs(4)));
        // Never a device's, revoked or not.
        account.revoke(&root, &tablet, 3, 3);
        let tablets = ext_stream_for(&account.id, tablet.client_id());
        assert!(!account
            .set
            .clearable(tablet.client_id(), &tablets, TimeMs(4)));
        // An issuer naming the client itself is malformed.
        let own = sign_payload(
            &device,
            &PrunePayload {
                v: 1,
                account: account.id.clone(),
                client: device.client_id().clone(),
                stream: ext.clone(),
                before: 1,
                issued_at: TimeMs(4),
                issuer: Some(device.client_id().clone()),
            },
        );
        assert!(matches!(
            account.set.verify_prune(&own, TimeMs(4)),
            Err(CryptoError::Malformed { what: "prune", .. })
        ));
    }

    #[test]
    fn chain_depth_tracks_distance_to_root() {
        let mut account = Account::new();
        let root = account.root.clone();
        let d2 = Identity::generate();
        let d3 = Identity::generate();
        let d4 = Identity::generate();
        let d5 = Identity::generate();

        let p2 = account.payload(&d2, &root, ClientKind::Device);
        account.add(&root, p2, 2);
        let p3 = account.payload(&d3, &d2, ClientKind::Device);
        account.add(&d2, p3, 3);
        let p4 = account.payload(&d4, &d3, ClientKind::Device);
        account.add(&d3, p4, 4);
        let p5 = account.payload(&d5, &d4, ClientKind::Device);
        account.add(&d4, p5, 5);

        assert_eq!(
            account.set.chain_depth(root.client_id(), TimeMs(10)),
            Some(1)
        );
        assert_eq!(account.set.chain_depth(d2.client_id(), TimeMs(10)), Some(2));
        assert_eq!(account.set.chain_depth(d3.client_id(), TimeMs(10)), Some(3));
        assert_eq!(account.set.chain_depth(d4.client_id(), TimeMs(10)), Some(4));
        assert_eq!(account.set.chain_depth(d5.client_id(), TimeMs(10)), None);

        account.revoke(&root, &d3, 6, 6);
        assert_eq!(account.set.chain_depth(d3.client_id(), TimeMs(10)), None);
        // A grant issued before its issuer was revoked keeps its depth.
        assert_eq!(account.set.chain_depth(d4.client_id(), TimeMs(10)), Some(4));
    }
}
