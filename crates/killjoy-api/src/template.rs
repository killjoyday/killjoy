//! `POST /rules/from-template`: the six end-user templates and their params.
//! Each builds an ordinary rule through `killjoy_engine::templates`.

use killjoy_engine::templates::{self, Basics};
use killjoy_model::{
    approval_exit, Action, Approver, Condition, ContextIs, DeviceMatch, Matcher, PersonId,
    PlaceCondition, RetireTerms, Rule, RuleId, RuleKind, RuleTime, Scope, Source, Target, TimeMs,
    Window, MAX_UNLOCK_NOTE_CHARS,
};
use serde::{Deserialize, Serialize};

use crate::{ApiError, WayCap, WayPer};

/// The request body: `{ "template": "daily_limit", "params": { … } }`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(tag = "template", content = "params", rename_all = "snake_case")]
pub enum Template {
    DailyLimit(DailyLimit),
    Bedtime(Bedtime),
    FocusSession(FocusSession),
    BreakTheLoop(BreakTheLoop),
    EarnIt(EarnIt),
    LockNow(LockNow),
    AskSomeone(AskSomeone),
    BlockWhen(BlockWhen),
}

fn is_local_scope(scope: &Scope) -> bool {
    *scope == Scope::Local
}

fn default_local_scope() -> Scope {
    Scope::Local
}

fn default_true() -> bool {
    true
}

/// Place restriction added via [`WhenScope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct PlaceScope {
    pub name: String,
    /// When true, applies *away from* this place (`Not(Place)`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub negate: bool,
    #[serde(
        default = "default_local_scope",
        skip_serializing_if = "is_local_scope"
    )]
    pub scope: Scope,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_ms: Option<u64>,
}

/// Context restriction (`network`, `focus_mode`) added via [`WhenScope`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ContextScope {
    pub is: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub negate: bool,
    #[serde(default = "default_true")]
    pub fail_closed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_age_ms: Option<u64>,
}

/// Optional condition scoping combined (`All`) with any template's `when`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct WhenScope {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device: Option<DeviceMatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<PlaceScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<ContextScope>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus_mode: Option<ContextScope>,
}

impl WhenScope {
    pub fn into_conditions(self) -> Vec<Condition> {
        let mut out = Vec::new();
        if let Some(dev) = self.device {
            out.push(Condition::Device(dev));
        }
        if let Some(p) = self.place {
            let cond = Condition::Place(PlaceCondition {
                name: p.name,
                scope: p.scope,
                max_age_ms: p.max_age_ms,
            });
            out.push(if p.negate {
                Condition::Not(Box::new(cond))
            } else {
                cond
            });
        }
        if let Some(n) = self.network {
            let cond = Condition::Context(ContextIs {
                key: "network".into(),
                is: n.is,
                fail_closed: n.fail_closed,
                max_age_ms: n.max_age_ms,
            });
            out.push(if n.negate {
                Condition::Not(Box::new(cond))
            } else {
                cond
            });
        }
        if let Some(f) = self.focus_mode {
            let cond = Condition::Context(ContextIs {
                key: "focus_mode".into(),
                is: f.is,
                fail_closed: f.fail_closed,
                max_age_ms: f.max_age_ms,
            });
            out.push(if f.negate {
                Condition::Not(Box::new(cond))
            } else {
                cond
            });
        }
        out
    }
}

/// Params every template takes. All are optional.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct Terms {
    /// The rule's zone and day reset. Defaults to the device's zone and 04:00.
    #[serde(default)]
    pub time: RuleTime,
    /// How the rule can be retired. Daily limit, bedtime, break the loop and
    /// earn it default to a 24-hour delay: a commitment that can be dropped
    /// at once is no commitment. Focus sessions and locks default to no
    /// delay, and can't be retired before they end whatever this says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retire: Option<RetireTerms>,
    /// A name for the rule, shown in notices and listings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Optional device, place, Wi-Fi network, or focus-mode conditions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only: Option<WhenScope>,
}

/// The default retirement delay of daily limit, bedtime, break the loop and
/// earn it.
pub const DEFAULT_RETIRE_DELAY_MS: u64 = 24 * 60 * 60 * 1000;

fn default_action() -> Vec<Action> {
    vec![Action::Block { close: true }]
}

/// No more than `limit_seconds` of the target per day, across devices.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct DailyLimit {
    pub target: Target,
    pub limit_seconds: u32,
    /// Defaults to `[{ "do": "block", "close": true }]`.
    #[serde(default = "default_action")]
    pub action: Vec<Action>,
    #[serde(flatten)]
    pub terms: Terms,
}

