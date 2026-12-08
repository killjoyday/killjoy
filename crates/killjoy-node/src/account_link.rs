//! Account sign-in: keepers, bundles, link client (`join` and `attach`),
//! new-account creation with a signup ticket, detaching, and repairing
//! missing stream-key wraps for keepers (`docs/accounts.md`, `docs/protocol.md`).

use std::sync::Arc;

use futures_util::{stream, StreamExt, TryStreamExt};
use killjoy_api::{
    AccountCreated, AccountDetached, AccountLinkCancelled, AccountLinkStarted, AccountLinkState,
    AccountSignInStatus, CompleteAccountLink, StartAccountLink,
};
use killjoy_crypto::{
    parse_signup_ticket_payload, sign_grant, unwrap_stream_key, wrap_stream_key, AccountBundle,
    AccountLink, EncPublicKey, GrantSet, Identity, LinkAnswer, SignPublicKey, Signed, MAX_CHAIN,
};
use killjoy_model::{
    ClientId, ClientKind, GrantPayload, LinkPurpose, PairingResponse, StreamOp, TimeMs,
    GRANT_VERSION,
};
use killjoy_store::StoredGrant;
use killjoy_sync::runtime::{self, MonotonicInstant};
use killjoy_sync::{AccountsClient, RelayErrorCode, SyncError};
use tokio::sync::{oneshot, watch};

use super::{
    device_rule_caps, device_streams, latest, lock, not_found, put_wrapped_keys, wait_shutdown,
    Account, Node, KEY_CONCURRENCY, PAIRING_LIFETIME, PAIRING_POLL,
};
use crate::error::{NodeError, Result};
use crate::state::State;

/// An account link still waiting for the accounts page to answer.
pub(super) struct AccountLinkWaiting {
    pub id: String,
    pub stop: watch::Sender<bool>,
    /// Present for same-device links (`return` set): delivers the one-time
    /// return code from `POST /account/link/complete`.
    pub code_tx: Option<oneshot::Sender<String>>,
}

/// Checks whether this device may create a keeper for its person right now.
/// Refuses when standalone, revoked, without `issue: true`, or at grant chain
/// depth 3 or deeper (naming the shallowest valid issuing device of the
/// person to use instead, per `docs/accounts.md` and `docs/protocol.md`).
fn check_can_make_keeper(st: &State) -> std::result::Result<(), String> {
    if st.account.standalone() {
        return Err("this device has no account yet".into());
    }
    if st.revoked {
        return Err("this device was removed from its account".into());
    }
    let at = st.account.roster.check_time(st.now());
    let grants = &st.account.roster.grants;
    let Some(mine) = grants.grant_at(st.me(), at) else {
        return Err("this device does not hold a valid grant".into());
    };
    if !mine.issue || mine.kind != ClientKind::Device {
        return Err("this device is not allowed to issue grants".into());
    }
    let Some(depth) = grants.chain_depth(st.me(), at) else {
        return Err("this device does not hold a valid grant chain".into());
    };
    if depth >= 3 {
        if let Some(device) = shallowest_issuer_for_person(st, at) {
            return Err(format!(
                "this device is at grant chain depth {depth} and cannot create a sign-in; \
                 attach from {device} instead"
            ));
        }
        return Err(format!(
            "this device is at grant chain depth {depth} and cannot create a sign-in; \
             no device of yours is close enough to the account root"
        ));
    }
    Ok(())
}

/// The shallowest valid non-keeper issuing device of this device's person
/// with chain depth < 3, formatted as its display name (or client id).
fn shallowest_issuer_for_person(st: &State, at: TimeMs) -> Option<String> {
    let grants = &st.account.roster.grants;
    let mut candidates: Vec<(usize, bool, String, ClientId)> = st
        .account
        .clients(at)
        .into_iter()
        .filter(|(id, (grant, valid))| {
            *valid
                && grant.kind == ClientKind::Device
                && grant.issue
                && grant.person == st.account.person
                && !st.account.roster.is_keeper(id)
                && id != st.me()
        })
        .filter_map(|(id, _)| {
            let depth = grants.chain_depth(&id, at)?;
            if depth >= 3 {
                return None;
            }
            let name = st.account.roster.name(&id);
            let unnamed = name.trim().is_empty();
            Some((depth, unnamed, name, id))
        })
        .collect();
    candidates.sort();
    candidates.into_iter().next().map(
        |(_, unnamed, name, id)| {
            if unnamed {
                id.to_string()
            } else {
                name
            }
        },
    )
}

