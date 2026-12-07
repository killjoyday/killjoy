//! Mast browser extension device core.
//!
//! Runs the real [`mast_node::Node`], [`mast_store::Store`] (in-memory SQLite
//! serialized to and restored from bytes), [`mast_sync`] (`BrowserTransport`
//! on `wasm32`), and [`mast_api::server::router`] inside the extension's
//! background script.

#[cfg(target_arch = "wasm32")]
mod bindings;
pub mod platform;

use std::sync::{Arc, Mutex};

use mast_api::{BrowserDecision, BrowserObservation, WatchMessage};
use mast_node::{Node, NodeConfig, Store};
use mast_platform::{Foreground, Observation, ObservationKind};
use mast_sync::runtime::{self, TaskHandle};
use serde::Serialize;
use tokio::sync::broadcast;

use crate::platform::BrowserPlatform;

/// Wire response returned by [`ExtensionDevice::api`].
#[derive(Debug, Clone, Serialize)]
pub struct ApiResponse {
    pub status: u16,
    pub body: serde_json::Value,
}

/// Device node and in-process local API router for the browser extension.
pub struct ExtensionDevice {
    node: Arc<Node>,
    router: mast_api::server::Router,
    run_task: Mutex<Option<TaskHandle>>,
    locked: Mutex<bool>,
}

impl ExtensionDevice {
    /// Opens the extension device from a serialized SQLite image (`db_bytes`,
    /// empty on first start), creating or resuming its identity, store,
    /// engine, and local API router.
    pub fn open(
        db_bytes: &[u8],
        device_name: String,
        zone: String,
        accounts_url: Option<String>,
    ) -> Result<Self, String> {
        let store = Store::open_from_bytes(db_bytes).map_err(|e| e.to_string())?;
        let platform = Arc::new(BrowserPlatform::new());
        let mut config = NodeConfig::new("", device_name, zone, platform);
        if let Some(url) = accounts_url.filter(|s| !s.trim().is_empty()) {
            config = config.with_accounts_url(url);
        }
        Self::open_with_config(config, store)
    }

    /// Opens the extension device with an explicit [`NodeConfig`] and [`Store`]
    /// (used by tests to inject a fake clock or custom transport).
    pub fn open_with_config(config: NodeConfig, store: Store) -> Result<Self, String> {
        let node = Arc::new(Node::open_with_store(config, store).map_err(|e| e.to_string())?);
        let router = mast_api::server::router(Arc::clone(&node) as Arc<dyn mast_api::Backend>);
        Ok(Self {
            node,
            router,
            run_task: Mutex::new(None),
            locked: Mutex::new(false),
        })
    }

    pub fn node(&self) -> &Arc<Node> {
        &self.node
    }

    /// Starts [`Node::run`] in the background (idempotent if already running).
    pub fn start(&self) {
        let mut guard = self.run_task.lock().unwrap_or_else(|e| e.into_inner());
        if guard.is_some() {
            return;
        }
        let node = Arc::clone(&self.node);
        let handle = runtime::spawn(async move {
            let _ = node.run().await;
        });
        *guard = Some(handle);
    }

