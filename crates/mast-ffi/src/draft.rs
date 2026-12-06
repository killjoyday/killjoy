//! Rules as an app's rule editor sees them.
//!
//! A [`RuleDraft`] is the subset of the rule model an editor screen can show
//! as a handful of choices: what it covers, a limit, a schedule, a one-off
//! end, what happens, and how long removing it takes. [`rule_from_draft`]
//! builds the real [`Rule`]; [`draft_from_rule`] reads one back, and says
//! when the rule holds something a draft can't express.

use mast_model::{
    Action, Aggregate, Cmp, Condition, Matcher, PersonId, RetireTerms, Rule, RuleId, RuleKind,
    RuleTime, Schedule, Scope, Silence, Source, Target, TimeMs, Window, MODEL_VERSION,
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
    pub schedule: Option<DraftSchedule>,
    /// A one-off rule: in force from when it is added until this time, and
    /// not removable before then.
    pub until: Option<i64>,
    pub action: DraftAction,
    /// How long after asking the rule keeps applying.
    pub retire_delay_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum Limit {
    /// More than `minutes` of use in the window.
    Time { minutes: u32, per: Per },
    /// More than `count` opens in the window.
    Opens { count: u32, per: Per },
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

/// Builds the rule a draft describes. `now` is where a one-off rule starts.
pub fn rule_from_draft(
    draft: &RuleDraft,
    id: RuleId,
    person: &PersonId,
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
    if let Some(schedule) = &draft.schedule {
        parts.push(Condition::Schedule(Schedule {
            days: schedule.days.clone(),
            start: schedule.start,
            end: schedule.end,
        }));
    }
    if let Some(limit) = draft.limit {
        parts.push(Condition::Aggregate(aggregate(limit)?));
    }
    let mut retire = RetireTerms {
        delay_ms: draft.retire_delay_ms,
        ..RetireTerms::default()
    };
    if let Some(until) = draft.until {
        parts.push(Condition::Between {
            from: now,
            to: TimeMs(until),
        });
        // A timed rule can't be ended early; that is its point.
        retire.not_before = Some(TimeMs(until));
    }
    let when = match parts.len() {
        0 => Condition::Always,
        1 => parts.remove(0),
        _ => Condition::All(parts),
    };

    let action = if draft.allow {
        Vec::new()
    } else {
        // Each action falls back to a plain block on a device that can't do it.
        match &draft.action {
            DraftAction::Block { close } => vec![Action::Block { close: *close }],
            DraftAction::Wait { seconds } => vec![
                Action::Wait { seconds: *seconds },
                Action::Block { close: false },
            ],
            DraftAction::Intent => vec![Action::Intent, Action::Block { close: false }],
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
        unless: None,
        action,
        time: RuleTime::default(),
        on_silence: Silence::default(),
        min_version: MODEL_VERSION,
        retire: if draft.allow {
            RetireTerms::default()
        } else {
            retire
        },
    };
    rule.validate().map_err(|error| error.to_string())?;
    Ok(rule)
}

fn aggregate(limit: Limit) -> Result<Aggregate, String> {
    let (source, value, per) = match limit {
        Limit::Time { minutes, per } => (Source::TargetSeconds, f64::from(minutes) * 60.0, per),
        Limit::Opens { count, per } => (Source::TargetOpens, f64::from(count), per),
    };
    let (window, scope) = match per {
        Per::Day => (Window::Day, Scope::Shared),
        Per::Week => (Window::Week, Scope::Shared),
        Per::Hour => (Window::Hour, Scope::Shared),
        Per::Rolling { minutes: 0 } => return Err("A limit needs a window longer than 0.".into()),
        Per::Rolling { minutes } => (Window::RollingMs(u64::from(minutes) * 60_000), Scope::Local),
    };
    Ok(Aggregate {
        source,
        window,
        scope,
        cmp: Cmp::Over,
        value,
    })
}

/// Reads a rule as a draft. The flag is true when the rule holds something
/// a draft can't express, so the draft is only an approximation of it.
pub fn draft_from_rule(rule: &Rule) -> (RuleDraft, bool) {
    let mut custom = rule.owner != rule.subject
        || rule.unless.is_some()
        || rule.retire.approver.is_some()
        || rule.time != RuleTime::default();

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
    let mut schedule = None;
    let mut until = None;
    let parts: Vec<&Condition> = match &rule.when {
        Condition::Always => Vec::new(),
        Condition::All(parts) => parts.iter().collect(),
        other => vec![other],
    };
    for part in parts {
        match part {
            Condition::Schedule(s) if schedule.is_none() => {
                schedule = Some(DraftSchedule {
                    days: s.days.clone(),
                    start: s.start,
                    end: s.end,
                });
            }
            Condition::Aggregate(a) if limit.is_none() => match read_limit(a) {
                Some(read) => limit = Some(read),
                None => custom = true,
            },
            Condition::Between { to, .. } if until.is_none() => until = Some(to.0),
            _ => custom = true,
        }
    }
    if rule.retire.not_before.map(|t| t.0) != until {
        custom = true;
    }

    let action = match rule.action.first() {
        None | Some(Action::Block { close: false }) => DraftAction::Block { close: false },
        Some(Action::Block { close: true }) => DraftAction::Block { close: true },
        Some(Action::Wait { seconds }) => DraftAction::Wait { seconds: *seconds },
        Some(Action::Intent) => DraftAction::Intent,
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
        schedule,
        until,
        action,
        retire_delay_ms: rule.retire.delay_ms,
    };
    (draft, custom)
}

fn read_limit(aggregate: &Aggregate) -> Option<Limit> {
    let per = match aggregate.window {
        Window::Day => Per::Day,
        Window::Week => Per::Week,
        Window::Hour => Per::Hour,
        Window::RollingMs(ms) => Per::Rolling {
            minutes: u32::try_from(ms / 60_000).ok()?,
        },
        Window::Session => return None,
    };
    if aggregate.cmp != Cmp::Over || aggregate.value < 0.0 {
        return None;
    }
    // Thresholds are whole numbers here; `as` saturates on anything larger.
    match aggregate.source {
        Source::TargetSeconds => Some(Limit::Time {
            minutes: (aggregate.value / 60.0).round() as u32,
            per,
        }),
        Source::TargetOpens => Some(Limit::Opens {
            count: aggregate.value.round() as u32,
            per,
        }),
        _ => None,
    }
}

/// The first aggregate of a rule's `when`, which is the one a draft's limit
/// becomes and the one contributions number 0.
pub fn first_limit(rule: &Rule) -> Option<&Aggregate> {
    fn find(condition: &Condition) -> Option<&Aggregate> {
        match condition {
            Condition::Aggregate(aggregate) => Some(aggregate),
            Condition::All(parts) | Condition::Any(parts) => parts.iter().find_map(find),
            Condition::Not(inner) => find(inner),
            _ => None,
        }
    }
    find(&rule.when)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person() -> PersonId {
        PersonId::new_unchecked("p_abcdefghijklmnopqrstuvwxyz")
    }

    fn id() -> RuleId {
        RuleId::new_unchecked("r_abcdefghijklmnopqrstuvwxyz")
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
            schedule: Some(DraftSchedule {
                days: vec![1, 2, 3, 4, 5],
                start: 18 * 60,
                end: 23 * 60,
            }),
            until: None,
            action: DraftAction::Wait { seconds: 20 },
            retire_delay_ms: 86_400_000,
        }
    }

    #[test]
    fn a_draft_survives_the_round_trip() {
        let rule = rule_from_draft(&draft(), id(), &person(), TimeMs(1000)).unwrap();
        assert_eq!(rule.action.len(), 2, "wait falls back to block");
        assert_eq!(draft_from_rule(&rule), (draft(), false));

        let mut lock = draft();
        lock.apps.clear();
        lock.categories.clear();
        lock.everything_except = true;
        lock.limit = None;
        lock.schedule = None;
        lock.until = Some(9_000_000);
        lock.action = DraftAction::LockOut {
            allow: vec!["com.example.dialer".into()],
            screen_off: true,
        };
        let rule = rule_from_draft(&lock, id(), &person(), TimeMs(1000)).unwrap();
        assert_eq!(rule.retire.not_before, Some(TimeMs(9_000_000)));
        assert_eq!(draft_from_rule(&rule), (lock, false));
    }

    #[test]
    fn a_rule_needs_something_to_cover() {
        let mut empty = draft();
        empty.apps.clear();
        empty.categories.clear();
        assert!(rule_from_draft(&empty, id(), &person(), TimeMs(0)).is_err());
    }

    #[test]
    fn rules_beyond_a_draft_are_marked_custom() {
        let mut rule = rule_from_draft(&draft(), id(), &person(), TimeMs(0)).unwrap();
        rule.target = Target::Any(vec![Matcher::Domain("example.com".into())]);
        assert!(draft_from_rule(&rule).1);
    }
}
