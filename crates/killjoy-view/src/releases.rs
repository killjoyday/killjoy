//! `GET /releases`: which devices' `rules` events this client knows it is
//! missing, and the releases that give up a revoked device's missing rules
//! (`docs/protocol.md`, "Giving up a revoked device's missing rules").

use std::collections::BTreeSet;

use killjoy_api::{MissingRules, ReleaseInfo, Releases};
use killjoy_engine::{missing_rule_id, Engine, Now};
use killjoy_model::{ClientId, ClientKind, CoreEvent, PersonId, StreamClass, TimeMs};

use crate::history::Query;
use crate::view::Reader;
use crate::ViewError;

impl Reader<'_> {
    /// `GET /releases`. `pruned` are the devices this client counts as
    /// missing rules because they asked the relay to delete what they may
    /// not; `unreadable` those some of whose `rules` events it dropped for
    /// want of a key. `engine` must hold the same events as the history.
    pub fn releases(
        &self,
        engine: &Engine,
        now: &Now,
        pruned: &BTreeSet<ClientId>,
        unreadable: &BTreeSet<ClientId>,
    ) -> Result<Releases, ViewError> {
        let facts = self.facts;
        let rules_stream = self.roster.stream(StreamClass::Rules, None);
        let of_kind = |kind: &str| {
            self.history.query(
                &Query::new()
                    .kind(kind)
                    .stream(rules_stream.clone())
                    .oldest_first(),
            )
        };
        let cancels: Vec<_> = of_kind("core/cancel")?
            .into_iter()
            .filter_map(|e| match CoreEvent::from_body(&e.body) {
                Ok(Some(CoreEvent::Cancel(c))) => Some((c.retire, e.sender, e.received)),
                _ => None,
            })
            .collect();
        let me = facts.clients.get(self.me());
        let my_person = me
            .filter(|c| c.kind == ClientKind::Device)
            .map(|c| &c.person);
        let my_root = me.is_some_and(|c| c.root);
        let person_of = |client: &ClientId| facts.clients.get(client).map(|c| c.person.clone());

        let mut releases = Vec::new();
        for event in of_kind("core/release")? {
            let Ok(Some(CoreEvent::Release(release))) = CoreEvent::from_body(&event.body) else {
                continue;
            };
            let at = event
                .received
                .map(|received| received.plus(facts.release_delay_ms));
            let signer = person_of(&event.sender);
            let counts = facts
                .release_signer(&event.id, &event.sender, event.received, &release)
                .is_some();
            let cancelled = signer.as_ref().is_some_and(|signer| {
                cancels.iter().any(|(target, sender, received)| {
                    target == &event.id
                        && facts.cancels_release(sender, *received, signer, &release.client)
                        && match (received, at) {
                            (Some(received), Some(at)) => *received < at,
                            (None, at) => at.is_none_or(|at| now.time < at),
                            (Some(_), None) => true,
                        }
                })
            });
            let pending = at.is_none_or(|at| now.time < at);
            let may_cancel = |person: &PersonId| {
                Some(person) == signer.as_ref()
                    || my_root
                    || Some(person) == person_of(&release.client).as_ref()
            };
            releases.push(ReleaseInfo {
                device_name: self.roster.name(&release.client),
                by_name: self.roster.name(&event.sender),
                by: event.sender.clone(),
                requested: event.received,
                at,
                counts_here: counts,
                cancelled,
                can_cancel: pending && !cancelled && my_person.is_some_and(may_cancel),
                device: release.client,
                event: event.id,
            });
        }

        let states = engine.rules(facts, now);
        let missing = facts
            .rules_missing
            .iter()
            .map(|device| {
                let rule = missing_rule_id(device);
                let blocking = states
                    .iter()
                    .find(|s| s.rule.id == rule)
                    .is_some_and(|s| s.in_force);
                let released_at: Option<TimeMs> = releases
                    .iter()
                    .filter(|r| &r.device == device && r.counts_here && !r.cancelled)
                    .filter_map(|r| r.at)
                    .min();
                let client = facts.clients.get(device);
                MissingRules {
                    device: device.clone(),
                    name: self.roster.name(device),
                    person: client
                        .map(|c| c.person.clone())
                        .unwrap_or_else(|| PersonId::new_unchecked(String::new())),
                    revoked: client.is_some_and(|c| c.revoked.is_some()),
                    pruned: pruned.contains(device),
                    unreadable: unreadable.contains(device),
                    blocking,
                    released_at,
                }
            })
            .collect();
        Ok(Releases { missing, releases })
    }
}
