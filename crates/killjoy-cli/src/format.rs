//! Human-readable output: durations, local times, targets, actions and tables.

use chrono::{Local, TimeZone};
use killjoy_model::{
    Action, Cmp, Condition, Matcher, RetireTerms, Rule, RuleKind, Source, Target, TimeMs, Window,
};

/// `1h 20m`, `45m`, `30s`, `2d 3h`.
pub fn duration_secs(seconds: u64) -> String {
    let (d, h, m, s) = (
        seconds / 86_400,
        seconds % 86_400 / 3600,
        seconds % 3600 / 60,
        seconds % 60,
    );
    match (d, h, m) {
        (0, 0, 0) => format!("{s}s"),
        (0, 0, m) => format!("{m}m"),
        (0, h, 0) => format!("{h}h"),
        (0, h, m) => format!("{h}h {m}m"),
        (d, 0, _) => format!("{d}d"),
        (d, h, _) => format!("{d}d {h}h"),
    }
}

pub fn duration_ms(ms: u64) -> String {
    duration_secs(ms / 1000)
}

/// A local time: `14:05` today, `2026-12-07 14:05` otherwise.
pub fn time(t: TimeMs) -> String {
    match Local.timestamp_millis_opt(t.0).single() {
        Some(local) if local.date_naive() == Local::now().date_naive() => {
            local.format("%H:%M").to_string()
        }
        Some(local) => local.format("%Y-%m-%d %H:%M").to_string(),
        None => t.0.to_string(),
    }
}

/// A local time with seconds, for streams.
pub fn clock(t: TimeMs) -> String {
    match Local.timestamp_millis_opt(t.0).single() {
        Some(local) => local.format("%H:%M:%S").to_string(),
        None => t.0.to_string(),
    }
}

pub fn matcher(m: &Matcher) -> String {
    match m {
        Matcher::Category(v) => format!("category:{v}"),
        Matcher::Service(v) => format!("service:{v}"),
        Matcher::App(v) => format!("app:{v}"),
        Matcher::Domain(v) => format!("domain:{v}"),
        Matcher::Section { service, section } => format!("section:{service}/{section}"),
        Matcher::Device(c) => format!("device:{c}"),
        Matcher::Local { device, .. } => format!("local selection on {device}"),
    }
}

/// A mapping in words: "put domain:x under category games".
pub fn mapping(m: &killjoy_model::Mapping) -> String {
    use killjoy_model::{Label, MappingOp};
    let label = match &m.label {
        Label::Category(c) => format!("category {c}"),
        Label::Service(s) => format!("service {s}"),
    };
    match m.op {
        MappingOp::Add => format!("put {} under {label}", matcher(&m.member)),
        MappingOp::Remove => format!("take {} out of {label}", matcher(&m.member)),
    }
}

