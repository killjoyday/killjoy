//! Signed HTTP-equivalent calls on a negotiated subscription. The envelope
//! body stays a string so every implementation signs the same UTF-8 bytes.
use crate::TimeMs;
use serde::{Deserialize, Serialize};

pub const SOCKET_REQUESTS: u8 = 1;
pub const SOCKET_REQUEST_LIMIT: usize = 512 * 1024;

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SocketOp {
    Events,
    Grants,
    Streams,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "t", rename = "request")]
pub struct SocketRequest {
    pub id: u32,
    pub op: SocketOp,
    pub time: TimeMs,
    pub signature: String,
    pub body: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SocketResult {
    pub id: u32,
    /// Zero asks the caller to use normal HTTP.
    pub status: u16,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_after: Option<String>,
}