fn format_accounts_error(context: &str, error: &SyncError) -> NodeError {
    match error {
        SyncError::Relay {
            code: RelayErrorCode::NotFound,
            ..
        } => NodeError::Conflict(format!("{context}: the link expired or was not found")),
        SyncError::Relay {
            code: RelayErrorCode::Conflict,
            message,
            ..
        } => NodeError::Conflict(format!("{context}: {message}")),
        SyncError::Relay {
            code: RelayErrorCode::RateLimited,
            ..
        } => NodeError::Unavailable(format!(
            "{context}: too many requests to the accounts service; try again shortly"
        )),
        SyncError::Relay {
            code: RelayErrorCode::BadRequest,
            message,
            ..
        } => NodeError::BadRequest(format!("{context}: {message}")),
        SyncError::Relay { message, .. } => NodeError::Conflict(format!("{context}: {message}")),
        SyncError::Transport(detail) => NodeError::Unavailable(format!(
            "{context}: could not reach the accounts service ({detail})"
        )),
        SyncError::InvalidUrl(detail) => {
            NodeError::BadRequest(format!("invalid accounts service address: {detail}"))
        }
        other => NodeError::Unavailable(format!("{context}: {other}")),
    }
}

fn link_cancelled() -> NodeError {
    NodeError::Conflict("the sign-in link was cancelled".into())
}

impl Node {
    /// Configured accounts service address (default `https://accounts.killjoy.day`).
    pub fn accounts_url(&self) -> String {
        self.inner.accounts_url.clone()
    }

    /// `GET /account/status`: whether this person has a sign-in attached,
    /// whether this device can attach one, and the current/last link state.
    pub async fn account_sign_in_status(&self) -> Result<AccountSignInStatus> {
        let link = lock(&self.inner.account_link)?.clone();
        let st = self.state()?;
        let has_account = !st.account.standalone() && !st.revoked;
        let now = st.now();
        let keeper = if has_account {
            st.account.roster.active_keeper(&st.account.person, now)
        } else {
            None
        };
        let (can_attach, attach_blocked_reason) = match check_can_make_keeper(&st) {
            Ok(()) => (true, None),
            Err(reason) => (false, Some(reason)),
        };
        Ok(AccountSignInStatus {
            has_account,
            signed_in: keeper.is_some(),
            keeper,
            can_attach,
            attach_blocked_reason,
            accounts_url: self.inner.accounts_url.clone(),
            link,
        })
    }

    /// `GET /account/link`: the state of the account link started on this device.
    pub async fn account_link_state(&self) -> Result<AccountLinkState> {
        lock(&self.inner.account_link)?
            .clone()
            .ok_or_else(|| NodeError::NotFound("no sign-in link has been started".into()))
    }

    /// Creates a keeper for this device's person, wraps all held stream keys
    /// to it, publishes the encrypted `core/directory` marking it, revokes any
    /// previous keeper of this person (rotating stream keys to remaining
    /// readers including the new keeper), flushes the outbox so the directory
    /// reaches the relay, and returns the bundle.
    ///
    /// The keeper's keys are never stored on this device and are zeroized once
    /// the returned [`AccountBundle`] is dropped.
    pub async fn make_keeper_bundle(&self) -> Result<AccountBundle> {
        let (client, account_id) = self.require_relay()?;
        self.refresh_account().await?;

        let (keeper_identity, keeper_grant, old_keepers, wraps, relay_url, roots, secret, person) =
            {
                let st = self.state()?;
                if let Err(reason) = check_can_make_keeper(&st) {
                    return Err(NodeError::Forbidden(reason));
                }
                let now = st.now();
                let at = st.account.roster.check_time(now);
                let old_keepers: Vec<ClientId> = st
                    .account
                    .roster
                    .keepers_of(&st.account.person)
                    .into_iter()
                    .filter(|k| st.account.roster.grants.grant_at(k, at).is_some())
                    .collect();

                let keeper = Identity::generate();
                let person_key = st.account.person_key()?;
                let payload = GrantPayload {
                    v: GRANT_VERSION,
                    account: account_id.clone(),
                    client: keeper.client_id().clone(),
                    sign_key: keeper.sign_key().to_b64(),
                    enc_key: keeper.enc_key().to_b64(),
                    kind: ClientKind::Device,
                    person: st.account.person.clone(),
                    person_key,
                    streams: device_streams(),
                    rules: Some(device_rule_caps()),
                    issue: true,
                    issued_at: now,
                    expires_at: None,
                    issuer: st.me().clone(),
                };
                let grant = sign_grant(&st.account.identity, &payload, None);
                let wraps = st
                    .account
                    .wrap_allowed_to(keeper.client_id(), keeper.enc_key(), &payload)?
                    .into_iter()
                    .map(|(stream, epoch, wrapped)| {
                        (stream, epoch, keeper.client_id().clone(), wrapped)
                    })
                    .collect::<Vec<_>>();
                let relay_url =
                    st.account.settings.relay.clone().ok_or_else(|| {
                        NodeError::Unavailable("this device has no account".into())
                    })?;
                (
                    keeper,
                    grant,
                    old_keepers,
                    wraps,
                    relay_url,
                    st.account.roots.clone(),
                    st.account.roster.secret.clone(),
                    st.account.person.clone(),
                )
            };

        let keeper_id = keeper_identity.client_id().clone();
        client.register_grant(&account_id, &keeper_grant).await?;

        // Mark the keeper locally right away before refreshing/publishing so
        // it never appears as a real device or trips silence checks.
        {
            let mut st = self.state()?;
            st.account.roster.pin_keeper(keeper_id.clone());
        }
        self.refresh_account().await?;

        // Wrap every stream epoch we currently hold to the new keeper.
        put_wrapped_keys(&client, &account_id, wraps).await?;
        {
            let mut st = self.state()?;
            let epochs: Vec<_> = st.account.private.keys().cloned().collect();
            for (stream, epoch) in epochs {
                st.keeper_keys_verified
                    .insert((keeper_id.clone(), stream, epoch));
            }
            st.publish_directory()?;
        }

        // One keeper per person: revoke any previous keeper(s) of this person,
        // which rotates active stream keys and wraps the new epochs to the new
        // keeper automatically.
        for old in old_keepers {
            if old != keeper_id {
                self.revoke_device(old, None).await?;
            }
        }

        // Publish the directory again after revocations and flush so the relay
        // holds the encrypted keeper record before the bundle is handed out.
        {
            let mut st = self.state()?;
            st.publish_directory()?;
        }
        self.flush_outbox().await?;

        let first_v2 = self.cut_off_to_hand_over().await?;
        let bundle = AccountBundle::build(
            relay_url,
            account_id,
            roots,
            &secret,
            person,
            first_v2,
            &keeper_identity,
            keeper_grant,
        );
        drop(keeper_identity);
        Ok(bundle)
    }

