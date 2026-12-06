//! Desktop notifications via `org.freedesktop.Notifications` over D-Bus.

use std::collections::HashMap;

use mast_platform::PlatformError;
use zbus::zvariant::Value;

const BUS_NAME: &str = "org.freedesktop.Notifications";
const OBJECT_PATH: &str = "/org/freedesktop/Notifications";
const INTERFACE: &str = "org.freedesktop.Notifications";

/// Formats the notification summary and body for a `block` directive.
pub fn format_block_notification(rule_label: &str, app: &str) -> (String, String) {
    (
        format!("Mast: {rule_label}"),
        format!("Blocked {app} under rule \"{rule_label}\"."),
    )
}

/// Formats the notification summary and body for an `inform` directive.
pub fn format_inform_notification(rule_label: &str, app: &str) -> (String, String) {
    (
        format!("Mast: {rule_label}"),
        format!("Rule \"{rule_label}\" is active for {app}."),
    )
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
                "Mast",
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
    fn formats_block_and_inform_notifications_with_rule_name() {
        let (summary, body) = format_block_notification("Video budget", "firefox");
        assert_eq!(summary, "Mast: Video budget");
        assert!(body.contains("firefox"));
        assert!(body.contains("Video budget"));

        let (summary, body) = format_inform_notification("Bedtime", "discord");
        assert_eq!(summary, "Mast: Bedtime");
        assert!(body.contains("discord"));
        assert!(body.contains("Bedtime"));
    }
}
