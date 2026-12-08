//! Killjoy browser extension device core.
//!
//! Runs the real [`killjoy_node::Node`], [`killjoy_store::Store`] (in-memory SQLite
//! serialized to and restored from bytes), [`killjoy_sync`] (`BrowserTransport`
//! on `wasm32`), and [`killjoy_api::server::router`] inside the extension's
//! background script.

#[cfg(target_arch = "wasm32")]
mod bindings;
pub mod persist;
pub mod platform;

use std::sync::{Arc, Mutex};

use killjoy_api::{BrowserDecision, BrowserObservation, WatchMessage};
use killjoy_node::{Node, NodeConfig, Store};
use killjoy_platform::{Foreground, Observation, ObservationKind};
use killjoy_sync::runtime::{self, TaskHandle};
use killjoy_sync::{default_transport, DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT};
use serde::Serialize;
use tokio::sync::broadcast;

use crate::persist::{PersistingTransport, SnapshotController, SnapshotPersister};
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
    router: killjoy_api::server::Router,
    snapshots: Option<Arc<SnapshotController>>,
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
        Self::open_with_persister(db_bytes, device_name, zone, accounts_url, None)
    }

    /// Opens the extension device with an optional [`SnapshotPersister`]. When
    /// present, every mutating HTTP request to the relay or accounts service
    /// persists dirty SQLite changes first so the relay never moves ahead of
    /// IndexedDB.
    pub fn open_with_persister(
        db_bytes: &[u8],
        device_name: String,
        zone: String,
        accounts_url: Option<String>,
        persister: Option<Arc<dyn SnapshotPersister>>,
    ) -> Result<Self, String> {
        let store = Store::open_from_bytes(db_bytes).map_err(|e| e.to_string())?;
        let platform = Arc::new(BrowserPlatform::new());
        let mut config = NodeConfig::new("", device_name, zone, platform);
        if let Some(url) = accounts_url.filter(|s| !s.trim().is_empty()) {
            config = config.with_accounts_url(url);
        }
        Self::open_with_config_and_persister(config, store, persister, !db_bytes.is_empty())
    }

    /// Opens the extension device with an explicit [`NodeConfig`] and [`Store`]
    /// (used by tests to inject a fake clock or custom transport).
    pub fn open_with_config(config: NodeConfig, store: Store) -> Result<Self, String> {
        Self::open_with_config_and_persister(config, store, None, false)
    }

    /// Opens the extension device with an explicit [`NodeConfig`], [`Store`],
    /// and optional [`SnapshotPersister`].
    pub fn open_with_config_and_persister(
        mut config: NodeConfig,
        store: Store,
        persister: Option<Arc<dyn SnapshotPersister>>,
        restored_from_existing: bool,
    ) -> Result<Self, String> {
        let snapshots = if let Some(persister) = persister {
            let controller = Arc::new(SnapshotController::new(
                store.clone(),
                persister,
                restored_from_existing,
            ));
            let base_transport = match config.transport.take() {
                Some(t) => t,
                None => default_transport(DEFAULT_CONNECT_TIMEOUT, DEFAULT_READ_TIMEOUT)
                    .map_err(|e| e.to_string())?,
            };
            config = config.with_transport(Arc::new(PersistingTransport::new(
                base_transport,
                Arc::clone(&controller),
            )));
            Some(controller)
        } else {
            None
        };
        let node = Arc::new(Node::open_with_store(config, store).map_err(|e| e.to_string())?);
        let router =
            killjoy_api::server::router(Arc::clone(&node) as Arc<dyn killjoy_api::Backend>);
        Ok(Self {
            node,
            router,
            snapshots,
            run_task: Mutex::new(None),
            locked: Mutex::new(false),
        })
    }

    /// Persists dirty SQLite changes through the configured [`SnapshotPersister`].
    /// Returns `Ok(false)` if no persister is configured or nothing changed.
    pub async fn persist_if_dirty(&self) -> Result<bool, String> {
        match &self.snapshots {
            Some(controller) => controller.persist_if_dirty().await,
            None => Ok(false),
        }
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

    /// Dispatches one local API request through `killjoy_api::server::router`.
    pub async fn api(&self, method: &str, path: &str, body: Option<Vec<u8>>) -> ApiResponse {
        let (status, bytes) = killjoy_api::server::dispatch(&self.router, method, path, body).await;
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
        let now = killjoy_platform::now_ms();
        self.node
            .observe(Observation::new(now, ObservationKind::Foreground(None)))
            .await
            .map_err(|e| e.to_string())
    }

    /// Feeds a `chrome.idle` state (`"active"`, `"idle"`, or `"locked"`) into
    /// the node's tracker.
    pub async fn observe_idle_state(&self, state: &str) -> Result<(), String> {
        let now = killjoy_platform::now_ms();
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
    use killjoy_model::TimeMs;
    use killjoy_node::{Clock, FakeClock};

    #[tokio::test]
    async fn browser_device_observes_enforces_uses_ways_and_survives_snapshot_reload() {
        let start = TimeMs(1_796_500_000_000);
        let clock = Arc::new(FakeClock::new(start));
        let store = Store::open_from_bytes(&[]).unwrap();
        let cfg = NodeConfig::new("", "Chromium", "Etc/UTC", Arc::new(BrowserPlatform::new()))
            .with_clock(clock.clone());
        let dev = ExtensionDevice::open_with_config(cfg, store).unwrap();

        // Status through the real killjoy-api router reports honest browser capabilities.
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

    #[tokio::test]
    async fn crash_after_relay_push_recovers_cleanly_without_double_counting() {
        use std::collections::BTreeMap;
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::time::Duration;

        use killjoy_model::{Envelope, EventId};
        use killjoy_sync::{
            HttpMethod, HttpRequest, HttpResponse, SyncError, Transport, TransportFuture,
            WsConnection,
        };

        struct MemoryPersister {
            latest: Mutex<Vec<u8>>,
            writes: AtomicUsize,
            fail_next: AtomicBool,
        }

        impl MemoryPersister {
            fn new() -> Arc<Self> {
                Arc::new(Self {
                    latest: Mutex::new(Vec::new()),
                    writes: AtomicUsize::new(0),
                    fail_next: AtomicBool::new(false),
                })
            }

            fn snapshot(&self) -> Vec<u8> {
                self.latest.lock().unwrap().clone()
            }
        }

        impl SnapshotPersister for MemoryPersister {
            fn persist(&self, bytes: Vec<u8>) -> persist::PersistFuture {
                if self.fail_next.swap(false, Ordering::SeqCst) {
                    return Box::pin(async { Err("simulated IndexedDB quota error".to_owned()) });
                }
                *self.latest.lock().unwrap() = bytes;
                self.writes.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            }
        }

        #[derive(Default)]
        struct RelayState {
            seq: u64,
            now_ms: i64,
            grants: Vec<serde_json::Value>,
            stream_keys: Vec<serde_json::Value>,
            wrapped_keys: BTreeMap<(String, u32, String), String>,
            events: Vec<Envelope>,
            by_id: BTreeMap<EventId, (u64, TimeMs)>,
        }

        struct InMemoryRelay {
            state: Mutex<RelayState>,
        }

        impl InMemoryRelay {
            fn new(now_ms: i64) -> Arc<Self> {
                Arc::new(Self {
                    state: Mutex::new(RelayState {
                        now_ms,
                        ..Default::default()
                    }),
                })
            }

            fn event_count(&self) -> usize {
                self.state.lock().unwrap().events.len()
            }
        }

        impl Transport for InMemoryRelay {
            fn http(
                &self,
                req: HttpRequest,
            ) -> TransportFuture<'_, Result<HttpResponse, SyncError>> {
                let mut st = self.state.lock().unwrap();
                let url = req.url.clone();
                let path = url
                    .split("://")
                    .nth(1)
                    .and_then(|s| s.find('/').map(|i| &s[i..]))
                    .unwrap_or(&url)
                    .split('?')
                    .next()
                    .unwrap_or("");
                let resp = match (req.method, path) {
                    (HttpMethod::Get, "/v1/time") => HttpResponse {
                        status: 200,
                        retry_after: None,
                        body: serde_json::to_vec(&serde_json::json!({ "now": st.now_ms })).unwrap(),
                    },
                    (HttpMethod::Post, "/v1/accounts") => {
                        let body: serde_json::Value =
                            serde_json::from_slice(req.body.as_deref().unwrap_or(&[])).unwrap();
                        let registered_at = st.now_ms;
                        st.grants.push(serde_json::json!({
                            "grant": body["root_grant"],
                            "registered_at": registered_at,
                        }));
                        HttpResponse {
                            status: 201,
                            retry_after: None,
                            body: serde_json::to_vec(&serde_json::json!({
                                "account": body["account"],
                                "registered_at": registered_at,
                            }))
                            .unwrap(),
                        }
                    }
                    (HttpMethod::Get, p) if p.ends_with("/grants") => HttpResponse {
                        status: 200,
                        retry_after: None,
                        body: serde_json::to_vec(&serde_json::json!({
                            "grants": st.grants,
                            "revocations": [],
                            "prunes": [],
                        }))
                        .unwrap(),
                    },
                    (HttpMethod::Put, p) if p.contains("/streams/") && p.contains("/keys/") && p.contains("/wrapped/") => {
                        let body: serde_json::Value =
                            serde_json::from_slice(req.body.as_deref().unwrap_or(&[])).unwrap();
                        let parts: Vec<&str> = p.split('/').collect();
                        // /v1/accounts/{acc}/streams/{stream}/keys/{epoch}/wrapped/{client}
                        let stream = parts[5].to_owned();
                        let epoch: u32 = parts[7].parse().unwrap();
                        let client = parts[9].to_owned();
                        st.wrapped_keys
                            .insert((stream, epoch, client), body["wrapped"].as_str().unwrap().to_owned());
                        HttpResponse {
                            status: 200,
                            retry_after: None,
                            body: b"{}".to_vec(),
                        }
                    }
                    (HttpMethod::Put, p) if p.contains("/streams/") && p.contains("/keys/") => {
                        let body: serde_json::Value =
                            serde_json::from_slice(req.body.as_deref().unwrap_or(&[])).unwrap();
                        let parts: Vec<&str> = p.split('/').collect();
                        // /v1/accounts/{acc}/streams/{stream}/keys/{epoch}
                        let stream = parts[5].to_owned();
                        let epoch: u32 = parts[7].parse().unwrap();
                        let registered_at = st.now_ms;
                        st.stream_keys.push(serde_json::json!({
                            "stream": stream,
                            "epoch": epoch,
                            "record": body["record"],
                            "registered_at": registered_at,
                        }));
                        HttpResponse {
                            status: 200,
                            retry_after: None,
                            body: b"{}".to_vec(),
                        }
                    }
                    (HttpMethod::Get, p) if p.ends_with("/keys") => HttpResponse {
                        status: 200,
                        retry_after: None,
                        body: serde_json::to_vec(&serde_json::json!({
                            "keys": st.stream_keys,
                        }))
                        .unwrap(),
                    },
                    (HttpMethod::Post, p) if p.ends_with("/events") => {
                        let body: serde_json::Value =
                            serde_json::from_slice(req.body.as_deref().unwrap_or(&[])).unwrap();
                        let envelopes: Vec<Envelope> =
                            serde_json::from_value(body["events"].clone()).unwrap();
                        let mut accepted = Vec::new();
                        for mut env in envelopes {
                            if let Some(&(seq, received)) = st.by_id.get(&env.id) {
                                // Idempotent duplicate delivery returns the original (seq, received).
                                accepted.push(serde_json::json!({
                                    "id": env.id,
                                    "seq": seq,
                                    "received": received,
                                }));
                                continue;
                            }
                            st.seq += 1;
                            let seq = st.seq;
                            let received = TimeMs(st.now_ms);
                            st.now_ms += 10;
                            env.seq = Some(seq);
                            env.received = Some(received);
                            st.by_id.insert(env.id.clone(), (seq, received));
                            st.events.push(env);
                            accepted.push(serde_json::json!({
                                "id": accepted.len(), // placeholder overwritten below
                            }));
                            let last = accepted.last_mut().unwrap();
                            *last = serde_json::json!({
                                "id": st.events.last().unwrap().id,
                                "seq": seq,
                                "received": received,
                            });
                        }
                        HttpResponse {
                            status: 200,
                            retry_after: None,
                            body: serde_json::to_vec(&serde_json::json!({
                                "accepted": accepted,
                                "rejected": [],
                            }))
                            .unwrap(),
                        }
                    }
                    (HttpMethod::Get, p) if p.ends_with("/events") => HttpResponse {
                        status: 200,
                        retry_after: None,
                        body: serde_json::to_vec(&serde_json::json!({
                            "events": st.events,
                            "next": st.seq,
                            "more": false,
                        }))
                        .unwrap(),
                    },
                    _ => HttpResponse {
                        status: 404,
                        retry_after: None,
                        body: serde_json::to_vec(&serde_json::json!({
                            "error": { "code": "not_found", "message": format!("unhandled {} {path}", req.method) }
                        }))
                        .unwrap(),
                    },
                };
                Box::pin(async move { Ok(resp) })
            }

            fn connect_ws(
                &self,
                _url: String,
                _connect_timeout: Duration,
            ) -> TransportFuture<'_, Result<WsConnection, SyncError>> {
                Box::pin(async { Err(SyncError::Transport("ws unused in unit test".into())) })
            }
        }

        let start = TimeMs(1_796_500_000_000);
        let clock = Arc::new(FakeClock::new(start));
        let relay = InMemoryRelay::new(start.0);
        let persister = MemoryPersister::new();

        let make_device = |bytes: &[u8]| {
            let store = Store::open_from_bytes(bytes).unwrap();
            let cfg = NodeConfig::new("", "Chromium", "Etc/UTC", Arc::new(BrowserPlatform::new()))
                .with_clock(clock.clone())
                .with_transport(relay.clone() as Arc<dyn Transport>);
            ExtensionDevice::open_with_config_and_persister(
                cfg,
                store,
                Some(persister.clone() as Arc<dyn SnapshotPersister>),
                !bytes.is_empty(),
            )
            .unwrap()
        };

        let dev = make_device(&[]);
        // Create a synced account against the in-memory relay.
        let created = dev
            .api(
                "POST",
                "/account",
                Some(
                    serde_json::to_vec(&serde_json::json!({
                        "relay": "https://relay.test",
                        "signup_token": "test",
                        "device_name": "Chromium",
                    }))
                    .unwrap(),
                ),
            )
            .await;
        assert_eq!(
            created.status, 200,
            "create account failed: {}",
            created.body
        );
        dev.persist_if_dirty().await.unwrap();

        // Record a 20-second YouTube visit and close it by switching to example.com.
        let yt_obs = BrowserObservation {
            browser: "chromium".into(),
            domain: Some("youtube.com".into()),
            section: Some("watch".into()),
            title: Some("Video".into()),
            at: clock.now(),
            incognito: false,
            audible: false,
            video: true,
        };
        dev.observe_tab(yt_obs.clone()).await.unwrap();
        clock.advance(20_000);
        dev.tick().await.unwrap();
        dev.observe_tab(BrowserObservation {
            browser: "chromium".into(),
            domain: Some("example.com".into()),
            section: None,
            title: Some("Example".into()),
            at: clock.now(),
            incognito: false,
            audible: false,
            video: false,
        })
        .await
        .unwrap();

        // Add a rule blocking reddit.com (`POST /rules` flushes immediately through
        // PersistingTransport, persisting before POST /events).
        let add_rule = dev
            .api(
                "POST",
                "/rules",
                Some(
                    serde_json::to_vec(&serde_json::json!({
                        "kind": "block",
                        "name": "No Reddit",
                        "target": { "any": [{ "domain": "reddit.com" }] },
                        "action": [{ "do": "block", "close": false }],
                        "retire": { "delay_ms": 0 },
                    }))
                    .unwrap(),
                ),
            )
            .await;
        assert_eq!(add_rule.status, 200);

        // Close the second 10-second YouTube interval and lock so no foreground
        // or presence interval remains open in `node/open_intervals`.
        dev.observe_tab(yt_obs.clone()).await.unwrap();
        clock.advance(10_000);
        dev.tick().await.unwrap();
        dev.observe_unfocused().await.unwrap();
        dev.observe_idle_state("locked").await.unwrap();

        // First verify that if persistence fails, NOTHING is pushed to the relay.
        let relay_before = relay.event_count();
        persister.fail_next.store(true, Ordering::SeqCst);
        let failed_push = dev.flush_outbox().await;
        assert!(
            failed_push.is_err(),
            "push must fail if pre-push snapshot fails"
        );
        assert_eq!(
            relay.event_count(),
            relay_before,
            "relay must not receive any event when pre-push persist fails"
        );

        // Now flush_outbox succeeds: PersistingTransport writes the pre-push snapshot
        // (containing the closed interval in events + outbox) BEFORE POST /events.
        // We intentionally do NOT call persist_if_dirty() after flush_outbox() — simulating
        // an abrupt MV3 service worker kill right after the relay accepted the events but
        // before the post-delivery update was saved to IndexedDB!
        let pushed = dev.flush_outbox().await.unwrap();
        assert!(pushed > 0);
        let relay_count_after_first_push = relay.event_count();
        assert!(relay_count_after_first_push > relay_before);
        let pre_delivery_snapshot = persister.snapshot();
        drop(dev);

        // Restart from that pre-delivery snapshot (the post-delivery SQLite write was lost).
        let restored = make_device(&pre_delivery_snapshot);
        // The pre-delivery snapshot still has the events in outbox; flushing replays them
        // idempotently so the relay creates ZERO duplicate events.
        let replayed = restored.flush_outbox().await.unwrap();
        assert!(replayed > 0);
        assert_eq!(
            relay.event_count(),
            relay_count_after_first_push,
            "idempotent replay must not duplicate events on the relay"
        );

        // Verify the rule still enforces immediately after crash recovery.
        let reddit_dec = restored
            .decide_tab(&BrowserObservation {
                browser: "chromium".into(),
                domain: Some("reddit.com".into()),
                section: None,
                title: None,
                at: clock.now(),
                incognito: false,
                audible: false,
                video: false,
            })
            .await
            .unwrap();
        assert!(
            !reddit_dec.allowed,
            "rule must remain enforced after crash recovery"
        );

        // Record another 15s of YouTube and push cleanly on top of the recovered stream.
        restored.observe_idle_state("active").await.unwrap();
        restored.observe_tab(yt_obs).await.unwrap();
        clock.advance(15_000);
        restored.tick().await.unwrap();
        restored
            .observe_tab(BrowserObservation {
                browser: "chromium".into(),
                domain: Some("example.com".into()),
                section: None,
                title: None,
                at: clock.now(),
                incognito: false,
                audible: false,
                video: false,
            })
            .await
            .unwrap();
        let next_pushed = restored.flush_outbox().await.unwrap();
        assert!(next_pushed > 0);
        assert!(
            relay.event_count() > relay_count_after_first_push,
            "new events must continue appending cleanly after recovery"
        );

        // Verify exact usage: 20s + 10s + 15s = 45s (zero double-counting, zero lost closed intervals).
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
        let yt_secs = summary.body["groups"]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["key"] == "youtube")
            .and_then(|g| g["seconds"].as_u64())
            .unwrap_or(0);
        assert_eq!(
            yt_secs, 45,
            "expected exact 45s (20s + 10s before crash + 15s after), got {yt_secs}s"
        );
    }

    #[test]
    fn heavy_month_snapshot_size_and_timing() {
        use std::time::Instant;

        use killjoy_model::{Body, ClientId, Decoded, EventId, StreamId};

        let store = Store::open_in_memory().unwrap();
        let devices = [
            ClientId::parse("c_aaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(),
            ClientId::parse("c_bbbbbbbbbbbbbbbbbbbbbbbbbb").unwrap(),
            ClientId::parse("c_cccccccccccccccccccccccccc").unwrap(),
        ];
        let streams = [
            StreamId::parse("s_aaaaaaaaaaaaaaaaaaaaaaaaaa").unwrap(),
            StreamId::parse("s_bbbbbbbbbbbbbbbbbbbbbbbbbb").unwrap(),
            StreamId::parse("s_cccccccccccccccccccccccccc").unwrap(),
        ];
        let base_ms: i64 = 1_796_500_000_000;
        let domains = [
            ("youtube.com", "youtube", "video", Some("watch")),
            ("reddit.com", "reddit", "social", Some("feed")),
            ("github.com", "github", "work", None),
            ("docs.rs", "docs.rs", "reading", None),
            ("news.ycombinator.com", "hackernews", "news", None),
        ];

        // Realistic heavy month: 30 days, 3 devices, ~400 events/device/day
        // (180 foreground + 180 session opens + 20 presence + 20 notifications = 36,000 events).
        let mut seq: u64 = 1;
        let mut ids_to_delete: Vec<EventId> = Vec::new();
        for day in 0..30_i64 {
            for (d_idx, sender) in devices.iter().enumerate() {
                let stream = &streams[d_idx];
                for slot_i in 0..180_i64 {
                    let t = TimeMs(base_ms + day * TimeMs::DAY + slot_i * 180_000);
                    let (dom, svc, cat, sec) = domains[(slot_i as usize + d_idx) % domains.len()];
                    let fg_id = killjoy_crypto::new_event_id(t);
                    if day < 15 {
                        ids_to_delete.push(fg_id.clone());
                    }
                    let fg = Decoded {
                        id: fg_id,
                        stream: stream.clone(),
                        sender: sender.clone(),
                        seq: Some(seq),
                        received: Some(t),
                        body: Body {
                            kind: "core/foreground".into(),
                            time: t,
                            data: serde_json::json!({
                                "duration_ms": 120_000,
                                "app": "chromium",
                                "domain": dom,
                                "service": svc,
                                "category": cat,
                                "section": sec,
                                "title": format!("{svc} - page {slot_i} day {day}"),
                            }),
                        },
                    };
                    store.put_event(&fg, None).unwrap();
                    seq += 1;

                    let open_id = killjoy_crypto::new_event_id(TimeMs(t.0 + 1));
                    if day < 15 {
                        ids_to_delete.push(open_id.clone());
                    }
                    let open = Decoded {
                        id: open_id,
                        stream: stream.clone(),
                        sender: sender.clone(),
                        seq: Some(seq),
                        received: Some(TimeMs(t.0 + 1)),
                        body: Body {
                            kind: "core/session".into(),
                            time: TimeMs(t.0 + 1),
                            data: serde_json::json!({
                                "kind": "open",
                                "app": "chromium",
                                "domain": dom,
                                "section": sec,
                            }),
                        },
                    };
                    store.put_event(&open, None).unwrap();
                    seq += 1;
                }
            }
        }
        let total_events = seq - 1;

        let mut serialize_times_ms = Vec::new();
        let mut bytes = Vec::new();
        for _ in 0..5 {
            let t0 = Instant::now();
            let (_c, b) = store.to_bytes_with_changes().unwrap();
            serialize_times_ms.push(t0.elapsed().as_secs_f64() * 1000.0);
            bytes = b;
        }
        serialize_times_ms.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median_ser_ms = serialize_times_ms[2];

        let t_open = Instant::now();
        let _reopened = Store::open_from_bytes(&bytes).unwrap();
        let open_ms = t_open.elapsed().as_secs_f64() * 1000.0;

        let size_before_mb = bytes.len() as f64 / (1024.0 * 1024.0);

        // Simulate pruning half the events, measure size before and after VACUUM.
        store.delete_events(&ids_to_delete).unwrap();
        let after_delete_mb = store.to_bytes().unwrap().len() as f64 / (1024.0 * 1024.0);
        let t_vac = Instant::now();
        store.vacuum().unwrap();
        let vac_ms = t_vac.elapsed().as_secs_f64() * 1000.0;
        let after_vac_mb = store.to_bytes().unwrap().len() as f64 / (1024.0 * 1024.0);

        println!(
            "HEAVY_MONTH_BENCH: events={total_events} size={size_before_mb:.2} MiB ({} bytes) \
             to_bytes_median={median_ser_ms:.2} ms open_from_bytes={open_ms:.2} ms \
             after_50pct_delete={after_delete_mb:.2} MiB after_vacuum={after_vac_mb:.2} MiB (vacuum={vac_ms:.2} ms)",
            bytes.len()
        );
        assert!(bytes.len() > 100_000);
        assert!(after_vac_mb < after_delete_mb);
    }
}