    /// Admits this device to an account using `bundle`: checks the bundle and
    /// `first_v2` against the relay's grant listing as a pairing answer is
    /// checked, issues and registers this device's own grant as the keeper,
    /// unwraps and re-wraps all stream keys to this device, drops and zeroizes
    /// the keeper's keys and bundle, and joins the account.
    pub async fn join_from_bundle(
        &self,
        bundle: AccountBundle,
        device_name: &str,
    ) -> Result<AccountCreated> {
        let _setup = self.inner.setup_lock.lock().await;
        self.join_from_bundle_locked(bundle, device_name).await
    }

    pub(super) async fn join_from_bundle_locked(
        &self,
        bundle: AccountBundle,
        device_name: &str,
    ) -> Result<AccountCreated> {
        let rejoining = self.check_can_start_pairing()?;
        {
            let st = self.state()?;
            if st.revoked && st.has_unretired_blocks() && bundle.account != st.account.id {
                return Err(NodeError::Conflict(
                    "this device has unretired blocks; sign in to the same account or wait for \
                     them to retire"
                        .into(),
                ));
            }
        }

        let keeper_identity = bundle.keeper_identity()?;
        let _secret_check = bundle.account_secret()?;
        let parsed_keeper_grant =
            Signed::<GrantPayload>::parse(&bundle.keeper.grant, &bundle.account)?;
        let keeper_id = bundle.keeper.client.clone();

        let keeper_client = self.relay_client(&bundle.relay, Arc::new(keeper_identity.clone()))?;
        let listed = keeper_client.get_grants(&bundle.account).await?;
        let now = keeper_client.get_time().await?.now;

        let grants: Vec<StoredGrant> = listed
            .grants
            .into_iter()
            .map(|g| StoredGrant {
                grant: g.grant,
                registered_at: g.registered_at,
            })
            .collect();
        let revocations: Vec<(String, TimeMs)> = listed
            .revocations
            .into_iter()
            .map(|r| (r.revocation, r.registered_at))
            .collect();

        // Check the bundle against the relay's listing exactly as a pairing
        // answer is checked (valid roots, pinned `first_v2`, valid keeper grant).
        let root_keys = bundle
            .roots
            .iter()
            .map(|r| SignPublicKey::from_b64(r))
            .collect::<std::result::Result<Vec<_>, _>>()?;
        let mut grant_set = GrantSet::new(bundle.account.clone(), root_keys);
        if let Some(first_v2) = bundle.first_v2 {
            grant_set.pin_first_v2(first_v2);
        }
        let mut pending: Vec<&StoredGrant> = grants.iter().collect();
        pending.sort_by_key(|g| g.registered_at);
        loop {
            let before = pending.len();
            pending.retain(|g| grant_set.add_grant(&g.grant, g.registered_at).is_err());
            if pending.is_empty() || pending.len() == before {
                break;
            }
        }
        if bundle.first_v2.is_some() {
            let disputes = grant_set.take_disputes();
            let handed = grant_set.first_v2();
            let earliest = grant_set.earliest_version_2();
            if !disputes.is_empty() || earliest != handed {
                let mut problems: Vec<String> = disputes.iter().map(ToString::to_string).collect();
                if problems.is_empty() {
                    problems.push(earliest.map_or_else(
                        || "it lists no version 2 grant".into(),
                        |at| {
                            format!(
                                "the earliest version 2 grant it lists was registered at {}",
                                at.0
                            )
                        },
                    ));
                }
                return Err(NodeError::Conflict(format!(
                    "the relay's grant listing contradicts the cut-off {} in the sign-in bundle, \
                     so this device didn't join: {}",
                    handed.map_or(0, |at| at.0),
                    problems.join("; ")
                )));
            }
        }
        let mut rev_sorted = revocations;
        rev_sorted.sort_by_key(|(_, at)| *at);
        for (rev, at) in &rev_sorted {
            let _ = grant_set.add_revocation(rev, *at);
        }

        let check_at = now.max(latest(&grants));
        let Some(live_keeper) = grant_set.grant_at(&keeper_id, check_at) else {
            return Err(NodeError::Conflict(
                "this sign-in has been detached or is no longer valid on the relay".into(),
            ));
        };
        if live_keeper.kind != ClientKind::Device
            || !live_keeper.issue
            || live_keeper.person != bundle.person
        {
            return Err(NodeError::Conflict(
                "the keeper in the sign-in bundle cannot admit this device".into(),
            ));
        }
        let Some(keeper_depth) = grant_set.chain_depth(&keeper_id, check_at) else {
            return Err(NodeError::Conflict(
                "this sign-in has no valid grant chain on the relay".into(),
            ));
        };
        if keeper_depth >= MAX_CHAIN {
            return Err(NodeError::Conflict(
                "this sign-in is too deep in the grant chain to admit another device".into(),
            ));
        }

        let (existing_identity, name) = self.identity_and_name(device_name)?;
        let my_identity =
            if rejoining || grant_set.sign_key(existing_identity.client_id()).is_some() {
                Identity::generate()
            } else {
                existing_identity
            };

        let my_payload = GrantPayload {
            v: GRANT_VERSION,
            account: bundle.account.clone(),
            client: my_identity.client_id().clone(),
            sign_key: my_identity.sign_key().to_b64(),
            enc_key: my_identity.enc_key().to_b64(),
            kind: ClientKind::Device,
            person: bundle.person.clone(),
            person_key: parsed_keeper_grant.payload.person_key.clone(),
            streams: device_streams(),
            rules: Some(device_rule_caps()),
            issue: true,
            issued_at: now,
            expires_at: None,
            issuer: keeper_id.clone(),
        };
        let my_grant = sign_grant(&keeper_identity, &my_payload, None);
        keeper_client
            .register_grant(&bundle.account, &my_grant)
            .await?;

        // Fetch every stream epoch the keeper can read, unwrap each key using
        // the keeper's encryption key, and re-wrap it to this new device.
        let listed_streams = keeper_client.list_streams(&bundle.account).await?.streams;
        let fetched: Vec<_> = stream::iter(listed_streams)
            .map(|record| {
                let keeper_client = keeper_client.clone();
                let account_id = bundle.account.clone();
                let keeper_id = keeper_id.clone();
                async move {
                    match keeper_client
                        .get_wrapped_key(&account_id, &record.stream, record.epoch, &keeper_id)
                        .await
                    {
                        Ok(wrapped) => Ok((record, Some(wrapped.wrapped))),
                        Err(error) if not_found(&error) => Ok((record, None)),
                        Err(error) => Err(NodeError::from(error)),
                    }
                }
            })
            .buffer_unordered(KEY_CONCURRENCY)
            .try_collect()
            .await?;

        let mut wraps = Vec::new();
        for (record, wrapped) in fetched {
            let Some(wrapped) = wrapped else {
                continue;
            };
            let Ok(announced) = grant_set.verify_stream_key_to_read(&record.record) else {
                continue;
            };
            if announced.stream != record.stream || announced.epoch != record.epoch {
                continue;
            }
            let Ok(pair) =
                unwrap_stream_key(&keeper_identity, &wrapped, &record.stream, record.epoch)
            else {
                continue;
            };
            if pair.public_key().to_b64() != announced.enc_key {
                continue;
            }
            let rewrapped = wrap_stream_key(
                &pair,
                &record.stream,
                record.epoch,
                my_identity.client_id(),
                my_identity.enc_key(),
            )?;
            wraps.push((
                record.stream,
                record.epoch,
                my_identity.client_id().clone(),
                rewrapped,
            ));
        }
        put_wrapped_keys(&keeper_client, &bundle.account, wraps).await?;

        // Erase keeper keys before joining as our own device.
        drop(keeper_client);
        drop(keeper_identity);

        let response = PairingResponse {
            relay: bundle.relay.clone(),
            account: bundle.account.clone(),
            person: bundle.person.clone(),
            grant: my_grant,
            roots: bundle.roots.clone(),
            account_secret: bundle.account_secret.clone(),
            ext_stream: None,
            first_v2: bundle.first_v2,
        };
        let relay = bundle.relay.clone();
        let account_id = bundle.account.clone();
        let person = bundle.person.clone();
        let device = my_identity.client_id().clone();
        // Drop and zeroize the bundle before completing the join.
        drop(bundle);

        let my_client = self.relay_client(&relay, Arc::new(my_identity.clone()))?;
        self.join_inner(
            my_client,
            response,
            my_identity,
            name,
            relay,
            Some(keeper_id),
        )
        .await?;
        Ok(AccountCreated {
            account: account_id,
            person,
            device,
        })
    }

