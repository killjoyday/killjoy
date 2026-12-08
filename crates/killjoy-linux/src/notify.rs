//! Desktop notifications via `org.freedesktop.Notifications` over D-Bus.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use killjoy_model::TimeMs;
use killjoy_platform::PlatformError;
use zbus::zvariant::Value;

const BUS_NAME: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";

/// How long the same rule and app stay quiet after a notice, so an app that
/// is opened again and again (and closed each time) doesn't flood the person.
pub const NOTICE_INTERVAL: Duration = Duration::from_secs(60);

/// Formats the notification summary and body for a `block` directive: which
/// rule closed the app, and until when.
pub fn format_block_notification(
    rule_label: &str,
    app: &str,
    until: Option<TimeMs>,
    now: TimeMs,
) -> (String, String) {
    (
        format!("{app} is blocked"),
        format!(
            "Killjoy closed {app}: rule \"{rule_label}\" is in force {}.",
            describe_until(until, now)
        ),
    )
}

/// Formats the notification summary and body for an `inform` directive.
pub fn format_inform_notification(
    rule_label: &str,
    app: &str,
    until: Option<TimeMs>,
    now: TimeMs,
) -> (String, String) {
    (
        format!("Killjoy: {rule_label}"),
        format!(
            "Rule \"{rule_label}\" applies to {app} {}.",
            describe_until(until, now)
        ),
    )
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

/// Remembers when each (rule, app) pair was last notified about.
#[derive(Debug, Default)]
pub struct NoticeLimiter {
    last: Mutex<HashMap<(String, String), Instant>>,
}

impl NoticeLimiter {
    /// Whether a notice about `rule` and `app` may go out now; if so, counts
    /// it as sent.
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

/// Returns `true` if a freedesktop notification daemon owns the bus name or is activatable.
pub async fn is_available() -> bool {
    let Ok(conn) = zbus::Connection::session().await else {
        return false;
    };
    let Ok(proxy) = zbus::fdo::DBusProxy::new(&conn).await else {
        return false;
    };
    if let Ok(bus_name) = BUS_NAME.try_into() {
        if let Ok(true) = proxy.name_has_owner(bus_name).await {
            return true;
        }
    }
    proxy
        .list_activatable_names()
        .await
        .map(|names| names.iter().any(|n| n.as_str() == BUS_NAME))
        .unwrap_or(false)
}

/// Sends a desktop notification through `org.freedesktop.Notifications.Notify`.
pub async fn send_notification(summary: &str, body: &str) -> Result<u32, PlatformError> {
    let conn = zbus::Connection::session()
        .await
        .map_err(|e| PlatformError::Unavailable(format!("session D-Bus unavailable: {e}")))?;

    let proxy = zbus::Proxy::new(&conn, BUS_NAME, OBJECT_PATH, INTERFACE)
        .await
        .map_err(|e| PlatformError::Backend(format!("notification proxy error: {e}")))?;

    let actions: Vec<&str> = Vec::new();
    let hints: HashMap<&str, Value<'_>> = HashMap::new();
    let expire_timeout: i32 = 5_000;

    let id: u32 = proxy
        .call(
            "Notify",
            &(
                "Killjoy",
                0u32,
                "",
                summary,
                body,
                actions,
                hints,
                expire_timeout,
            ),
        )
        .await
        .map_err(|e| PlatformError::Backend(format!("Notify call failed: {e}")))?;

    Ok(id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_block_and_inform_notifications_with_rule_and_end() {
        let now = TimeMs(1_796_500_000_000);
        let (summary, body) =
            format_block_notification("Video budget", "firefox", Some(now.plus(60_000)), now);
        assert_eq!(summary, "firefox is blocked");
        assert!(body.contains("Video budget"), "{body}");
        assert!(body.contains("until "), "{body}");

        let (summary, body) = format_inform_notification("Bedtime", "discord", None, now);
        assert_eq!(summary, "Killjoy: Bedtime");
        assert!(body.contains("discord"));
        assert!(body.contains("until it is retired"), "{body}");
    }

    #[test]
    fn ends_far_away_name_the_day() {
        let now = TimeMs(1_796_500_000_000);
        let soon = describe_until(Some(now.plus(TimeMs::MINUTE)), now);
        let later = describe_until(Some(now.plus(3 * TimeMs::DAY)), now);
        let far = describe_until(Some(now.plus(30 * TimeMs::DAY)), now);
        assert!(soon.starts_with("until "), "{soon}");
        assert!(later.split(' ').count() == 3, "{later}");
        assert!(far.split(' ').count() == 4, "{far}");
    }

    #[test]
    fn notices_are_rate_limited_per_rule_and_app() {
        let limiter = NoticeLimiter::default();
        let start = Instant::now();
        assert!(limiter.allow_at("r1", "foot", start));
        assert!(!limiter.allow_at("r1", "foot", start + Duration::from_secs(5)));
        assert!(limiter.allow_at("r1", "firefox", start + Duration::from_secs(5)));
        assert!(limiter.allow_at("r2", "foot", start + Duration::from_secs(5)));
        assert!(limiter.allow_at("r1", "foot", start + NOTICE_INTERVAL));
    }
}