/// Locks the device apart from `allow` between `start` and `end`, minutes of
/// the day (an end before the start runs past midnight), on `days` (ISO
/// weekdays 1 to 7; empty for every day).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BreakTheLoop {
    pub target: Target,
    pub opens: u32,
    pub within_ms: u64,
    /// Defaults to `[{ "do": "block", "close": true }]`.
    #[serde(default = "default_action")]
    pub action: Vec<Action>,
    #[serde(flatten)]
    pub terms: Terms,
}

/// A daily limit that lifts for `grants_ms` once `earned` reaches `at_least`
/// today.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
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
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct LockNow {
    pub duration_ms: u64,
    #[serde(default)]
    pub allow: Vec<Matcher>,
    #[serde(flatten)]
    pub terms: Terms,
}

/// Blocks the target until `approver` grants a temporary unlock after checking
/// `condition`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct AskSomeone {
    pub target: Target,
    pub approver: Approver,
    /// Plain-text condition for the approver to check (stored in `unless.label`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condition: Option<String>,
    /// How long each approved unlock lasts, in minutes.
    pub opens_minutes: u32,
    /// Optional cap on how many unlocks are allowed per day or week.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cap: Option<WayCap>,
    /// Defaults to `[{ "do": "block", "close": true }]`.
    #[serde(default = "default_action")]
    pub action: Vec<Action>,
    #[serde(flatten)]
    pub terms: Terms,
}