    /// `POST /account/detach`: revokes the active keeper(s) of this device's
    /// person and rotates stream keys to remaining readers.
    pub async fn detach_account(&self) -> Result<AccountDetached> {
        let _ = self.require_relay()?;
        self.refresh_account().await?;
        let keepers: Vec<ClientId> = {
            let st = self.state()?;
            let at = st.account.roster.check_time(st.now());
            st.account
                .roster
                .keepers_of(&st.account.person)
                .into_iter()
                .filter(|k| st.account.roster.grants.grant_at(k, at).is_some())
                .collect()
        };
        if keepers.is_empty() {
            return Err(NodeError::NotFound(
                "no sign-in is attached to this account".into(),
            ));
        }
        let mut revoked = Vec::new();
        for keeper in keepers {
            self.revoke_device(keeper.clone(), None).await?;
            revoked.push(keeper);
        }
        {
            let mut st = self.state()?;
            st.publish_directory()?;
        }
        let _ = self.flush_outbox().await;
        Ok(AccountDetached { revoked })
    }

    /// Checks on refresh that every valid keeper holds a wrapped key for every
    /// stream epoch this device holds, and wraps any that are missing
    /// (`docs/accounts.md`, `docs/protocol.md` "Keepers"). Returns how many
    /// missing wraps were uploaded.
    pub async fn repair_keeper_keys(&self) -> Result<usize> {
        let Some((client, account_id)) = self.relay()? else {
            return Ok(0);
        };
        let candidates = {
            let st = self.state()?;
            if st.revoked {
                return Ok(0);
            }
            let at = st.account.roster.check_time(st.now());
            let grants = &st.account.roster.grants;
            if !grants
                .grant_at(st.me(), at)
                .is_some_and(|g| g.kind == ClientKind::Device && g.issue)
            {
                return Ok(0);
            }
            let mut out = Vec::new();
            for keeper in &st.account.roster.keepers {
                let Some(grant) = grants.grant_at(keeper, at) else {
                    continue;
                };
                let Ok(keeper_key) = EncPublicKey::from_b64(&grant.enc_key) else {
                    continue;
                };
                for ((stream_id, epoch), pair) in &st.account.private {
                    if !grant.allows(stream_id, StreamOp::Read) {
                        continue;
                    }
                    if st.keeper_keys_verified.contains(&(
                        keeper.clone(),
                        stream_id.clone(),
                        *epoch,
                    )) {
                        continue;
                    }
                    out.push((
                        keeper.clone(),
                        keeper_key.clone(),
                        stream_id.clone(),
                        *epoch,
                        pair.clone(),
                    ));
                }
            }
            out
        };
        if candidates.is_empty() {
            return Ok(0);
        }
        let checked: Vec<_> = stream::iter(candidates)
            .map(|(keeper, keeper_key, stream_id, epoch, pair)| {
                let client = client.clone();
                let account_id = account_id.clone();
                async move {
                    match client
                        .get_wrapped_key(&account_id, &stream_id, epoch, &keeper)
                        .await
                    {
                        Ok(_) => Ok((keeper, stream_id, epoch, false)),
                        Err(error) if not_found(&error) => {
                            let wrapped =
                                wrap_stream_key(&pair, &stream_id, epoch, &keeper, &keeper_key)?;
                            client
                                .put_wrapped_key(&account_id, &stream_id, epoch, &keeper, &wrapped)
                                .await?;
                            Ok((keeper, stream_id, epoch, true))
                        }
                        Err(error) => Err(NodeError::from(error)),
                    }
                }
            })
            .buffer_unordered(KEY_CONCURRENCY)
            .try_collect()
            .await?;

        let mut repaired = 0usize;
        let mut st = self.state()?;
        for (keeper, stream_id, epoch, was_repaired) in checked {
            st.keeper_keys_verified.insert((keeper, stream_id, epoch));
            if was_repaired {
                repaired += 1;
            }
        }
        Ok(repaired)
    }

