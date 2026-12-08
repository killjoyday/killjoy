use killjoy_model::{Decoded, Envelope, EventId, TimeMs};
use rusqlite::{params, Transaction};

use crate::{
    events::{insert_event_tx, u64_to_i64},
    Store, StoreError,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveredEvent {
    pub id: EventId,
    pub seq: u64,
    pub received: TimeMs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedEvent {
    pub id: EventId,
    pub code: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RejectedOutboxEntry {
    pub id: EventId,
    pub envelope: Envelope,
    pub code: String,
}

fn mark_delivered_tx(tx: &Transaction<'_>, item: &DeliveredEvent) -> Result<(), StoreError> {
    let seq_i64 = u64_to_i64(item.seq, "seq")?;
    crate::check_received_floor(tx, seq_i64, item.received.0)?;
    tx.execute(
        "DELETE FROM outbox WHERE id = ?1",
        params![item.id.as_str()],
    )?;
    tx.execute(
        "UPDATE events
         SET seq = COALESCE(seq, ?1),
             received = COALESCE(received, ?2)
         WHERE id = ?3",
        params![seq_i64, item.received.0, item.id.as_str()],
    )?;
    Ok(())
}

fn mark_rejected_tx(tx: &Transaction<'_>, item: &RejectedEvent) -> Result<(), StoreError> {
    tx.execute(
        "UPDATE outbox
         SET status = 'rejected', reject_code = ?1
         WHERE id = ?2",
        params![item.code, item.id.as_str()],
    )?;
    Ok(())
}

impl Store {
    /// Stores a locally created decoded event and its sealed envelope in the
    /// outbox in a single transaction. Returns the ids of the events it
    /// replaced through its slot. Those that were still waiting to be sent
    /// leave the outbox too: the relay would replace them with this one, so
    /// sending them would only cost an event.
    pub fn record_local_event(
        &self,
        event: &Decoded,
        envelope: &Envelope,
    ) -> Result<Vec<EventId>, StoreError> {
        if event.id != envelope.id {
            return Err(StoreError::InvalidInput(
                "decoded event id does not match envelope id".into(),
            ));
        }
        if event.stream != envelope.stream {
            return Err(StoreError::InvalidInput(
                "decoded event stream does not match envelope stream".into(),
            ));
        }
        if event.sender != envelope.sender {
            return Err(StoreError::InvalidInput(
                "decoded event sender does not match envelope sender".into(),
            ));
        }

        let envelope_json = serde_json::to_string(envelope)?;
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let replaced = insert_event_tx(&tx, event, envelope.slot.as_deref())?;
        for id in &replaced {
            tx.execute(
                "DELETE FROM outbox WHERE id = ?1 AND status = 'pending'",
                params![id.as_str()],
            )?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO outbox (id, envelope, status) VALUES (?1, ?2, 'pending')",
            params![envelope.id.as_str(), envelope_json],
        )?;
        tx.commit()?;
        Ok(replaced)
    }

    /// Returns up to `limit` pending outbox envelopes in creation order.
    ///
    /// Envelopes remain pending until marked delivered or rejected so unsent
    /// events survive a restart.
    pub fn take_outbox_batch(&self, limit: usize) -> Result<Vec<Envelope>, StoreError> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let limit_i64 = i64::try_from(limit)
            .map_err(|_| StoreError::InvalidInput(format!("limit overflows i64: {limit}")))?;
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT envelope FROM outbox
             WHERE status = 'pending'
             ORDER BY rowid ASC
             LIMIT ?1",
        )?;
        let mut rows = stmt.query(params![limit_i64])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let raw: String = row.get(0)?;
            out.push(serde_json::from_str(&raw)?);
        }
        Ok(out)
    }

    /// Marks one outbox event as delivered with the relay's `seq` and
    /// `received` timestamp, filling them in on the stored event as well.
    pub fn mark_outbox_delivered(
        &self,
        id: &EventId,
        seq: u64,
        received: TimeMs,
    ) -> Result<(), StoreError> {
        self.mark_outbox_results(
            &[DeliveredEvent {
                id: id.clone(),
                seq,
                received,
            }],
            &[],
        )
    }

    /// Marks one outbox event as permanently rejected with a protocol error code.
    pub fn mark_outbox_rejected(&self, id: &EventId, code: &str) -> Result<(), StoreError> {
        self.mark_outbox_results(
            &[],
            &[RejectedEvent {
                id: id.clone(),
                code: code.to_owned(),
            }],
        )
    }

    /// Applies a batch of delivered and rejected outbox outcomes in one transaction.
    pub fn mark_outbox_results(
        &self,
        delivered: &[DeliveredEvent],
        rejected: &[RejectedEvent],
    ) -> Result<(), StoreError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        for item in delivered {
            mark_delivered_tx(&tx, item)?;
        }
        for item in rejected {
            mark_rejected_tx(&tx, item)?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn pending_outbox_count(&self) -> Result<usize, StoreError> {
        let conn = self.lock_conn()?;
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM outbox WHERE status = 'pending'",
            [],
            |row| row.get(0),
        )?;
        usize::try_from(count)
            .map_err(|_| StoreError::InvalidInput(format!("negative outbox count: {count}")))
    }

    pub fn list_rejected_outbox(&self) -> Result<Vec<RejectedOutboxEntry>, StoreError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, envelope, reject_code FROM outbox
             WHERE status = 'rejected'
             ORDER BY rowid ASC",
        )?;
        let mut rows = stmt.query([])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let id_str: String = row.get(0)?;
            let envelope_str: String = row.get(1)?;
            let code: String = row.get::<_, Option<String>>(2)?.unwrap_or_default();
            out.push(RejectedOutboxEntry {
                id: EventId::parse(id_str)?,
                envelope: serde_json::from_str(&envelope_str)?,
                code,
            });
        }
        Ok(out)
    }
}