/// Blocks the target whenever its `only` conditions hold (place, device,
/// Wi-Fi network, or focus mode).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct BlockWhen {
    pub target: Target,
    /// Defaults to `[{ "do": "block", "close": true }]`.
    #[serde(default = "default_action")]
    pub action: Vec<Action>,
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
            Self::AskSomeone(_) => "ask_someone",
            Self::BlockWhen(_) => "block_when",
        }
    }

    /// Builds and validates the rule. `person` is its owner and subject, and
    /// `now` is the relay-clock time that "now" means.
    pub fn into_rule(self, id: RuleId, person: PersonId, now: TimeMs) -> Result<Rule, ApiError> {
        let name = self.terms().name.clone();
        let only = self.terms().only.clone();
        let committed = RetireTerms {
            delay_ms: DEFAULT_RETIRE_DELAY_MS,
            ..RetireTerms::default()
        };
        let basics = |terms: Terms, default_retire: RetireTerms| Basics {
            id,
            person,
            time: terms.time,
            retire: terms.retire.unwrap_or(default_retire),
        };
        let duration = |ms: u64| -> Result<i64, ApiError> {
            match i64::try_from(ms) {
                Ok(ms) if ms > 0 => Ok(ms),
                _ => Err(ApiError::bad_request("duration_ms must be positive")),
            }
        };
        let rule = match self {
            Self::DailyLimit(p) => templates::daily_limit(
                basics(p.terms, committed),
                p.target,
                p.limit_seconds,
                p.action,
            ),
            Self::Bedtime(p) => {
                templates::bedtime(basics(p.terms, committed), p.days, p.start, p.end, p.allow)
            }
            Self::FocusSession(p) => {
                let from = p.from.unwrap_or(now);
                let to = from.plus(duration(p.duration_ms)?);
                templates::focus_session(
                    basics(p.terms, RetireTerms::default()),
                    p.target,
                    from,
                    to,
                )
            }
            Self::BreakTheLoop(p) => {
                if p.within_ms == 0 || p.opens == 0 {
                    return Err(ApiError::bad_request(
                        "opens and within_ms must be positive",
                    ));
                }
                templates::break_the_loop(
                    basics(p.terms, committed),
                    p.target,
                    p.opens,
                    p.within_ms,
                    p.action,
                )
            }
            Self::EarnIt(p) => templates::earn_it(
                basics(p.terms, committed),
                p.target,
                p.limit_seconds,
                p.earned,
                p.at_least,
                p.grants_ms,
            ),
            Self::LockNow(p) => {
                duration(p.duration_ms)?;
                templates::lock_now(
                    basics(p.terms, RetireTerms::default()),
                    now,
                    p.duration_ms,
                    p.allow,
                )
            }
            Self::AskSomeone(p) => {
                if p.opens_minutes == 0 {
                    return Err(ApiError::bad_request("opens_minutes must be positive"));
                }
                if let Some(cap) = p.cap {
                    if cap.count == 0 {
                        return Err(ApiError::bad_request("cap.count must be positive"));
                    }
                }
                let condition = p.condition.and_then(|s| {
                    let t = s.trim();
                    (!t.is_empty()).then(|| t.to_owned())
                });
                if condition
                    .as_deref()
                    .is_some_and(|c| c.chars().count() > MAX_UNLOCK_NOTE_CHARS)
                {
                    return Err(ApiError::bad_request(format!(
                        "condition must be at most {MAX_UNLOCK_NOTE_CHARS} characters"
                    )));
                }
                let b = basics(p.terms, committed);
                if matches!(&p.approver, Approver::Person { person: who } if who == &b.person) {
                    return Err(ApiError::bad_request(
                        "you cannot be the approver on your own unlock rule",
                    ));
                }
                let cap = p.cap.map(|c| {
                    (
                        c.count,
                        match c.per {
                            WayPer::Day => Window::Day,
                            WayPer::Week => Window::Week,
                        },
                    )
                });
                let exit = approval_exit(
                    &b.id,
                    &p.approver,
                    u64::from(p.opens_minutes) * 60_000,
                    cap,
                    condition,
                );
                let mut rule = Rule {
                    id: b.id,
                    owner: b.person.clone(),
                    subject: b.person,
                    kind: RuleKind::Block,
                    name: "Ask someone first".into(),
                    target: p.target,
                    when: Condition::Always,
                    action: p.action,
                    unless: Some(exit),
                    time: b.time,
                    retire: b.retire,
                    on_silence: Default::default(),
                    min_version: 3,
                };
                rule.min_version = rule.required_version();
                rule
            }
            Self::BlockWhen(p) => {
                let b = basics(p.terms, committed);
                Rule {
                    id: b.id,
                    owner: b.person.clone(),
                    subject: b.person,
                    kind: RuleKind::Block,
                    name: "Block when".into(),
                    target: p.target,
                    when: Condition::Always,
                    action: p.action,
                    unless: None,
                    time: b.time,
                    retire: b.retire,
                    on_silence: Default::default(),
                    min_version: 1,
                }
            }
        };
        let mut rule = rule;
        if let Some(scope) = only {
            let extra = scope.into_conditions();
            if !extra.is_empty() {
                rule.when = match rule.when {
                    Condition::Always => {
                        if extra.len() == 1 {
                            extra.into_iter().next().expect("checked len == 1")
                        } else {
                            Condition::All(extra)
                        }
                    }
                    Condition::All(mut parts) => {
                        parts.extend(extra);
                        Condition::All(parts)
                    }
                    other => {
                        let mut parts = vec![other];
                        parts.extend(extra);
                        Condition::All(parts)
                    }
                };
            }
        }
        rule.min_version = rule.min_version.max(rule.required_version());
        if let Some(name) = name {
            rule.name = name;
        }
        rule.validate()
            .map_err(|e| ApiError::bad_request(e.to_string()))?;
        Ok(rule)
    }

    /// The params every template takes.
    pub fn terms(&self) -> &Terms {
        match self {
            Self::DailyLimit(p) => &p.terms,
            Self::Bedtime(p) => &p.terms,
            Self::FocusSession(p) => &p.terms,
            Self::BreakTheLoop(p) => &p.terms,
            Self::EarnIt(p) => &p.terms,
            Self::LockNow(p) => &p.terms,
            Self::AskSomeone(p) => &p.terms,
            Self::BlockWhen(p) => &p.terms,
        }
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

    fn build(value: serde_json::Value) -> Rule {
        serde_json::from_value::<Template>(value)
            .unwrap()
            .into_rule(
                RuleId::new_unchecked("r_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
                PersonId::new_unchecked("p_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
                TimeMs(5000),
            )
            .unwrap()
    }

    #[test]
    fn commitments_default_to_a_day_and_sessions_to_their_end() {
        let target = json!({ "any": [{ "category": "video" }] });
        for value in [
            json!({ "template": "daily_limit", "params": { "target": target, "limit_seconds": 60 } }),
            json!({ "template": "bedtime", "params": { "start": 1320, "end": 420 } }),
            json!({ "template": "break_the_loop",
                    "params": { "target": target, "opens": 3, "within_ms": 600000 } }),
            json!({ "template": "earn_it", "params": {
                "target": target, "limit_seconds": 60,
                "earned": { "events": { "type": "app.focus/session" } },
                "at_least": 1.0, "grants_ms": 60000 } }),
        ] {
            assert_eq!(build(value).retire.delay_ms, DEFAULT_RETIRE_DELAY_MS);
        }
        let focus = build(json!({ "template": "focus_session",
            "params": { "target": target, "duration_ms": 1000 } }));
        assert_eq!(focus.retire.delay_ms, 0);
        assert_eq!(focus.retire.not_before, Some(TimeMs(6000)));
        let limit = build(json!({ "template": "daily_limit", "params": {
            "target": target, "limit_seconds": 60, "name": "Video", "retire": { "delay_ms": 0 } } }));
        assert_eq!(limit.retire.delay_ms, 0);
        assert_eq!(limit.name, "Video");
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
