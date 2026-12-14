//! Request and response types for the browser extension endpoints
//! (`POST /v1/browser/observation`, `/v1/browser/decide` and `/v1/browser/heartbeat`).

use killjoy_engine::Activity;
use killjoy_model::{Action, RuleId, TimeMs};
use serde::{Deserialize, Serialize};

use crate::ApiError;

/// `POST /v1/browser/observation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserObservation {
    /// The browser's app identity as the platform reports it (for example
    /// `firefox`, `chromium`, `google-chrome`, `brave-browser`).
    pub browser: String,
    /// The registrable host of the active tab of the focused browser window,
    /// or `None` when the browser shows no web page or is not active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    /// A catalogue section id within the site's service (for example
    /// `shorts`), or `None` when outside a known section.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section: Option<String>,
    /// The active tab's title, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// When the observation was taken, in milliseconds since the Unix epoch.
    pub at: TimeMs,
    /// Whether the active tab is in a private/incognito window.
    #[serde(default)]
    pub incognito: bool,
    /// Whether the active tab is playing sound. Time spent idle in front of
    /// an audible tab counts as usage (passive video); idle and silent
    /// doesn't.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audible: bool,
    /// Whether a video the person can plainly see is playing in the active
    /// tab, with or without sound (`docs/browser.md`, "Muted video"). Idle
    /// time in front of it counts as it does for sound. Absent means false:
    /// an extension that predates it never sends it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub video: bool,
}

impl BrowserObservation {
    pub fn check(&self) -> Result<(), ApiError> {
        if self.browser.trim().is_empty() {
            return Err(ApiError::bad_request("browser must not be empty"));
        }
        Ok(())
    }
}

/// One restricting block as returned to the browser extension.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BrowserRestriction {
    pub rule: RuleId,
    /// Human-readable rule name, when set.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Short human-readable explanation of why the rule is restricting this
    /// activity, when available.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The rule's preferred actions, in order. The extension enforces the
    /// first action it supports.
    pub action: Vec<Action>,
    /// When the restriction is expected to lift, if known (for example a
    /// schedule end, focus session end, day reset or pending retirement).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ends_at: Option<TimeMs>,
}

/// Response to `POST /v1/browser/observation`: the resolved activity and the
/// decision the browser should enforce right now.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct BrowserDecision {
    /// `true` when no block restricts the observed activity.
    pub allowed: bool,
    /// The activity as the node resolved it (browser app, domain, service,
    /// category, section).
    pub activity: Activity,
    /// Every block currently restricting this activity, ordered by rule id.
    #[serde(default)]
    pub restrictions: Vec<BrowserRestriction>,
    /// Section ids within `activity.service` whose entry points should be
    /// hidden via CSS (`hide_section` rules in force for this service), even
    /// when the current page is outside those sections.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_sections: Vec<String>,
}

/// `POST /v1/browser/heartbeat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserHeartbeat {
    /// The browser's app identity as the platform reports it.
    pub browser: String,
    /// Whether the extension is installed and enabled.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Whether the extension is permitted to run in private/incognito windows.
    #[serde(default)]
    pub incognito_allowed: bool,
    /// Extension version string, when reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub extension_version: Option<String>,
    /// When the heartbeat was sent, in milliseconds since the Unix epoch.
    pub at: TimeMs,
}

fn default_true() -> bool {
    true
}

impl BrowserHeartbeat {
    pub fn check(&self) -> Result<(), ApiError> {
        if self.browser.trim().is_empty() {
            return Err(ApiError::bad_request("browser must not be empty"));
        }
        Ok(())
    }
}

/// Response to `POST /v1/browser/heartbeat`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowserHeartbeatAck {
    /// Both the node and the native host must support read-only tab checks.
    #[serde(default)]
    pub can_decide: bool,
    /// Current node time estimate, in milliseconds since the Unix epoch.
    pub now: TimeMs,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The native host and the node can be different builds: an
    /// observation without `video` reads as none, and one with a field this
    /// build doesn't know still reads.
    #[test]
    fn observations_with_and_without_video_read() {
        let old: BrowserObservation = serde_json::from_value(serde_json::json!({
            "browser": "firefox", "domain": "youtube.com", "at": 5, "audible": true
        }))
        .unwrap();
        assert!(old.audible && !old.video);
        let new: BrowserObservation = serde_json::from_value(serde_json::json!({
            "browser": "firefox", "at": 5, "video": true, "later": 1
        }))
        .unwrap();
        assert!(new.video && !new.audible);
        // Not playing is left out, as `audible` is.
        let quiet = serde_json::to_value(&old).unwrap();
        assert!(quiet.get("video").is_none());
    }
}
