//! `wasm-bindgen` exports for the Killjoy browser extension background script.

use std::rc::Rc;
use std::sync::Arc;

use js_sys::{Function, Promise, Reflect, Uint8Array};
use killjoy_api::BrowserObservation;
use killjoy_sync::runtime::{self, TaskHandle};
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, oneshot};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{spawn_local, JsFuture};

use crate::persist::{PersistFuture, SnapshotPersister};
use crate::ExtensionDevice;

fn js_err(msg: impl Into<String>) -> JsError {
    JsError::new(&msg.into())
}

fn format_js_value(val: JsValue) -> String {
    if let Some(s) = val.as_string() {
        return s;
    }
    if let Ok(msg) = Reflect::get(&val, &JsValue::from_str("message")) {
        if let Some(s) = msg.as_string() {
            return s;
        }
    }
    format!("{val:?}")
}

/// Bridges a JS async `(bytes: Uint8Array) => Promise<void>` callback onto a
/// `Send + Sync` [`SnapshotPersister`] using an unbounded channel and a single
/// `spawn_local` worker task (zero `unsafe`).
struct JsSnapshotPersister {
    tx: mpsc::UnboundedSender<(Vec<u8>, oneshot::Sender<Result<(), String>>)>,
}

impl JsSnapshotPersister {
    fn new(callback: Function) -> Self {
        let (tx, mut rx) =
            mpsc::unbounded_channel::<(Vec<u8>, oneshot::Sender<Result<(), String>>)>();
        spawn_local(async move {
            while let Some((bytes, reply)) = rx.recv().await {
                let arr = Uint8Array::from(bytes.as_slice());
                let res = match callback.call1(&JsValue::NULL, &arr) {
                    Ok(ret) => match ret.dyn_into::<Promise>() {
                        Ok(promise) => JsFuture::from(promise)
                            .await
                            .map(|_| ())
                            .map_err(format_js_value),
                        Err(_) => Ok(()),
                    },
                    Err(err) => Err(format_js_value(err)),
                };
                let _ = reply.send(res);
            }
        });
        Self { tx }
    }
}

impl SnapshotPersister for JsSnapshotPersister {
    fn persist(&self, bytes: Vec<u8>) -> PersistFuture {
        let tx = self.tx.clone();
        Box::pin(async move {
            let (reply_tx, reply_rx) = oneshot::channel();
            tx.send((bytes, reply_tx))
                .map_err(|_| "snapshot persister task closed".to_owned())?;
            reply_rx
                .await
                .map_err(|_| "snapshot persister dropped reply".to_owned())?
        })
    }
}

/// Handle to an active `watch` listener; call `close()` to unsubscribe.
#[wasm_bindgen]
pub struct WatchHandle {
    task: Option<TaskHandle>,
}

