//! Atomic snapshot persistence and "persist before push" transport barrier.
//!
//! Because a browser extension's MV3 service worker can be terminated at any
//! moment without warning, the in-memory SQLite store must never push events,
//! grants, or stream keys to the relay before a snapshot containing those local
//! writes has been durably saved to IndexedDB.
//!
//! [`PersistingTransport`] wraps the underlying HTTP/WebSocket [`Transport`]
//! and flushes any dirty SQLite changes through [`SnapshotController`] before
//! every mutating HTTP request (`POST`/`PUT`). If persistence fails, the
//! network request is aborted so the relay never moves ahead of the browser's
//! saved state. If the worker crashes *after* the relay accepts the push but
//! *before* delivery confirmation is saved, the pre-push snapshot still holds
//! the exact outbox envelopes (same `EventId`s, cleared `open_intervals`), so
//! the next restart replays them idempotently against the relay with zero
//! double-counting or stream divergence.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use killjoy_store::Store;
use killjoy_sync::{
    HttpMethod, HttpRequest, HttpResponse, SyncError, Transport, TransportFuture, WsConnection,
};

/// Boxed `Send` future returned by [`SnapshotPersister::persist`].
pub type PersistFuture = Pin<Box<dyn Future<Output = Result<(), String>> + Send>>;

/// Durable byte sink for serialized SQLite snapshots (sealed IndexedDB in the
/// browser, in-memory slot in tests).
pub trait SnapshotPersister: Send + Sync + 'static {
    fn persist(&self, bytes: Vec<u8>) -> PersistFuture;
}

/// Coordinates serialized snapshot writes for one [`Store`] so periodic saves,
/// API-triggered saves, and pre-push barriers never race or perform redundant
/// writes when nothing changed.
pub struct SnapshotController {
    store: Store,
    persister: Arc<dyn SnapshotPersister>,
    last_saved_changes: AtomicU64,
    ever_saved: std::sync::atomic::AtomicBool,
    save_lock: tokio::sync::Mutex<()>,
}

impl SnapshotController {
    pub fn new(
        store: Store,
        persister: Arc<dyn SnapshotPersister>,
        restored_from_existing: bool,
    ) -> Self {
        let initial_changes = store.change_count().unwrap_or(0);
        Self {
            store,
            persister,
            // If we opened from an existing persisted image, treat its initial
            // state as already saved until further writes happen; if fresh,
            // force the first persist_if_dirty() to write the new identity/db.
            last_saved_changes: AtomicU64::new(if restored_from_existing {
                initial_changes
            } else {
                0
            }),
            ever_saved: std::sync::atomic::AtomicBool::new(restored_from_existing),
            save_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Saves a snapshot if SQLite has recorded any row modifications since the
    /// last completed save (or if a brand-new database has never been saved).
    /// Returns `true` if a snapshot was written, `false` if already clean.
    pub async fn persist_if_dirty(&self) -> Result<bool, String> {
        let current = self.store.change_count().map_err(|e| e.to_string())?;
        if self.ever_saved.load(Ordering::Acquire)
            && current == self.last_saved_changes.load(Ordering::Acquire)
        {
            return Ok(false);
        }

        let _guard = self.save_lock.lock().await;
        let current = self.store.change_count().map_err(|e| e.to_string())?;
        if self.ever_saved.load(Ordering::Acquire)
            && current == self.last_saved_changes.load(Ordering::Acquire)
        {
            return Ok(false);
        }

        let (changes, bytes) = self
            .store
            .to_bytes_with_changes()
            .map_err(|e| e.to_string())?;
        self.persister.persist(bytes).await?;
        self.last_saved_changes.store(changes, Ordering::Release);
        self.ever_saved.store(true, Ordering::Release);
        Ok(true)
    }

    /// Marks the current store change count as saved (for callers that drive
    /// persistence externally).
    pub fn has_unsaved_changes(&self) -> Result<bool, String> {
        if !self.ever_saved.load(Ordering::Acquire) {
            return Ok(true);
        }
        let current = self.store.change_count().map_err(|e| e.to_string())?;
        Ok(current != self.last_saved_changes.load(Ordering::Acquire))
    }
}

/// [`Transport`] decorator that flushes dirty SQLite snapshots before any
/// mutating HTTP request (`POST` / `PUT`) leaves the browser.
pub struct PersistingTransport {
    inner: Arc<dyn Transport>,
    snapshots: Arc<SnapshotController>,
}

impl PersistingTransport {
    pub fn new(inner: Arc<dyn Transport>, snapshots: Arc<SnapshotController>) -> Self {
        Self { inner, snapshots }
    }
}

impl Transport for PersistingTransport {
    fn http(&self, req: HttpRequest) -> TransportFuture<'_, Result<HttpResponse, SyncError>> {
        Box::pin(async move {
            if req.method != HttpMethod::Get {
                self.snapshots.persist_if_dirty().await.map_err(|err| {
                    SyncError::Transport(format!("persist before push failed: {err}"))
                })?;
            }
            self.inner.http(req).await
        })
    }

    fn connect_ws(
        &self,
        url: String,
        connect_timeout: Duration,
    ) -> TransportFuture<'_, Result<WsConnection, SyncError>> {
        self.inner.connect_ws(url, connect_timeout)
    }
}