    /// Creates a new account on `relay` using a `signup_ticket` from the
    /// accounts service (`docs/accounts.md`, "A new account").
    pub(super) async fn create_account_with_ticket_locked(
        &self,
        relay: String,
        device_name: String,
        signup_ticket: &str,
    ) -> Result<AccountCreated> {
        self.check_can_create_account()?;
        let (existing_identity, name) = self.identity_and_name(&device_name)?;
        let identity = if self.state()?.revoked {
            Identity::generate()
        } else {
            existing_identity
        };
        let client = self.relay_client(&relay, Arc::new(identity.clone()))?;
        let now = client.get_time().await?.now;
        let (mut account, keys) = Account::generate(identity, name, Some(relay), now)?;
        client
            .create_account_with_ticket(&account.id, &account.grant, signup_ticket)
            .await?;
        let listed = client.get_grants(&account.id).await?;
        let grants: Vec<StoredGrant> = listed
            .grants
            .into_iter()
            .map(|g| StoredGrant {
                grant: g.grant,
                registered_at: g.registered_at,
            })
            .collect();
        account.add_grants(&grants)?;
        let me = account.me().clone();
        let my_key = account.identity.enc_key().clone();
        for key in &keys {
            client
                .put_stream_key(&account.id, &key.stream, key.epoch, &key.record)
                .await?;
            let wrapped = wrap_stream_key(&key.pair, &key.stream, key.epoch, &me, &my_key)?;
            client
                .put_wrapped_key(&account.id, &key.stream, key.epoch, &me, &wrapped)
                .await?;
        }
        let created = AccountCreated {
            account: account.id.clone(),
            person: account.person.clone(),
            device: me,
        };
        self.switch_account(account, &keys, &grants, client).await?;
        Ok(created)
    }

