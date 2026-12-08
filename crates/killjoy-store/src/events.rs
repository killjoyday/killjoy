use killjoy_model::{Body, ClientId, Decoded, EventId, StreamId, TimeMs};
use rusqlite::{params, params_from_iter, types::Value, OptionalExtension, Row, Transaction};

use crate::{Store, StoreError};

pub(crate) fn u64_to_i64(value: u64, label: &str) -> Result<i64, StoreError> {
    i64::try_from(value)
        .map_err(|_| StoreError::InvalidInput(format!("{label} overflows i64: {value}")))
}

pub(crate) fn i64_to_u64(value: i64, label: &str) -> Result<u64, StoreError> {
    u64::try_from(value)
        .map_err(|_| StoreError::InvalidInput(format!("{label} is negative: {value}")))
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Order {
    #[default]
    OldestFirst,
    NewestFirst,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventQuery {
    /// Filter to events whose `body.kind` is in this list. Empty matches all types.
    pub kinds: Vec<String>,
    /// Inclusive lower bound on `body.time`.
    pub from: Option<TimeMs>,
    /// Exclusive upper bound on `body.time`.
    pub to: Option<TimeMs>,
    pub sender: Option<ClientId>,
    pub stream: Option<StreamId>,
    pub order: Order,
    pub limit: Option<usize>,
}

impl EventQuery {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn kind(mut self, kind: impl Into<String>) -> Self {
        self.kinds.push(kind.into());
        self
    }

    pub fn kinds<I, S>(mut self, kinds: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.kinds.extend(kinds.into_iter().map(Into::into));
        self
    }

    pub fn from(mut self, from: TimeMs) -> Self {
        self.from = Some(from);
        self
    }

    pub fn to(mut self, to: TimeMs) -> Self {
        self.to = Some(to);
        self
    }

    pub fn sender(mut self, sender: ClientId) -> Self {
        self.sender = Some(sender);
        self
    }

    pub fn stream(mut self, stream: StreamId) -> Self {
        self.stream = Some(stream);
        self
    }

    pub fn order(mut self, order: Order) -> Self {
        self.order = order;
        self
    }

    pub fn oldest_first(mut self) -> Self {
        self.order = Order::OldestFirst;
        self
    }

    pub fn newest_first(mut self) -> Self {
        self.order = Order::NewestFirst;
        self
    }

    pub fn limit(mut self, limit: usize) -> Self {
        self.limit = Some(limit);
        self
    }
}

/// Keyset pagination cursor for [`Store::query_events_page`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventCursor {
    pub time: TimeMs,
    pub id: EventId,
}

/// Lightweight metadata for an event row, used when classifying pruned events
/// without loading their JSON bodies.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventMeta {
    pub id: EventId,
    pub kind: String,
    pub time: TimeMs,
    pub received: Option<TimeMs>,
}

/// One page of events returned by [`Store::query_events_page`].
#[derive(Debug, Clone, PartialEq)]
pub struct EventPage {
    pub events: Vec<Decoded>,
    /// Pass this to the next call to continue, or `None` if no more rows match.
    pub next: Option<EventCursor>,
}

