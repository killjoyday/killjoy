//! Ways through a block: something the person does that opens a block for
//! a while (`docs/node.md`, "Ways through").
//!
//! A way through is chosen when the rule is made and lives in the rule's
//! `unless`: [`exit_of`] builds that exit and [`way_of`] reads it back. Each
//! use is a `core/attestation` the exit counts, which the engine counts only
//! from a device of the rule's subject, so a cap holds on every device and
//! no app or agent can use one. [`Reader::way_state`] works out where one
//! stands for a person to read; the device node checks uses against it
//! before recording them.
//!
//! The rule model counts only use of a rule's own target, so earned time is
//! judged by the node when it is claimed, from the derived usage every
//! screen shows, and the rule counts the claims.

use std::collections::BTreeMap;

use killjoy_api::{RelayWait, WayCap, WayHow, WayPer, WayState, WayThrough};
use killjoy_model::{
    Aggregate, Approver, Attestation, ClientId, ClientKind, Cmp, Condition, CoreEvent, Exit,
    ReceiptKind, Rule, RuleId, Scope, Source, TimeMs, Window, MAX_UNLOCK_NOTE_CHARS, UNLOCK_ANSWER,
};

use crate::history::Query;
use crate::view::Reader;
use crate::ViewError;

const ATTESTATION: &str = "core/attestation";

pub use killjoy_model::{earn_detail, WAY_TRIGGER_MS as TRIGGER_MS};
/// How long a waited-for ask stays good once its wait is over. A phone that
/// was asleep through the end of the wait opens the rule when it wakes, if
/// that is within this long.
pub const ASK_GOOD_FOR_MS: u64 = 3_600_000;

/// The cap a way through is held to. Earned time is used once a day
/// whatever the way says; any other has the cap it was given, if any.
pub fn cap_of(way: &WayThrough) -> Option<WayCap> {
    match way.how {
        WayHow::Earn { .. } => Some(WayCap {
            count: 1,
            per: WayPer::Day,
        }),
        _ => way.cap,
    }
}

/// What a claim of earned time says earned it ([`earn_detail`]), read
/// back.
#[derive(serde::Deserialize)]
struct EarnSpec {
    minutes: u32,
    apps: Vec<String>,
    categories: Vec<String>,
}

/// The attestation that records a use of `way` on `rule`: its kind, subject
/// and detail. `None` for [`WayHow::Approval`], which uses `core/unlock_request`
/// and `core/unlock_answer` rather than an attestation. The node adds the day
/// to a claim of earned time ([`Attestation::day`]) when it records one.
pub fn use_of(way: &WayThrough, rule: &RuleId) -> Option<Attestation> {
    let (kind, subject, detail) = match &way.how {
        WayHow::Ask { .. } => (Attestation::PASS, rule.to_string(), None),
        WayHow::Tag { id } => (Attestation::SCAN, id.clone(), None),
        WayHow::Earn {
            apps,
            categories,
            minutes,
        } => (
            Attestation::EARNED,
            rule.to_string(),
            Some(earn_detail(apps, categories, *minutes)),
        ),
        WayHow::Approval { .. } => return None,
    };
    Some(Attestation {
        kind: kind.to_owned(),
        subject: Some(subject),
        value: None,
        detail,
        day: None,
    })
}

fn attested(kind: &str, subject: &str, from: Option<&ClientId>) -> Source {
    Source::Events {
        kind: ATTESTATION.into(),
        from: from.cloned(),
        from_person: None,
        field: None,
        matching: BTreeMap::from([
            ("kind".into(), kind.to_owned()),
            ("subject".into(), subject.to_owned()),
        ]),
    }
}

fn happened(source: &Source, within_ms: u64) -> Condition {
    Condition::Aggregate(Aggregate {
        source: source.clone(),
        target: None,
        window: Window::RollingMs(within_ms),
        scope: Scope::Local,
        cmp: Cmp::AtLeast,
        value: 1.0,
    })
}