    /// Stops [`Node::run`], flushing the tracker's open intervals.
    pub fn stop(&self) {
        self.node.shutdown();
        if let Some(handle) = self
            .run_task
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            handle.abort();
        }
    }

    /// Dispatches one local API request through `mast_api::server::router`.
    pub async fn api(&self, method: &str, path: &str, body: Option<Vec<u8>>) -> ApiResponse {
        let (status, bytes) = mast_api::server::dispatch(&self.router, method, path, body).await;
        let body = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|_| {
                serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
            })
        };
        ApiResponse { status, body }
    }

    /// Subscribes to live [`WatchMessage`] broadcasts from the node.
    pub fn watch(&self) -> broadcast::Receiver<WatchMessage> {
        self.node.watch()
    }

    /// Records the currently focused browser tab observation into `Tracker`
    /// and returns the immediate [`BrowserDecision`] to enforce on that tab.
    pub async fn observe_tab(
        &self,
        observation: BrowserObservation,
    ) -> Result<BrowserDecision, String> {
        observation.check().map_err(|e| e.to_string())?;
        let fg = Foreground {
            app: observation.browser.clone(),
            title: if observation.incognito {
                None
            } else {
                observation.title.clone()
            },
            domain: observation.domain.clone(),
            section: observation.section.clone(),
            pid: None,
            audible: observation.audible,
            video: observation.video,
        };
        self.node
            .observe(Observation::new(
                observation.at,
                ObservationKind::Foreground(Some(fg)),
            ))
            .await
            .map_err(|e| e.to_string())?;
        self.node
            .browser_decide(&observation)
            .await
            .map_err(|e| e.to_string())
    }

    /// Evaluates what rules currently require for a tab (for example an open
    /// block page) without changing the tracker's foreground activity.
    pub async fn decide_tab(
        &self,
        observation: &BrowserObservation,
    ) -> Result<BrowserDecision, String> {
        self.node
            .browser_decide(observation)
            .await
            .map_err(|e| e.to_string())
    }

    /// Records that no browser window is focused.
    pub async fn observe_unfocused(&self) -> Result<(), String> {
        let now = mast_platform::now_ms();
        self.node
            .observe(Observation::new(now, ObservationKind::Foreground(None)))
            .await
            .map_err(|e| e.to_string())
    }

    /// Feeds a `chrome.idle` state (`"active"`, `"idle"`, or `"locked"`) into
    /// the node's tracker.
    pub async fn observe_idle_state(&self, state: &str) -> Result<(), String> {
        let now = mast_platform::now_ms();
        let (unlock_first, kind) = {
            let mut locked = self.locked.lock().unwrap_or_else(|e| e.into_inner());
            match state {
                "locked" => {
                    *locked = true;
                    (false, ObservationKind::Locked)
                }
                "idle" => {
                    let was_locked = *locked;
                    *locked = false;
                    (was_locked, ObservationKind::Idle)
                }
                "active" => {
                    if *locked {
                        *locked = false;
                        (false, ObservationKind::Unlocked)
                    } else {
                        (false, ObservationKind::Active)
                    }
                }
                other => return Err(format!("unknown idle state: {other}")),
            }
        };
        if unlock_first {
            self.node
                .observe(Observation::new(now, ObservationKind::Unlocked))
                .await
                .map_err(|e| e.to_string())?;
        }
        self.node
            .observe(Observation::new(now, kind))
            .await
            .map_err(|e| e.to_string())
    }

    /// Runs one periodic node tick (tracker heartbeat, clock save, heartbeats,
    /// totals, pruning, and rule evaluation).
    pub async fn tick(&self) -> Result<(), String> {
        self.node.tick().await.map_err(|e| e.to_string())
    }

    /// Flushes any pending outbox events to the relay (or loopback if standalone).
    pub async fn flush_outbox(&self) -> Result<usize, String> {
        self.node.flush_outbox().await.map_err(|e| e.to_string())
    }

    /// Updates the device's IANA time zone.
    pub async fn set_zone(&self, zone: String) -> Result<(), String> {
        self.node.set_zone(zone).await.map_err(|e| e.to_string())
    }

    /// Returns `true` when this device has joined or created a synced account.
    pub fn has_account(&self) -> Result<bool, String> {
        self.node.has_account().map_err(|e| e.to_string())
    }

    /// Cumulative row modification count in the underlying SQLite store.
    pub fn change_count(&self) -> Result<u64, String> {
        self.node.store_change_count().map_err(|e| e.to_string())
    }

    /// Serializes the SQLite store into bytes for persistence in IndexedDB.
    pub fn snapshot(&self) -> Result<(u64, Vec<u8>), String> {
        self.node.snapshot_store().map_err(|e| e.to_string())
    }
}

impl Drop for ExtensionDevice {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mast_model::TimeMs;
    use mast_node::{Clock, FakeClock};

