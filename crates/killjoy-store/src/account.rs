use killjoy_model::{AccountId, PersonId, StreamId, TimeMs};
use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::{
    secret::{stream_private_key_name, KEY_ACCOUNT_SECRET, KEY_IDENTITY},
    Store, StoreError,
};

const META_ACCOUNT_INFO: &str = "account_info";

/// Non-secret account configuration persisted for this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountInfo {
    pub account: AccountId,
    pub person: PersonId,
    pub relay_url: String,
    /// This device's own signed grant (`payload_b64.sig_b64`).
    pub grant: String,
    /// base64url Ed25519 public keys of the account's roots.
    pub roots: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredGrant {
    pub grant: String,
    pub registered_at: TimeMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredRevocation {
    pub revocation: String,
    pub registered_at: TimeMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredStreamKey {
    pub stream: StreamId,
    pub epoch: u32,
    pub record: String,
}

impl Store {
    // --- Secret material (routed through SecretStore) ---

    pub fn get_identity_key(&self) -> Result<Option<Vec<u8>>, StoreError> {
        self.secrets.get(KEY_IDENTITY)
    }

    pub fn set_identity_key(&self, bytes: &[u8]) -> Result<(), StoreError> {
        self.secrets.set(KEY_IDENTITY, bytes)
    }

    pub fn get_account_secret(&self) -> Result<Option<Vec<u8>>, StoreError> {
        self.secrets.get(KEY_ACCOUNT_SECRET)
    }

    pub fn set_account_secret(&self, bytes: &[u8]) -> Result<(), StoreError> {
        self.secrets.set(KEY_ACCOUNT_SECRET, bytes)
    }

    pub fn get_stream_private_key(
        &self,
        stream: &StreamId,
        epoch: u32,
    ) -> Result<Option<Vec<u8>>, StoreError> {
        self.secrets.get(&stream_private_key_name(stream, epoch))
    }

    pub fn set_stream_private_key(
        &self,
        stream: &StreamId,
        epoch: u32,
        bytes: &[u8],
    ) -> Result<(), StoreError> {
        self.secrets
            .set(&stream_private_key_name(stream, epoch), bytes)
    }

    pub fn delete_stream_private_key(
        &self,
        stream: &StreamId,
        epoch: u32,
    ) -> Result<(), StoreError> {
        self.secrets.delete(&stream_private_key_name(stream, epoch))
    }

    // --- Account info ---

    pub fn get_account_info(&self) -> Result<Option<AccountInfo>, StoreError> {
        let conn = self.lock_conn()?;
        let raw: Option<String> = conn
            .query_row(
                "SELECT value FROM meta WHERE key = ?1",
                params![META_ACCOUNT_INFO],
                |row| row.get(0),
            )
            .optional()?;
        match raw {
            Some(json) => Ok(Some(serde_json::from_str(&json)?)),
            None => Ok(None),
        }
    }

    pub fn set_account_info(&self, info: &AccountInfo) -> Result<(), StoreError> {
        let json = serde_json::to_string(info)?;
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![META_ACCOUNT_INFO, json],
        )?;
        Ok(())
    }

    // --- Registered grants & revocations ---

    pub fn put_grant(&self, grant: &str, registered_at: TimeMs) -> Result<(), StoreError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO grants (grant, registered_at) VALUES (?1, ?2)
             ON CONFLICT(grant) DO UPDATE SET registered_at = excluded.registered_at",
            params![grant, registered_at.0],
        )?;
        Ok(())
    }

    pub fn list_grants(&self) -> Result<Vec<StoredGrant>, StoreError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT grant, registered_at FROM grants ORDER BY registered_at ASC, grant ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(StoredGrant {
                grant: row.get(0)?,
                registered_at: TimeMs(row.get(1)?),
            });
        }
        Ok(out)
    }

    pub fn put_revocation(
        &self,
        revocation: &str,
        registered_at: TimeMs,
    ) -> Result<(), StoreError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO revocations (revocation, registered_at) VALUES (?1, ?2)
             ON CONFLICT(revocation) DO UPDATE SET registered_at = excluded.registered_at",
            params![revocation, registered_at.0],
        )?;
        Ok(())
    }

    pub fn list_revocations(&self) -> Result<Vec<StoredRevocation>, StoreError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT revocation, registered_at FROM revocations
             ORDER BY registered_at ASC, revocation ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(StoredRevocation {
                revocation: row.get(0)?,
                registered_at: TimeMs(row.get(1)?),
            });
        }
        Ok(out)
    }

    /// Upserts a batch of grants and revocations in one transaction.
    pub fn put_grants_and_revocations(
        &self,
        grants: &[StoredGrant],
        revocations: &[StoredRevocation],
    ) -> Result<(), StoreError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        for item in grants {
            tx.execute(
                "INSERT INTO grants (grant, registered_at) VALUES (?1, ?2)
                 ON CONFLICT(grant) DO UPDATE SET registered_at = excluded.registered_at",
                params![item.grant, item.registered_at.0],
            )?;
        }
        for item in revocations {
            tx.execute(
                "INSERT INTO revocations (revocation, registered_at) VALUES (?1, ?2)
                 ON CONFLICT(revocation) DO UPDATE SET registered_at = excluded.registered_at",
                params![item.revocation, item.registered_at.0],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    // --- Stream key records ---

    pub fn put_stream_key(
        &self,
        stream: &StreamId,
        epoch: u32,
        record: &str,
    ) -> Result<(), StoreError> {
        let conn = self.lock_conn()?;
        conn.execute(
            "INSERT INTO stream_keys (stream, epoch, record) VALUES (?1, ?2, ?3)
             ON CONFLICT(stream, epoch) DO UPDATE SET record = excluded.record",
            params![stream.as_str(), i64::from(epoch), record],
        )?;
        Ok(())
    }

    /// Upserts a batch of stream key records in one transaction.
    pub fn put_stream_keys(&self, keys: &[StoredStreamKey]) -> Result<(), StoreError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        for item in keys {
            tx.execute(
                "INSERT INTO stream_keys (stream, epoch, record) VALUES (?1, ?2, ?3)
                 ON CONFLICT(stream, epoch) DO UPDATE SET record = excluded.record",
                params![item.stream.as_str(), i64::from(item.epoch), item.record],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn get_stream_key(
        &self,
        stream: &StreamId,
        epoch: u32,
    ) -> Result<Option<String>, StoreError> {
        let conn = self.lock_conn()?;
        let record = conn
            .query_row(
                "SELECT record FROM stream_keys WHERE stream = ?1 AND epoch = ?2",
                params![stream.as_str(), i64::from(epoch)],
                |row| row.get(0),
            )
            .optional()?;
        Ok(record)
    }

    pub fn latest_stream_key(
        &self,
        stream: &StreamId,
    ) -> Result<Option<StoredStreamKey>, StoreError> {
        let conn = self.lock_conn()?;
        let row: Option<(i64, String)> = conn
            .query_row(
                "SELECT epoch, record FROM stream_keys
                 WHERE stream = ?1
                 ORDER BY epoch DESC
                 LIMIT 1",
                params![stream.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        match row {
            Some((epoch, record)) => {
                let epoch = u32::try_from(epoch).map_err(|_| {
                    StoreError::InvalidInput(format!("invalid stream epoch: {epoch}"))
                })?;
                Ok(Some(StoredStreamKey {
                    stream: stream.clone(),
                    epoch,
                    record,
                }))
            }
            None => Ok(None),
        }
    }

    pub fn list_stream_keys(
        &self,
        stream: Option<&StreamId>,
    ) -> Result<Vec<StoredStreamKey>, StoreError> {
        let conn = self.lock_conn()?;
        let mut out = Vec::new();
        if let Some(stream) = stream {
            let mut stmt = conn.prepare(
                "SELECT stream, epoch, record FROM stream_keys
                 WHERE stream = ?1
                 ORDER BY epoch ASC",
            )?;
            let mut rows = stmt.query(params![stream.as_str()])?;
            while let Some(row) = rows.next()? {
                let stream_str: String = row.get(0)?;
                let epoch: i64 = row.get(1)?;
                let record: String = row.get(2)?;
                let epoch = u32::try_from(epoch).map_err(|_| {
                    StoreError::InvalidInput(format!("invalid stream epoch: {epoch}"))
                })?;
                out.push(StoredStreamKey {
                    stream: StreamId::parse(stream_str)?,
                    epoch,
                    record,
                });
            }
        } else {
            let mut stmt = conn.prepare(
                "SELECT stream, epoch, record FROM stream_keys
                 ORDER BY stream ASC, epoch ASC",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(row) = rows.next()? {
                let stream_str: String = row.get(0)?;
                let epoch: i64 = row.get(1)?;
                let record: String = row.get(2)?;
                let epoch = u32::try_from(epoch).map_err(|_| {
                    StoreError::InvalidInput(format!("invalid stream epoch: {epoch}"))
                })?;
                out.push(StoredStreamKey {
                    stream: StreamId::parse(stream_str)?,
                    epoch,
                    record,
                });
            }
        }
        Ok(out)
    }
}