/// Builds the exit a way through on `rule` stands for. `scanner` is the
/// device whose scans count for a tag: the one that makes the rule. The
/// error says, in a person's words, what is wrong with the way through.
pub fn exit_of(
    way: &WayThrough,
    rule: &RuleId,
    scanner: Option<&ClientId>,
) -> Result<Exit, String> {
    if way.opens_minutes == 0 {
        return Err("Say how long it opens for.".into());
    }
    if way.cap.is_some_and(|cap| cap.count == 0) {
        return Err("A cap of none would mean it never opens.".into());
    }
    let (mut parts, uses) = match &way.how {
        WayHow::Ask { wait_minutes: 0 } => {
            if way.cap.is_none() {
                return Err(
                    "With no wait and no cap, asking would open it every time. Add one.".into(),
                );
            }
            let asks = attested(Attestation::PASS, rule.as_str(), None);
            (vec![happened(&asks, TRIGGER_MS)], asks)
        }
        WayHow::Ask { wait_minutes } => {
            let wait = u64::from(*wait_minutes) * 60_000;
            let asks = attested(Attestation::PASS, rule.as_str(), None);
            let waited = vec![
                happened(&asks, wait + ASK_GOOD_FOR_MS),
                Condition::Not(Box::new(happened(&asks, wait))),
            ];
            (waited, asks)
        }
        WayHow::Tag { id } => {
            if id.is_empty() {
                return Err("Scan the tag first.".into());
            }
            let Some(scanner) = scanner else {
                return Err("A tag is scanned by one device.".into());
            };
            let scans = attested(Attestation::SCAN, id, Some(scanner));
            (vec![happened(&scans, TRIGGER_MS)], scans)
        }
        WayHow::Earn {
            apps,
            categories,
            minutes,
        } => {
            if *minutes == 0 {
                return Err("Say how much use earns it.".into());
            }
            if way.cap.is_some() {
                return Err("Earned time opens once a day and takes no other cap.".into());
            }
            if apps.is_empty() && categories.is_empty() {
                return Err("Choose what earns it.".into());
            }
            // Built in the model, since the engine reads earned time an
            // earlier Android build wrote into this form too.
            return Ok(killjoy_model::earned_exit(
                rule,
                apps,
                categories,
                *minutes,
                u64::from(way.opens_minutes) * 60_000,
            ));
        }
        WayHow::Approval {
            approver,
            condition,
        } => {
            let condition = condition.as_deref().and_then(|s| {
                let t = s.trim();
                (!t.is_empty()).then(|| t.to_owned())
            });
            if condition
                .as_deref()
                .is_some_and(|c| c.chars().count() > MAX_UNLOCK_NOTE_CHARS)
            {
                return Err(format!(
                    "Condition must be at most {MAX_UNLOCK_NOTE_CHARS} characters."
                ));
            }
            let cap = way.cap.map(|c| {
                (
                    c.count,
                    match c.per {
                        WayPer::Day => Window::Day,
                        WayPer::Week => Window::Week,
                    },
                )
            });
            return Ok(killjoy_model::approval_exit(
                rule,
                approver,
                u64::from(way.opens_minutes) * 60_000,
                cap,
                condition,
            ));
        }
    };
    if let Some(cap) = cap_of(way) {
        parts.push(Condition::Aggregate(Aggregate {
            source: uses,
            target: None,
            window: match cap.per {
                WayPer::Day => Window::Day,
                WayPer::Week => Window::Week,
            },
            scope: Scope::Local,
            // The use that opens it is counted too, so the last one allowed
            // brings the count to `count`.
            cmp: Cmp::Under,
            value: f64::from(cap.count) + 1.0,
        }));
    }
    Ok(Exit {
        when: match parts.len() {
            1 => parts.remove(0),
            _ => Condition::All(parts),
        },
        grants_ms: Some(u64::from(way.opens_minutes) * 60_000),
        label: None,
        url: None,
    })
}

/// The way through a rule's exit stands for, if [`exit_of`] built it. Any
/// other exit is `None`, so a rule from another build is never shown as
/// something looser than it is: the engine evaluates the rule, not this.
pub fn way_of(rule: &Rule) -> Option<WayThrough> {
    read_exit(rule.unless.as_ref()?, &rule.id)
}

