//! The client `killjoyd` uses to talk to the guard.
//!
//! It is blocking and does one request at a time; call it from a blocking
//! task. `killjoyd` should send a [`Client::set`] at least every 15 seconds,
//! whether or not anything changed: that is also its heartbeat.

use std::io::{self, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

use crate::line::{read_line, Line};
use crate::proto::{
    Event, LeaseRequest, LeaseResult, LeaseStatus, Op, Refusal, Reply, Request, Response, Status,
    MAX_MESSAGE_BYTES,
};

pub const DEFAULT_SOCKET: &str = "/run/killjoy-guard/guard.sock";

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("the guard can't be reached: {0}")]
    Io(#[from] io::Error),
    #[error("the guard refused: {} ({:?})", .0.message, .0.code)]
    Refused(Refusal),
    #[error("the guard's answer wasn't understood: {0}")]
    Protocol(String),
}

pub struct Client {
    reader: BufReader<UnixStream>,
}

impl Client {
    pub fn connect(socket: &Path) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(socket)?;
        stream.set_read_timeout(Some(Duration::from_secs(35)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;
        Ok(Self {
            reader: BufReader::new(stream),
        })
    }

    pub fn call(&mut self, op: Op) -> Result<Reply, ClientError> {
        let mut line = serde_json::to_vec(&Request::new(op))
            .map_err(|error| ClientError::Protocol(error.to_string()))?;
        line.push(b'\n');
        self.reader.get_mut().write_all(&line)?;
        let line = match read_line(&mut self.reader, MAX_MESSAGE_BYTES)? {
            Line::Text(line) => line,
            Line::TooLong => return Err(ClientError::Protocol("answer too long".into())),
            Line::End => return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into()),
        };
        let response: Response = serde_json::from_slice(&line)
            .map_err(|error| ClientError::Protocol(error.to_string()))?;
        match (response.reply, response.error) {
            (Some(reply), None) => Ok(reply),
            (_, Some(refusal)) => Err(ClientError::Refused(refusal)),
            (None, None) => Err(ClientError::Protocol("empty answer".into())),
        }
    }

    /// Says what should be restricted now. Returns one result per lease, in
    /// order, and everything the guard has standing afterwards. When this
    /// returns, the restrictions are in the firewall.
    pub fn set(
        &mut self,
        leases: Vec<LeaseRequest>,
    ) -> Result<(Vec<LeaseResult>, Vec<LeaseStatus>), ClientError> {
        match self.call(Op::Set { leases })? {
            Reply::Set { results, standing } => Ok((results, standing)),
            other => Err(unexpected(&other)),
        }
    }

    pub fn status(&mut self) -> Result<Status, ClientError> {
        match self.call(Op::Status)? {
            Reply::Status(status) => Ok(status),
            other => Err(unexpected(&other)),
        }
    }

    /// The records waiting to be published, and how many were lost.
    pub fn events(&mut self) -> Result<(Vec<Event>, u64), ClientError> {
        match self.call(Op::Events)? {
            Reply::Events { events, dropped } => Ok((events, dropped)),
            other => Err(unexpected(&other)),
        }
    }

    /// Drops records up to `through`, once they are safely published.
    pub fn ack(&mut self, through: u64) -> Result<(), ClientError> {
        match self.call(Op::Ack { through })? {
            Reply::Acked => Ok(()),
            other => Err(unexpected(&other)),
        }
    }
}

fn unexpected(reply: &Reply) -> ClientError {
    ClientError::Protocol(format!("unexpected answer: {reply:?}"))
}