/// What a proposed mapping would do to the rules, in words, or nothing if
/// it changes no block.
pub fn mapping_effect(e: &killjoy_api::MappingEffect) -> Option<String> {
    let names = |rules: &[killjoy_api::NamedRule]| {
        rules
            .iter()
            .map(|r| format!("\"{}\"", r.name))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let mut parts = Vec::new();
    if !e.brings_under.is_empty() {
        parts.push(format!(
            "brings it under {} at once",
            names(&e.brings_under)
        ));
    }
    if !e.takes_out_of.is_empty() {
        parts.push(format!(
            "takes it out of {}, each after its own delay",
            names(&e.takes_out_of)
        ));
    }
    (!parts.is_empty()).then(|| parts.join("; "))
}

pub fn matchers(ms: &[Matcher]) -> String {
    ms.iter().map(matcher).collect::<Vec<_>>().join(", ")
}

pub fn target(t: &Target) -> String {
    match t {
        Target::Any(ms) if ms.is_empty() => "nothing".into(),
        Target::Any(ms) => matchers(ms),
        Target::AllExcept(ms) if ms.is_empty() => "everything".into(),
        Target::AllExcept(ms) => format!("everything except {}", matchers(ms)),
    }
}

pub fn action(a: &Action) -> String {
    match a {
        Action::Wait { seconds } => format!("wait {}", duration_secs(u64::from(*seconds))),
        Action::Task { kind } => format!("task {kind}"),
        Action::SlowNetwork { kbps } => format!("slow network to {kbps} kbps"),
        Action::Block { close: true } => "block and close".into(),
        Action::LockOut { allow, .. } if !allow.is_empty() => {
            format!("lock out except {}", matchers(allow))
        }
        other => other.name().replace('_', " "),
    }
}

pub fn actions(a: &[Action]) -> String {
    a.iter().map(action).collect::<Vec<_>>().join(", then ")
}

/// When a condition holds, in words: `over 45m a day`, `Mon-Fri 09:00-17:00`.
pub fn condition(c: &Condition) -> String {
    let minute = |m: u16| format!("{:02}:{:02}", m / 60, m % 60);
    match c {
        Condition::Always => "always".into(),
        Condition::All(parts) => parts
            .iter()
            .map(condition)
            .collect::<Vec<_>>()
            .join(" and "),
        Condition::Any(parts) => parts.iter().map(condition).collect::<Vec<_>>().join(" or "),
        Condition::Not(inner) => format!("not ({})", condition(inner)),
        Condition::Schedule(s) => {
            const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
            let days: Vec<&str> = s
                .days
                .iter()
                .filter_map(|d| DAYS.get(usize::from(*d).wrapping_sub(1)).copied())
                .collect();
            let days = if days.is_empty() {
                "every day".to_owned()
            } else {
                days.join(", ")
            };
            format!("{days} {}-{}", minute(s.start), minute(s.end))
        }
        Condition::Between { from, to } => format!("from {} to {}", time(*from), time(*to)),
        Condition::Context(c) => format!("while {} is {}", c.key, c.is),
        Condition::Aggregate(a) => {
            let cmp = match a.cmp {
                Cmp::Over => "over",
                Cmp::AtLeast => "at least",
                Cmp::Under => "under",
            };
            let amount = match &a.source {
                Source::TargetSeconds => duration_secs(a.value.max(0.0) as u64),
                Source::TargetOpens => format!("{} opens", a.value),
                Source::TargetItems => format!("{} items", a.value),
                Source::Events { kind, .. } => format!("{} of {kind}", a.value),
            };
            let window = match a.window {
                Window::Day => "a day".to_owned(),
                Window::Week => "a week".to_owned(),
                Window::Hour => "an hour".to_owned(),
                Window::Session => "a session".to_owned(),
                Window::RollingMs(ms) => format!("in {}", duration_ms(ms)),
            };
            format!("{cmp} {amount} {window}")
        }
        Condition::Device(killjoy_model::DeviceMatch::Client(id)) => format!("on device {id}"),
        Condition::Device(killjoy_model::DeviceMatch::Platform(p)) => format!("on {p}"),
        Condition::Place(pc) => format!("at {}", pc.name),
    }
}

/// What a rule would do, in one sentence: `Block and close video when over
/// 45m a day; retiring takes 1d delay.`
pub fn rule(r: &Rule) -> String {
    match r.kind {
        RuleKind::Allow => format!("Always allow {}.", target(&r.target)),
        RuleKind::Block => {
            let when = match r.when {
                Condition::Always => String::new(),
                ref when => format!(" when {}", condition(when)),
            };
            format!(
                "{} {}{when}; retiring takes {}.",
                capitalize(&actions(&r.action)),
                target(&r.target),
                retire_terms(&r.retire)
            )
        }
    }
}

fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

pub fn retire_terms(t: &RetireTerms) -> String {
    let mut parts = vec![if t.delay_ms == 0 {
        "no delay".to_owned()
    } else {
        format!("{} delay", duration_ms(t.delay_ms))
    }];
    if let Some(at) = t.not_before {
        parts.push(format!("not before {}", time(at)));
    }
    if let Some(p) = &t.approver {
        parts.push(format!("approval by {p}"));
    }
    if let Some(ev) = &t.or_event {
        parts.push(format!("or {} from {}", ev.kind, ev.from));
    }
    parts.join(", ")
}

/// Columns separated by two spaces, each as wide as its widest cell.
pub struct Table {
    rows: Vec<Vec<String>>,
}

impl Table {
    pub fn new(header: &[&str]) -> Self {
        Self {
            rows: vec![header.iter().map(|h| h.to_string()).collect()],
        }
    }

    pub fn row(&mut self, cells: Vec<String>) {
        self.rows.push(cells);
    }

    pub fn print(&self) {
        self.print_from(0);
    }

    /// Prints without the header row.
    pub fn print_body(&self) {
        self.print_from(1);
    }

    fn print_from(&self, first: usize) {
        let columns = self.rows.iter().map(Vec::len).max().unwrap_or(0);
        let widths: Vec<usize> = (0..columns)
            .map(|c| {
                self.rows[first..]
                    .iter()
                    .filter_map(|r| r.get(c))
                    .map(|cell| cell.chars().count())
                    .max()
                    .unwrap_or(0)
            })
            .collect();
        for row in &self.rows[first..] {
            let mut line = String::new();
            for (c, cell) in row.iter().enumerate() {
                if c + 1 == row.len() {
                    line.push_str(cell);
                } else {
                    line.push_str(&format!("{cell:<width$}  ", width = widths[c]));
                }
            }
            println!("{}", line.trim_end());
        }
    }
}

/// A length of time in words: `10 minutes`, `1 hour`, `1 hour 30 minutes`.
pub fn spoken(ms: i64) -> String {
    let seconds = ms / 1000;
    let unit = |count: i64, name: &str| {
        if count == 1 {
            format!("1 {name}")
        } else {
            format!("{count} {name}s")
        }
    };
    match seconds {
        s if s < 60 => unit(s, "second"),
        s if s % 86_400 == 0 => unit(s / 86_400, "day"),
        s if s % 3600 == 0 => unit(s / 3600, "hour"),
        s if s < 3600 => unit(s / 60, "minute"),
        s => format!(
            "{} {}",
            unit(s / 3600, "hour"),
            unit(s % 3600 / 60, "minute")
        ),
    }
}

fn times(count: u32) -> String {
    if count == 1 {
        "once".into()
    } else {
        format!("{count} times")
    }
}

fn cap_per(per: killjoy_api::WayPer) -> &'static str {
    match per {
        killjoy_api::WayPer::Day => "a day",
        killjoy_api::WayPer::Week => "a week",
    }
}

