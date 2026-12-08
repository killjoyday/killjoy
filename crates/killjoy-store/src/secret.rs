use std::sync::{Arc, Mutex};

use killjoy_model::StreamId;
use rusqlite::{params, Connection, OptionalExtension};

use crate::StoreError;

pub(crate) const KEY_IDENTITY: &str = "identity_key";
pub(crate) const KEY_ACCOUNT_SECRET: &str = "account_secret";

pub(crate) fn stream_private_key_name(stream: &StreamId, epoch: u32) -> String {
    format!("stream_private_key/{stream}/{epoch}")
}

/// Storage for sensitive key bytes (device identity key, account secret, stream
/// private keys).
///
/// [`SqliteSecretStore`] stores values in the `secrets` table of the store's
/// SQLite database. Platform integrations are expected to replace it with an OS
/// keystore implementation via [`crate::Store::open_with_secrets`].
pub trait SecretStore: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError>;
    fn set(&self, key: &str, value: &[u8]) -> Result<(), StoreError>;
    fn delete(&self, key: &str) -> Result<(), StoreError>;
}

/// Default [`SecretStore`] backed by the `secrets` table in the same SQLite
/// database.
pub struct SqliteSecretStore {
    conn: Arc<Mutex<Connection>>,
}

impl SqliteSecretStore {
    pub(crate) fn new(conn: Arc<Mutex<Connection>>) -> Self {
        Self { conn }
    }
}

impl SecretStore for SqliteSecretStore {
    fn get(&self, key: &str) -> Result<Option<Vec<u8>>, StoreError> {
        let conn = self.conn.lock().map_err(|_| StoreError::Poisoned)?;
        let value = conn
            .query_row(
                "SELECT value FROM secrets WHERE key = ?1",
                params![key],
                |row| row.get::<_, Vec<u8>>(0),
            )
            .optional()?;
        Ok(value)
    }

    fn set(&self, key: &str, value: &[u8]) -> Result<(), StoreError> {
        let conn = self.conn.lock().map_err(|_| StoreError::Poisoned)?;
        conn.execute(
            "INSERT INTO secrets (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )?;
        Ok(())
    }

    fn delete(&self, key: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().map_err(|_| StoreError::Poisoned)?;
        conn.execute("DELETE FROM secrets WHERE key = ?1", params![key])?;
        Ok(())
    }
}
