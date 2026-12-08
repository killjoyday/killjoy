//! The words of the notice Killjoy shows when it acts, and how often it may
//! show one.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use killjoy_model::TimeMs;

use crate::identity::display_name;

/// How long the same rule and app stay quiet after a notice, so an app that
/// is opened again and again (and blocked each time) doesn't flood the person.
pub const NOTICE_INTERVAL: Duration = Duration::from_secs(60);

/// How long a notice stays on screen unless it is clicked away.
pub const NOTICE_DURATION: Duration = Duration::from_secs(8);

/// The heading and body of a notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NoticeText {
    pub heading: String,
    pub body: String,
}

/// The notice for a `block`: which app, which rule, and until when.
pub fn block_notice(rule_label: &str, app: &str, until: Option<TimeMs>, now: TimeMs) -> NoticeText {
    NoticeText {
        heading: format!("{} is blocked", display_name(app)),
        body: format!(
            "Killjoy rule \"{rule_label}\" is in force {}.",
            describe_until(until, now)
        ),
    }
}

/// The notice for an `inform`.
pub fn inform_notice(
    rule_label: &str,
    app: &str,
    until: Option<TimeMs>,
    now: TimeMs,
) -> NoticeText {
    NoticeText {
        heading: format!("Killjoy: {rule_label}"),
        body: format!(
            "This rule applies to {} {}.",
            display_name(app),
            describe_until(until, now)
        ),
    }
}

/// The notice for a lock-out.
pub fn lock_out_notice(rule_label: &str, until: Option<TimeMs>, now: TimeMs) -> NoticeText {
    NoticeText {
        heading: "This device is locked out".to_owned(),
        body: format!(
            "Killjoy rule \"{rule_label}\" is in force {}. Other windows are kept minimised.",
            describe_until(until, now)
        ),
    }
}

/// "until 21:30", "until Mon 04:00", "until 24 Dec 04:00", or "until it is
/// retired" when the rule has no end in sight, in the local time zone.
pub fn describe_until(until: Option<TimeMs>, now: TimeMs) -> String {
    let local = |t: TimeMs| {
        chrono::DateTime::from_timestamp_millis(t.0).map(|t| t.with_timezone(&chrono::Local))
    };
    let (Some(until), Some(now)) = (until.and_then(local), local(now)) else {
        return "until it is retired".to_owned();
    };
    let days = (until.date_naive() - now.date_naive()).num_days();
    let format = match days {
        ..=0 => "%H:%M",
        1..=6 => "%a %H:%M",
        _ => "%-d %b %H:%M",
    };
    format!("until {}", until.format(format))
}

/// Remembers when each (rule, app) pair was last given a notice.
#[derive(Debug, Default)]
pub struct NoticeLimiter {
    last: Mutex<HashMap<(String, String), Instant>>,
}

impl NoticeLimiter {
    /// Whether a notice about `rule` and `app` may be shown now; if so,
    /// counts it as shown.
    pub fn allow(&self, rule: &str, app: &str) -> bool {
        self.allow_at(rule, app, Instant::now())
    }

    fn allow_at(&self, rule: &str, app: &str, now: Instant) -> bool {
        let Ok(mut last) = self.last.lock() else {
            return true;
        };
        last.retain(|_, at| now.duration_since(*at) < NOTICE_INTERVAL);
        let key = (rule.to_owned(), app.to_owned());
        if last.contains_key(&key) {
            return false;
        }
        last.insert(key, now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_block_notice_names_the_app_and_the_rule() {
        let notice = block_notice(
            "Evening block",
            "Microsoft.WindowsCalculator_8wekyb3d8bbwe!App",
            None,
            TimeMs(1_796_500_000_000),
        );
        assert_eq!(notice.heading, "Calculator is blocked");
        assert_eq!(
            notice.body,
            "Killjoy rule \"Evening block\" is in force until it is retired."
        );
    }

    #[test]
    fn an_end_later_today_is_given_as_a_time() {
        let now = TimeMs(1_796_500_000_000);
        let text = describe_until(Some(TimeMs(now.0 + 60_000)), now);
        assert!(text.starts_with("until "), "{text}");
        // "until HH:MM" unless the minute crossed midnight in the local zone.
        assert!(
            text.len() == "until 00:00".len() || text.contains(' '),
            "{text}"
        );
    }

    #[test]
    fn one_notice_a_minute_per_rule_and_app() {
        let limiter = NoticeLimiter::default();
        let start = Instant::now();
        assert!(limiter.allow_at("r1", "notepad", start));
        assert!(!limiter.allow_at("r1", "notepad", start + Duration::from_secs(30)));
        assert!(limiter.allow_at("r1", "calc", start + Duration::from_secs(30)));
        assert!(limiter.allow_at("r2", "notepad", start + Duration::from_secs(30)));
        assert!(limiter.allow_at("r1", "notepad", start + Duration::from_secs(61)));
    }
}