/// A rule's way through as a sentence, in the Android app's words.
pub fn way(way: &killjoy_api::WayThrough) -> String {
    use killjoy_api::WayHow;
    let opens = spoken(i64::from(way.opens_minutes) * TimeMs::MINUTE);
    let capped = way
        .cap
        .map(|cap| format!(", up to {} {}", times(cap.count), cap_per(cap.per)))
        .unwrap_or_default();
    match &way.how {
        WayHow::Ask { wait_minutes } if *wait_minutes > 0 => format!(
            "Asking opens it for {opens} once you've waited {}{capped}.",
            spoken(i64::from(*wait_minutes) * TimeMs::MINUTE)
        ),
        WayHow::Ask { .. } => match way.cap {
            None => format!("Asking opens it for {opens}."),
            Some(cap) if cap.count == 1 => {
                format!("1 pass {} opens it for {opens}.", cap_per(cap.per))
            }
            Some(cap) => format!(
                "{} passes {} open it for {opens} each.",
                cap.count,
                cap_per(cap.per)
            ),
        },
        WayHow::Tag { .. } => format!("Scanning your tag opens it for {opens}{capped}."),
        WayHow::Earn {
            apps,
            categories,
            minutes,
        } => {
            let by: Vec<&str> = apps.iter().chain(categories).map(String::as_str).collect();
            let by = match by.as_slice() {
                [] => "something you choose".to_owned(),
                [one] => (*one).to_owned(),
                [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
            };
            format!(
                "{} of {by} earns {opens} of it, once a day.",
                capitalize(&spoken(i64::from(*minutes) * TimeMs::MINUTE))
            )
        }
        WayHow::Approval { condition, .. } => {
            let cond = condition
                .as_deref()
                .map(|c| format!(" ({c})"))
                .unwrap_or_default();
            format!("Approval opens it for {opens}{capped}{cond}.")
        }
    }
}

/// Where a way through stands, in the Android block screen's words, and the
/// command that uses it, if one can now.
pub fn way_state(
    state: &killjoy_api::WayState,
    rule: &killjoy_model::RuleId,
    now: TimeMs,
) -> Vec<String> {
    use killjoy_api::{RelayWait, WayHow};
    let way = &state.way;
    let opens = spoken(i64::from(way.opens_minutes) * TimeMs::MINUTE);
    let left = state
        .used
        .zip(way.cap)
        .map(|(used, cap)| cap.count.saturating_sub(used));
    let window = match way.cap.map(|cap| cap.per) {
        Some(killjoy_api::WayPer::Week) => "this week",
        _ => "today",
    };
    let reach = "once this device reaches the relay";
    if let Some(wait) = state.waiting_for_relay {
        return vec![match (&way.how, wait) {
            (WayHow::Ask { wait_minutes: 0 }, _) => {
                format!("You've used a pass. It opens for {opens} {reach}.")
            }
            (WayHow::Ask { wait_minutes }, RelayWait::Ask) => format!(
                "You've asked. The {} wait starts {reach}, and then it opens for {opens}.",
                spoken(i64::from(*wait_minutes) * TimeMs::MINUTE)
            ),
            (WayHow::Ask { .. }, RelayWait::Use) => {
                format!("You've asked and the wait is over. It opens for {opens} {reach}.")
            }
            (WayHow::Tag { .. }, _) => {
                format!("Your tag has been read. It opens for {opens} {reach}.")
            }
            (WayHow::Earn { .. }, _) => {
                format!("You've asked for your earned time. It opens for {opens} {reach}.")
            }
            (WayHow::Approval { .. }, _) => {
                "Unlock request recorded. Waiting to reach the relay.".to_owned()
            }
        }];
    }
    match &way.how {
        WayHow::Ask { wait_minutes } => {
            let passes = *wait_minutes == 0;
            if let Some(at) = state.opens_at {
                return vec![format!("You asked. It opens at {}, for {opens}.", time(at))];
            }
            if left == Some(0) {
                return vec![if passes {
                    format!("No passes left {window}.")
                } else {
                    format!("You've asked as often as this rule allows {window}.")
                }];
            }
            if passes {
                let count = way.cap.map_or(0, |cap| cap.count);
                vec![
                    format!(
                        "{} of {count} {} left {window}. A pass opens it for {opens}.",
                        left.unwrap_or(count),
                        if count == 1 { "pass" } else { "passes" }
                    ),
                    format!("Use one with: killjoy rule pass {rule}"),
                ]
            } else {
                let wait = i64::from(*wait_minutes) * TimeMs::MINUTE;
                let note = left
                    .map(|left| format!(" You can ask {} more {window}.", times(left)))
                    .unwrap_or_default();
                vec![
                    format!(
                        "Ask now and it opens at {}, for {opens}.{note}",
                        time(now.plus(wait))
                    ),
                    format!("Ask with: killjoy rule ask {rule}"),
                ]
            }
        }
        WayHow::Tag { .. } => {
            vec![
                "This rule opens with an NFC tag, which only the phone that made it can scan."
                    .into(),
            ]
        }
        WayHow::Earn { minutes, .. } => {
            let needed = u64::from(*minutes) * 60;
            let earned = state.earned_seconds.map(u64::from);
            let mut lines = if state.used.unwrap_or(0) > 0 {
                vec!["Today's earned time has been used.".into()]
            } else if earned.is_some_and(|e| e >= needed) {
                vec![
                    format!("You've earned {opens} of it today. It starts when you say."),
                    format!("Use it with: killjoy rule claim {rule}"),
                ]
            } else {
                let mut lines = vec![self::way(way)];
                if let Some(earned) = earned {
                    lines.push(format!(
                        "{} so far today on this device.",
                        duration_secs(earned / 60 * 60)
                    ));
                }
                lines
            };
            if state.arrived_late {
                lines.push("This claim arrived too late to count: it reached the relay after the day it was earned for.".into());
            }
            lines
        }
        WayHow::Approval { condition, .. } => {
            let mut lines = Vec::new();
            if let Some(cond) = condition {
                lines.push(format!("Condition: {cond}"));
            }
            if state.approver_valid == Some(false) {
                lines.push("The approver on this rule no longer has access.".into());
                return lines;
            }
            if let Some(open) = &state.open_request {
                lines.push(format!(
                    "Request {} is waiting for approval (expires at {}).",
                    open.event,
                    time(open.expires_at)
                ));
                return lines;
            }
            if let Some(ans) = &state.last_answer {
                if ans.decision == killjoy_model::UnlockDecision::Decline {
                    let note = ans
                        .note
                        .as_deref()
                        .map(|n| format!(": {n}"))
                        .unwrap_or_default();
                    lines.push(format!("Last request was declined{note}."));
                }
            }
            if let Some(retry) = state.retry_after.filter(|t| *t > now) {
                lines.push(format!("You can ask again at {}.", time(retry)));
                return lines;
            }
            if left == Some(0) {
                lines.push(format!("No unlocks left {window}."));
                return lines;
            }
            lines.push(format!("Ask with: killjoy unlock request {rule}"));
            lines
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration_secs(0), "0s");
        assert_eq!(duration_secs(30), "30s");
        assert_eq!(duration_secs(45 * 60), "45m");
        assert_eq!(duration_secs(80 * 60), "1h 20m");
        assert_eq!(duration_secs(2 * 3600), "2h");
        assert_eq!(duration_secs(86_400 + 3 * 3600), "1d 3h");
    }

    #[test]
    fn targets() {
        assert_eq!(target(&Target::AllExcept(vec![])), "everything");
        assert_eq!(
            target(&Target::Any(vec![Matcher::Category("video".into())])),
            "category:video"
        );
    }
}
