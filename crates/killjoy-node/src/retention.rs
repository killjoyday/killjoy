//! Pruning on the relay (`docs/protocol.md`, "Pruning").
//!
//! After its own daily prune, a device signs a watermark for its own `detail`
//! stream: the lowest `seq` among its own events there that it still stores.
//! The relay deletes this device's events below it that are at least 90 days
//! old. Everything the device still keeps (90 days of history, and whatever a
//! long-window rule pins) is at or above the watermark, so the relay never
//! deletes what this device would not.
//!
//! The relay can't tell which stream is `detail`, so every device checks the
//! prune records the relay lists: one that names any stream other than its
//! signer's own `detail` stream could have deleted that signer's `rules`
//! events, so the signer counts as missing rules (decision D) for good.
//!
//! After revoking an app or agent, a device also clears that client's own
//! `ext` stream: a record with this device as `issuer` that deletes all of
//! the client's events there ("Clearing a revoked client's stream"), so what
//! it stored stops counting against the share of apps and agents. The
//! stream's id is derived from the client, and the relay checks it; other
//! devices check it too, and treat a clearing record that names anything
//! else as they treat a misused prune.

use killjoy_crypto::{ext_stream_for, sign_payload};
use killjoy_model::{ClientId, ClientKind, PrunePayload, StreamClass, StreamId, StreamOp, TimeMs};
use killjoy_sync::{PruneResponse, RegisteredPrune, RelayErrorCode};
use serde::{Deserialize, Serialize};

use super::{not_found, Node};
use crate::error::{NodeError, Result};
use crate::state::State;

/// Prune records that named a stream other than their signer's `detail`
/// stream. Kept for good: what the relay deleted can't come back, so a relay
/// that stops listing a record mustn't lift the block it caused.
const MISUSED_PRUNES_KEY: &str = "node/misused_prunes";
/// Revoked apps and agents whose own `ext` stream has been cleared, by this
/// device or another, so that no device asks again.
const CLEARED_KEY: &str = "node/cleared_clients";
/// A clearing record's `before`: past any `seq`, since a revoked client can't
/// add more. The largest integer every reader takes exactly.
const CLEAR_ALL: u64 = (1 << 53) - 1;
/// When this device last sent its watermark.
const PRUNE_SENT_KEY: &str = "node/prune_sent_at";
/// After a send refused for quota, the watermark is sent again at most this
/// often.
const QUOTA_PRUNE_EVERY_MS: i64 = TimeMs::HOUR;

/// A verified prune record that asked for a stream its signer may not name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct MisusedPrune {
    pub client: ClientId,
    pub stream: StreamId,
    pub before: u64,
    pub registered_at: TimeMs,
}

impl State {
    /// The watermark this device would send: its own `detail` stream and
    /// the lowest `seq` it still stores there. If it stores none with a
    /// `seq`, everything it sent there and was stamped is gone from its own
    /// store, so the watermark is just past the newest `seq` it knows.
    /// `issued_at` is the relay's time as the relay last said it.
    pub(crate) fn prune_watermark(&self, issued_at: TimeMs) -> Result<PrunePayload> {
        let me = self.me().clone();
        let stream = self.account.stream(StreamClass::Detail, Some(&me));
        let before = match self.store.lowest_seq(&stream, &me)? {
            Some(seq) => seq,
            None => {
                let known = self.store.highest_seq()?.unwrap_or(0);
                self.store.get_sync_cursor()?.max(known) + 1
            }
        };
        Ok(PrunePayload {
            v: 1,
            account: self.account.id.clone(),
            client: me,
            stream,
            before,
            issued_at,
            issuer: None,
        })
    }