    /// `POST /account/link/start`: opens a `join` or `attach` link against the
    /// accounts service, returns the URL and check code, and polls in the
    /// background until answered, cancelled or expired.
    pub async fn start_account_link(
        &self,
        request: StartAccountLink,
    ) -> Result<AccountLinkStarted> {
        let _setup = self.inner.setup_lock.lock().await;
        if matches!(
            *lock(&self.inner.account_link)?,
            Some(AccountLinkState::Waiting { .. })
        ) {
            return Err(NodeError::Conflict(
                "a sign-in link is already waiting".into(),
            ));
        }

        let has_active_account = {
            let st = self.state()?;
            !st.account.standalone() && !st.revoked
        };

        match request.purpose {
            LinkPurpose::Join => {
                let _ = self.check_can_start_pairing()?;
            }
            LinkPurpose::Attach => {
                if has_active_account {
                    // Refresh first so depth / grant checks see the latest account state.
                    self.refresh_account().await?;
                    let st = self.state()?;
                    if let Err(reason) = check_can_make_keeper(&st) {
                        return Err(NodeError::Forbidden(reason));
                    }
                } else {
                    self.check_can_create_account()?;
                }
            }
        }

        let (_, name) = self.identity_and_name(&request.device_name)?;
        let accounts_url = request
            .accounts_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.inner.accounts_url.clone());
        let accounts_client = self
            .accounts_client(&accounts_url)
            .map_err(|e| format_accounts_error("could not start sign-in link", &e))?;

        let link = AccountLink::generate();
        let id = link.id().to_base32();
        let return_to = request
            .return_to
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let check_code = return_to.is_none().then(|| link.check_code());
        let url = accounts_client
            .link_url(&id)
            .map_err(|e| format_accounts_error("could not build sign-in link URL", &e))?;

        accounts_client
            .create_link(
                &id,
                &link.public_key().to_b64(),
                &name,
                ClientKind::Device,
                request.purpose,
                return_to.as_deref(),
            )
            .await
            .map_err(|e| format_accounts_error("could not start sign-in link", &e))?;