/// Inserts an event, replacing older events in its slot. Returns the ids of
/// the events it replaced.
pub(crate) fn insert_event_tx(
    tx: &Transaction<'_>,
    event: &Decoded,
    slot: Option<&str>,
) -> Result<Vec<EventId>, StoreError> {
    let seq_i64 = event.seq.map(|s| u64_to_i64(s, "seq")).transpose()?;
    let received_i64 = event.received.map(|t| t.0);

    let exists: bool = tx
        .query_row(
            "SELECT 1 FROM events WHERE id = ?1",
            params![event.id.as_str()],
            |_| Ok(()),
        )
        .optional()?
        .is_some();

    if let (Some(seq), Some(received)) = (seq_i64, received_i64) {
        crate::check_received_floor(tx, seq, received)?;
    }

    if exists {
        tx.execute(
            "UPDATE events
             SET seq = COALESCE(seq, ?1),
                 received = COALESCE(received, ?2)
             WHERE id = ?3",
            params![seq_i64, received_i64, event.id.as_str()],
        )?;
        return Ok(Vec::new());
    }

    // An event that must stand can't sit in a slot: a later event in the same
    // slot would delete it, and a rule could be taken back with no delay.
    if slot.is_some() && !killjoy_model::may_have_slot(&event.body.kind) {
        return Err(StoreError::InvalidInput(format!(
            "a {} event can't carry a slot",
            event.body.kind
        )));
    }

    let mut replaced = Vec::new();
    if let Some(slot_val) = slot {
        let mut stmt = tx.prepare(
            "SELECT id, seq FROM events WHERE stream = ?1 AND sender = ?2 AND slot = ?3",
        )?;
        let existing: Vec<(String, Option<i64>)> = stmt
            .query_map(
                params![event.stream.as_str(), event.sender.as_str(), slot_val],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )?
            .collect::<Result<_, _>>()?;
        drop(stmt);

        let mut to_delete = Vec::new();
        for (existing_id, existing_seq) in existing {
            let existing_is_newer = match (existing_seq, seq_i64) {
                (Some(e_seq), Some(a_seq)) => a_seq < e_seq,
                (None, Some(_)) => event.id.as_str() < existing_id.as_str(),
                (Some(_), None) | (None, None) => false,
            };
            if existing_is_newer {
                return Ok(Vec::new());
            }
            to_delete.push(existing_id);
        }

        for old_id in to_delete {
            tx.execute("DELETE FROM events WHERE id = ?1", params![old_id])?;
            replaced.push(EventId::parse(old_id)?);
        }
    }

    let data_json = serde_json::to_string(&event.body.data)?;
    tx.execute(
        "INSERT INTO events (id, stream, sender, slot, seq, received, kind, time, data)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            event.id.as_str(),
            event.stream.as_str(),
            event.sender.as_str(),
            slot,
            seq_i64,
            received_i64,
            event.body.kind,
            event.body.time.0,
            data_json,
        ],
    )?;

    Ok(replaced)
}

fn row_to_decoded(row: &Row<'_>) -> Result<Decoded, StoreError> {
    let id_str: String = row.get(0)?;
    let stream_str: String = row.get(1)?;
    let sender_str: String = row.get(2)?;
    let seq: Option<i64> = row.get(3)?;
    let received: Option<i64> = row.get(4)?;
    let kind: String = row.get(5)?;
    let time: i64 = row.get(6)?;
    let data_str: String = row.get(7)?;

    let seq = seq.map(|v| i64_to_u64(v, "seq")).transpose()?;
    let data: serde_json::Value = serde_json::from_str(&data_str)?;

    Ok(Decoded {
        id: EventId::parse(id_str)?,
        stream: StreamId::parse(stream_str)?,
        sender: ClientId::parse(sender_str)?,
        seq,
        received: received.map(TimeMs),
        body: Body {
            kind,
            time: TimeMs(time),
            data,
        },
    })
}

