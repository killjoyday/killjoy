//! Upgrade from the pre-node standalone format (`device.json` + `events.jsonl`)
//! into `killjoy-node`'s SQLite store (`node.db`), plus FFI-side metadata for
//! one-time pre-install usage import.

use std::fs;
use std::path::Path;

use killjoy_model::{Body, ClientId, Decoded, EventId, PersonId, StreamClass, StreamId, TimeMs};
use killjoy_node::Node;
use killjoy_store::Store;
use serde::{Deserialize, Serialize};

use crate::types::DeviceError;

pub(crate) const FFI_META_KEY: &str = "ffi/meta";
const LOOPBACK_SEQ_KEY: &str = "node/loopback_seq";
const HIGH_WATER_KEY: &str = "node/clock_high_water";

/// Metadata kept by `killjoy-ffi` in `node.db`'s `kv` table so pre-install usage
/// backfill runs once per install and survives the upgrade from `device.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct FfiMeta {
    pub created_at: i64,
    pub backfilled: bool,
}

#[derive(Debug, Clone, Deserialize)]
struct LegacyIdentity {
    #[allow(dead_code)]
    client: ClientId,
    person: PersonId,
    rules: StreamId,
    state: StreamId,
    detail: StreamId,
    created_at: i64,
    #[serde(default)]
    backfilled: bool,
}

#[derive(Debug, Deserialize)]
struct LegacyLine {
    id: EventId,
    stream: StreamId,
    received: TimeMs,
    body: Body,
}

/// Returns true when `dir` holds a pre-node standalone install (`device.json`)
/// that has not yet been migrated into `node.db`.
pub(crate) fn needs_legacy_migration(dir: &Path) -> bool {
    dir.join("device.json").exists() && !dir.join("node.db").exists()
}

/// Copies rules, pending retirements, cancellations and history from
/// `device.json` + `events.jsonl` into the freshly initialized `node.db`.
///
/// The caller initializes `node` once (creating the standalone account in
/// `node.db`), extracts its ids and stream ids here, drops `node`, and then
/// reopens `Node::open` so the engine replays all migrated events.
pub(crate) fn migrate_legacy_into_store(
    dir: &Path,
    node: &Node,
    person: &PersonId,
) -> Result<FfiMeta, DeviceError> {
    let identity_path = dir.join("device.json");
    let events_path = dir.join("events.jsonl");

    let legacy_json = fs::read_to_string(&identity_path)?;
    let legacy: LegacyIdentity = serde_json::from_str(&legacy_json)
        .map_err(|error| DeviceError::Storage(format!("device.json: {error}")))?;

    let me = node.device()?;
    let facts = node.facts()?;
    let mut rules_stream = None;
    let mut state_stream = None;
    let mut detail_stream = None;
    for (stream_id, info) in &facts.streams {
        match info.class {
            StreamClass::Rules => rules_stream = Some(stream_id.clone()),
            StreamClass::State => state_stream = Some(stream_id.clone()),
            StreamClass::Detail if info.owner.as_ref() == Some(&me) => {
                detail_stream = Some(stream_id.clone());
            }
            _ => {}
        }
    }
    let (Some(rules_stream), Some(state_stream), Some(detail_stream)) =
        (rules_stream, state_stream, detail_stream)
    else {
        return Err(DeviceError::Storage(
            "standalone node is missing its core streams".into(),
        ));
    };

    let store = Store::open(dir.join("node.db"))?;
    let mut seq: u64 = store.kv_get_json(LOOPBACK_SEQ_KEY)?.unwrap_or(0);
    let mut max_received: Option<TimeMs> = store.kv_get_json(HIGH_WATER_KEY)?;

    if events_path.exists() {
        let text = fs::read_to_string(&events_path)?;
        for line in text.lines() {
            let Ok(parsed) = serde_json::from_str::<LegacyLine>(line) else {
                continue;
            };
            let target_stream = if parsed.stream == legacy.rules {
                rules_stream.clone()
            } else if parsed.stream == legacy.state {
                state_stream.clone()
            } else if parsed.stream == legacy.detail {
                detail_stream.clone()
            } else {
                continue;
            };

            let mut body = parsed.body;
            if body.kind == "core/rule" {
                rewrite_rule_person(&mut body.data, &legacy.person, person);
            }

            seq += 1;
            max_received = Some(max_received.map_or(parsed.received, |m| m.max(parsed.received)));

            let decoded = Decoded {
                id: parsed.id,
                stream: target_stream,
                sender: me.clone(),
                seq: Some(seq),
                received: Some(parsed.received),
                body,
            };
            store.put_event(&decoded, None)?;
        }
    }

    store.kv_set_json(LOOPBACK_SEQ_KEY, &seq)?;
    if let Some(high) = max_received {
        store.kv_set_json(HIGH_WATER_KEY, &high)?;
    }

    let meta = FfiMeta {
        created_at: legacy.created_at,
        backfilled: legacy.backfilled,
    };
    store.kv_set_json(FFI_META_KEY, &meta)?;
    drop(store);

    // Clean up legacy files now that everything is committed to `node.db`.
    let _ = fs::remove_file(&identity_path);
    let _ = fs::remove_file(&events_path);

    Ok(meta)
}

fn rewrite_rule_person(data: &mut serde_json::Value, old: &PersonId, new: &PersonId) {
    let Some(obj) = data.as_object_mut() else {
        return;
    };
    for field in ["owner", "subject"] {
        if obj.get(field).and_then(|v| v.as_str()) == Some(old.as_str()) {
            obj.insert(field.into(), new.as_str().into());
        }
    }
}

pub(crate) fn load_or_init_meta(dir: &Path, now: i64) -> Result<FfiMeta, DeviceError> {
    let store = Store::open(dir.join("node.db"))?;
    if let Some(meta) = store.kv_get_json::<FfiMeta>(FFI_META_KEY)? {
        return Ok(meta);
    }
    let meta = FfiMeta {
        created_at: now,
        backfilled: false,
    };
    store.kv_set_json(FFI_META_KEY, &meta)?;
    Ok(meta)
}

pub(crate) fn save_meta(dir: &Path, meta: &FfiMeta) -> Result<(), DeviceError> {
    let store = Store::open(dir.join("node.db"))?;
    store.kv_set_json(FFI_META_KEY, meta)?;
    Ok(())
}
