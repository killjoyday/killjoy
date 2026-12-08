//! What a client checks about an event it has verified and decrypted before
//! it counts it, beyond the signature and the sender's grant: whether a
//! `rules` event is within the sender's rights, and whether this client holds
//! every `rules` event another device says it sent (`docs/protocol.md`,
//! "Rules log").

use killjoy_crypto::{holds_rules_log, Logged};
use killjoy_model::{
    Body, ClientId, ClientKind, CoreEvent, EventId, GrantPayload, MappingOp, RuleKind, RulesLog,
    StreamClass, TimeMs, MODEL_VERSION, RULES_LOG_TYPES,
};
use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::history::{History, Query};
use crate::roster::Roster;
use crate::ViewError;

/// A `rules` event a client verified and decrypted but refused, because its
/// sender had no right to it or it was malformed. It is not missing, so it
/// still counts towards its sender's rules log: otherwise one bad event from
/// a device would block everything on every device for good.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RefusedRule {
    pub sender: ClientId,
    pub seq: u64,
    pub id: EventId,
    pub received: TimeMs,
}

/// The events `sender` sent to the `rules` stream that a rules log counts,
/// as this client holds them, in the order of their `seq`: those stored and
/// those read and refused.
pub fn rules_sent_by(
    history: &dyn History,
    roster: &Roster,
    refused: &[RefusedRule],
    sender: &ClientId,
) -> Result<Vec<Logged>, ViewError> {
    let stored = history.query(
        &Query::new()
            .kinds(RULES_LOG_TYPES)
            .sender(sender.clone())
            .stream(roster.stream(StreamClass::Rules, None)),
    )?;
    let mut held: Vec<(u64, Logged)> = stored
        .into_iter()
        .filter_map(|e| Some((e.seq?, (e.id, e.received?))))
        .chain(
            refused
                .iter()
                .filter(|r| &r.sender == sender)
                .map(|r| (r.seq, (r.id.clone(), r.received))),
        )
        .collect();
    held.sort_by_key(|(seq, _)| *seq);
    held.dedup_by_key(|(seq, _)| *seq);
    Ok(held.into_iter().map(|(_, logged)| logged).collect())
}

/// The rules log in `device`'s latest heartbeat, if it carries one.
pub fn latest_rules_log(
    history: &dyn History,
    roster: &Roster,
    device: &ClientId,
) -> Result<Option<RulesLog>, ViewError> {
    let beats = history.query(
        &Query::new()
            .kind("core/heartbeat")
            .sender(device.clone())
            .stream(roster.stream(StreamClass::State, None)),
    )?;
    let latest = beats
        .into_iter()
        .filter(|e| e.received.is_some())
        .max_by_key(|e| (e.received, e.seq));
    Ok(latest.and_then(|e| match CoreEvent::from_body(&e.body) {
        Ok(Some(CoreEvent::Heartbeat(beat))) => beat.rules,
        _ => None,
    }))
}

/// Whether this client is missing `rules` events `device` says it sent: its
/// latest heartbeat counts events this client doesn't hold, or holds other
/// copies of. An error reading the history counts as missing.
pub fn is_missing_rules(
    history: &dyn History,
    roster: &Roster,
    refused: &[RefusedRule],
    device: &ClientId,
) -> bool {
    match latest_rules_log(history, roster, device) {
        Ok(None) => false,
        Ok(Some(log)) => !rules_sent_by(history, roster, refused, device)
            .is_ok_and(|held| holds_rules_log(&held, &log)),
        Err(_) => true,
    }
}

/// The `core/release` events in the `rules` stream whose prefix of the
/// released device's rules log this client holds (`Facts::releases_held`):
/// its own copies of that device's counted events, in `seq` order, number at
/// least the release's `count` and the first `count` of them hash to its
/// `hash`. A release names what its signer held, so a client that holds
/// less still waits for the rest, and one that holds more keeps it all.
pub fn releases_held(
    history: &dyn History,
    roster: &Roster,
    refused: &[RefusedRule],
) -> Result<BTreeSet<EventId>, ViewError> {
    let releases = history.query(
        &Query::new()
            .kind("core/release")
            .stream(roster.stream(StreamClass::Rules, None)),
    )?;
    let mut held = BTreeSet::new();
    let mut sent: BTreeMap<ClientId, Vec<Logged>> = BTreeMap::new();
    for event in releases {
        let Ok(Some(CoreEvent::Release(release))) = CoreEvent::from_body(&event.body) else {
            continue;
        };
        let logged = match sent.get(&release.client) {
            Some(logged) => logged,
            None => {
                let logged = rules_sent_by(history, roster, refused, &release.client)?;
                sent.entry(release.client.clone()).or_insert(logged)
            }
        };
        if holds_rules_log(logged, &release.rules) {
            held.insert(event.id);
        }
    }
    Ok(held)
}