fn read_exit(exit: &Exit, rule: &RuleId) -> Option<WayThrough> {
    if exit.grants_ms.is_none() {
        return read_approval_exit(exit, rule);
    }
    let opens_minutes = u32::try_from(exit.grants_ms? / 60_000).ok()?;
    let parts: Vec<&Condition> = match &exit.when {
        Condition::All(parts) => parts.iter().collect(),
        other => vec![other],
    };
    let mut how = None;
    let mut scanner = None;
    let mut wait_minutes = 0;
    let mut cap = None;
    for part in parts {
        match part {
            Condition::Not(inner) => {
                if let Condition::Aggregate(Aggregate {
                    window: Window::RollingMs(wait),
                    ..
                }) = &**inner
                {
                    wait_minutes = u32::try_from(wait / 60_000).ok()?;
                }
            }
            Condition::Aggregate(Aggregate {
                window, cmp, value, ..
            }) if *cmp == Cmp::Under => {
                cap = Some(WayCap {
                    // Whole numbers; `as` saturates on anything else.
                    count: (value - 1.0).round() as u32,
                    per: match window {
                        Window::Week => WayPer::Week,
                        _ => WayPer::Day,
                    },
                });
            }
            Condition::Aggregate(Aggregate {
                source:
                    Source::Events {
                        kind,
                        from,
                        matching,
                        ..
                    },
                ..
            }) if kind == ATTESTATION => {
                let subject = matching.get("subject")?;
                match matching.get("kind").map(String::as_str) {
                    Some(Attestation::PASS) => {
                        how.get_or_insert(WayHow::Ask { wait_minutes: 0 });
                    }
                    Some(Attestation::EARNED) => {
                        let spec: EarnSpec = serde_json::from_str(matching.get("detail")?).ok()?;
                        how = Some(WayHow::Earn {
                            apps: spec.apps,
                            categories: spec.categories,
                            minutes: spec.minutes,
                        });
                    }
                    Some(Attestation::SCAN) => {
                        how = Some(WayHow::Tag {
                            id: subject.clone(),
                        });
                        scanner = from.clone();
                    }
                    _ => return None,
                }
            }
            _ => return None,
        }
    }
    let how = match how? {
        WayHow::Ask { .. } => WayHow::Ask { wait_minutes },
        other => other,
    };
    // Earned time's once a day is part of what it is, not a cap of its own.
    if matches!(how, WayHow::Earn { .. }) {
        cap = None;
    }
    let way = WayThrough {
        how,
        opens_minutes,
        cap,
    };
    // The parts were read loosely. Building the exit again and comparing
    // makes sure the way says everything the exit does.
    (exit_of(&way, rule, scanner.as_ref()).ok().as_ref() == Some(exit)).then_some(way)
}

fn read_approval_exit(exit: &Exit, rule: &RuleId) -> Option<WayThrough> {
    if exit.grants_ms.is_some() || exit.url.is_some() {
        return None;
    }
    let parts: Vec<&Condition> = match &exit.when {
        Condition::All(parts) => parts.iter().collect(),
        other => vec![other],
    };
    let mut approver = None;
    let mut opens_minutes = None;
    let mut cap = None;
    for part in parts {
        let Condition::Aggregate(Aggregate {
            source:
                Source::Events {
                    kind,
                    from,
                    from_person,
                    field: None,
                    matching,
                },
            target: None,
            window,
            scope: Scope::Local,
            cmp,
            value,
        }) = part
        else {
            return None;
        };
        if kind != UNLOCK_ANSWER {
            return None;
        }
        if matching.get("rule").map(String::as_str) != Some(rule.as_str())
            || matching.get("decision").map(String::as_str) != Some("grant")
            || matching.len() != 2
        {
            return None;
        }
        let part_approver = match (from, from_person) {
            (Some(client), None) => Approver::Client {
                client: client.clone(),
            },
            (None, Some(person)) => Approver::Person {
                person: person.clone(),
            },
            _ => return None,
        };
        if let Some(existing) = &approver {
            if existing != &part_approver {
                return None;
            }
        } else {
            approver = Some(part_approver);
        }
        match (window, cmp) {
            (Window::RollingMs(ms), Cmp::AtLeast) if *ms > 0 && *ms % 60_000 == 0 => {
                opens_minutes = Some(u32::try_from(*ms / 60_000).ok()?);
            }
            (Window::Day, Cmp::Under) => {
                cap = Some(WayCap {
                    count: (value - 1.0).round() as u32,
                    per: WayPer::Day,
                });
            }
            (Window::Week, Cmp::Under) => {
                cap = Some(WayCap {
                    count: (value - 1.0).round() as u32,
                    per: WayPer::Week,
                });
            }
            _ => return None,
        }
    }
    let way = WayThrough {
        how: WayHow::Approval {
            approver: approver?,
            condition: exit.label.clone(),
        },
        opens_minutes: opens_minutes?,
        cap,
    };
    (exit_of(&way, rule, None).ok().as_ref() == Some(exit)).then_some(way)
}

