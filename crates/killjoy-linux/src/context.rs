//! Lightweight Linux context observer for Wi-Fi SSID (`network`) and
//! Do Not Disturb / Focus mode (`focus_mode`).
//!
//! Polls gently on a 15-second cadence and emits [`ObservationKind::Context`]
//! only when a value actually changes (including `""` when disconnected from
//! Wi-Fi, so `Place` and strict `Context` rules can distinguish "not on that
//! Wi-Fi" from "observer unavailable").

use std::time::Duration;

use killjoy_platform::{now_ms, Observation, ObservationKind};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

const POLL_INTERVAL: Duration = Duration::from_secs(15);

/// Spawns a background task reporting `network` (current Wi-Fi SSID or `""`)
/// and `focus_mode` (`"dnd"` or `"off"`, when detectable) until `stop_rx` fires.
pub fn spawn_observer(tx: mpsc::Sender<Observation>, mut stop_rx: watch::Receiver<bool>) {
    tokio::spawn(async move {
        let mut last_network: Option<String> = None;
        let mut last_focus: Option<String> = None;
        let mut ticker = tokio::time::interval(POLL_INTERVAL);
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                _ = stop_rx.changed() => {
                    if *stop_rx.borrow() {
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if let Some(ssid) = read_wifi_ssid().await {
                        if last_network.as_deref() != Some(ssid.as_str()) {
                            last_network = Some(ssid.clone());
                            let obs = Observation::new(
                                now_ms(),
                                ObservationKind::Context {
                                    key: "network".to_owned(),
                                    value: ssid,
                                },
                            );
                            if tx.send(obs).await.is_err() {
                                break;
                            }
                        }
                    }
                    if let Some(focus) = read_focus_mode().await {
                        if last_focus.as_deref() != Some(focus.as_str()) {
                            last_focus = Some(focus.clone());
                            let obs = Observation::new(
                                now_ms(),
                                ObservationKind::Context {
                                    key: "focus_mode".to_owned(),
                                    value: focus,
                                },
                            );
                            if tx.send(obs).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            }
        }
    });
}

/// Reads the active Wi-Fi SSID via `nmcli` (or `iwgetid` fallback).
/// Returns `Some("")` when Wi-Fi is checked and not connected, or `None` when
/// neither tool is installed.
async fn read_wifi_ssid() -> Option<String> {
    if let Ok(out) = Command::new("nmcli")
        .args(["-t", "-f", "active,ssid", "dev", "wifi"])
        .output()
        .await
    {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            return Some(parse_nmcli_ssid(&text));
        }
    }
    if let Ok(out) = Command::new("iwgetid").arg("-r").output().await {
        if out.status.success() {
            return Some(String::from_utf8_lossy(&out.stdout).trim().to_owned());
        }
        // iwgetid exits non-zero when no wireless interface is associated.
        return Some(String::new());
    }
    None
}

pub(crate) fn parse_nmcli_ssid(output: &str) -> String {
    for line in output.lines() {
        if let Some(rest) = line.strip_prefix("yes:") {
            let ssid = rest.replace("\\:", ":").trim().to_owned();
            if !ssid.is_empty() {
                return ssid;
            }
        }
    }
    String::new()
}

/// Reads GNOME Do Not Disturb (`gsettings get org.gnome.desktop.notifications show-banners`).
/// Returns `Some("dnd")` when banners are suppressed, `Some("off")` when enabled,
/// or `None` when unavailable.
async fn read_focus_mode() -> Option<String> {
    let out = Command::new("gsettings")
        .args(["get", "org.gnome.desktop.notifications", "show-banners"])
        .output()
        .await
        .ok()?;
    if !out.status.success() {
        return None;
    }
    match String::from_utf8_lossy(&out.stdout).trim() {
        "false" => Some("dnd".to_owned()),
        "true" => Some("off".to_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_nmcli_active_ssid_and_escaped_colons() {
        assert_eq!(parse_nmcli_ssid("no:Guest\nyes:Office\\:5G\n"), "Office:5G");
        assert_eq!(parse_nmcli_ssid("no:Guest\n"), "");
        assert_eq!(parse_nmcli_ssid(""), "");
    }
}
