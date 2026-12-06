//! Rules as an app's rule editor sees them.
//!
//! A [`RuleDraft`] is the subset of the rule model an editor screen can show
//! as a handful of choices: what it covers, a limit, hours, a one-off end,
//! what happens, a way through, and what removing it takes.
//! [`rule_from_draft`] builds the real [`Rule`]; [`draft_from_rule`] reads one
//! back, and says when the rule holds something a draft can't express.

use std::collections::BTreeMap;

use mast_model::{
    Action, Aggregate, ClientId, Cmp, Condition, Exit, Matcher, PersonId, RetireTerms, Rule,
    RuleId, RuleKind, RuleTime, Schedule, Scope, Silence, Source, Target, TimeMs, Window, Zone,
    MODEL_VERSION,
};

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct RuleDraft {
    pub name: String,
    /// An allow rather than a block.
    pub allow: bool,
    /// Package names.
    pub apps: Vec<String>,
    /// Category names from the catalogue, such as `social`.
    pub categories: Vec<String>,
    /// The rule covers everything except `apps` and `categories`.
    pub everything_except: bool,
    pub limit: Option<Limit>,
    /// A limit per day, week or hour counts this device alone, where it
    /// would otherwise add up every device on the account.
    pub limit_here_only: bool,
    /// The hours the rule holds in: it is in force during any of them.
    /// Empty when the rule doesn't go by the clock.
    pub schedules: Vec<DraftSchedule>,
    /// A one-off rule: in force from when it is added until this time, and
    /// not removable before then.
    pub until: Option<i64>,
    pub action: DraftAction,
    /// How long after asking the rule keeps applying.
    pub retire_delay_ms: u64,
    /// The rule can't be removed before this time, however long the delay.
    pub keep_until: Option<i64>,
    /// The minute of the day at which the rule's day starts again.
    pub day_starts: u16,
    /// A way through a block that the rule itself allows.
    pub exit: Option<DraftExit>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Limit {
    /// More than `minutes` of use in the window.
    Time { minutes: u32, per: Per },
    /// More than `count` opens in the window.
    Opens { count: u32, per: Per },
    /// More than `count` unlocks, in the window, of the device that made
    /// the rule.
    Unlocks { count: u32, per: Per },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Per {
    Day,
    Week,
    Hour,
    /// The last `minutes` minutes.
    Rolling {
        minutes: u32,
    },
    /// Since the device was last unlocked.
    Sitting,
}

/// Minutes of the day on ISO weekdays (1 is Monday; empty means every day).
/// An end that isn't after the start runs past midnight.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftSchedule {
    pub days: Vec<u8>,
    pub start: u16,
    pub end: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum DraftAction {
    Block {
        close: bool,
    },
    /// A pause before the app opens.
    Wait {
        seconds: u32,
    },
    /// Ask why before the app opens.
    Intent,
    /// Say that the rule is in force, and stop nothing.
    Inform,
    /// Lock the whole device apart from `allow` (package names).
    LockOut {
        allow: Vec<String>,
        screen_off: bool,
    },
    /// An action this editor doesn't offer, by its name in the model.
    Other {
        name: String,
    },
}

/// A way through a block: something the person does that opens the rule for
/// a while. Each use is recorded, so it counts against `cap` on every device.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct DraftExit {
    pub how: ExitHow,
    /// How long the rule stays open each time.
    pub opens_minutes: u32,
    /// The most times it can be used in each day or week.
    pub cap: Option<ExitCap>,
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum ExitHow {
    /// Asking on the block screen. The rule opens `wait_minutes` later. An
    /// ask recorded during the wait would start the wait again, so
    /// `Device::ask_exit` refuses one. With no wait, a cap is required:
    /// otherwise asking would open the rule every time.
    Ask { wait_minutes: u32 },
    /// Scanning the NFC tag with this id on the device that made the rule.
    Tag { id: String },
    /// Using any one of `apps` or `categories` for `minutes` in the rule's
    /// day, on this device. Once that is done, asking on the block screen
    /// opens the rule, once in that day: the earned time waits until it is
    /// wanted. The core checks the use when it is asked for, from the same
    /// derived usage the day's figures show, and records a claim the rule
    /// counts.
    Earn {
        apps: Vec<String>,
        categories: Vec<String>,
        minutes: u32,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Record)]
pub struct ExitCap {
    pub count: u32,
    pub per: CapPer,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum CapPer {
    Day,
    Week,
}

/// The attestation an ask records: `kind` is this and `subject` the rule's id.
pub const PASS: &str = "pass";
/// The attestation a scanned tag records: `subject` is the tag's id.
pub const SCAN: &str = "scan";
/// The attestation that claims earned time: `subject` is the rule's id and
/// `detail` is [`earn_detail`], what earned it.
pub const EARNED: &str = "earned";
const ATTESTATION: &str = "core/attestation";

/// How long after an ask or a scan the exit can still fire. It fires when
/// the node next evaluates, which is at once on a phone that is awake.
const TRIGGER_MS: u64 = 60_000;
/// How long a waited-for ask stays good once its wait is over. A phone that
/// was asleep through the end of the wait opens the rule when it wakes, if
/// that is within this long.
pub const ASK_GOOD_FOR_MS: u64 = 3_600_000;

/// Builds the rule a draft describes. `now` is where a one-off rule starts,
/// and `device` is the device adding it.
pub fn rule_from_draft(
    draft: &RuleDraft,
    id: RuleId,
    person: &PersonId,
    device: &ClientId,
    now: TimeMs,
) -> Result<Rule, String> {
    let mut matchers: Vec<Matcher> = draft.apps.iter().cloned().map(Matcher::App).collect();
    matchers.extend(draft.categories.iter().cloned().map(Matcher::Category));
    let target = if draft.everything_except {
        Target::AllExcept(matchers)
    } else if matchers.is_empty() {
        return Err("Choose at least one app or category.".into());
    } else {
        Target::Any(matchers)
    };

    let mut parts = Vec::new();
    let mut hours: Vec<Condition> = draft
        .schedules
        .iter()
        .map(|schedule| {
            Condition::Schedule(Schedule {
                days: schedule.days.clone(),
                start: schedule.start,
                end: schedule.end,
            })
        })
        .collect();
    match hours.len() {
        0 => {}
        1 => parts.push(hours.remove(0)),
        _ => parts.push(Condition::Any(hours)),
    }
    if let Some(limit) = draft.limit {
        parts.push(Condition::Aggregate(aggregate(
            limit,
            draft.limit_here_only,
            device,
        )?));
    }
    let mut not_before = draft.keep_until.map(TimeMs);
    if not_before.is_some_and(|t| t <= now) {
        return Err("The earliest it can be removed has already passed.".into());
    }
    if let Some(until) = draft.until {
        parts.push(Condition::Between {
            from: now,
            to: TimeMs(until),
        });
        // A timed rule can't be ended early; that is its point.
        not_before = not_before.max(Some(TimeMs(until)));
    }
    let when = match parts.len() {
        0 => Condition::Always,
        1 => parts.remove(0),
        _ => Condition::All(parts),
    };

    let action = if draft.allow {
        Vec::new()
    } else {
        // Each action that stops something falls back to a plain block on a
        // device that can't do it.
        match &draft.action {
            DraftAction::Block { close } => vec![Action::Block { close: *close }],
            DraftAction::Wait { seconds } => vec![
                Action::Wait { seconds: *seconds },
                Action::Block { close: false },
            ],
            DraftAction::Intent => vec![Action::Intent, Action::Block { close: false }],
            DraftAction::Inform => vec![Action::Inform],
            DraftAction::LockOut { allow, screen_off } => vec![
                Action::LockOut {
                    allow: allow.iter().cloned().map(Matcher::App).collect(),
                    screen_off: *screen_off,
                },
                Action::Block { close: true },
            ],
            DraftAction::Other { name } => {
                return Err(format!("This app can't create a rule that does {name:?}."))
            }
        }
    };

    let unless = match &draft.exit {
        None => None,
        Some(_) if draft.allow => return Err("Only a block can have a way through.".into()),
        Some(_)
            if !matches!(
                draft.action,
                DraftAction::Block { .. } | DraftAction::LockOut { .. }
            ) =>
        {
            return Err("Only a block or a lock can have a way through.".into())
        }
        Some(exit) => Some(exit_from_draft(exit, &id, Some(device))?),
    };

    let rule = Rule {
        id,
        kind: if draft.allow {
            RuleKind::Allow
        } else {
            RuleKind::Block
        },
        owner: person.clone(),
        subject: person.clone(),
        name: draft.name.trim().to_owned(),
        target,
        when,
        unless,
        action,
        time: RuleTime {
            zone: Zone::default(),
            day_resets: draft.day_starts,
        },
        on_silence: Silence::default(),
        min_version: MODEL_VERSION,
        retire: if draft.allow {
            RetireTerms::default()
        } else {
            RetireTerms {
                delay_ms: draft.retire_delay_ms,
                not_before,
                ..RetireTerms::default()
            }
        },
    };
    rule.validate().map_err(|error| error.to_string())?;
    Ok(rule)
}

fn aggregate(limit: Limit, here_only: bool, device: &ClientId) -> Result<Aggregate, String> {
    let (source, value, per) = match limit {
        Limit::Time { minutes, per } => (Source::TargetSeconds, f64::from(minutes) * 60.0, per),
        Limit::Opens { count, per } => (Source::TargetOpens, f64::from(count), per),
        Limit::Unlocks { count, per } => {
            if per == Per::Sitting {
                return Err("Unlocks are counted over a day, a week or an hour.".into());
            }
            let unlocks = Source::Events {
                kind: "core/session".into(),
                from: Some(device.clone()),
                field: None,
                matching: BTreeMap::from([("kind".into(), "unlock".into())]),
            };
            (unlocks, f64::from(count), per)
        }
    };
    let counted_here = here_only || matches!(source, Source::Events { .. });
    let across = if counted_here {
        Scope::Local
    } else {
        Scope::Shared
    };
    let (window, scope) = match per {
        Per::Day => (Window::Day, across),
        Per::Week => (Window::Week, across),
        Per::Hour => (Window::Hour, across),
        Per::Rolling { minutes: 0 } => return Err("A limit needs a window longer than 0.".into()),
        Per::Rolling { minutes } => (Window::RollingMs(u64::from(minutes) * 60_000), Scope::Local),
        Per::Sitting => (Window::Session, Scope::Local),
    };
    Ok(Aggregate {
        source,
        window,
        scope,
        cmp: Cmp::Over,
        value,
    })
}

fn attested(kind: &str, subject: &str, from: Option<&ClientId>) -> Source {
    Source::Events {
        kind: ATTESTATION.into(),
        from: from.cloned(),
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
        window: Window::RollingMs(within_ms),
        scope: Scope::Local,
        cmp: Cmp::AtLeast,
        value: 1.0,
    })
}

/// What earns a rule's way through, as a claim of it states it. The rule
/// model can only count use of a rule's own target, so earned time is
/// judged by the core when it is claimed (`Device::ask_exit`, from the
/// derived usage every screen shows) and the rule counts the claims. The
/// claim names what earned it, so the rule reads back as the same draft and
/// a claim made under different terms doesn't count.
#[derive(serde::Serialize, serde::Deserialize)]
struct EarnSpec {
    minutes: u32,
    apps: Vec<String>,
    categories: Vec<String>,
}

/// The `detail` of a claim of earned time: JSON, in a fixed field order.
pub(crate) fn earn_detail(apps: &[String], categories: &[String], minutes: u32) -> String {
    let spec = EarnSpec {
        minutes,
        apps: apps.to_vec(),
        categories: categories.to_vec(),
    };
    // Serialising a struct of strings and a number can't fail.
    serde_json::to_string(&spec).unwrap_or_default()
}

/// Builds a rule's exit. `scanner` is the device whose scans count for a tag.
/// The cap an exit is held to. Earned time is used once a day whatever the
/// draft says; any other exit has the cap it was given, if any.
pub(crate) fn cap_of(exit: &DraftExit) -> Option<ExitCap> {
    match exit.how {
        ExitHow::Earn { .. } => Some(ExitCap {
            count: 1,
            per: CapPer::Day,
        }),
        _ => exit.cap,
    }
}

fn exit_from_draft(
    exit: &DraftExit,
    rule: &RuleId,
    scanner: Option<&ClientId>,
) -> Result<Exit, String> {
    if exit.opens_minutes == 0 {
        return Err("Say how long it opens for.".into());
    }
    if exit.cap.is_some_and(|cap| cap.count == 0) {
        return Err("A cap of none would mean it never opens.".into());
    }
    let (mut parts, uses) = match &exit.how {
        ExitHow::Ask { wait_minutes: 0 } => {
            if exit.cap.is_none() {
                return Err(
                    "With no wait and no cap, asking would open it every time. Add one.".into(),
                );
            }
            let asks = attested(PASS, rule.as_str(), None);
            (vec![happened(&asks, TRIGGER_MS)], Some(asks))
        }
        ExitHow::Ask { wait_minutes } => {
            let wait = u64::from(*wait_minutes) * 60_000;
            let asks = attested(PASS, rule.as_str(), None);
            let waited = vec![
                happened(&asks, wait + ASK_GOOD_FOR_MS),
                Condition::Not(Box::new(happened(&asks, wait))),
            ];
            (waited, Some(asks))
        }
        ExitHow::Tag { id } => {
            if id.is_empty() {
                return Err("Scan the tag first.".into());
            }
            let Some(scanner) = scanner else {
                return Err("A tag is scanned by one device.".into());
            };
            let scans = attested(SCAN, id, Some(scanner));
            (vec![happened(&scans, TRIGGER_MS)], Some(scans))
        }
        ExitHow::Earn {
            apps,
            categories,
            minutes,
        } => {
            if *minutes == 0 {
                return Err("Say how much use earns it.".into());
            }
            if exit.cap.is_some() {
                return Err("Earned time opens once a day and takes no other cap.".into());
            }
            if apps.is_empty() && categories.is_empty() {
                return Err("Choose what earns it.".into());
            }
            let claims = Source::Events {
                kind: ATTESTATION.into(),
                from: None,
                field: None,
                matching: BTreeMap::from([
                    ("kind".into(), EARNED.to_owned()),
                    ("subject".into(), rule.to_string()),
                    ("detail".into(), earn_detail(apps, categories, *minutes)),
                ]),
            };
            (vec![happened(&claims, TRIGGER_MS)], Some(claims))
        }
    };
    if let (Some(cap), Some(uses)) = (cap_of(exit), uses) {
        parts.push(Condition::Aggregate(Aggregate {
            source: uses,
            window: match cap.per {
                CapPer::Day => Window::Day,
                CapPer::Week => Window::Week,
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
        grants_ms: Some(u64::from(exit.opens_minutes) * 60_000),
    })
}

/// Reads an exit [`exit_from_draft`] built. `None` for any other exit.
fn read_exit(exit: &Exit, rule: &RuleId) -> Option<DraftExit> {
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
                cap = Some(ExitCap {
                    // Whole numbers; `as` saturates on anything else.
                    count: (value - 1.0).round() as u32,
                    per: match window {
                        Window::Week => CapPer::Week,
                        _ => CapPer::Day,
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
                    Some(PASS) => {
                        how.get_or_insert(ExitHow::Ask { wait_minutes: 0 });
                    }
                    Some(EARNED) => {
                        let spec: EarnSpec = serde_json::from_str(matching.get("detail")?).ok()?;
                        how = Some(ExitHow::Earn {
                            apps: spec.apps,
                            categories: spec.categories,
                            minutes: spec.minutes,
                        });
                    }
                    Some(SCAN) => {
                        how = Some(ExitHow::Tag {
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
        ExitHow::Ask { .. } => ExitHow::Ask { wait_minutes },
        other => other,
    };
    // Earned time's once a day is part of what it is, not a cap of the draft's.
    if matches!(how, ExitHow::Earn { .. }) {
        cap = None;
    }
    let draft = DraftExit {
        how,
        opens_minutes,
        cap,
    };
    // The parts were read loosely. Building the exit again and comparing
    // makes sure the draft says everything the exit does.
    (exit_from_draft(&draft, rule, scanner.as_ref())
        .ok()
        .as_ref()
        == Some(exit))
    .then_some(draft)
}

/// Reads a rule as a draft. The flag is true when the rule holds something
/// a draft can't express, so the draft is only an approximation of it.
///
/// Whose rule it is and whom it is about aren't part of a draft: `RuleView`
/// says them apart (`owner_id`, `subject_id`), so a rule someone else made
/// about this person still reads in a draft's words.
pub fn draft_from_rule(rule: &Rule) -> (RuleDraft, bool) {
    let mut custom = rule.retire.approver.is_some()
        || rule.time.zone != Zone::default()
        || rule.on_silence != Silence::default();

    let exit = rule
        .unless
        .as_ref()
        .and_then(|exit| read_exit(exit, &rule.id));
    custom |= rule.unless.is_some() && exit.is_none();

    let (matchers, everything_except) = match &rule.target {
        Target::Any(matchers) => (matchers, false),
        Target::AllExcept(matchers) => (matchers, true),
    };
    let mut apps = Vec::new();
    let mut categories = Vec::new();
    for matcher in matchers {
        match matcher {
            Matcher::App(app) => apps.push(app.clone()),
            Matcher::Category(category) => categories.push(category.clone()),
            _ => custom = true,
        }
    }

    let mut limit = None;
    let mut limit_here_only = false;
    let mut schedules = Vec::new();
    let mut until = None;
    let parts: Vec<&Condition> = match &rule.when {
        Condition::Always => Vec::new(),
        Condition::All(parts) => parts.iter().collect(),
        other => vec![other],
    };
    let read_schedule = |s: &Schedule| DraftSchedule {
        days: s.days.clone(),
        start: s.start,
        end: s.end,
    };
    for part in parts {
        match part {
            Condition::Schedule(s) if schedules.is_empty() => schedules.push(read_schedule(s)),
            Condition::Any(hours) if schedules.is_empty() && hours.len() > 1 => {
                for hour in hours {
                    match hour {
                        Condition::Schedule(s) => schedules.push(read_schedule(s)),
                        _ => custom = true,
                    }
                }
            }
            Condition::Aggregate(a) if limit.is_none() => match read_limit(a) {
                Some((read, here_only)) => {
                    limit = Some(read);
                    limit_here_only = here_only;
                }
                None => custom = true,
            },
            Condition::Between { to, .. } if until.is_none() => until = Some(to.0),
            _ => custom = true,
        }
    }
    let not_before = rule.retire.not_before.map(|t| t.0);
    let keep_until = match (not_before, until) {
        (None, None) => None,
        (Some(not_before), None) => Some(not_before),
        (Some(not_before), Some(until)) if not_before == until => None,
        (Some(not_before), Some(until)) if not_before > until => Some(not_before),
        // A one-off rule that can be ended early.
        _ => {
            custom = true;
            None
        }
    };

    let action = match rule.action.first() {
        None | Some(Action::Block { close: false }) => DraftAction::Block { close: false },
        Some(Action::Block { close: true }) => DraftAction::Block { close: true },
        Some(Action::Wait { seconds }) => DraftAction::Wait { seconds: *seconds },
        Some(Action::Intent) => DraftAction::Intent,
        Some(Action::Inform) => DraftAction::Inform,
        Some(Action::LockOut { allow, screen_off }) => DraftAction::LockOut {
            allow: allow
                .iter()
                .filter_map(|matcher| match matcher {
                    Matcher::App(app) => Some(app.clone()),
                    _ => {
                        custom = true;
                        None
                    }
                })
                .collect(),
            screen_off: *screen_off,
        },
        Some(other) => DraftAction::Other {
            name: other.name().to_owned(),
        },
    };

    let draft = RuleDraft {
        name: rule.name.clone(),
        allow: rule.kind == RuleKind::Allow,
        apps,
        categories,
        everything_except,
        limit,
        limit_here_only,
        schedules,
        until,
        action,
        retire_delay_ms: rule.retire.delay_ms,
        keep_until,
        day_starts: rule.time.day_resets,
        exit,
    };
    (draft, custom)
}

/// The limit an aggregate describes, and whether it counts one device only.
fn read_limit(aggregate: &Aggregate) -> Option<(Limit, bool)> {
    let per = match aggregate.window {
        Window::Day => Per::Day,
        Window::Week => Per::Week,
        Window::Hour => Per::Hour,
        Window::RollingMs(ms) => Per::Rolling {
            minutes: u32::try_from(ms / 60_000).ok()?,
        },
        Window::Session => Per::Sitting,
    };
    if aggregate.cmp != Cmp::Over || aggregate.value < 0.0 {
        return None;
    }
    let here_only = aggregate.scope == Scope::Local
        && matches!(per, Per::Day | Per::Week | Per::Hour)
        && !matches!(aggregate.source, Source::Events { .. });
    // Thresholds are whole numbers here; `as` saturates on anything larger.
    let limit = match &aggregate.source {
        Source::TargetSeconds => Limit::Time {
            minutes: (aggregate.value / 60.0).round() as u32,
            per,
        },
        Source::TargetOpens => Limit::Opens {
            count: aggregate.value.round() as u32,
            per,
        },
        Source::Events {
            kind,
            from: Some(_),
            field: None,
            matching,
        } if kind == "core/session"
            && per != Per::Sitting
            && matching.len() == 1
            && matching.get("kind").map(String::as_str) == Some("unlock") =>
        {
            Limit::Unlocks {
                count: aggregate.value.round() as u32,
                per,
            }
        }
        _ => return None,
    };
    Some((limit, here_only))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> PersonId {
        PersonId::new_unchecked("p_abcdefghijklmnopqrstuvwxyz")
    }

    fn device() -> ClientId {
        ClientId::new_unchecked("c_abcdefghijklmnopqrstuvwxyz")
    }

    fn id() -> RuleId {
        RuleId::new_unchecked("r_abcdefghijklmnopqrstuvwxyz")
    }

    fn build(draft: &RuleDraft) -> Result<Rule, String> {
        rule_from_draft(draft, id(), &person(), &device(), TimeMs(1000))
    }

    fn draft() -> RuleDraft {
        RuleDraft {
            name: "Evenings".into(),
            allow: false,
            apps: vec!["com.example.video".into()],
            categories: vec!["social".into()],
            everything_except: false,
            limit: Some(Limit::Time {
                minutes: 30,
                per: Per::Day,
            }),
            limit_here_only: false,
            schedules: vec![DraftSchedule {
                days: vec![1, 2, 3, 4, 5],
                start: 18 * 60,
                end: 23 * 60,
            }],
            until: None,
            action: DraftAction::Wait { seconds: 20 },
            retire_delay_ms: 86_400_000,
            keep_until: None,
            day_starts: 240,
            exit: None,
        }
    }

    fn blocked() -> RuleDraft {
        RuleDraft {
            action: DraftAction::Block { close: false },
            ..draft()
        }
    }

    #[test]
    fn a_draft_survives_the_round_trip() {
        let rule = build(&draft()).unwrap();
        assert_eq!(rule.action.len(), 2, "wait falls back to block");
        assert_eq!(draft_from_rule(&rule), (draft(), false));

        let mut lock = draft();
        lock.apps.clear();
        lock.categories.clear();
        lock.everything_except = true;
        lock.limit = None;
        lock.schedules.clear();
        lock.until = Some(9_000_000);
        lock.action = DraftAction::LockOut {
            allow: vec!["com.example.dialer".into()],
            screen_off: true,
        };
        let rule = build(&lock).unwrap();
        assert_eq!(rule.retire.not_before, Some(TimeMs(9_000_000)));
        assert_eq!(draft_from_rule(&rule), (lock, false));
    }

    #[test]
    fn the_finer_choices_survive_the_round_trip() {
        let mut fine = blocked();
        fine.schedules.push(DraftSchedule {
            days: vec![6, 7],
            start: 9 * 60,
            end: 12 * 60,
        });
        fine.limit = Some(Limit::Time {
            minutes: 20,
            per: Per::Sitting,
        });
        fine.keep_until = Some(5_000_000);
        fine.day_starts = 0;
        let rule = build(&fine).unwrap();
        assert!(
            matches!(&rule.when, Condition::All(parts) if matches!(parts[0], Condition::Any(_)))
        );
        assert_eq!(rule.retire.not_before, Some(TimeMs(5_000_000)));
        assert_eq!(rule.time.day_resets, 0);
        assert_eq!(draft_from_rule(&rule), (fine, false));

        for limit in [
            Limit::Unlocks {
                count: 40,
                per: Per::Day,
            },
            Limit::Opens {
                count: 3,
                per: Per::Sitting,
            },
        ] {
            let mut counted = blocked();
            counted.limit = Some(limit);
            assert_eq!(draft_from_rule(&build(&counted).unwrap()), (counted, false));
        }

        let mut here = blocked();
        here.limit_here_only = true;
        let rule = build(&here).unwrap();
        assert_eq!(draft_from_rule(&rule), (here, false));

        let mut told = blocked();
        told.action = DraftAction::Inform;
        let rule = build(&told).unwrap();
        assert_eq!(
            rule.action,
            vec![Action::Inform],
            "telling never becomes blocking"
        );
        assert_eq!(draft_from_rule(&rule), (told, false));
    }

    #[test]
    fn every_way_through_survives_the_round_trip() {
        let ways = [
            DraftExit {
                how: ExitHow::Ask { wait_minutes: 0 },
                opens_minutes: 15,
                cap: Some(ExitCap {
                    count: 3,
                    per: CapPer::Week,
                }),
            },
            DraftExit {
                how: ExitHow::Ask { wait_minutes: 20 },
                opens_minutes: 10,
                cap: None,
            },
            DraftExit {
                how: ExitHow::Ask { wait_minutes: 5 },
                opens_minutes: 10,
                cap: Some(ExitCap {
                    count: 2,
                    per: CapPer::Day,
                }),
            },
            DraftExit {
                how: ExitHow::Tag {
                    id: "04a1b2c3".into(),
                },
                opens_minutes: 30,
                cap: None,
            },
            DraftExit {
                how: ExitHow::Earn {
                    apps: vec!["com.example.reader".into()],
                    categories: vec!["work".into()],
                    minutes: 30,
                },
                opens_minutes: 20,
                cap: None,
            },
        ];
        for way in ways {
            let mut through = blocked();
            through.exit = Some(way);
            let rule = build(&through).unwrap();
            assert!(rule.unless.is_some());
            assert_eq!(draft_from_rule(&rule), (through, false));
        }
    }

    #[test]
    fn a_way_through_has_to_cost_something() {
        let mut through = blocked();
        through.exit = Some(DraftExit {
            how: ExitHow::Ask { wait_minutes: 0 },
            opens_minutes: 15,
            cap: None,
        });
        assert!(
            build(&through).is_err(),
            "asking with no wait and no cap is a button"
        );

        // Something that already lets you through has no use for one.
        let mut paused = draft();
        paused.exit = Some(DraftExit {
            how: ExitHow::Ask { wait_minutes: 10 },
            opens_minutes: 15,
            cap: None,
        });
        assert!(build(&paused).is_err());
    }

    #[test]
    fn a_rule_needs_something_to_cover() {
        let mut empty = draft();
        empty.apps.clear();
        empty.categories.clear();
        assert!(build(&empty).is_err());
    }

    #[test]
    fn rules_beyond_a_draft_are_marked_custom() {
        let mut rule = build(&draft()).unwrap();
        rule.target = Target::Any(vec![Matcher::Domain("example.com".into())]);
        assert!(draft_from_rule(&rule).1);

        // An exit this editor didn't write.
        let mut rule = build(&blocked()).unwrap();
        rule.unless = Some(Exit {
            when: Condition::Always,
            grants_ms: None,
        });
        assert!(draft_from_rule(&rule).1);
    }
}
