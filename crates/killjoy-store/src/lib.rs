//! Local SQLite store for a Killjoy device node.
//!
//! Each device holds one SQLite database containing decrypted events, the
//! local outbox, the sync cursor, account material, and a small key-value
//! table. Access is synchronous behind a `Mutex<Connection>`; async callers
//! invoke it from blocking tasks.

mod account;
mod error;
mod events;
mod outbox;
mod schema;
mod secret;

use std::fs::{self, OpenOptions};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Serialize};

pub use account::{AccountInfo, StoredGrant, StoredRevocation, StoredStreamKey};
pub use error::StoreError;
pub use events::{EventCursor, EventMeta, EventPage, EventQuery, Order};
pub use outbox::{DeliveredEvent, RejectedEvent, RejectedOutboxEntry};
pub use schema::SCHEMA_VERSION;
pub use secret::{SecretStore, SqliteSecretStore};

const META_SYNC_CURSOR: &str = "sync_cursor";
/// The newest `received` among the events at or below the sync cursor.
const META_RECEIVED_FLOOR: &str = "received_floor";
/// Events with a rowid at or below this were stored before the cursor was
/// last reset (they belong to an earlier account or to standalone use) and
/// say nothing about the current relay's clock.
const META_FLOOR_BASE: &str = "received_floor_base";

fn meta_i64(conn: &Connection, key: &str) -> Result<Option<i64>, StoreError> {
    let raw: Option<String> = conn
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![key],
            |row| row.get(0),
        )
        .optional()?;
    raw.map(|text| {
        text.parse::<i64>()
            .map_err(|_| StoreError::InvalidInput(format!("corrupt {key} value: {text:?}")))
    })
    .transpose()
}

fn set_meta_i64(conn: &Connection, key: &str, value: i64) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO meta (key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value.to_string()],
    )?;
    Ok(())
}

