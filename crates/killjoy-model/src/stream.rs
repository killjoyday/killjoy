use serde::{Deserialize, Serialize};

use crate::ClientId;

pub const STREAM_CONTEXT: &str = "killjoy/stream/v1";

/// What a stream carries. See "Streams" in `docs/protocol.md`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamClass {
    Summary,
    Rules,
    State,
    Detail,
    Ext,
}

impl StreamClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Summary => "summary",
            Self::Rules => "rules",
            Self::State => "state",
            Self::Detail => "detail",
            Self::Ext => "ext",
        }
    }
}

/// The message that is HMACed with the account secret to derive a core
/// stream's id. `owner` is the device for `Detail` and `None` otherwise.
/// `Ext` streams have random ids and are not derived.
pub fn stream_id_input(class: StreamClass, owner: Option<&ClientId>) -> String {
    format!(
        "{STREAM_CONTEXT}\n{}\n{}",
        class.as_str(),
        owner.map(ClientId::as_str).unwrap_or("")
    )
}