fn build_query_sql(
    query: &EventQuery,
    cursor: Option<&EventCursor>,
    limit: Option<usize>,
) -> Result<(String, Vec<Value>), StoreError> {
    let mut sql = String::from(
        "SELECT id, stream, sender, seq, received, kind, time, data FROM events WHERE 1=1",
    );
    let mut params: Vec<Value> = Vec::new();

    if !query.kinds.is_empty() {
        sql.push_str(" AND kind IN (");
        for (i, kind) in query.kinds.iter().enumerate() {
            if i > 0 {
                sql.push_str(", ");
            }
            sql.push('?');
            params.push(Value::Text(kind.clone()));
        }
        sql.push(')');
    }

    if let Some(from) = query.from {
        sql.push_str(" AND time >= ?");
        params.push(Value::Integer(from.0));
    }

    if let Some(to) = query.to {
        sql.push_str(" AND time < ?");
        params.push(Value::Integer(to.0));
    }

    if let Some(sender) = &query.sender {
        sql.push_str(" AND sender = ?");
        params.push(Value::Text(sender.as_str().to_owned()));
    }

    if let Some(stream) = &query.stream {
        sql.push_str(" AND stream = ?");
        params.push(Value::Text(stream.as_str().to_owned()));
    }

    if let Some(cursor) = cursor {
        match query.order {
            Order::OldestFirst => {
                sql.push_str(" AND (time > ? OR (time = ? AND id > ?))");
            }
            Order::NewestFirst => {
                sql.push_str(" AND (time < ? OR (time = ? AND id < ?))");
            }
        }
        params.push(Value::Integer(cursor.time.0));
        params.push(Value::Integer(cursor.time.0));
        params.push(Value::Text(cursor.id.as_str().to_owned()));
    }

    match query.order {
        Order::OldestFirst => sql.push_str(" ORDER BY time ASC, id ASC"),
        Order::NewestFirst => sql.push_str(" ORDER BY time DESC, id DESC"),
    }

    if let Some(limit) = limit {
        let limit_i64 = i64::try_from(limit)
            .map_err(|_| StoreError::InvalidInput(format!("limit overflows i64: {limit}")))?;
        sql.push_str(" LIMIT ?");
        params.push(Value::Integer(limit_i64));
    }

    Ok((sql, params))
}

impl Store {
    /// Stores a decoded event together with its optional replacement slot.
    ///
    /// - If `event.id` already exists, fills in `seq` and `received` if they
    ///   were empty and changes nothing else.
    /// - Otherwise, if `slot` is present and matches an older event with the
    ///   same `(stream, sender, slot)`, the older event is deleted.
    pub fn put_event(&self, event: &Decoded, slot: Option<&str>) -> Result<(), StoreError> {
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        insert_event_tx(&tx, event, slot)?;
        tx.commit()?;
        Ok(())
    }