/// Refuses a relay stamp that goes back in time. The relay numbers events
/// in the order it accepts them and its `received` never decreases, so an
/// event after the sync cursor can't have been received before the events
/// this device has already processed. Without this check a relay could stamp
/// an allow or a retirement as long past, and its delay would count as served.
///
/// An event at or below the cursor arrives late: the relay held it back, and
/// the node's catch-up read of the `rules` stream fetched it. Its stamp must
/// lie between those of the events this device holds just before and just
/// after it in `seq` order, since the relay's `received` never decreases
/// with `seq`. Otherwise a relay could hold back an allow or a retirement and
/// hand it over later stamped as long past (third review, finding 3).
pub(crate) fn check_received_floor(
    conn: &Connection,
    seq: i64,
    received: i64,
) -> Result<(), StoreError> {
    let cursor = meta_i64(conn, META_SYNC_CURSOR)?.unwrap_or(0);
    if seq <= cursor {
        let base = meta_i64(conn, META_FLOOR_BASE)?.unwrap_or(0);
        let (before, after): (Option<i64>, Option<i64>) = conn.query_row(
            "SELECT
               (SELECT MAX(received) FROM events
                 WHERE seq < ?1 AND received IS NOT NULL AND rowid > ?2),
               (SELECT MIN(received) FROM events
                 WHERE seq > ?1 AND received IS NOT NULL AND rowid > ?2)",
            params![seq, base],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if before.is_some_and(|before| received < before)
            || after.is_some_and(|after| received > after)
        {
            return Err(StoreError::InvalidInput(format!(
                "event {seq} is stamped as received at {received}, outside the events \
                 around it (received from {before:?} to {after:?})"
            )));
        }
        return Ok(());
    }
    match meta_i64(conn, META_RECEIVED_FLOOR)? {
        Some(floor) if received < floor => Err(StoreError::InvalidInput(format!(
            "event {seq} is stamped as received at {received}, before events already \
             processed (received up to {floor})"
        ))),
        _ => Ok(()),
    }
}

/// The device's local SQLite store.
///
/// Cloning a `Store` returns another handle to the same database connection and
/// secret store.
#[derive(Clone)]
pub struct Store {
    conn: Arc<Mutex<Connection>>,
    secrets: Arc<dyn SecretStore>,
    external_secrets: bool,
}

impl Store {
    /// Opens or creates a SQLite database at `path` (mode `0600` on Unix),
    /// runs schema migrations, and stores secret material in the same database.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let conn = open_file_connection(path.as_ref())?;
        let conn = Arc::new(Mutex::new(conn));
        let secrets = Arc::new(SqliteSecretStore::new(Arc::clone(&conn)));
        Ok(Self {
            conn,
            secrets,
            external_secrets: false,
        })
    }

    /// Opens or creates a SQLite database at `path` (mode `0600` on Unix) using
    /// a caller-provided [`SecretStore`] (for example an OS keystore).
    pub fn open_with_secrets(
        path: impl AsRef<Path>,
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Self, StoreError> {
        let conn = open_file_connection(path.as_ref())?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            secrets,
            external_secrets: true,
        })
    }

    /// Opens an in-memory SQLite database for tests, storing secrets in memory
    /// in the same database.
    pub fn open_in_memory() -> Result<Self, StoreError> {
        let mut conn = Connection::open_in_memory()?;
        schema::configure(&conn)?;
        schema::migrate(&mut conn)?;
        let conn = Arc::new(Mutex::new(conn));
        let secrets = Arc::new(SqliteSecretStore::new(Arc::clone(&conn)));
        Ok(Self {
            conn,
            secrets,
            external_secrets: false,
        })
    }

    /// Opens an in-memory SQLite database using a caller-provided [`SecretStore`].
    pub fn open_in_memory_with_secrets(secrets: Arc<dyn SecretStore>) -> Result<Self, StoreError> {
        let mut conn = Connection::open_in_memory()?;
        schema::configure(&conn)?;
        schema::migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            secrets,
            external_secrets: true,
        })
    }

    /// Opens an in-memory SQLite database restored from a serialized SQLite
    /// image (produced by [`Store::to_bytes`]). When `bytes` is empty, creates
    /// a fresh database and runs schema migrations.
    pub fn open_from_bytes(bytes: &[u8]) -> Result<Self, StoreError> {
        let conn = open_memory_from_bytes(bytes)?;
        let conn = Arc::new(Mutex::new(conn));
        let secrets = Arc::new(SqliteSecretStore::new(Arc::clone(&conn)));
        Ok(Self {
            conn,
            secrets,
            external_secrets: false,
        })
    }

    /// Opens an in-memory SQLite database restored from `bytes` using a
    /// caller-provided [`SecretStore`].
    pub fn open_from_bytes_with_secrets(
        bytes: &[u8],
        secrets: Arc<dyn SecretStore>,
    ) -> Result<Self, StoreError> {
        let conn = open_memory_from_bytes(bytes)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            secrets,
            external_secrets: true,
        })
    }

    /// Serializes the entire SQLite database (`main` schema) into a standalone
    /// SQLite file image that can be persisted externally and reloaded with
    /// [`Store::open_from_bytes`].
    pub fn to_bytes(&self) -> Result<Vec<u8>, StoreError> {
        let mut conn = self.lock_conn()?;
        let data = conn.serialize(rusqlite::MAIN_DB)?;
        Ok(data.to_vec())
    }

    /// Reads the cumulative change count and serializes the entire SQLite
    /// database under a single lock so callers never observe a torn change
    /// counter relative to the serialized bytes.
    pub fn to_bytes_with_changes(&self) -> Result<(u64, Vec<u8>), StoreError> {
        let mut conn = self.lock_conn()?;
        let changes = conn.total_changes();
        let data = conn.serialize(rusqlite::MAIN_DB)?;
        Ok((changes, data.to_vec()))
    }

    /// Reclaims free pages inside the SQLite database (useful after pruning
    /// large batches of old events so serialized snapshots shrink).
    pub fn vacuum(&self) -> Result<(), StoreError> {
        let conn = self.lock_conn()?;
        conn.execute_batch("VACUUM")?;
        Ok(())
    }

    /// Cumulative number of rows modified on this connection since it opened.
    /// Callers persisting serialized snapshots can compare this against their
    /// last saved count to skip redundant writes.
    pub fn change_count(&self) -> Result<u64, StoreError> {
        let conn = self.lock_conn()?;
        Ok(conn.total_changes())
    }

    /// Moves any secret rows still in SQLite's `secrets` table into the
    /// injected [`SecretStore`] and removes them from SQLite.
    ///
    /// A no-op when the store uses its built-in SQLite secret table. Each
    /// secret is written to the external store before its SQLite row is
    /// deleted (skipping the write if the external store already holds a value
    /// for that key), so an interrupted migration resumes safely on next open.
    pub fn migrate_sqlite_secrets(&self) -> Result<usize, StoreError> {
        if !self.external_secrets {
            return Ok(0);
        }
        let rows: Vec<(String, Vec<u8>)> = {
            let conn = self.lock_conn()?;
            let mut stmt = conn.prepare("SELECT key, value FROM secrets ORDER BY key ASC")?;
            let mapped = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
                .collect::<Result<Vec<_>, _>>()?;
            mapped
        };
        let mut moved = 0;
        for (key, value) in rows {
            if self.secrets.get(&key)?.is_none() {
                self.secrets.set(&key, &value)?;
            }
            let conn = self.lock_conn()?;
            conn.execute("DELETE FROM secrets WHERE key = ?1", params![key])?;
            moved += 1;
        }
        Ok(moved)
    }

    pub(crate) fn lock_conn(&self) -> Result<MutexGuard<'_, Connection>, StoreError> {
        self.conn.lock().map_err(|_| StoreError::Poisoned)
    }

    // --- Sync cursor ---

    /// Returns the highest relay `seq` fully processed, or `0` if none yet.
    pub fn get_sync_cursor(&self) -> Result<u64, StoreError> {
        let conn = self.lock_conn()?;
        let cursor = meta_i64(&conn, META_SYNC_CURSOR)?.unwrap_or(0);
        events::i64_to_u64(cursor, "sync cursor")
    }

    /// Sets the highest relay `seq` fully processed.
    ///
    /// Moving the cursor forward also raises the floor that later events'
    /// `received` times are held to (see [`check_received_floor`]) to the
    /// newest `received` among the events the cursor now covers. Setting it to
    /// 0, or back, starts again: the device has moved to another account, and
    /// the events stored so far say nothing about the new relay's clock.
    pub fn set_sync_cursor(&self, seq: u64) -> Result<(), StoreError> {
        let seq = events::u64_to_i64(seq, "sync cursor")?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let old = meta_i64(&tx, META_SYNC_CURSOR)?.unwrap_or(0);
        if seq == 0 || seq < old {
            let base: i64 =
                tx.query_row("SELECT COALESCE(MAX(rowid), 0) FROM events", [], |row| {
                    row.get(0)
                })?;
            set_meta_i64(&tx, META_FLOOR_BASE, base)?;
            tx.execute(
                "DELETE FROM meta WHERE key = ?1",
                params![META_RECEIVED_FLOOR],
            )?;
        } else {
            let base = meta_i64(&tx, META_FLOOR_BASE)?.unwrap_or(0);
            let newest: Option<i64> = tx.query_row(
                "SELECT MAX(received) FROM events WHERE seq > ?1 AND seq <= ?2 AND rowid > ?3",
                params![old, seq, base],
                |row| row.get(0),
            )?;
            let floor = meta_i64(&tx, META_RECEIVED_FLOOR)?;
            if let Some(floor) = newest.max(floor) {
                set_meta_i64(&tx, META_RECEIVED_FLOOR, floor)?;
            }
        }
        set_meta_i64(&tx, META_SYNC_CURSOR, seq)?;
        tx.commit()?;
        Ok(())
    }

    // --- Key-value table ---

    pub fn kv_get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let conn = self.lock_conn()?;
        let value = conn
            .query_row("SELECT value FROM kv WHERE key = ?1", params![key], |row| {
                row.get::<_, Vec<u8>>(0)
            })
            .optional()?;
        Ok(value)
    }

    pub fn kv_set(&self, key: &str, value: &[u8]) -> Result<(), StoreError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO kv (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    pub fn kv_delete(&self, key: &str) -> Result<(), StoreError> {
        let conn = self.lock_conn()?;
        conn.execute("DELETE FROM kv WHERE key = ?1", params![key])?;
        Ok(())
    }

    pub fn kv_get_json<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>, StoreError> {
        match self.kv_get(key)? {
            Some(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            None => Ok(None),
        }
    }

    pub fn kv_set_json<T: Serialize>(&self, key: &str, value: &T) -> Result<(), StoreError> {
        let bytes = serde_json::to_vec(value)?;
        self.kv_set(key, &bytes)
    }
}

fn open_memory_from_bytes(bytes: &[u8]) -> Result<Connection, StoreError> {
    let mut conn = Connection::open_in_memory()?;
    if !bytes.is_empty() {
        conn.deserialize_read_exact(rusqlite::MAIN_DB, bytes, bytes.len(), false)?;
    }
    schema::configure(&conn)?;
    schema::migrate(&mut conn)?;
    Ok(conn)
}

fn open_file_connection(path: &Path) -> Result<Connection, StoreError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    ensure_mode_600(path)?;

    let mut conn = Connection::open(path)?;
    schema::configure(&conn)?;
    schema::migrate(&mut conn)?;
    Ok(conn)
}

