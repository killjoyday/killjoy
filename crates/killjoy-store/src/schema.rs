use rusqlite::Connection;

use crate::StoreError;

pub const SCHEMA_VERSION: i32 = 2;

const MIGRATION_V1: &str = r#"
CREATE TABLE events (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    stream TEXT NOT NULL,
    sender TEXT NOT NULL,
    slot TEXT,
    seq INTEGER,
    received INTEGER,
    kind TEXT NOT NULL,
    time INTEGER NOT NULL,
    data TEXT NOT NULL
);

CREATE INDEX idx_events_slot
    ON events (stream, sender, slot)
    WHERE slot IS NOT NULL;
CREATE INDEX idx_events_kind_time ON events (kind, time, id);
CREATE INDEX idx_events_stream_time ON events (stream, time, id);
CREATE INDEX idx_events_sender_time ON events (sender, time, id);
CREATE INDEX idx_events_time_id ON events (time, id);
CREATE INDEX idx_events_seq ON events (seq) WHERE seq IS NOT NULL;

CREATE TABLE outbox (
    rowid INTEGER PRIMARY KEY AUTOINCREMENT,
    id TEXT NOT NULL UNIQUE,
    envelope TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'pending',
    reject_code TEXT
);

CREATE INDEX idx_outbox_status_rowid ON outbox (status, rowid);

CREATE TABLE grants (
    grant TEXT PRIMARY KEY,
    registered_at INTEGER NOT NULL
);

CREATE TABLE revocations (
    revocation TEXT PRIMARY KEY,
    registered_at INTEGER NOT NULL
);

CREATE TABLE stream_keys (
    stream TEXT NOT NULL,
    epoch INTEGER NOT NULL,
    record TEXT NOT NULL,
    PRIMARY KEY (stream, epoch)
);

CREATE TABLE meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE kv (
    key TEXT PRIMARY KEY,
    value BLOB NOT NULL
);

CREATE TABLE secrets (
    key TEXT PRIMARY KEY,
    value BLOB NOT NULL
);
"#;

const MIGRATION_V2: &str = r#"
ALTER TABLE events ADD COLUMN engine_pruned INTEGER NOT NULL DEFAULT 0;

CREATE INDEX idx_events_engine_replay_seq
    ON events (seq)
    WHERE seq IS NOT NULL AND engine_pruned = 0;
CREATE INDEX idx_events_engine_replay_local
    ON events (time, id)
    WHERE seq IS NULL AND engine_pruned = 0;
CREATE INDEX idx_events_pruned_time
    ON events (time, id)
    WHERE engine_pruned = 1;
"#;

pub fn configure(conn: &Connection) -> Result<(), StoreError> {
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    Ok(())
}

pub fn migrate(conn: &mut Connection) -> Result<(), StoreError> {
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(StoreError::UnsupportedSchemaVersion {
            found: version,
            supported: SCHEMA_VERSION,
        });
    }
    if version < 1 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_V1)?;
        tx.pragma_update(None, "user_version", 1)?;
        tx.commit()?;
    }
    if version < 2 {
        let tx = conn.transaction()?;
        tx.execute_batch(MIGRATION_V2)?;
        tx.pragma_update(None, "user_version", 2)?;
        tx.commit()?;
    }
    Ok(())
}