    #[tokio::test]
    async fn browser_device_observes_enforces_uses_ways_and_survives_snapshot_reload() {
        let start = TimeMs(1_796_500_000_000);
        let clock = Arc::new(FakeClock::new(start));
        let store = Store::open_from_bytes(&[]).unwrap();
        let cfg = NodeConfig::new("", "Chromium", "Etc/UTC", Arc::new(BrowserPlatform::new()))
            .with_clock(clock.clone());
        let dev = ExtensionDevice::open_with_config(cfg, store).unwrap();

        // Status through the real mast-api router reports honest browser capabilities.
        let status = dev.api("GET", "/status", None).await;
        assert_eq!(status.status, 200);
        assert_eq!(status.body["device_name"], "Chromium");
        assert_eq!(status.body["capabilities"]["platform"], "browser");
        assert!(status.body["account"].is_null());

        // Observe YouTube for 10 seconds, then switch to example.com to close the interval.
        let yt_obs = BrowserObservation {
            browser: "chromium".into(),
            domain: Some("youtube.com".into()),
            section: Some("watch".into()),
            title: Some("Video".into()),
            at: start,
            incognito: false,
            audible: false,
            video: true,
        };
        let dec = dev.observe_tab(yt_obs.clone()).await.unwrap();
        assert!(dec.allowed);
        clock.advance(10_000);
        dev.tick().await.unwrap();

        let ex_obs = BrowserObservation {
            browser: "chromium".into(),
            domain: Some("example.com".into()),
            section: None,
            title: Some("Example".into()),
            at: clock.now(),
            incognito: false,
            audible: false,
            video: false,
        };
        dev.observe_tab(ex_obs).await.unwrap();
        dev.flush_outbox().await.unwrap();

        // Add a block on youtube.com with a pass way through via the local API router.
        let add_body = serde_json::json!({
            "kind": "block",
            "name": "No YouTube",
            "target": { "any": [{ "domain": "youtube.com" }] },
            "action": [{ "do": "block", "close": false }],
            "retire": { "delay_ms": 0 }
        });
        let added = dev
            .api(
                "POST",
                "/rules",
                Some(serde_json::to_vec(&add_body).unwrap()),
            )
            .await;
        assert_eq!(added.status, 200, "body: {}", added.body);
        let rule_id = added.body["rule"]["id"].as_str().unwrap().to_owned();
        dev.flush_outbox().await.unwrap();

        // Deciding on YouTube now returns the block restriction.
        let blocked = dev.decide_tab(&yt_obs).await.unwrap();
        assert!(!blocked.allowed);
        assert_eq!(blocked.restrictions[0].rule.as_str(), rule_id);
        assert_eq!(blocked.restrictions[0].name, "No YouTube");

        // Snapshot SQLite to bytes and reopen a fresh device (simulating SW kill + restart).
        let (changes, bytes) = dev.snapshot().unwrap();
        assert!(changes > 0);
        assert!(!bytes.is_empty());
        drop(dev);

        let restored_store = Store::open_from_bytes(&bytes).unwrap();
        let restored_cfg =
            NodeConfig::new("", "Chromium", "Etc/UTC", Arc::new(BrowserPlatform::new()))
                .with_clock(clock.clone());
        let restored = ExtensionDevice::open_with_config(restored_cfg, restored_store).unwrap();

        // Usage and block survived the restart intact.
        let summary = restored
            .api(
                "GET",
                &format!(
                    "/usage/summary?from={}&to={}&group_by=service",
                    start.0 - 60_000,
                    clock.now().0 + 60_000
                ),
                None,
            )
            .await;
        assert_eq!(summary.status, 200);
        let groups = summary.body["groups"].as_array().unwrap();
        let yt_secs = groups
            .iter()
            .find(|g| g["key"] == "youtube")
            .and_then(|g| g["seconds"].as_u64())
            .unwrap_or(0);
        assert!(yt_secs >= 10, "expected >= 10s youtube, got {summary:?}");

        let still_blocked = restored.decide_tab(&yt_obs).await.unwrap();
        assert!(!still_blocked.allowed);
    }
}
