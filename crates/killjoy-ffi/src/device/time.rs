//! How the node keeps time, and keeping time with a relay on a device with
//! no account (`docs/node.md`, "Time"). Kept apart from the rest of
//! [`Device`] so the Android app can pick these up on their own.

use killjoy_node::api::ClockStatus;

use super::Device;
use crate::types::DeviceError;

/// How the node keeps time.
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct ClockStatusView {
    /// How far the device's own clock is ahead of Killjoy's, in milliseconds:
    /// positive when Killjoy's time is behind. For showing only.
    pub ahead_ms: i64,
    /// Whether something corrects Killjoy's clock: the account's relay, or
    /// with no account the time relay, or with neither the time the phone
    /// itself has from the network. When false, time the device spends off
    /// is lost for good.
    pub corrected: bool,
    /// When the time was last measured since the app started, in
    /// milliseconds since the Unix epoch.
    pub measured_at: Option<i64>,
    /// With no account, the relay asked for the time, if that is turned on.
    pub time_relay: Option<String>,
}

impl From<ClockStatus> for ClockStatusView {
    fn from(c: ClockStatus) -> Self {
        Self {
            ahead_ms: c.ahead_ms,
            corrected: c.corrected,
            measured_at: c.measured_at.map(|t| t.0),
            time_relay: c.time_relay,
        }
    }
}

#[uniffi::export]
impl Device {
    /// How the node keeps time: what `status` reports as `clock`.
    pub fn clock_status(&self) -> Result<ClockStatusView, DeviceError> {
        let node = self.node();
        self.runtime
            .block_on(async { Ok(node.status().await?.clock.into()) })
    }

    /// Turns keeping time with a relay on (its address) or off (`None`)
    /// while this device has no account. Only `GET /v1/time` is asked,
    /// without authentication; nothing about the device is sent. The choice
    /// is remembered across restarts.
    pub fn set_time_relay(&self, relay: Option<String>) -> Result<ClockStatusView, DeviceError> {
        let node = self.node();
        self.runtime
            .block_on(async { Ok(node.set_time_relay(relay).await?.into()) })
    }
}