#[cfg(unix)]
fn ensure_mode_600(path: &Path) -> Result<(), StoreError> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn ensure_mode_600(path: &Path) -> Result<(), StoreError> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    use killjoy_model::{
        AccountId, Body, ClientId, Decoded, Envelope, EventId, PersonId, StreamId, TimeMs,
    };

    fn test_tmp_dir() -> tempfile::TempDir {
        let base =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/killjoy-store-test-tmp");
        fs::create_dir_all(&base).unwrap();
        tempfile::tempdir_in(base).unwrap()
    }

    fn event_id(suffix: &str) -> EventId {
        assert_eq!(suffix.len(), 4);
        EventId::parse(format!("01JEF3K8Q2000000000000{suffix}")).unwrap()
    }

    fn stream_id(ch: char) -> StreamId {
        let tail: String = std::iter::repeat_n(ch, 26).collect();
        StreamId::parse(format!("s_{tail}")).unwrap()
    }

    fn client_id(ch: char) -> ClientId {
        let tail: String = std::iter::repeat_n(ch, 26).collect();
        ClientId::parse(format!("c_{tail}")).unwrap()
    }

    fn sample_decoded(
        id: EventId,
        stream: StreamId,
        sender: ClientId,
        kind: &str,
        time: i64,
        seq: Option<u64>,
        received: Option<i64>,
    ) -> Decoded {
        Decoded {
            id,
            stream,
            sender,
            seq,
            received: received.map(TimeMs),
            body: Body {
                kind: kind.to_owned(),
                time: TimeMs(time),
                data: serde_json::json!({ "seconds": 60 }),
            },
        }
    }

    fn sample_envelope(decoded: &Decoded, slot: Option<&str>) -> Envelope {
        Envelope {
            id: decoded.id.clone(),
            stream: decoded.stream.clone(),
            sender: decoded.sender.clone(),
            epoch: 1,
            slot: slot.map(str::to_owned),
            body: "ciphertext_b64".into(),
            sig: "sig_b64".into(),
            seq: decoded.seq,
            received: decoded.received,
        }
    }

    #[test]
    fn open_creates_mode_600_and_runs_migrations() {
        let dir = test_tmp_dir();
        let db_path = dir.path().join("nested/device.sqlite");

        let store = Store::open(&db_path).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&db_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        let version: i32 = store
            .lock_conn()
            .unwrap()
            .pragma_query_value(None, "user_version", |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);

        // Reopen succeeds cleanly.
        drop(store);
        let reopened = Store::open(&db_path).unwrap();
        assert_eq!(reopened.get_sync_cursor().unwrap(), 0);
    }

    #[test]
    fn future_schema_version_fails_closed() {
        let dir = test_tmp_dir();
        let db_path = dir.path().join("future.sqlite");
        {
            let conn = Connection::open(&db_path).unwrap();
            conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        let err = Store::open(&db_path).err().unwrap();
        assert!(matches!(
            err,
            StoreError::UnsupportedSchemaVersion {
                found,
                supported
            } if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
        ));
    }

    #[test]
    fn delete_events_removes_events_and_their_outbox_entries() {
        let store = Store::open_in_memory().unwrap();
        let kept = sample_decoded(
            event_id("0001"),
            stream_id('a'),
            client_id('b'),
            "core/usage",
            1,
            Some(1),
            Some(1),
        );
        let gone = sample_decoded(
            event_id("0002"),
            stream_id('a'),
            client_id('b'),
            "core/usage",
            2,
            None,
            None,
        );
        store.put_event(&kept, None).unwrap();
        store
            .record_local_event(&gone, &sample_envelope(&gone, None))
            .unwrap();
        assert_eq!(
            store.delete_events(std::slice::from_ref(&gone.id)).unwrap(),
            1
        );
        assert!(store.get_event(&gone.id).unwrap().is_none());
        assert!(store.get_event(&kept.id).unwrap().is_some());
        assert_eq!(store.pending_outbox_count().unwrap(), 0);
    }

    #[test]
    fn put_event_is_idempotent_and_fills_missing_seq_and_received() {
        let store = Store::open_in_memory().unwrap();
        let id = event_id("0001");
        let s = stream_id('a');
        let c = client_id('a');

        let local = sample_decoded(
            id.clone(),
            s.clone(),
            c.clone(),
            "core/usage",
            1000,
            None,
            None,
        );
        store.put_event(&local, None).unwrap();

        let fetched = store.get_event(&id).unwrap().unwrap();
        assert_eq!(fetched.seq, None);
        assert_eq!(fetched.received, None);

        // Re-inserting with seq and received fills them in without altering body.
        let mut synced = sample_decoded(
            id.clone(),
            s.clone(),
            c.clone(),
            "core/usage",
            9999,
            Some(12),
            Some(1500),
        );
        synced.body.data = serde_json::json!({ "seconds": 999 });
        store.put_event(&synced, None).unwrap();

        let fetched = store.get_event(&id).unwrap().unwrap();
        assert_eq!(fetched.seq, Some(12));
        assert_eq!(fetched.received, Some(TimeMs(1500)));
        assert_eq!(fetched.body.time, TimeMs(1000));
        assert_eq!(fetched.body.data, serde_json::json!({ "seconds": 60 }));

        // Re-inserting again with different seq/received changes nothing.
        let again = sample_decoded(id.clone(), s, c, "core/usage", 1000, Some(99), Some(9999));
        store.put_event(&again, None).unwrap();
        let fetched = store.get_event(&id).unwrap().unwrap();
        assert_eq!(fetched.seq, Some(12));
        assert_eq!(fetched.received, Some(TimeMs(1500)));
    }

    #[test]
    fn slot_replacement_deletes_older_and_preserves_newer_and_other_scopes() {
        let store = Store::open_in_memory().unwrap();
        let s1 = stream_id('a');
        let s2 = stream_id('b');
        let c1 = client_id('a');
        let c2 = client_id('b');

        let e1 = sample_decoded(
            event_id("0001"),
            s1.clone(),
            c1.clone(),
            "core/heartbeat",
            1000,
            Some(1),
            Some(1010),
        );
        let e2 = sample_decoded(
            event_id("0002"),
            s1.clone(),
            c1.clone(),
            "core/heartbeat",
            2000,
            Some(2),
            Some(2010),
        );
        let other_sender = sample_decoded(
            event_id("0003"),
            s1.clone(),
            c2.clone(),
            "core/heartbeat",
            1500,
            Some(3),
            Some(1510),
        );
        let other_stream = sample_decoded(
            event_id("0004"),
            s2.clone(),
            c1.clone(),
            "core/heartbeat",
            1500,
            Some(4),
            Some(1510),
        );
        let other_slot = sample_decoded(
            event_id("0005"),
            s1.clone(),
            c1.clone(),
            "core/heartbeat",
            1500,
            Some(5),
            Some(1510),
        );

        store.put_event(&e1, Some("slot_hb")).unwrap();
        store.put_event(&other_sender, Some("slot_hb")).unwrap();
        store.put_event(&other_stream, Some("slot_hb")).unwrap();
        store.put_event(&other_slot, Some("slot_other")).unwrap();

        // Newer event with same (stream, sender, slot) deletes e1.
        store.put_event(&e2, Some("slot_hb")).unwrap();
        assert!(store.get_event(&e1.id).unwrap().is_none());
        assert!(store.get_event(&e2.id).unwrap().is_some());
        assert!(store.get_event(&other_sender.id).unwrap().is_some());
        assert!(store.get_event(&other_stream.id).unwrap().is_some());
        assert!(store.get_event(&other_slot.id).unwrap().is_some());

        // An older seq arriving late for the same slot does not overwrite e2.
        let stale = sample_decoded(
            event_id("0000"),
            s1.clone(),
            c1.clone(),
            "core/heartbeat",
            500,
            Some(1),
            Some(510),
        );
        store.put_event(&stale, Some("slot_hb")).unwrap();
        assert!(store.get_event(&stale.id).unwrap().is_none());
        assert!(store.get_event(&e2.id).unwrap().is_some());

        // A newer local event (seq=None) replaces e2.
        let local_newer = sample_decoded(
            event_id("0009"),
            s1.clone(),
            c1.clone(),
            "core/heartbeat",
            3000,
            None,
            None,
        );
        store.put_event(&local_newer, Some("slot_hb")).unwrap();
        assert!(store.get_event(&e2.id).unwrap().is_none());
        assert!(store.get_event(&local_newer.id).unwrap().is_some());

        // Re-inserting that same slotted event with seq/received updates it in place.
        let local_confirmed = sample_decoded(
            event_id("0009"),
            s1,
            c1,
            "core/heartbeat",
            3000,
            Some(10),
            Some(3010),
        );
        store.put_event(&local_confirmed, Some("slot_hb")).unwrap();
        let fetched = store.get_event(&local_newer.id).unwrap().unwrap();
        assert_eq!(fetched.seq, Some(10));
        assert_eq!(fetched.received, Some(TimeMs(3010)));
    }

    #[test]
    fn a_relay_stamp_cannot_go_back_in_time() {
        let store = Store::open_in_memory().unwrap();
        let (s, c) = (stream_id('a'), client_id('a'));
        let event = |suffix: &str, seq: u64, received: i64| {
            sample_decoded(
                event_id(suffix),
                s.clone(),
                c.clone(),
                "core/rule",
                received,
                Some(seq),
                Some(received),
            )
        };
        // The device has processed events up to seq 2, received at 5000.
        store.put_event(&event("0001", 1, 4000), None).unwrap();
        store.put_event(&event("0002", 2, 5000), None).unwrap();
        store.set_sync_cursor(2).unwrap();

        // A later event (say an allow) stamped as received a day earlier,
        // so that its delay would already have passed, is refused.
        let backdated = event("0003", 3, 1000);
        assert!(matches!(
            store.put_event(&backdated, None),
            Err(StoreError::InvalidInput(_))
        ));
        assert!(store.get_event(&backdated.id).unwrap().is_none());

        // So is a backdated stamp for an event this device sent itself,
        // whether it comes with the event or in the answer to the append.
        let mut own = event("0004", 4, 1000);
        (own.seq, own.received) = (None, None);
        store
            .record_local_event(&own, &sample_envelope(&own, None))
            .unwrap();
        assert!(store.put_event(&event("0004", 4, 1000), None).is_err());
        assert!(store
            .mark_outbox_delivered(&own.id, 4, TimeMs(1000))
            .is_err());
        assert_eq!(store.get_event(&own.id).unwrap().unwrap().received, None);
        assert_eq!(store.pending_outbox_count().unwrap(), 1);
        store
            .mark_outbox_delivered(&own.id, 4, TimeMs(5000))
            .unwrap();

        // An honest stamp is at or after the floor. Events at or below the
        // cursor are judged by their neighbours (see the next test).
        store.put_event(&event("0005", 5, 5000), None).unwrap();
        store.put_event(&event("0006", 2, 5000), None).unwrap();

        // The floor follows the cursor.
        store.put_event(&event("0007", 7, 9000), None).unwrap();
        store.set_sync_cursor(7).unwrap();
        assert!(store.put_event(&event("0008", 8, 8999), None).is_err());
        store.put_event(&event("0008", 8, 9000), None).unwrap();

        // Moving to another account starts again: what is stored so far says
        // nothing about the new relay's clock.
        store.set_sync_cursor(0).unwrap();
        store.put_event(&event("0009", 1, 100), None).unwrap();
        store.set_sync_cursor(1).unwrap();
        assert!(store.put_event(&event("000A", 2, 99), None).is_err());
        store.put_event(&event("000A", 2, 100), None).unwrap();
    }

    /// Third review, finding 3: an event the relay held back sits below
    /// the sync cursor once it arrives, through the node's catch-up read of
    /// the `rules` stream. Its `received` must still lie between the stamps
    /// of the events around it, or a relay could hand over a withheld
    /// retirement or allow stamped as long past and its delay would count
    /// as served.
    #[test]
    fn an_event_below_the_cursor_cannot_be_stamped_outside_its_neighbours() {
        let store = Store::open_in_memory().unwrap();
        let (s, c) = (stream_id('a'), client_id('a'));
        let event = |suffix: &str, seq: u64, received: i64| {
            sample_decoded(
                event_id(suffix),
                s.clone(),
                c.clone(),
                "core/retire",
                received,
                Some(seq),
                Some(received),
            )
        };
        store.put_event(&event("0001", 1, 4000), None).unwrap();
        store.put_event(&event("0003", 3, 6000), None).unwrap();
        store.set_sync_cursor(3).unwrap();
        // Seq 2 was held back; the catch-up read hands it over a day early,
        // or later than the event after it.
        assert!(store
            .put_event(&event("0002", 2, 4000 - 86_400_000), None)
            .is_err());
        assert!(store.put_event(&event("0002", 2, 6001), None).is_err());
        assert!(store.get_event(&event_id("0002")).unwrap().is_none());
        store.put_event(&event("0002", 2, 5000), None).unwrap();
    }

    #[test]
    fn a_rule_cannot_be_taken_back_through_a_slot() {
        let store = Store::open_in_memory().unwrap();
        let (s, c) = (stream_id('a'), client_id('a'));
        // A block sent with a slot, then a second event in the same slot:
        // slot replacement would delete the block on every device.
        for kind in ["core/rule", "core/retire", "core/cancel", "core/mapping"] {
            let standing = sample_decoded(
                event_id("0001"),
                s.clone(),
                c.clone(),
                kind,
                1,
                Some(1),
                Some(1),
            );
            assert!(
                matches!(
                    store.put_event(&standing, Some("slot")),
                    Err(StoreError::InvalidInput(_))
                ),
                "{kind}"
            );
            assert!(store.get_event(&standing.id).unwrap().is_none());
            assert!(store
                .record_local_event(&standing, &sample_envelope(&standing, Some("slot")))
                .is_err());
            assert_eq!(store.pending_outbox_count().unwrap(), 0);
        }
        // Without a slot the same event is stored, and a later slotted event
        // from the same sender leaves it alone.
        let rule = sample_decoded(
            event_id("0001"),
            s.clone(),
            c.clone(),
            "core/rule",
            1,
            Some(1),
            Some(1),
        );
        store.put_event(&rule, None).unwrap();
        let beat = sample_decoded(
            event_id("0002"),
            s,
            c,
            "core/heartbeat",
            2,
            Some(2),
            Some(2),
        );
        store.put_event(&beat, Some("slot")).unwrap();
        assert!(store.get_event(&rule.id).unwrap().is_some());
    }

    #[test]
    fn a_local_event_replaced_through_its_slot_before_it_was_sent_is_not_sent() {
        let store = Store::open_in_memory().unwrap();
        let (s, c) = (stream_id('a'), client_id('a'));
        let local = |id: &str| {
            let d = sample_decoded(
                event_id(id),
                s.clone(),
                c.clone(),
                "core/contribution",
                1,
                None,
                None,
            );
            let e = sample_envelope(&d, Some("slot"));
            (d, e)
        };
        let (first, first_env) = local("0001");
        assert!(store
            .record_local_event(&first, &first_env)
            .unwrap()
            .is_empty());
        let (second, second_env) = local("0002");
        assert_eq!(
            store.record_local_event(&second, &second_env).unwrap(),
            vec![first.id.clone()]
        );
        assert!(store.get_event(&first.id).unwrap().is_none());
        let batch = store.take_outbox_batch(10).unwrap();
        assert_eq!(
            batch.iter().map(|e| e.id.clone()).collect::<Vec<_>>(),
            vec![second.id.clone()]
        );

        // Once sent, the next one replaces it in the store; the outbox holds
        // only the new one.
        store
            .mark_outbox_delivered(&second.id, 1, TimeMs(10))
            .unwrap();
        let (third, third_env) = local("0003");
        assert_eq!(
            store.record_local_event(&third, &third_env).unwrap(),
            vec![second.id.clone()]
        );
        assert_eq!(store.pending_outbox_count().unwrap(), 1);
    }

    #[test]
    fn query_filters_ordering_limit_and_keyset_paging() {
        let store = Store::open_in_memory().unwrap();
        let s1 = stream_id('a');
        let s2 = stream_id('b');
        let c1 = client_id('a');
        let c2 = client_id('b');

        let events = vec![
            sample_decoded(
                event_id("0001"),
                s1.clone(),
                c1.clone(),
                "core/usage",
                1000,
                Some(1),
                Some(1001),
            ),
            sample_decoded(
                event_id("0002"),
                s1.clone(),
                c1.clone(),
                "core/session",
                2000,
                Some(2),
                Some(2001),
            ),
            sample_decoded(
                event_id("0003"),
                s1.clone(),
                c2.clone(),
                "core/usage",
                2000,
                Some(3),
                Some(2002),
            ),
            sample_decoded(
                event_id("0004"),
                s2.clone(),
                c1.clone(),
                "core/rule",
                3000,
                Some(4),
                Some(3001),
            ),
            sample_decoded(
                event_id("0005"),
                s1.clone(),
                c1.clone(),
                "core/usage",
                4000,
                Some(5),
                Some(4001),
            ),
        ];
        for e in &events {
            store.put_event(e, None).unwrap();
        }

        // Filter by kinds + time range [2000, 4000)
        let res = store
            .query_events(
                &EventQuery::new()
                    .kinds(["core/usage", "core/session"])
                    .from(TimeMs(2000))
                    .to(TimeMs(4000)),
            )
            .unwrap();
        let ids: Vec<_> = res.iter().map(|e| e.id.clone()).collect();
        assert_eq!(ids, vec![event_id("0002"), event_id("0003")]);

        // Filter by sender + stream + newest first + limit
        let res = store
            .query_events(
                &EventQuery::new()
                    .stream(s1.clone())
                    .sender(c1.clone())
                    .newest_first()
                    .limit(2),
            )
            .unwrap();
        let ids: Vec<_> = res.iter().map(|e| e.id.clone()).collect();
        assert_eq!(ids, vec![event_id("0005"), event_id("0002")]);

        // Keyset pagination oldest-first across ties on time=2000
        let mut cursor = None;
        let mut paged_ids = Vec::new();
        let mut pages = 0;
        loop {
            let page = store
                .query_events_page(&EventQuery::new().oldest_first(), cursor.as_ref(), 2)
                .unwrap();
            pages += 1;
            paged_ids.extend(page.events.into_iter().map(|e| e.id));
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(pages, 3);
        assert_eq!(
            paged_ids,
            vec![
                event_id("0001"),
                event_id("0002"),
                event_id("0003"),
                event_id("0004"),
                event_id("0005"),
            ]
        );

        // Keyset pagination newest-first
        let mut cursor = None;
        let mut desc_ids = Vec::new();
        loop {
            let page = store
                .query_events_page(&EventQuery::new().newest_first(), cursor.as_ref(), 2)
                .unwrap();
            desc_ids.extend(page.events.into_iter().map(|e| e.id));
            cursor = page.next;
            if cursor.is_none() {
                break;
            }
        }
        assert_eq!(
            desc_ids,
            vec![
                event_id("0005"),
                event_id("0004"),
                event_id("0003"),
                event_id("0002"),
                event_id("0001"),
            ]
        );
    }

    #[test]
    fn replay_events_streams_synced_in_seq_order_then_unsent_local() {
        let store = Store::open_in_memory().unwrap();
        let s = stream_id('a');
        let c = client_id('a');

        // Insert out of seq order, plus unsent local events.
        store
            .put_event(
                &sample_decoded(
                    event_id("0003"),
                    s.clone(),
                    c.clone(),
                    "core/usage",
                    5000,
                    Some(30),
                    Some(5001),
                ),
                None,
            )
            .unwrap();
        store
            .put_event(
                &sample_decoded(
                    event_id("0001"),
                    s.clone(),
                    c.clone(),
                    "core/usage",
                    9000,
                    Some(10),
                    Some(1001),
                ),
                None,
            )
            .unwrap();
        store
            .put_event(
                &sample_decoded(
                    event_id("0002"),
                    s.clone(),
                    c.clone(),
                    "core/usage",
                    1000,
                    Some(20),
                    Some(2001),
                ),
                None,
            )
            .unwrap();
        store
            .put_event(
                &sample_decoded(
                    event_id("0005"),
                    s.clone(),
                    c.clone(),
                    "core/usage",
                    7000,
                    None,
                    None,
                ),
                None,
            )
            .unwrap();
        store
            .put_event(
                &sample_decoded(event_id("0004"), s, c, "core/usage", 6000, None, None),
                None,
            )
            .unwrap();

        let mut all = Vec::new();
        store.replay_events(None, 2, |e| all.push(e.id)).unwrap();
        assert_eq!(
            all,
            vec![
                event_id("0001"), // seq 10
                event_id("0002"), // seq 20
                event_id("0003"), // seq 30
                event_id("0004"), // local t=6000
                event_id("0005"), // local t=7000
            ]
        );

        let mut after_15 = Vec::new();
        store
            .replay_events(Some(15), 2, |e| after_15.push(e.id))
            .unwrap();
        assert_eq!(
            after_15,
            vec![
                event_id("0002"), // seq 20
                event_id("0003"), // seq 30
                event_id("0004"), // local
                event_id("0005"), // local
            ]
        );
    }

    #[test]
    fn outbox_atomic_record_survives_restart_and_marks_delivered_or_rejected() {
        let dir = test_tmp_dir();
        let db_path = dir.path().join("outbox.sqlite");
        let s = stream_id('a');
        let c = client_id('a');

        let d1 = sample_decoded(
            event_id("0001"),
            s.clone(),
            c.clone(),
            "core/usage",
            1000,
            None,
            None,
        );
        let env1 = sample_envelope(&d1, None);
        let d2 = sample_decoded(
            event_id("0002"),
            s.clone(),
            c.clone(),
            "core/usage",
            2000,
            None,
            None,
        );
        let env2 = sample_envelope(&d2, None);
        let d3 = sample_decoded(
            event_id("0003"),
            s.clone(),
            c.clone(),
            "core/usage",
            3000,
            None,
            None,
        );
        let env3 = sample_envelope(&d3, None);

        {
            let store = Store::open(&db_path).unwrap();
            store.record_local_event(&d1, &env1).unwrap();
            store.record_local_event(&d2, &env2).unwrap();
            store.record_local_event(&d3, &env3).unwrap();

            // Mismatched envelope fails without inserting anything.
            let bad_d = sample_decoded(event_id("0099"), s, c, "core/usage", 4000, None, None);
            assert!(store.record_local_event(&bad_d, &env1).is_err());
            assert!(store.get_event(&bad_d.id).unwrap().is_none());
            assert_eq!(store.pending_outbox_count().unwrap(), 3);
        }

        // Simulate restart: reopen the database file.
        let store = Store::open(&db_path).unwrap();
        assert_eq!(store.pending_outbox_count().unwrap(), 3);

        let batch = store.take_outbox_batch(2).unwrap();
        assert_eq!(batch, vec![env1.clone(), env2.clone()]);

        // Mark first delivered, second rejected.
        store
            .mark_outbox_results(
                &[DeliveredEvent {
                    id: d1.id.clone(),
                    seq: 42,
                    received: TimeMs(1234),
                }],
                &[RejectedEvent {
                    id: d2.id.clone(),
                    code: "forbidden".into(),
                }],
            )
            .unwrap();

        // Delivered event now has seq & received filled in on stored event.
        let stored_d1 = store.get_event(&d1.id).unwrap().unwrap();
        assert_eq!(stored_d1.seq, Some(42));
        assert_eq!(stored_d1.received, Some(TimeMs(1234)));

        // Only d3 remains pending.
        assert_eq!(store.pending_outbox_count().unwrap(), 1);
        assert_eq!(store.take_outbox_batch(10).unwrap(), vec![env3]);

        // Rejected entry is recorded with its code.
        let rejected = store.list_rejected_outbox().unwrap();
        assert_eq!(rejected.len(), 1);
        assert_eq!(rejected[0].id, d2.id);
        assert_eq!(rejected[0].code, "forbidden");
    }

    #[test]
    fn account_material_cursor_and_kv_round_trip() {
        let store = Store::open_in_memory().unwrap();
        let account = AccountId::parse("a_abcdefghijklmnopqrstuvwxyz").unwrap();
        let person = PersonId::parse("p_abcdefghijklmnopqrstuvwxyz").unwrap();
        let s1 = stream_id('a');
        let s2 = stream_id('b');

        assert_eq!(store.get_sync_cursor().unwrap(), 0);
        store.set_sync_cursor(1042).unwrap();
        assert_eq!(store.get_sync_cursor().unwrap(), 1042);

        let info = AccountInfo {
            account,
            person,
            relay_url: "https://relay.example.com".into(),
            grant: "payload.sig".into(),
            roots: vec!["root_pk_b64".into()],
        };
        assert_eq!(store.get_account_info().unwrap(), None);
        store.set_account_info(&info).unwrap();
        assert_eq!(store.get_account_info().unwrap(), Some(info));

        store.set_identity_key(&[1, 2, 3, 4]).unwrap();
        assert_eq!(store.get_identity_key().unwrap(), Some(vec![1, 2, 3, 4]));

        store.set_account_secret(&[9; 32]).unwrap();
        assert_eq!(store.get_account_secret().unwrap(), Some(vec![9; 32]));

        store.put_grant("g2.sig", TimeMs(200)).unwrap();
        store.put_grant("g1.sig", TimeMs(100)).unwrap();
        assert_eq!(
            store.list_grants().unwrap(),
            vec![
                StoredGrant {
                    grant: "g1.sig".into(),
                    registered_at: TimeMs(100)
                },
                StoredGrant {
                    grant: "g2.sig".into(),
                    registered_at: TimeMs(200)
                },
            ]
        );

        store.put_revocation("r1.sig", TimeMs(300)).unwrap();
        store
            .put_grants_and_revocations(
                &[StoredGrant {
                    grant: "g3.sig".into(),
                    registered_at: TimeMs(250),
                }],
                &[StoredRevocation {
                    revocation: "r2.sig".into(),
                    registered_at: TimeMs(350),
                }],
            )
            .unwrap();
        assert_eq!(store.list_grants().unwrap().len(), 3);
        assert_eq!(
            store.list_revocations().unwrap(),
            vec![
                StoredRevocation {
                    revocation: "r1.sig".into(),
                    registered_at: TimeMs(300)
                },
                StoredRevocation {
                    revocation: "r2.sig".into(),
                    registered_at: TimeMs(350)
                },
            ]
        );

        store.put_stream_key(&s1, 1, "rec1.sig").unwrap();
        store
            .put_stream_keys(&[
                StoredStreamKey {
                    stream: s1.clone(),
                    epoch: 2,
                    record: "rec2.sig".into(),
                },
                StoredStreamKey {
                    stream: s2.clone(),
                    epoch: 1,
                    record: "rec3.sig".into(),
                },
            ])
            .unwrap();
        assert_eq!(
            store.get_stream_key(&s1, 1).unwrap(),
            Some("rec1.sig".into())
        );
        assert_eq!(
            store.latest_stream_key(&s1).unwrap(),
            Some(StoredStreamKey {
                stream: s1.clone(),
                epoch: 2,
                record: "rec2.sig".into(),
            })
        );
        assert_eq!(store.list_stream_keys(Some(&s1)).unwrap().len(), 2);
        assert_eq!(store.list_stream_keys(None).unwrap().len(), 3);

        store.set_stream_private_key(&s1, 1, &[7; 32]).unwrap();
        store.set_stream_private_key(&s1, 2, &[8; 32]).unwrap();
        assert_eq!(
            store.get_stream_private_key(&s1, 1).unwrap(),
            Some(vec![7; 32])
        );
        assert_eq!(
            store.get_stream_private_key(&s1, 2).unwrap(),
            Some(vec![8; 32])
        );
        store.delete_stream_private_key(&s1, 1).unwrap();
        assert_eq!(store.get_stream_private_key(&s1, 1).unwrap(), None);

        // KV table
        assert_eq!(store.kv_get("snapshot").unwrap(), None);
        store
            .kv_set_json("snapshot", &serde_json::json!({ "upto": 1042 }))
            .unwrap();
        let snap: serde_json::Value = store.kv_get_json("snapshot").unwrap().unwrap();
        assert_eq!(snap["upto"], 1042);
        store.kv_delete("snapshot").unwrap();
        assert_eq!(store.kv_get("snapshot").unwrap(), None);
    }

    struct MemorySecretStore {
        map: Mutex<HashMap<String, Vec<u8>>>,
    }

    impl SecretStore for MemorySecretStore {
        fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
            Ok(self.map.lock().unwrap().get(key).cloned())
        }

        fn set(&self, key: &str, value: &[u8]) -> Result<(), StoreError> {
            self.map
                .lock()
                .unwrap()
                .insert(key.to_owned(), value.to_vec());
            Ok(())
        }

        fn delete(&self, key: &str) -> Result<(), StoreError> {
            self.map.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[test]
    fn custom_secret_store_keeps_secrets_out_of_sqlite() {
        let custom = Arc::new(MemorySecretStore {
            map: Mutex::new(HashMap::new()),
        });
        let store = Store::open_in_memory_with_secrets(custom.clone()).unwrap();
        let s = stream_id('c');

        store.set_identity_key(b"secret-id-key").unwrap();
        store.set_account_secret(b"secret-account").unwrap();
        store
            .set_stream_private_key(&s, 3, b"secret-stream")
            .unwrap();

        assert_eq!(
            store.get_identity_key().unwrap(),
            Some(b"secret-id-key".to_vec())
        );
        assert_eq!(
            store.get_account_secret().unwrap(),
            Some(b"secret-account".to_vec())
        );
        assert_eq!(
            store.get_stream_private_key(&s, 3).unwrap(),
            Some(b"secret-stream".to_vec())
        );

        // SQLite secrets table remains empty.
        let count: i64 = store
            .lock_conn()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM secrets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(count, 0);
        assert_eq!(custom.map.lock().unwrap().len(), 3);
    }

    #[test]
    fn migrate_sqlite_secrets_moves_rows_to_external_store_and_clears_table() {
        let dir = test_tmp_dir();
        let db_path = dir.path().join("upgrade.sqlite");
        let s = stream_id('d');

        // Old install writes secrets into SQLite.
        {
            let old = Store::open(&db_path).unwrap();
            old.set_identity_key(b"old-id").unwrap();
            old.set_account_secret(b"old-acct").unwrap();
            old.set_stream_private_key(&s, 1, b"old-stream").unwrap();
            // Calling migrate on the default SQLite store is a safe no-op.
            assert_eq!(old.migrate_sqlite_secrets().unwrap(), 0);
        }

        // Upgraded install opens with an external SecretStore and migrates.
        let external = Arc::new(MemorySecretStore {
            map: Mutex::new(HashMap::new()),
        });
        let upgraded = Store::open_with_secrets(&db_path, external.clone()).unwrap();
        assert_eq!(upgraded.migrate_sqlite_secrets().unwrap(), 3);
        assert_eq!(upgraded.migrate_sqlite_secrets().unwrap(), 0);

        assert_eq!(
            upgraded.get_identity_key().unwrap(),
            Some(b"old-id".to_vec())
        );
        assert_eq!(
            upgraded.get_account_secret().unwrap(),
            Some(b"old-acct".to_vec())
        );
        assert_eq!(
            upgraded.get_stream_private_key(&s, 1).unwrap(),
            Some(b"old-stream".to_vec())
        );

        let remaining: i64 = upgraded
            .lock_conn()
            .unwrap()
            .query_row("SELECT COUNT(*) FROM secrets", [], |row| row.get(0))
            .unwrap();
        assert_eq!(remaining, 0);
        assert_eq!(external.map.lock().unwrap().len(), 3);
    }

    #[test]
    fn pruned_events_are_skipped_by_replay_but_stay_queryable() {
        let store = Store::open_in_memory().unwrap();
        let s = stream_id('a');
        let c = client_id('a');
        let old = sample_decoded(
            event_id("0001"),
            s.clone(),
            c.clone(),
            "core/usage",
            1000,
            Some(1),
            Some(1001),
        );
        let recent = sample_decoded(
            event_id("0002"),
            s.clone(),
            c.clone(),
            "core/usage",
            5000,
            Some(2),
            Some(5001),
        );
        store.put_event(&old, None).unwrap();
        store.put_event(&recent, None).unwrap();

        assert_eq!(
            store
                .mark_events_pruned(std::slice::from_ref(&old.id))
                .unwrap(),
            1
        );
        // Marking again is a no-op.
        assert_eq!(
            store
                .mark_events_pruned(std::slice::from_ref(&old.id))
                .unwrap(),
            0
        );

        let mut replayed = Vec::new();
        store
            .replay_events(None, 10, |e| replayed.push(e.id))
            .unwrap();
        assert_eq!(replayed, vec![recent.id.clone()]);

        // History queries still return both.
        let queried = store.query_events(&EventQuery::new()).unwrap();
        assert_eq!(queried.len(), 2);

        // `pruned_events_before` finds only the pruned event before cutoff.
        let aged = store.pruned_events_before(TimeMs(2000)).unwrap();
        assert_eq!(aged.len(), 1);
        assert_eq!(aged[0].id, old.id);
        assert!(store.pruned_events_before(TimeMs(1000)).unwrap().is_empty());
    }

    #[test]
    fn lowest_and_highest_seq() {
        let store = Store::open_in_memory().unwrap();
        let (detail, other_stream) = (stream_id('a'), stream_id('b'));
        let (me, other) = (client_id('c'), client_id('d'));
        assert_eq!(store.lowest_seq(&detail, &me).unwrap(), None);
        assert_eq!(store.highest_seq().unwrap(), None);
        for (suffix, stream, sender, seq) in [
            ("0001", &detail, &me, Some(7)),
            ("0002", &detail, &me, Some(4)),
            ("0003", &detail, &me, None),
            ("0004", &detail, &other, Some(2)),
            ("0005", &other_stream, &me, Some(1)),
            ("0006", &other_stream, &other, Some(9)),
        ] {
            let event = sample_decoded(
                event_id(suffix),
                stream.clone(),
                sender.clone(),
                "core/foreground",
                1,
                seq,
                seq.map(|_| 1),
            );
            store.put_event(&event, None).unwrap();
        }
        assert_eq!(store.lowest_seq(&detail, &me).unwrap(), Some(4));
        assert_eq!(store.highest_seq().unwrap(), Some(9));
    }

    #[test]
    fn round_trip_serialize_and_deserialize_preserves_state() {
        let store = Store::open_from_bytes(&[]).unwrap();
        let initial_changes = store.change_count().unwrap();
        let ev = sample_decoded(
            event_id("0010"),
            stream_id('a'),
            client_id('b'),
            "core/foreground",
            1234,
            None,
            None,
        );
        store
            .record_local_event(&ev, &sample_envelope(&ev, None))
            .unwrap();
        store.kv_set("node/test", b"hello").unwrap();
        store.set_identity_key(b"secret-key-bytes").unwrap();
        assert!(store.change_count().unwrap() > initial_changes);

        let snapshot = store.to_bytes().unwrap();
        assert!(!snapshot.is_empty());

        let restored = Store::open_from_bytes(&snapshot).unwrap();
        assert_eq!(restored.get_event(&ev.id).unwrap(), Some(ev));
        assert_eq!(restored.pending_outbox_count().unwrap(), 1);
        assert_eq!(
            restored.kv_get("node/test").unwrap().as_deref(),
            Some(b"hello".as_slice())
        );
        assert_eq!(
            restored.get_identity_key().unwrap().as_deref(),
            Some(b"secret-key-bytes".as_slice())
        );
    }
}