    /// Takes in the prune records the relay lists with the grants. A record
    /// counts if it verifies under a device grant with `issue` that its
    /// signer held when the relay registered it. One for the signer's own
    /// events that names anything but its own `detail` stream, or one
    /// clearing another client's events that names anything but an app's or
    /// agent's own `ext` stream, is kept, and makes this device treat the
    /// signer as missing rules. A clearing record whose client isn't listed
    /// as revoked by the record's registration is left for a later listing.
    /// Returns whether that set grew.
    pub(crate) fn note_prunes(&mut self, listed: &[RegisteredPrune]) -> Result<bool> {
        if listed.is_empty() {
            return Ok(false);
        }
        let mut misused: Vec<MisusedPrune> = self
            .store
            .kv_get_json(MISUSED_PRUNES_KEY)?
            .unwrap_or_default();
        let mut grew = false;
        for record in listed {
            let Ok(prune) = self
                .account
                .roster
                .grants
                .verify_prune(&record.prune, record.registered_at)
            else {
                // Only a relay could list a record that doesn't verify, and
                // it can't delete more by doing so than it can anyway.
                continue;
            };
            if prune.issuer.is_some() {
                if self.account.roster.grants.clearable(
                    &prune.client,
                    &prune.stream,
                    record.registered_at,
                ) {
                    self.note_cleared(&prune.client)?;
                    continue;
                }
                // When the client was revoked is the relay's word, and a
                // relay can list the revocation late or withhold it. Only
                // what the issuer signed makes the record misuse; otherwise
                // it waits for a listing that shows the revocation (third
                // review, finding 5).
                if !self
                    .account
                    .roster
                    .grants
                    .never_clearable(&prune.client, &prune.stream)
                {
                    continue;
                }
            } else if prune.stream
                == self
                    .account
                    .stream(StreamClass::Detail, Some(&prune.client))
            {
                continue;
            }
            let entry = MisusedPrune {
                client: prune.signer().clone(),
                stream: prune.stream,
                before: prune.before,
                registered_at: record.registered_at,
            };
            if !misused.contains(&entry) {
                misused.push(entry);
                grew = true;
            }
        }
        if grew {
            self.store.kv_set_json(MISUSED_PRUNES_KEY, &misused)?;
        }
        Ok(grew)
    }

    /// Revoked apps and agents whose own `ext` stream this device may clear
    /// and nobody has yet: each with the stream, which its grant lets it
    /// append to. An app admitted before `ext` ids were derived has a random
    /// one, which the relay can't tell from any other stream, so it is
    /// skipped and what it stored stays.
    pub(crate) fn streams_to_clear(&self) -> Result<Vec<(ClientId, StreamId)>> {
        let cleared: Vec<ClientId> = self.store.kv_get_json(CLEARED_KEY)?.unwrap_or_default();
        let now = self.now();
        // No earlier than the newest revocation listed: right after revoking,
        // this device's estimate of the relay's clock may trail its stamp.
        let roster = &self.account.roster;
        let at = roster
            .revocations
            .iter()
            .map(|(_, registered_at)| *registered_at)
            .fold(roster.check_time(now), TimeMs::max);
        Ok(self
            .account
            .clients(now)
            .into_iter()
            .filter(|(client, (grant, _))| {
                grant.kind != ClientKind::Device && !cleared.contains(client)
            })
            .filter_map(|(client, (grant, _))| {
                let ext = ext_stream_for(&self.account.id, &client);
                (grant.allows(&ext, StreamOp::Append)
                    && self.account.roster.grants.clearable(&client, &ext, at))
                .then_some((client, ext))
            })
            .collect())
    }

    fn note_cleared(&self, client: &ClientId) -> Result<()> {
        let mut cleared: Vec<ClientId> = self.store.kv_get_json(CLEARED_KEY)?.unwrap_or_default();
        if !cleared.contains(client) {
            cleared.push(client.clone());
            self.store.kv_set_json(CLEARED_KEY, &cleared)?;
        }
        Ok(())
    }

    /// Whether `device` asked the relay to prune a stream other than its own
    /// `detail` stream. A store error counts as yes, as for rules logs.
    /// The clients this device counts as missing rules because they asked
    /// the relay to delete what they may not.
    pub(crate) fn misused_prune_clients(&self) -> std::collections::BTreeSet<ClientId> {
        self.store
            .kv_get_json::<Vec<MisusedPrune>>(MISUSED_PRUNES_KEY)
            .ok()
            .flatten()
            .unwrap_or_default()
            .into_iter()
            .map(|m| m.client)
            .collect()
    }

    pub(crate) fn pruned_what_it_may_not(&self, device: &ClientId) -> bool {
        match self
            .store
            .kv_get_json::<Vec<MisusedPrune>>(MISUSED_PRUNES_KEY)
        {
            Ok(misused) => misused
                .unwrap_or_default()
                .iter()
                .any(|m| &m.client == device),
            Err(_) => true,
        }
    }
}