    /// Deletes events by id, with any outbox entries they have. Returns how
    /// many events were deleted. Used when a revocation the device learns of
    /// late shows that events it accepted didn't count, and when pruning old
    /// history.
    pub fn delete_events(&self, ids: &[EventId]) -> Result<usize, StoreError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let mut deleted = 0;
        {
            let mut del_event = tx.prepare_cached("DELETE FROM events WHERE id = ?1")?;
            let mut del_outbox = tx.prepare_cached("DELETE FROM outbox WHERE id = ?1")?;
            for id in ids {
                deleted += del_event.execute(params![id.as_str()])?;
                del_outbox.execute(params![id.as_str()])?;
            }
        }
        tx.commit()?;
        Ok(deleted)
    }

    /// Marks events as pruned from the rule engine so [`Store::replay_events`]
    /// skips them on startup while keeping them queryable for local history
    /// views. Returns how many rows changed.
    pub fn mark_events_pruned(&self, ids: &[EventId]) -> Result<usize, StoreError> {
        if ids.is_empty() {
            return Ok(0);
        }
        let mut conn = self.lock_conn()?;
        let tx = conn.transaction()?;
        let mut marked = 0;
        {
            let mut stmt = tx.prepare_cached(
                "UPDATE events SET engine_pruned = 1 WHERE id = ?1 AND engine_pruned = 0",
            )?;
            for id in ids {
                marked += stmt.execute(params![id.as_str()])?;
            }
        }
        tx.commit()?;
        Ok(marked)
    }

    /// Returns lightweight metadata for the given event ids that exist in the
    /// store.
    pub fn event_meta_for_ids(&self, ids: &[EventId]) -> Result<Vec<EventMeta>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let conn = self.lock_conn()?;
        let mut stmt =
            conn.prepare_cached("SELECT id, kind, time, received FROM events WHERE id = ?1")?;
        let mut out = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(meta) = stmt
                .query_row(params![id.as_str()], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                    ))
                })
                .optional()?
            {
                out.push(EventMeta {
                    id: EventId::parse(meta.0)?,
                    kind: meta.1,
                    time: TimeMs(meta.2),
                    received: meta.3.map(TimeMs),
                });
            }
        }
        Ok(out)
    }

    /// Returns metadata for events already marked pruned from the engine whose
    /// body `time` is strictly before `cutoff`, oldest first.
    pub fn pruned_events_before(&self, cutoff: TimeMs) -> Result<Vec<EventMeta>, StoreError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, kind, time, received
             FROM events
             WHERE engine_pruned = 1 AND time < ?1
             ORDER BY time ASC, id ASC",
        )?;
        let mut rows = stmt.query(params![cutoff.0])?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            let id_str: String = row.get(0)?;
            let kind: String = row.get(1)?;
            let time: i64 = row.get(2)?;
            let received: Option<i64> = row.get(3)?;
            out.push(EventMeta {
                id: EventId::parse(id_str)?,
                kind,
                time: TimeMs(time),
                received: received.map(TimeMs),
            });
        }
        Ok(out)
    }

    /// The lowest relay `seq` among stored events from `sender` in `stream`,
    /// or `None` if none with a `seq` is stored. A device prunes its own
    /// `detail` stream on the relay below this (`docs/protocol.md`,
    /// "Pruning").
    pub fn lowest_seq(
        &self,
        stream: &StreamId,
        sender: &ClientId,
    ) -> Result<Option<u64>, StoreError> {
        let conn = self.lock_conn()?;
        let lowest: Option<i64> = conn.query_row(
            "SELECT MIN(seq) FROM events WHERE stream = ?1 AND sender = ?2 AND seq IS NOT NULL",
            params![stream.as_str(), sender.as_str()],
            |row| row.get(0),
        )?;
        lowest.map(|seq| i64_to_u64(seq, "seq")).transpose()
    }

    /// The highest relay `seq` of any stored event, or `None`.
    pub fn highest_seq(&self) -> Result<Option<u64>, StoreError> {
        let conn = self.lock_conn()?;
        let highest: Option<i64> =
            conn.query_row("SELECT MAX(seq) FROM events", [], |row| row.get(0))?;
        highest.map(|seq| i64_to_u64(seq, "seq")).transpose()
    }

    pub fn get_event(&self, id: &EventId) -> Result<Option<Decoded>, StoreError> {
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(
            "SELECT id, stream, sender, seq, received, kind, time, data
             FROM events WHERE id = ?1",
        )?;
        let mut rows = stmt.query(params![id.as_str()])?;
        match rows.next()? {
            Some(row) => Ok(Some(row_to_decoded(row)?)),
            None => Ok(None),
        }
    }

    pub fn query_events(&self, query: &EventQuery) -> Result<Vec<Decoded>, StoreError> {
        if query.limit == Some(0) {
            return Ok(Vec::new());
        }
        let (sql, params) = build_query_sql(query, None, query.limit)?;
        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(params))?;
        let mut out = Vec::new();
        while let Some(row) = rows.next()? {
            out.push(row_to_decoded(row)?);
        }
        Ok(out)
    }

    /// Queries events using keyset pagination so callers can scan large ranges
    /// without loading all matching events into memory at once.
    ///
    /// `page_size` overrides `query.limit` for this page.
    pub fn query_events_page(
        &self,
        query: &EventQuery,
        cursor: Option<&EventCursor>,
        page_size: usize,
    ) -> Result<EventPage, StoreError> {
        if page_size == 0 {
            return Err(StoreError::InvalidInput(
                "page_size must be at least 1".into(),
            ));
        }
        let fetch_limit = page_size
            .checked_add(1)
            .ok_or_else(|| StoreError::InvalidInput("page_size overflow".into()))?;
        let (sql, params) = build_query_sql(query, cursor, Some(fetch_limit))?;

        let conn = self.lock_conn()?;
        let mut stmt = conn.prepare(&sql)?;
        let mut rows = stmt.query(params_from_iter(params))?;
        let mut events = Vec::with_capacity(page_size);
        let mut has_more = false;
        while let Some(row) = rows.next()? {
            if events.len() == page_size {
                has_more = true;
                break;
            }
            events.push(row_to_decoded(row)?);
        }

        let next = if has_more {
            events.last().map(|last| EventCursor {
                time: last.body.time,
                id: last.id.clone(),
            })
        } else {
            None
        };

        Ok(EventPage { events, next })
    }

    /// Streams events into `on_event` in pages of `page_size` for startup
    /// replay into the rule engine without holding the full history in memory.
    ///
    /// Delivers synced events first in ascending `seq` order (strictly greater
    /// than `after_seq` when provided), followed by unsent local events
    /// (`seq IS NULL`) in ascending `(time, id)` order.
    pub fn replay_events(
        &self,
        after_seq: Option<u64>,
        page_size: usize,
        mut on_event: impl FnMut(Decoded),
    ) -> Result<(), StoreError> {
        if page_size == 0 {
            return Err(StoreError::InvalidInput(
                "page_size must be at least 1".into(),
            ));
        }
        let limit_i64 = i64::try_from(page_size).map_err(|_| {
            StoreError::InvalidInput(format!("page_size overflows i64: {page_size}"))
        })?;

        // Phase 1: synced events ordered by seq ASC.
        let mut seq_cursor = after_seq.map(|s| u64_to_i64(s, "after_seq")).transpose()?;
        loop {
            let batch: Vec<Decoded> = {
                let conn = self.lock_conn()?;
                let mut out = Vec::with_capacity(page_size);
                if let Some(after) = seq_cursor {
                    let mut stmt = conn.prepare(
                        "SELECT id, stream, sender, seq, received, kind, time, data
                         FROM events
                         WHERE seq IS NOT NULL AND engine_pruned = 0 AND seq > ?1
                         ORDER BY seq ASC
                         LIMIT ?2",
                    )?;
                    let mut rows = stmt.query(params![after, limit_i64])?;
                    while let Some(row) = rows.next()? {
                        out.push(row_to_decoded(row)?);
                    }
                } else {
                    let mut stmt = conn.prepare(
                        "SELECT id, stream, sender, seq, received, kind, time, data
                         FROM events
                         WHERE seq IS NOT NULL AND engine_pruned = 0
                         ORDER BY seq ASC
                         LIMIT ?1",
                    )?;
                    let mut rows = stmt.query(params![limit_i64])?;
                    while let Some(row) = rows.next()? {
                        out.push(row_to_decoded(row)?);
                    }
                }
                out
            };

            let count = batch.len();
            if let Some(last) = batch.last() {
                if let Some(last_seq) = last.seq {
                    seq_cursor = Some(u64_to_i64(last_seq, "seq")?);
                }
            }
            for event in batch {
                on_event(event);
            }
            if count < page_size {
                break;
            }
        }

        // Phase 2: local unsent events (seq IS NULL) ordered by (time ASC, id ASC).
        let mut local_cursor: Option<(i64, String)> = None;
        loop {
            let batch: Vec<Decoded> = {
                let conn = self.lock_conn()?;
                let mut out = Vec::with_capacity(page_size);
                if let Some((last_time, ref last_id)) = local_cursor {
                    let mut stmt = conn.prepare(
                        "SELECT id, stream, sender, seq, received, kind, time, data
                         FROM events
                         WHERE seq IS NULL AND engine_pruned = 0 AND (time > ?1 OR (time = ?1 AND id > ?2))
                         ORDER BY time ASC, id ASC
                         LIMIT ?3",
                    )?;
                    let mut rows = stmt.query(params![last_time, last_id, limit_i64])?;
                    while let Some(row) = rows.next()? {
                        out.push(row_to_decoded(row)?);
                    }
                } else {
                    let mut stmt = conn.prepare(
                        "SELECT id, stream, sender, seq, received, kind, time, data
                         FROM events
                         WHERE seq IS NULL AND engine_pruned = 0
                         ORDER BY time ASC, id ASC
                         LIMIT ?1",
                    )?;
                    let mut rows = stmt.query(params![limit_i64])?;
                    while let Some(row) = rows.next()? {
                        out.push(row_to_decoded(row)?);
                    }
                }
                out
            };

            let count = batch.len();
            if let Some(last) = batch.last() {
                local_cursor = Some((last.body.time.0, last.id.as_str().to_owned()));
            }
            for event in batch {
                on_event(event);
            }
            if count < page_size {
                break;
            }
        }

        Ok(())
    }
}
