//! `POST /rules/from-template`: the six end-user templates and their params.
//! Each builds an ordinary rule through `mast_engine::templates`.

use mast_engine::templates::{self, Basics};
use mast_model::{
    Action, Matcher, PersonId, RetireTerms, Rule, RuleId, RuleTime, Source, Target, TimeMs,
};
use serde::{Deserialize, Serialize};

use crate::ApiError;

/// The request body: `{ "template": "daily_limit", "params": { … } }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "template", content = "params", rename_all = "snake_case")]
pub enum Template {
    DailyLimit(DailyLimit),
    Bedtime(Bedtime),
    FocusSession(FocusSession),
    BreakTheLoop(BreakTheLoop),
    EarnIt(EarnIt),
    LockNow(LockNow),
}

/// Params every template takes. Both are optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terms {
    /// The rule's zone and day reset. Defaults to the device's zone and 04:00.
    #[serde(default)]
    pub time: RuleTime,
    /// How the rule can be retired. Defaults to no delay. Focus sessions and
    /// locks also can't be retired before they end.
    #[serde(default)]
    pub retire: RetireTerms,
}

fn default_action() -> Vec<Action> {
    vec![Action::Block { close: false }]
}

/// No more than `limit_seconds` of the target per day, across devices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DailyLimit {
    pub target: Target,
    pub limit_seconds: u32,
    /// Defaults to `[{ "do": "block" }]`.
    #[serde(default = "default_action")]
    pub action: Vec<Action>,
    #[serde(flatten)]
    pub terms: Terms,
}

/// Locks the device apart from `allow` between `start` and `end`, minutes of
/// the day (an end before the start runs past midnight), on `days` (ISO
/// weekdays 1 to 7; empty for every day).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Bedtime {
    #[serde(default)]
    pub days: Vec<u8>,
    pub start: u16,
    pub end: u16,
    #[serde(default)]
    pub allow: Vec<Matcher>,
    #[serde(flatten)]
    pub terms: Terms,
}

/// Blocks the target for `duration_ms` from `from` (default now).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FocusSession {
    pub target: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<TimeMs>,
    pub duration_ms: u64,
    #[serde(flatten)]
    pub terms: Terms,
}

/// Restricts the target once it has been opened `opens` times within
/// `within_ms` on one device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BreakTheLoop {
    pub target: Target,
    pub opens: u32,
    pub within_ms: u64,
    /// Defaults to `[{ "do": "block" }]`.
    #[serde(default = "default_action")]
    pub action: Vec<Action>,
    #[serde(flatten)]
    pub terms: Terms,
}

/// A daily limit that lifts for `grants_ms` once `earned` reaches `at_least`
/// today.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EarnIt {
    pub target: Target,
    pub limit_seconds: u32,
    /// What earns the exit, usually `{ "events": { "type": "app.focus/session", "field": "minutes" } }`.
    pub earned: Source,
    pub at_least: f64,
    pub grants_ms: u64,
    #[serde(flatten)]
    pub terms: Terms,
}

/// Locks the device apart from `allow` for `duration_ms` from now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LockNow {
    pub duration_ms: u64,
    #[serde(default)]
    pub allow: Vec<Matcher>,
    #[serde(flatten)]
    pub terms: Terms,
}

impl Template {
    pub fn name(&self) -> &'static str {
        match self {
            Self::DailyLimit(_) => "daily_limit",
            Self::Bedtime(_) => "bedtime",
            Self::FocusSession(_) => "focus_session",
            Self::BreakTheLoop(_) => "break_the_loop",
            Self::EarnIt(_) => "earn_it",
            Self::LockNow(_) => "lock_now",
        }
    }

    /// Builds and validates the rule. `person` is its owner and subject, and
    /// `now` is the relay-clock time that "now" means.
    pub fn into_rule(self, id: RuleId, person: PersonId, now: TimeMs) -> Result<Rule, ApiError> {
        let basics = |terms: Terms| Basics {
            id,
            person,
            time: terms.time,
            retire: terms.retire,
        };
        let duration = |ms: u64| -> Result<i64, ApiError> {
            match i64::try_from(ms) {
                Ok(ms) if ms > 0 => Ok(ms),
                _ => Err(ApiError::bad_request("duration_ms must be positive")),
            }
        };
        let rule = match self {
            Self::DailyLimit(p) => {
                templates::daily_limit(basics(p.terms), p.target, p.limit_seconds, p.action)
            }
            Self::Bedtime(p) => {
                templates::bedtime(basics(p.terms), p.days, p.start, p.end, p.allow)
            }
            Self::FocusSession(p) => {
                let from = p.from.unwrap_or(now);
                let to = from.plus(duration(p.duration_ms)?);
                templates::focus_session(basics(p.terms), p.target, from, to)
            }
            Self::BreakTheLoop(p) => {
                if p.within_ms == 0 || p.opens == 0 {
                    return Err(ApiError::bad_request(
                        "opens and within_ms must be positive",
                    ));
                }
                templates::break_the_loop(basics(p.terms), p.target, p.opens, p.within_ms, p.action)
            }
            Self::EarnIt(p) => templates::earn_it(
                basics(p.terms),
                p.target,
                p.limit_seconds,
                p.earned,
                p.at_least,
                p.grants_ms,
            ),
            Self::LockNow(p) => {
                duration(p.duration_ms)?;
                templates::lock_now(basics(p.terms), now, p.duration_ms, p.allow)
            }
        };
        rule.validate()
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        Ok(rule)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn templates_parse_from_their_documented_shape() {
        let template: Template = serde_json::from_value(json!({
            "template": "daily_limit",
            "params": {
                "target": { "any": [{ "category": "video" }] },
                "limit_seconds": 2700,
                "retire": { "delay_ms": 3_600_000 }
            }
        }))
        .unwrap();
        let rule = template
            .into_rule(
                RuleId::new_unchecked("r_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
                PersonId::new_unchecked("p_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
                TimeMs(0),
            )
            .unwrap();
        assert_eq!(rule.retire.delay_ms, 3_600_000);
        assert_eq!(rule.action, default_action());
    }

    #[test]
    fn lock_now_starts_at_now() {
        let template: Template = serde_json::from_value(json!({
            "template": "lock_now", "params": { "duration_ms": 1000 }
        }))
        .unwrap();
        let rule = template
            .into_rule(
                RuleId::new_unchecked("r_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
                PersonId::new_unchecked("p_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
                TimeMs(5000),
            )
            .unwrap();
        assert_eq!(rule.retire.not_before, Some(TimeMs(6000)));
    }

    #[test]
    fn zero_durations_are_refused() {
        let template: Template = serde_json::from_value(json!({
            "template": "lock_now", "params": { "duration_ms": 0 }
        }))
        .unwrap();
        assert!(template
            .into_rule(
                RuleId::new_unchecked("r_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
                PersonId::new_unchecked("p_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
                TimeMs(0),
            )
            .is_err());
    }
}