impl Node {
    /// Signs this device's prune watermark and sends it to the relay, which
    /// deletes this device's own `detail` events below it that are at least
    /// 90 days old. [`Node::tick`] calls this after each daily prune, and the
    /// send loop after the relay refuses a send for quota.
    ///
    /// Returns what the relay freed, or `None` when there is nothing to ask:
    /// the device is standalone or removed, or the relay is one from before
    /// pruning (it answers `not_found`), in which case it keeps everything.
    pub async fn send_prune_watermark(&self) -> Result<Option<PruneResponse>> {
        let Some((client, account)) = self.relay()? else {
            return Ok(None);
        };
        {
            let st = self.state()?;
            if st.revoked {
                return Ok(None);
            }
            st.store.kv_set_json(PRUNE_SENT_KEY, &st.now())?;
        }
        // The relay refuses a record whose `issued_at` is more than five
        // minutes from its clock. This device's own estimate of that clock
        // may lag on purpose (it counts only time it was running until the
        // relay answers), so take the relay's word for it: the time decides
        // nothing but freshness.
        let issued_at = client.get_time().await?.now;
        let record = {
            let st = self.state()?;
            sign_payload(&st.account.identity, &st.prune_watermark(issued_at)?)
        };
        match client.register_prune(&account, &record).await {
            Ok(freed) => Ok(Some(freed)),
            Err(error) if not_found(&error) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    /// Clears the own `ext` stream of every revoked app and agent nobody has
    /// cleared yet ([`State::streams_to_clear`]): signs a record with this
    /// device as issuer, and the relay deletes all of that client's events
    /// there. [`Node::revoke_device`] calls this after revoking, and
    /// [`Node::tick`] after each daily prune, so one that failed is tried
    /// again. Returns what each request freed; nothing when this device is
    /// standalone, removed, or may not issue, or the relay is one from
    /// before pruning (`not_found`). A relay from before clearing refuses
    /// the record as `forbidden`, which is returned as an error.
    pub async fn clear_revoked_streams(&self) -> Result<Vec<(ClientId, PruneResponse)>> {
        let Some((client, account)) = self.relay()? else {
            return Ok(Vec::new());
        };
        let todo = {
            let st = self.state()?;
            let may_issue = st
                .account
                .roster
                .grants
                .grant_at(st.me(), st.account.roster.check_time(st.now()))
                .is_some_and(|grant| grant.issue);
            if st.revoked || !may_issue {
                return Ok(Vec::new());
            }
            st.streams_to_clear()?
        };
        let mut freed = Vec::new();
        if todo.is_empty() {
            return Ok(freed);
        }
        let issued_at = client.get_time().await?.now;
        for (target, stream) in todo {
            let record = {
                let st = self.state()?;
                sign_payload(
                    &st.account.identity,
                    &PrunePayload {
                        v: 1,
                        account: account.clone(),
                        client: target.clone(),
                        stream,
                        before: CLEAR_ALL,
                        issued_at,
                        issuer: Some(st.me().clone()),
                    },
                )
            };
            match client.register_prune(&account, &record).await {
                Ok(response) => {
                    self.state()?.note_cleared(&target)?;
                    freed.push((target, response));
                }
                Err(error)
                    if not_found(&error)
                        || error.relay_code() == Some(RelayErrorCode::BadRequest) =>
                {
                    return Ok(freed);
                }
                Err(error) => return Err(error.into()),
            }
        }
        Ok(freed)
    }

    /// After a send the relay refused for quota: sends the watermark now
    /// rather than at the next daily prune, at most once an hour. It covers
    /// only what this device has already deleted itself, as the daily one
    /// does, so sending it early is safe. Returns whether it sent one.
    pub(crate) async fn prune_after_quota_refusal(&self, error: &NodeError) -> bool {
        let refused_for_quota = matches!(
            error,
            NodeError::Sync(error) if error.relay_code() == Some(RelayErrorCode::QuotaExceeded)
        );
        if !refused_for_quota {
            return false;
        }
        let due = self.state().is_ok_and(|st| {
            st.store
                .kv_get_json::<TimeMs>(PRUNE_SENT_KEY)
                .ok()
                .flatten()
                .is_none_or(|sent| st.now().since(sent) >= QUOTA_PRUNE_EVERY_MS)
        });
        due && self.send_prune_watermark().await.is_ok()
    }
}

#[cfg(test)]
#[path = "retention_tests.rs"]
mod tests;