/// Whether a mapping from `sender` changes the labels people see: an add
/// from a client that may add blocks, a removal from one that may add
/// allows, as [`check_rules_stream_capability`] lets them in, judged by the
/// sender's current grant. Capped clients' adds are shown too; the engine
/// still counts them only against rules within their cap
/// (`docs/security.md`, decision F), since what is shown never reaches rule
/// matching (`labels.rs`).
pub fn shows_mapping(facts: &killjoy_engine::Facts, sender: &ClientId, op: MappingOp) -> bool {
    let Some(client) = facts.clients.get(sender) else {
        return false;
    };
    client.kind == ClientKind::Device
        || client.rules_at(None).is_some_and(|c| match op {
            MappingOp::Add => c.add_block.is_some(),
            MappingOp::Remove => c.add_allow,
        })
}

/// Checks whether `grant` allows the sender to write `body` to the `rules`
/// stream. Events that exceed the sender's rule capability cap are refused
/// here so they are ignored and counted.
pub fn check_rules_stream_capability(
    grant: &GrantPayload,
    body: &Body,
) -> std::result::Result<(), &'static str> {
    let caps = grant.rules.as_ref();
    match body.kind.as_str() {
        "core/rule" => {
            let Some(caps) = caps else {
                return Err("sender grant has no rule capabilities");
            };
            let min_version = body
                .data
                .get("min_version")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1);
            if min_version > u64::from(MODEL_VERSION) {
                if body.data.get("kind").and_then(serde_json::Value::as_str) == Some("allow") {
                    if !caps.add_allow {
                        return Err("sender may not add allows");
                    }
                    return Ok(());
                }
                let Some(cap) = &caps.add_block else {
                    return Err("sender may not add blocks");
                };
                if cap.max_retire_ms.is_some() {
                    return Err("capped client may not add unreadable future-version rules");
                }
                return Ok(());
            }
            let Ok(Some(CoreEvent::Rule(rule))) = CoreEvent::from_body(body) else {
                return Err("malformed core/rule");
            };
            if rule.validate().is_err() {
                return Err("invalid core/rule");
            }
            if rule.owner != grant.person {
                return Err("rule owner does not match sender's person");
            }
            match rule.kind {
                RuleKind::Block => {
                    let Some(cap) = &caps.add_block else {
                        return Err("sender may not add blocks");
                    };
                    if let Some(max) = cap.max_retire_ms {
                        if rule.retire.delay_ms > max
                            || rule.retire.not_before.is_some()
                            || rule.retire.approver.is_some()
                        {
                            return Err("block exceeds sender's retirement delay cap");
                        }
                    }
                    Ok(())
                }
                RuleKind::Allow => {
                    if !caps.add_allow {
                        return Err("sender may not add allows");
                    }
                    Ok(())
                }
            }
        }
        "core/retire" => {
            if !caps.is_some_and(|c| c.retire) {
                return Err("sender may not retire rules");
            }
            Ok(())
        }
        "core/cancel" => {
            if grant.kind != ClientKind::Device && !caps.is_some_and(|c| c.retire) {
                return Err("sender may not cancel retirements");
            }
            Ok(())
        }
        "core/mapping" => {
            // An add needs `add_block`, capped or not, and a removal
            // `add_allow`. The engine counts a capped client's add only
            // against blocks within its cap (decision F), and an add that
            // loosens something (an exception of a block on everything) only
            // as an allow.
            let Ok(Some(CoreEvent::Mapping(mapping))) = CoreEvent::from_body(body) else {
                return Err("malformed core/mapping");
            };
            if grant.kind == ClientKind::Device {
                return Ok(());
            }
            let allowed = caps.is_some_and(|c| match mapping.op {
                MappingOp::Add => c.add_block.is_some(),
                MappingOp::Remove => c.add_allow,
            });
            if !allowed {
                return Err(match mapping.op {
                    MappingOp::Add => "sender may not add blocks, so may not add to a label",
                    MappingOp::Remove => {
                        "sender may not add allows, so may not remove from a label"
                    }
                });
            }
            Ok(())
        }
        "core/place" => {
            let Ok(Some(CoreEvent::Place(place))) = CoreEvent::from_body(body) else {
                return Err("malformed core/place");
            };
            if place.validate().is_err() {
                return Err("invalid core/place");
            }
            if grant.kind == ClientKind::Device {
                return Ok(());
            }
            let allowed = caps.is_some_and(|c| match place.op {
                MappingOp::Add => c.add_block.is_some(),
                MappingOp::Remove => c.add_allow,
            });
            if !allowed {
                return Err(match place.op {
                    MappingOp::Add => "sender may not add blocks, so may not add a place zone",
                    MappingOp::Remove => {
                        "sender may not add allows, so may not remove a place zone"
                    }
                });
            }
            Ok(())
        }
        "core/unlock_request" => {
            if grant.kind != ClientKind::Device {
                return Err("only a device may request an unlock");
            }
            let Ok(Some(CoreEvent::UnlockRequest(req))) = CoreEvent::from_body(body) else {
                return Err("malformed core/unlock_request");
            };
            if req
                .note
                .as_deref()
                .is_some_and(|n| n.chars().count() > killjoy_model::MAX_UNLOCK_NOTE_CHARS)
            {
                return Err("unlock request note is too long");
            }
            Ok(())
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use killjoy_model::{
        AccountId, AddBlockCap, Label, Mapping, Matcher, PersonId, RuleCaps, GRANT_VERSION,
    };

    fn grant(kind: ClientKind, rules: Option<RuleCaps>) -> GrantPayload {
        let client = ClientId::new_unchecked("c_aaaaaaaaaaaaaaaaaaaaaaaaaa");
        GrantPayload {
            v: GRANT_VERSION,
            account: AccountId::new_unchecked("a_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            client: client.clone(),
            sign_key: String::new(),
            enc_key: String::new(),
            kind,
            person: PersonId::new_unchecked("p_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            person_key: None,
            streams: Default::default(),
            rules,
            issue: false,
            issued_at: TimeMs(0),
            expires_at: None,
            issuer: client,
        }
    }

    fn mapping(op: MappingOp) -> Body {
        CoreEvent::Mapping(Mapping {
            op,
            member: Matcher::App("dialer".into()),
            label: Label::Category("games".into()),
        })
        .to_body(TimeMs(0))
    }

    fn caps(max_retire_ms: Option<u64>, add_allow: bool) -> Option<RuleCaps> {
        Some(RuleCaps {
            add_block: Some(AddBlockCap { max_retire_ms }),
            add_allow,
            retire: false,
        })
    }

    #[test]
    fn a_capped_client_may_add_to_a_label_and_needs_add_allow_to_remove() {
        let capped = grant(ClientKind::Agent, caps(Some(86_400_000), false));
        assert!(check_rules_stream_capability(&capped, &mapping(MappingOp::Add)).is_ok());
        assert!(check_rules_stream_capability(&capped, &mapping(MappingOp::Remove)).is_err());

        let loosening = grant(
            ClientKind::App,
            Some(RuleCaps {
                add_block: None,
                add_allow: true,
                retire: false,
            }),
        );
        assert!(check_rules_stream_capability(&loosening, &mapping(MappingOp::Add)).is_err());
        assert!(check_rules_stream_capability(&loosening, &mapping(MappingOp::Remove)).is_ok());

        let none = grant(ClientKind::Agent, None);
        assert!(check_rules_stream_capability(&none, &mapping(MappingOp::Add)).is_err());

        let device = grant(ClientKind::Device, None);
        assert!(check_rules_stream_capability(&device, &mapping(MappingOp::Remove)).is_ok());

        let mut malformed = mapping(MappingOp::Add);
        malformed.data = serde_json::json!({ "op": "add" });
        assert!(check_rules_stream_capability(&device, &malformed).is_err());
    }
}