        let expires_at = self
            .state()?
            .now()
            .plus(PAIRING_LIFETIME.as_millis() as i64);
        let started = AccountLinkStarted {
            id: id.clone(),
            url: url.clone(),
            check_code: check_code.clone(),
            purpose: request.purpose,
            expires_at,
        };
        let (stop_tx, stop_rx) = watch::channel(false);
        let (code_tx, code_rx) = if return_to.is_some() {
            let (tx, rx) = oneshot::channel();
            (Some(tx), Some(rx))
        } else {
            (None, None)
        };
        *lock(&self.inner.account_link_waiting)? = Some(AccountLinkWaiting {
            id: id.clone(),
            stop: stop_tx,
            code_tx,
        });
        *lock(&self.inner.account_link)? = Some(AccountLinkState::Waiting {
            id: id.clone(),
            url,
            check_code,
            purpose: request.purpose,
            expires_at,
        });

        let node = self.clone();
        let purpose = request.purpose;
        runtime::spawn(async move {
            let outcome = node
                .wait_for_account_link(accounts_client, link, purpose, name, code_rx, stop_rx)
                .await;
            if let Ok(mut waiting) = lock(&node.inner.account_link_waiting) {
                if waiting.as_ref().is_some_and(|w| w.id == id) {
                    *waiting = None;
                }
            }
            if let Ok(mut state) = lock(&node.inner.account_link) {
                if !matches!(*state, Some(AccountLinkState::Cancelled)) {
                    *state = Some(match outcome {
                        Ok(done) => done,
                        Err(error) => AccountLinkState::Failed {
                            reason: error.to_string(),
                        },
                    });
                }
            }
        });