#[wasm_bindgen]
impl WatchHandle {
    pub fn close(&mut self) {
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

impl Drop for WatchHandle {
    fn drop(&mut self) {
        self.close();
    }
}

/// The Killjoy device node running inside the extension's background script.
#[wasm_bindgen]
pub struct ExtensionNode {
    inner: Rc<ExtensionDevice>,
}

#[wasm_bindgen]
impl ExtensionNode {
    /// Opens the node from a previously saved SQLite snapshot (or empty slice
    /// on first start). When `persist_fn` is provided (`(bytes: Uint8Array) =>
    /// Promise<void>`), every mutating relay request persists dirty SQLite
    /// changes first so the relay never moves ahead of IndexedDB.
    pub fn open(
        db_bytes: &[u8],
        device_name: &str,
        zone: &str,
        accounts_url: Option<String>,
        persist_fn: Option<Function>,
    ) -> Result<ExtensionNode, JsError> {
        let persister =
            persist_fn.map(|f| Arc::new(JsSnapshotPersister::new(f)) as Arc<dyn SnapshotPersister>);
        let dev = ExtensionDevice::open_with_persister(
            db_bytes,
            device_name.to_owned(),
            zone.to_owned(),
            accounts_url,
            persister,
        )
        .map_err(js_err)?;
        Ok(ExtensionNode {
            inner: Rc::new(dev),
        })
    }

    /// Persists a snapshot through the registered `persist_fn` if SQLite has
    /// unsaved changes. Returns `true` when a snapshot was written.
    pub async fn persist_if_dirty(&self) -> Result<bool, JsError> {
        let dev = Rc::clone(&self.inner);
        dev.persist_if_dirty().await.map_err(js_err)
    }

    /// Starts the node's run loop (relay sync, outbox drain, 15-second tick,
    /// heartbeats, contributions, rule evaluation). Idempotent.
    pub fn start(&self) {
        self.inner.start();
    }

    /// Stops the node's run loop and flushes open tracker intervals.
    pub fn stop(&self) {
        self.inner.stop();
    }

    /// Dispatches a local API request (`GET`/`POST`, with or without `/v1`)
    /// through `killjoy_api::server::router`. Returns JSON `{ status, body }`.
    pub async fn api(
        &self,
        method: String,
        path: String,
        body_json: Option<String>,
    ) -> Result<String, JsError> {
        let dev = Rc::clone(&self.inner);
        let resp = dev
            .api(&method, &path, body_json.map(|s| s.into_bytes()))
            .await;
        serde_json::to_string(&resp).map_err(|e| js_err(e.to_string()))
    }

    /// Feeds an active-tab observation into the node and returns the
    /// `BrowserDecision` JSON to enforce on that tab.
    pub async fn observe_tab(&self, obs_json: String) -> Result<String, JsError> {
        let dev = Rc::clone(&self.inner);
        let obs: BrowserObservation =
            serde_json::from_str(&obs_json).map_err(|e| js_err(e.to_string()))?;
        let decision = dev.observe_tab(obs).await.map_err(js_err)?;
        serde_json::to_string(&decision).map_err(|e| js_err(e.to_string()))
    }

    /// Computes a `BrowserDecision` JSON without mutating foreground tracking
    /// (for re-checking open block pages).
    pub async fn decide_tab(&self, obs_json: String) -> Result<String, JsError> {
        let dev = Rc::clone(&self.inner);
        let obs: BrowserObservation =
            serde_json::from_str(&obs_json).map_err(|e| js_err(e.to_string()))?;
        let decision = dev.decide_tab(&obs).await.map_err(js_err)?;
        serde_json::to_string(&decision).map_err(|e| js_err(e.to_string()))
    }

    /// Records that no browser window is focused.
    pub async fn observe_unfocused(&self) -> Result<(), JsError> {
        let dev = Rc::clone(&self.inner);
        dev.observe_unfocused().await.map_err(js_err)
    }

    /// Feeds a `chrome.idle` state (`"active"`, `"idle"`, or `"locked"`).
    pub async fn observe_idle_state(&self, state: String) -> Result<(), JsError> {
        let dev = Rc::clone(&self.inner);
        dev.observe_idle_state(&state).await.map_err(js_err)
    }

    /// Runs one periodic node tick (useful on `chrome.alarms` wake-ups).
    pub async fn tick(&self) -> Result<(), JsError> {
        let dev = Rc::clone(&self.inner);
        dev.tick().await.map_err(js_err)
    }

    /// Flushes pending outbox events immediately. Returns count delivered.
    pub async fn flush_outbox(&self) -> Result<u32, JsError> {
        let dev = Rc::clone(&self.inner);
        let count = dev.flush_outbox().await.map_err(js_err)?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// Updates the device's IANA time zone.
    pub async fn set_zone(&self, zone: String) -> Result<(), JsError> {
        let dev = Rc::clone(&self.inner);
        dev.set_zone(zone).await.map_err(js_err)
    }

    /// Returns `true` when this device has joined or created an account.
    pub fn has_account(&self) -> Result<bool, JsError> {
        self.inner.has_account().map_err(js_err)
    }

    /// Cumulative row modifications in SQLite since open.
    pub fn change_count(&self) -> Result<f64, JsError> {
        let count = self.inner.change_count().map_err(js_err)?;
        Ok(count as f64)
    }

    /// Serializes the SQLite database into a `Uint8Array` for IndexedDB storage.
    pub fn snapshot(&self) -> Result<Uint8Array, JsError> {
        let (_changes, bytes) = self.inner.snapshot().map_err(js_err)?;
        Ok(Uint8Array::from(bytes.as_slice()))
    }

    /// Subscribes to local API `WatchMessage` JSON notifications.
    pub fn subscribe_watch(&self, callback: Function) -> WatchHandle {
        let mut rx = self.inner.watch();
        let (abort_tx, mut abort_rx) = tokio::sync::oneshot::channel::<()>();
        wasm_bindgen_futures::spawn_local(async move {
            loop {
                tokio::select! {
                    _ = &mut abort_rx => break,
                    msg = rx.recv() => match msg {
                        Ok(watch_msg) => {
                            if let Ok(json) = serde_json::to_string(&watch_msg) {
                                let _ = callback.call1(&JsValue::NULL, &JsValue::from_str(&json));
                            }
                        }
                        Err(RecvError::Lagged(_)) => {
                            let _ = callback.call1(
                                &JsValue::NULL,
                                &JsValue::from_str(r#"{"kind":"rules"}"#),
                            );
                        }
                        Err(RecvError::Closed) => break,
                    }
                }
            }
        });
        let task = runtime::spawn(async move {
            let _keep_tx = abort_tx;
            std::future::pending::<()>().await;
        });
        WatchHandle { task: Some(task) }
    }
}