/// The device whose scans open a rule with a tag: the one named in its exit.
pub fn scanner_of(rule: &Rule) -> Option<ClientId> {
    let parts = match &rule.unless.as_ref()?.when {
        Condition::All(parts) => parts.iter().collect(),
        other => vec![other],
    };
    parts.into_iter().find_map(|part| match part {
        Condition::Aggregate(Aggregate {
            source: Source::Events { from, .. },
            ..
        }) => from.clone(),
        _ => None,
    })
}

/// From the relay's stamps on a rule's uses and on the receipts that record
/// it opening, each `None` while unsent: when a waiting ask opens the rule,
/// and what, if anything, waits on the relay. `wait_ms` is the ask's wait
/// (0 for anything else) and `good_for_ms` how long a waited ask stays good
/// once the wait is over.
fn ask_progress(
    uses: &[Option<TimeMs>],
    receipts: &[Option<TimeMs>],
    wait_ms: i64,
    good_for_ms: i64,
    now: TimeMs,
) -> (Option<TimeMs>, Option<RelayWait>) {
    // The wait runs from the relay's stamp, so until it has one it hasn't begun.
    if wait_ms > 0 && uses.iter().any(Option::is_none) {
        return (None, Some(RelayWait::Ask));
    }
    // The node recorded the rule opening and the relay hasn't taken it yet.
    if receipts.iter().any(Option::is_none) {
        return (None, Some(RelayWait::Use));
    }
    if wait_ms > 0 {
        if let Some(asked) = uses.iter().flatten().max() {
            let opens = asked.plus(wait_ms);
            if now < opens {
                return (Some(opens), None);
            }
            // The wait is over and nothing has opened the rule since: the
            // node records that at its next evaluation, and the relay must
            // take it.
            let opened = receipts.iter().flatten().any(|at| *at >= opens);
            if now < opens.plus(good_for_ms) && !opened {
                return (None, Some(RelayWait::Use));
            }
        }
    }
    (None, None)
}

