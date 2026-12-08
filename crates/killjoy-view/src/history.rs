//! The decoded events a view reads: a device's SQLite store, or the web
//! app's events in memory.

use std::collections::BTreeMap;

use killjoy_model::{ClientId, Decoded, EventId, StreamId, TimeMs};

use crate::ViewError;

/// Which events to return, as `killjoy_store::EventQuery` takes them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    /// Events whose type is one of these. Empty matches every type.
    pub kinds: Vec<String>,
    /// Inclusive lower bound on the body's `time`.
    pub from: Option<TimeMs>,
    /// Exclusive upper bound on the body's `time`.
    pub to: Option<TimeMs>,
    pub sender: Option<ClientId>,
    pub stream: Option<StreamId>,
    /// Latest first instead of earliest first. Ties on `time` go by event id.
    pub newest_first: bool,
}

impl Query {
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

    pub fn oldest_first(mut self) -> Self {
        self.newest_first = false;
        self
    }

    pub fn newest_first(mut self) -> Self {
        self.newest_first = true;
        self
    }

    /// Whether `event` is one this query asks for.
    pub fn matches(&self, event: &Decoded) -> bool {
        (self.kinds.is_empty() || self.kinds.contains(&event.body.kind))
            && self.from.is_none_or(|from| event.body.time >= from)
            && self.to.is_none_or(|to| event.body.time < to)
            && self.sender.as_ref().is_none_or(|s| *s == event.sender)
            && self.stream.as_ref().is_none_or(|s| *s == event.stream)
    }
}

/// Somewhere events can be looked up.
pub trait History {
    /// The events matching `query`, ordered by `time` and then id.
    fn query(&self, query: &Query) -> Result<Vec<Decoded>, ViewError>;

    /// The event with this id, if held.
    fn get(&self, id: &EventId) -> Result<Option<Decoded>, ViewError>;
}

/// Events held in memory, for a client with no database. A newer event with
/// the same stream, sender and slot replaces an older one, as on the relay
/// and in a device's store.
#[derive(Debug, Clone, Default)]
pub struct MemoryHistory {
    /// By (time, id), so queries come out in order.
    events: BTreeMap<(TimeMs, EventId), Decoded>,
    times: BTreeMap<EventId, TimeMs>,
    slots: BTreeMap<(StreamId, ClientId, String), EventId>,
}

impl MemoryHistory {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn event(&self, id: &EventId) -> Option<&Decoded> {
        let time = self.times.get(id)?;
        self.events.get(&(*time, id.clone()))
    }

    /// Adds an event, replacing the one it shares a slot with. Returns the
    /// event replaced, if any. An event already held is left as it is.
    pub fn put(&mut self, event: Decoded, slot: Option<&str>) -> Option<Decoded> {
        if self.times.contains_key(&event.id) {
            return None;
        }
        let mut replaced = None;
        if let Some(slot) = slot {
            let key = (event.stream.clone(), event.sender.clone(), slot.to_owned());
            if let Some(old) = self.slots.insert(key, event.id.clone()) {
                replaced = self.remove(&old);
            }
        }
        self.times.insert(event.id.clone(), event.body.time);
        self.events
            .insert((event.body.time, event.id.clone()), event);
        replaced
    }

    pub fn remove(&mut self, id: &EventId) -> Option<Decoded> {
        let time = self.times.remove(id)?;
        self.events.remove(&(time, id.clone()))
    }

    /// Every event, in the order the relay numbered them; unsent ones last.
    pub fn by_seq(&self) -> Vec<&Decoded> {
        let mut all: Vec<&Decoded> = self.events.values().collect();
        all.sort_by_key(|e| (e.seq.is_none(), e.seq));
        all
    }
}

impl History for MemoryHistory {
    fn query(&self, query: &Query) -> Result<Vec<Decoded>, ViewError> {
        let matching = self.events.values().filter(|e| query.matches(e)).cloned();
        Ok(if query.newest_first {
            matching.rev().collect()
        } else {
            matching.collect()
        })
    }

    fn get(&self, id: &EventId) -> Result<Option<Decoded>, ViewError> {
        Ok(self.event(id).cloned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use killjoy_model::Body;

    fn event(id: &str, time: i64, kind: &str) -> Decoded {
        Decoded {
            id: EventId::new_unchecked(id),
            stream: StreamId::new_unchecked("s_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            sender: ClientId::new_unchecked("c_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            seq: None,
            received: None,
            body: Body {
                kind: kind.into(),
                time: TimeMs(time),
                data: serde_json::Value::Null,
            },
        }
    }

    #[test]
    fn a_slot_keeps_only_the_latest() {
        let mut history = MemoryHistory::new();
        history.put(event("01A", 1, "core/total"), Some("x"));
        history.put(event("01B", 2, "core/total"), Some("x"));
        history.put(event("01C", 3, "core/total"), Some("y"));
        let all = history.query(&Query::new()).unwrap();
        let ids: Vec<&str> = all.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["01B", "01C"]);
    }

    #[test]
    fn queries_filter_and_order_by_time_then_id() {
        let mut history = MemoryHistory::new();
        history.put(event("01B", 5, "core/usage"), None);
        history.put(event("01A", 5, "core/usage"), None);
        history.put(event("01C", 1, "core/session"), None);
        history.put(event("01D", 9, "core/usage"), None);
        let found = history
            .query(
                &Query::new()
                    .kind("core/usage")
                    .from(TimeMs(2))
                    .to(TimeMs(9)),
            )
            .unwrap();
        let ids: Vec<&str> = found.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(ids, ["01A", "01B"]);
        let latest = history
            .query(&Query::new().kind("core/usage").newest_first())
            .unwrap();
        assert_eq!(latest[0].id.as_str(), "01D");
    }
}