        Ok(started)
    }

    /// `POST /account/link/complete`: delivers the one-time return code from
    /// the browser redirect to a waiting same-device link.
    pub async fn complete_account_link(&self, request: CompleteAccountLink) -> Result<()> {
        let id = request.id.trim();
        let code = request.code.trim();
        if id.is_empty() || code.is_empty() {
            return Err(NodeError::BadRequest(
                "missing link id or return code".into(),
            ));
        }
        let mut guard = lock(&self.inner.account_link_waiting)?;
        let Some(waiting) = guard.as_mut() else {
            return Err(NodeError::NotFound("no sign-in link is waiting".into()));
        };
        if waiting.id != id {
            return Err(NodeError::NotFound(
                "no matching sign-in link is waiting".into(),
            ));
        }
        let Some(tx) = waiting.code_tx.take() else {
            return Err(NodeError::Conflict(
                "this sign-in link does not accept a return code".into(),
            ));
        };
        drop(guard);
        tx.send(code.to_owned())
            .map_err(|_| NodeError::Conflict("the sign-in link is no longer waiting".into()))
    }

    /// `POST /account/link/cancel`: cancels a waiting account link.
    pub async fn cancel_account_link(&self) -> Result<AccountLinkCancelled> {
        let waiting = lock(&self.inner.account_link_waiting)?
            .take()
            .ok_or_else(|| NodeError::NotFound("no sign-in link is waiting".into()))?;
        waiting.stop.send_replace(true);
        *lock(&self.inner.account_link)? = Some(AccountLinkState::Cancelled);
        Ok(AccountLinkCancelled { id: waiting.id })
    }

    async fn wait_for_account_link(
        &self,
        accounts_client: AccountsClient,
        link: AccountLink,
        purpose: LinkPurpose,
        device_name: String,
        code_rx: Option<oneshot::Receiver<String>>,
        mut stop: watch::Receiver<bool>,
    ) -> Result<AccountLinkState> {
        let id = link.id().to_base32();
        let deadline = MonotonicInstant::now()
            .checked_add(PAIRING_LIFETIME)
            .unwrap_or_else(MonotonicInstant::now);
        let mut shutdown = self.inner.shutdown.subscribe();
        let is_same_device = code_rx.is_some();
        let answer_box = if let Some(code_rx) = code_rx {
            let now = MonotonicInstant::now();
            let remaining = deadline.saturating_duration_since(now);
            let code = tokio::select! {
                _ = wait_shutdown(&mut shutdown) => return Err(NodeError::Internal("shutting down".into())),
                _ = stop.wait_for(|stop| *stop) => return Err(link_cancelled()),
                _ = runtime::sleep(remaining) => {
                    return Err(NodeError::Conflict(
                        "sign-in timed out before the browser returned".into(),
                    ));
                }
                delivered = code_rx => match delivered {
                    Ok(code) => code,
                    Err(_) => return Err(link_cancelled()),
                }
            };
            loop {
                match accounts_client.get_link_answer(&id, Some(&code)).await {
                    Ok(boxed) => break boxed.data,
                    Err(error) if not_found(&error) => {
                        return Err(NodeError::Conflict(
                            "sign-in could not be completed; the return code expired or was already used"
                                .into(),
                        ));
                    }
                    Err(error) if error.is_retryable() => {
                        let wait = error
                            .retry_after()
                            .map_or(PAIRING_POLL, |ra| PAIRING_POLL.max(ra));
                        let now = MonotonicInstant::now();
                        if now >= deadline {
                            return Err(format_accounts_error(
                                "collecting sign-in answer failed",
                                &error,
                            ));
                        }
                        let sleep_for = wait.min(deadline.saturating_duration_since(now));
                        tokio::select! {
                            _ = wait_shutdown(&mut shutdown) => return Err(NodeError::Internal("shutting down".into())),
                            _ = stop.wait_for(|stop| *stop) => return Err(link_cancelled()),
                            _ = runtime::sleep(sleep_for) => {}
                        }
                    }
                    Err(error) => {
                        return Err(format_accounts_error(
                            "collecting sign-in answer failed",
                            &error,
                        ));
                    }
                }
            }
        } else {
            loop {
                let wait = match accounts_client.get_link_answer(&id, None).await {
                    Ok(boxed) => break boxed.data,
                    Err(error) if not_found(&error) || error.is_retryable() => error
                        .retry_after()
                        .map_or(PAIRING_POLL, |ra| PAIRING_POLL.max(ra)),
                    Err(error) => {
                        return Err(format_accounts_error(
                            "waiting for sign-in answer failed",
                            &error,
                        ));
                    }
                };
                let now = MonotonicInstant::now();
                if now >= deadline {
                    return Err(NodeError::Conflict(
                        "sign-in link timed out before the browser confirmed it".into(),
                    ));
                }
                let sleep_for = wait.min(deadline.saturating_duration_since(now));
                tokio::select! {
                    _ = wait_shutdown(&mut shutdown) => return Err(NodeError::Internal("shutting down".into())),
                    _ = stop.wait_for(|stop| *stop) => return Err(link_cancelled()),
                    _ = runtime::sleep(sleep_for) => {}
                }
            }
        };

        let answer = link.open_answer(&answer_box).map_err(|_| {
            NodeError::Conflict(if is_same_device {
                "could not open the answer from accounts.killjoy.day; try signing in again".into()
            } else {
                "could not open the answer from the accounts page; the check code may not match"
                    .into()
            })
        })?;

        let _setup = self.inner.setup_lock.lock().await;
        if *stop.borrow() {
            return Err(link_cancelled());
        }

        let has_active_account = {
            let st = self.state()?;
            !st.account.standalone() && !st.revoked
        };

        match answer {
            LinkAnswer::Join(bundle) => {
                if purpose == LinkPurpose::Attach && has_active_account {
                    return Err(NodeError::Conflict(
                        "that sign-in already has a Killjoy account; detach it or use another sign-in"
                            .into(),
                    ));
                }
                let created = self.join_from_bundle_locked(*bundle, &device_name).await?;
                Ok(AccountLinkState::Done {
                    purpose: LinkPurpose::Join,
                    account: created.account,
                    person: created.person,
                    keeper: None,
                })
            }
            LinkAnswer::Attach(offer) => {
                let page_pk = EncPublicKey::from_b64(&offer.key).map_err(|_| {
                    NodeError::Conflict("the accounts page sent an invalid encryption key".into())
                })?;
                if !has_active_account {
                    let Some(ticket) = offer.signup_ticket.as_deref() else {
                        return Err(NodeError::Conflict(
                            "this sign-in did not include a signup ticket to create a new account"
                                .into(),
                        ));
                    };
                    let payload = parse_signup_ticket_payload(ticket)
                        .map_err(|e| NodeError::Conflict(format!("invalid signup ticket: {e}")))?;
                    self.create_account_with_ticket_locked(payload.relay, device_name, ticket)
                        .await?;
                }

                let bundle = self.make_keeper_bundle().await?;
                let keeper_id = bundle.keeper.client.clone();
                let account_id = bundle.account.clone();
                let person_id = bundle.person.clone();
                let sealed_bundle = link.seal_bundle(&page_pk, &bundle)?;
                drop(bundle);

                if let Err(error) = accounts_client.put_link_bundle(&id, &sealed_bundle).await {
                    // Take back the keeper we just created so we don't leave a
                    // dangling keeper that the accounts service never received.
                    let _ = self.revoke_device(keeper_id, None).await;
                    return Err(format_accounts_error(
                        "could not upload the sign-in bundle to the accounts service",
                        &error,
                    ));
                }

                Ok(AccountLinkState::Done {
                    purpose: LinkPurpose::Attach,
                    account: account_id,
                    person: person_id,
                    keeper: Some(keeper_id),
                })
            }
        }
    }
}