impl Reader<'_> {
    /// Where `rule`'s way through stands at `now`: how much of its cap is
    /// used, whether an ask is waiting, and how much this device has earned.
    /// Uses count as the engine counts them: only a device of the rule's
    /// subject's, placed by the relay's `received`, and now for this
    /// device's unsent ones.
    pub fn way_state(
        &self,
        rule: &Rule,
        way: WayThrough,
        now: TimeMs,
    ) -> Result<WayState, ViewError> {
        if matches!(way.how, WayHow::Approval { .. }) {
            return self.approval_way_state(rule, way, now);
        }
        let mut state = WayState {
            way,
            used: None,
            opens_at: None,
            earned_seconds: None,
            waiting_for_relay: None,
            arrived_late: false,
            open_request: None,
            last_answer: None,
            approver_valid: None,
            retry_after: None,
        };
        let wait_ms = match state.way.how {
            WayHow::Ask { wait_minutes } => i64::from(wait_minutes) * TimeMs::MINUTE,
            _ => 0,
        };
        if let WayHow::Earn {
            apps, categories, ..
        } = &state.way.how
        {
            state.earned_seconds = self.earned_today(rule, apps, categories, now)?;
        }

        let cap_start = cap_of(&state.way).map(|cap| {
            match cap.per {
                WayPer::Day => killjoy_engine::day_start(&rule.time, self.zone, now),
                WayPer::Week => killjoy_engine::week_start(&rule.time, self.zone, now),
            }
            .unwrap_or(now.minus(TimeMs::DAY))
        });
        let good_for = i64::try_from(ASK_GOOD_FOR_MS).unwrap_or(TimeMs::HOUR);
        // The query goes by the time an event states; the count goes by
        // when the relay took it, which can be a little later.
        let earliest = cap_start
            .unwrap_or(now)
            .min(now.minus(wait_ms).minus(good_for))
            .minus(TimeMs::DAY);
        let Some(wanted) = use_of(&state.way, &rule.id) else {
            return Ok(state);
        };
        let scanner = scanner_of(rule);
        // Each use's stamp, and whether it counts: a claim that names its
        // day counts only if it reached the relay within that day.
        let all_uses: Vec<(Option<TimeMs>, bool)> = self
            .history
            .query(&Query::new().kind(ATTESTATION).from(earliest))?
            .into_iter()
            .filter(|e| {
                self.is_own_act(e, &rule.subject)
                    && scanner.as_ref().is_none_or(|s| *s == e.sender)
                    && (e.received.is_some() || e.sender == *self.me())
            })
            .filter_map(|e| match CoreEvent::from_body(&e.body) {
                Ok(Some(CoreEvent::Attestation(a)))
                    if a.kind == wanted.kind
                        && a.subject == wanted.subject
                        && (wanted.detail.is_none() || a.detail == wanted.detail) =>
                {
                    let at = e.received.unwrap_or(now);
                    let counts = a.day.is_none_or(|day| {
                        killjoy_engine::on_its_day(&rule.time, self.zone, day, at).unwrap_or(false)
                    });
                    Some((e.received, counts))
                }
                _ => None,
            })
            .collect();
        let uses: Vec<Option<TimeMs>> = all_uses
            .iter()
            .filter(|(_, counts)| *counts)
            .map(|(received, _)| *received)
            .collect();
        state.arrived_late = cap_start.is_some_and(|start| {
            all_uses
                .iter()
                .any(|(received, counts)| !counts && received.unwrap_or(now) >= start)
        });
        // The receipts that record the rule opening, which lift it only
        // once the relay has taken them (`docs/engine.md`, "Exits").
        let receipts: Vec<Option<TimeMs>> = self
            .history
            .query(&Query::new().kind("core/receipt").from(earliest))?
            .into_iter()
            .filter(|e| {
                matches!(CoreEvent::from_body(&e.body),
                    Ok(Some(CoreEvent::Receipt(r)))
                        if r.kind == ReceiptKind::ExitUsed && r.rule.as_ref() == Some(&rule.id))
                    && (e.received.is_some() || e.sender == *self.me())
            })
            .map(|e| e.received)
            .collect();
        if let Some(start) = cap_start {
            // A use the relay hasn't taken yet counts as happening now.
            let used = uses.iter().filter(|at| at.unwrap_or(now) >= start).count();
            state.used = Some(u32::try_from(used).unwrap_or(u32::MAX));
        }
        (state.opens_at, state.waiting_for_relay) =
            ask_progress(&uses, &receipts, wait_ms, good_for, now);
        Ok(state)
    }

    /// Seconds of the most-used of `apps` and `categories` on this device in
    /// `rule`'s day so far, from the derived usage the day's figures show.
    /// Categories are paths: `education` takes in `education/languages`.
    /// They are the catalogue's, without the account's mappings.
    /// `None` when this client isn't a device of the rule's subject, since
    /// only such a device can claim earned time.
    fn earned_today(
        &self,
        rule: &Rule,
        apps: &[String],
        categories: &[String],
        now: TimeMs,
    ) -> Result<Option<u32>, ViewError> {
        let me = self.me();
        let mine = self
            .facts
            .clients
            .get(me)
            .is_some_and(|c| c.kind == ClientKind::Device && c.person == rule.subject);
        if !mine {
            return Ok(None);
        }
        let start =
            killjoy_engine::day_start(&rule.time, self.zone, now).unwrap_or(now.minus(TimeMs::DAY));
        let used: Vec<_> = self
            .used_in(start, now, false)?
            .into_iter()
            .filter(|u| u.device == *me)
            .collect();
        let in_category = |category: &str, wanted: &str| {
            category == wanted
                || category
                    .strip_prefix(wanted)
                    .is_some_and(|rest| rest.starts_with('/'))
        };
        let seconds = |counts: &dyn Fn(&killjoy_model::Usage) -> bool| -> u64 {
            used.iter()
                .filter(|u| u.counts_for(counts))
                .map(|u| u64::from(u.usage.seconds))
                .sum()
        };
        let furthest = apps
            .iter()
            .map(|app| seconds(&|u| u.app.as_deref() == Some(app.as_str())))
            // By the catalogue's own category, not the one the account's
            // mappings give: for blocks a mapping that adds to a category
            // counts at once, being the stricter side, but here it would
            // earn time with use from before it was made (third review,
            // finding 4).
            .chain(categories.iter().map(|wanted| {
                seconds(&|u| {
                    self.labeler
                        .own(u.app.as_deref(), u.domain.as_deref())
                        .category
                        .is_some_and(|c| in_category(&c, wanted))
                })
            }))
            .max()
            .unwrap_or(0);
        Ok(Some(u32::try_from(furthest).unwrap_or(u32::MAX)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule_id() -> RuleId {
        RuleId::new_unchecked("r_abcdefghijklmnopqrstuvwxyz")
    }

    fn device() -> ClientId {
        ClientId::new_unchecked("c_abcdefghijklmnopqrstuvwxyz")
    }

    fn ways() -> Vec<WayThrough> {
        vec![
            WayThrough {
                how: WayHow::Ask { wait_minutes: 0 },
                opens_minutes: 15,
                cap: Some(WayCap {
                    count: 3,
                    per: WayPer::Week,
                }),
            },
            WayThrough {
                how: WayHow::Ask { wait_minutes: 20 },
                opens_minutes: 10,
                cap: None,
            },
            WayThrough {
                how: WayHow::Ask { wait_minutes: 5 },
                opens_minutes: 10,
                cap: Some(WayCap {
                    count: 2,
                    per: WayPer::Day,
                }),
            },
            WayThrough {
                how: WayHow::Tag {
                    id: "04a1b2c3".into(),
                },
                opens_minutes: 30,
                cap: None,
            },
            WayThrough {
                how: WayHow::Earn {
                    apps: vec!["com.example.reader".into()],
                    categories: vec!["work".into()],
                    minutes: 30,
                },
                opens_minutes: 20,
                cap: None,
            },
        ]
    }

    #[test]
    fn every_way_through_reads_back_as_itself() {
        for way in ways() {
            let exit = exit_of(&way, &rule_id(), Some(&device())).unwrap();
            assert_eq!(read_exit(&exit, &rule_id()), Some(way));
        }
    }

    /// The exits the Android build wrote before ways through moved into
    /// the node, as JSON, in the order of [`ways`]. They read back as the
    /// same ways through and are built again byte for byte, so rules made
    /// on a phone keep reading and behaving the same.
    #[test]
    fn exits_from_before_the_move_still_read() {
        let old = [
            r#"{"when":{"all":[{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":{"rolling_ms":60000},"scope":"local","cmp":"at_least","value":1.0}},{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":"week","scope":"local","cmp":"under","value":4.0}}]},"grants_ms":900000}"#,
            r#"{"when":{"all":[{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":{"rolling_ms":4800000},"scope":"local","cmp":"at_least","value":1.0}},{"not":{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":{"rolling_ms":1200000},"scope":"local","cmp":"at_least","value":1.0}}}]},"grants_ms":600000}"#,
            r#"{"when":{"all":[{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":{"rolling_ms":3900000},"scope":"local","cmp":"at_least","value":1.0}},{"not":{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":{"rolling_ms":300000},"scope":"local","cmp":"at_least","value":1.0}}},{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":"day","scope":"local","cmp":"under","value":3.0}}]},"grants_ms":600000}"#,
            r#"{"when":{"aggregate":{"source":{"events":{"type":"core/attestation","from":"c_abcdefghijklmnopqrstuvwxyz","matching":{"kind":"scan","subject":"04a1b2c3"}}},"window":{"rolling_ms":60000},"scope":"local","cmp":"at_least","value":1.0}},"grants_ms":1800000}"#,
            r#"{"when":{"all":[{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"detail":"{\"minutes\":30,\"apps\":[\"com.example.reader\"],\"categories\":[\"work\"]}","kind":"earned","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":{"rolling_ms":60000},"scope":"local","cmp":"at_least","value":1.0}},{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"detail":"{\"minutes\":30,\"apps\":[\"com.example.reader\"],\"categories\":[\"work\"]}","kind":"earned","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":"day","scope":"local","cmp":"under","value":2.0}}]},"grants_ms":1200000}"#,
        ];
        for (json, way) in old.into_iter().zip(ways()) {
            let exit: Exit = serde_json::from_str(json).unwrap();
            assert_eq!(read_exit(&exit, &rule_id()), Some(way.clone()));
            let built = exit_of(&way, &rule_id(), Some(&device())).unwrap();
            assert_eq!(serde_json::to_string(&built).unwrap(), json);
        }
    }

    #[test]
    fn a_way_through_has_to_cost_something() {
        let button = WayThrough {
            how: WayHow::Ask { wait_minutes: 0 },
            opens_minutes: 15,
            cap: None,
        };
        assert!(exit_of(&button, &rule_id(), None).is_err());
        let tag = ways().remove(3);
        assert!(
            exit_of(&tag, &rule_id(), None).is_err(),
            "a tag needs its scanner"
        );
    }

    #[test]
    fn approval_way_through_reads_back_for_client_and_person() {
        let client_way = WayThrough {
            how: WayHow::Approval {
                approver: Approver::Client { client: device() },
                condition: Some("Show two finished paragraphs".into()),
            },
            opens_minutes: 30,
            cap: Some(WayCap {
                count: 2,
                per: WayPer::Day,
            }),
        };
        let exit = exit_of(&client_way, &rule_id(), None).unwrap();
        assert_eq!(exit.grants_ms, None);
        assert_eq!(read_exit(&exit, &rule_id()), Some(client_way));

        let person_way = WayThrough {
            how: WayHow::Approval {
                approver: Approver::Person {
                    person: killjoy_model::PersonId::new_unchecked("p_bbbbbbbbbbbbbbbbbbbbbbbbbb"),
                },
                condition: None,
            },
            opens_minutes: 15,
            cap: None,
        };
        let exit = exit_of(&person_way, &rule_id(), None).unwrap();
        assert_eq!(read_exit(&exit, &rule_id()), Some(person_way));
    }

    #[test]
    fn an_exit_it_did_not_build_is_no_way_through() {
        let exit = Exit {
            when: Condition::Always,
            grants_ms: None,
            label: None,
            url: None,
        };
        assert_eq!(read_exit(&exit, &rule_id()), None);
    }

    const MINUTE: i64 = 60_000;
    const WAIT: i64 = 30 * MINUTE;
    const GOOD: i64 = 60 * MINUTE;
    const ASKED: TimeMs = TimeMs(1_000 * MINUTE);

    #[test]
    fn an_ask_waits_from_the_relays_stamp() {
        assert_eq!(
            ask_progress(&[None], &[], WAIT, GOOD, ASKED),
            (None, Some(RelayWait::Ask))
        );
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[], WAIT, GOOD, ASKED.plus(MINUTE)),
            (Some(ASKED.plus(WAIT)), None)
        );
    }

    #[test]
    fn a_wait_that_is_over_opens_once_the_relay_takes_the_opening() {
        let due = ASKED.plus(WAIT + MINUTE);
        // The node hasn't recorded the opening yet, or has and can't send it.
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[], WAIT, GOOD, due),
            (None, Some(RelayWait::Use))
        );
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[None], WAIT, GOOD, due),
            (None, Some(RelayWait::Use))
        );
        // Once the relay has it the rule is open, and later shut again with
        // nothing waiting: the ask has been used.
        let opened = ASKED.plus(WAIT + 2 * MINUTE);
        assert_eq!(
            ask_progress(
                &[Some(ASKED)],
                &[Some(opened)],
                WAIT,
                GOOD,
                opened.plus(MINUTE)
            ),
            (None, None)
        );
        // An ask that went unanswered past its time is gone.
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[], WAIT, GOOD, ASKED.plus(WAIT + GOOD)),
            (None, None)
        );
        // An opening from an earlier ask doesn't count for this one.
        assert_eq!(
            ask_progress(
                &[Some(ASKED)],
                &[Some(ASKED.minus(MINUTE))],
                WAIT,
                GOOD,
                due
            ),
            (None, Some(RelayWait::Use))
        );
    }

    #[test]
    fn a_pass_waits_only_for_its_opening() {
        assert_eq!(ask_progress(&[None], &[], 0, GOOD, ASKED), (None, None));
        assert_eq!(
            ask_progress(&[None], &[None], 0, GOOD, ASKED),
            (None, Some(RelayWait::Use))
        );
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[Some(ASKED)], 0, GOOD, ASKED),
            (None, None)
        );
    }
}
