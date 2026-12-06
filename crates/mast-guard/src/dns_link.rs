//! The guard's side of the DNS worker: starting it, telling it the policy,
//! and reading the addresses it reports.
//!
//! What comes back from the worker is untrusted. A report line is at most a
//! uid, a set letter, an address and a number, each parsed strictly.

use std::io::{self, BufReader, IoSlice, Write};
use std::mem::MaybeUninit;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpListener, UdpSocket};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc;

use rustix::net::{SendAncillaryBuffer, SendAncillaryMessage, SendFlags};

use crate::config::Config;
use crate::dns_worker::{SocketSpec, ToWorker, UserPolicy, MAX_SOCKETS};
use crate::lease::Plan;
use crate::line::{read_line, Line};
use crate::net::{Learned, SetKind};

/// Longest report line: `a <uid> <b|a> <address> <seconds>`.
const MAX_REPORT_LINE: usize = 96;
/// Most addresses taken from the worker between two syncs.
const MAX_BATCH: usize = 512;

/// What the reader thread passes to the guard's main loop.
#[derive(Debug)]
pub enum Report {
    /// Addresses to put in the firewall; answer with [`Link::done`].
    Learned { addresses: Vec<Learned>, sync: u64 },
    /// The worker's end of the line closed: it exited.
    Gone,
}

pub struct Link {
    child: Child,
    control: UnixStream,
}

impl Link {
    /// Binds each managed user's resolver sockets, starts `exe dns-worker`
    /// and hands the sockets over. When the guard is root the worker runs as
    /// the configured unprivileged account.
    pub fn start(config: &Config, exe: &Path, reports: mpsc::Sender<Report>) -> io::Result<Self> {
        let mut sockets: Vec<OwnedFd> = Vec::new();
        let mut specs = Vec::new();
        for uid in &config.users {
            let port = config
                .dns_port_of(*uid)
                .ok_or(io::ErrorKind::InvalidInput)?;
            let v4 = IpAddr::V4(Ipv4Addr::LOCALHOST);
            let v6 = IpAddr::V6(Ipv6Addr::LOCALHOST);
            sockets.push(UdpSocket::bind((v4, port))?.into());
            specs.push(SocketSpec {
                uid: *uid,
                tcp: false,
            });
            sockets.push(TcpListener::bind((v4, port))?.into());
            specs.push(SocketSpec {
                uid: *uid,
                tcp: true,
            });
            // A machine with IPv6 turned off has no ::1 to bind, and no IPv6
            // DNS traffic to redirect either.
            if let Ok(udp) = UdpSocket::bind((v6, port)) {
                sockets.push(udp.into());
                specs.push(SocketSpec {
                    uid: *uid,
                    tcp: false,
                });
            }
            if let Ok(tcp) = TcpListener::bind((v6, port)) {
                sockets.push(tcp.into());
                specs.push(SocketSpec {
                    uid: *uid,
                    tcp: true,
                });
            }
        }
        if sockets.len() > MAX_SOCKETS {
            return Err(io::ErrorKind::InvalidInput.into());
        }

        let (control, theirs) = UnixStream::pair()?;
        let mut command = Command::new(exe);
        command
            .arg("dns-worker")
            .env_clear()
            .stdin(Stdio::from(OwnedFd::from(theirs)))
            .stdout(Stdio::null());
        if rustix::process::geteuid().is_root() {
            // Setting the uid as root also drops every supplementary group.
            command.uid(config.worker_uid).gid(config.worker_gid);
        }
        let child = command.spawn()?;

        let borrowed: Vec<BorrowedFd<'_>> = sockets.iter().map(AsFd::as_fd).collect();
        let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_SOCKETS))];
        let mut ancillary = SendAncillaryBuffer::new(&mut space);
        if !ancillary.push(SendAncillaryMessage::ScmRights(&borrowed)) {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        rustix::net::sendmsg(
            &control,
            &[IoSlice::new(b"F")],
            &mut ancillary,
            SendFlags::empty(),
        )?;

        let mut link = Self { child, control };
        link.send(&ToWorker::Hello {
            sockets: specs,
            upstream: config.upstream_dns.clone(),
        })?;

        let reader = link.control.try_clone()?;
        let users = config.users.clone();
        std::thread::spawn(move || read_reports(reader, &users, &reports));
        Ok(link)
    }

    fn send(&mut self, message: &ToWorker) -> io::Result<()> {
        let mut line = serde_json::to_vec(message)?;
        line.push(b'\n');
        self.control.write_all(&line)
    }

    /// Tells the worker which names to block and allow. Sent after every
    /// change to the firewall, so the worker reports its addresses again.
    pub fn send_policy(&mut self, plan: &Plan) -> io::Result<()> {
        let users = plan
            .users
            .iter()
            .filter(|user| user.filters_dns())
            .map(|user| UserPolicy {
                uid: user.uid,
                block: user.block.iter().cloned().collect(),
                allow: user
                    .lock
                    .as_ref()
                    .map(|allow| allow.iter().cloned().collect()),
            })
            .collect();
        self.send(&ToWorker::Policy { users })
    }

    /// Tells the worker the addresses before `sync` are in the firewall.
    pub fn done(&mut self, sync: u64) -> io::Result<()> {
        self.send(&ToWorker::Done { sync })
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_reports(reader: UnixStream, users: &[u32], reports: &mpsc::Sender<Report>) {
    let mut reader = BufReader::new(reader);
    let mut batch = Vec::new();
    // An over-long line, a line that doesn't parse or a broken stream ends
    // the conversation; the guard starts a new worker.
    while let Ok(Line::Text(line)) = read_line(&mut reader, MAX_REPORT_LINE) {
        match parse_report(&line, users) {
            Some(ReportLine::Address(learned)) => {
                if batch.len() < MAX_BATCH {
                    batch.push(learned);
                }
            }
            Some(ReportLine::Sync(sync)) => {
                let addresses = std::mem::take(&mut batch);
                if reports.send(Report::Learned { addresses, sync }).is_err() {
                    return;
                }
            }
            None => break,
        }
    }
    let _ = reports.send(Report::Gone);
}

#[derive(Debug, PartialEq, Eq)]
enum ReportLine {
    Address(Learned),
    Sync(u64),
}

/// Reads one line from the worker. Anything unexpected is `None`.
fn parse_report(line: &[u8], users: &[u32]) -> Option<ReportLine> {
    let line = std::str::from_utf8(line).ok()?;
    let mut fields = line.split(' ');
    let report = match fields.next()? {
        "s" => ReportLine::Sync(fields.next()?.parse().ok()?),
        "a" => {
            let uid = fields.next()?.parse().ok()?;
            let kind = match fields.next()? {
                "b" => SetKind::Block,
                "a" => SetKind::Allow,
                _ => return None,
            };
            let address: IpAddr = fields.next()?.parse().ok()?;
            let ttl_secs = fields.next()?.parse().ok()?;
            // Never an address that would open or close something broad.
            let usable =
                !(address.is_unspecified() || address.is_loopback() || address.is_multicast());
            if !users.contains(&uid) || !usable {
                return None;
            }
            ReportLine::Address(Learned {
                uid,
                kind,
                address,
                ttl_secs,
            })
        }
        _ => return None,
    };
    fields.next().is_none().then_some(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn report_lines_are_parsed_strictly() {
        let users = [1000];
        assert_eq!(
            parse_report(b"a 1000 b 192.0.2.7 300", &users),
            Some(ReportLine::Address(Learned {
                uid: 1000,
                kind: SetKind::Block,
                address: "192.0.2.7".parse().unwrap(),
                ttl_secs: 300,
            }))
        );
        assert!(matches!(
            parse_report(b"a 1000 a 2001:db8::1 60", &users),
            Some(ReportLine::Address(Learned {
                kind: SetKind::Allow,
                ..
            }))
        ));
        assert_eq!(parse_report(b"s 42", &users), Some(ReportLine::Sync(42)));
        for bad in [
            &b"a 1001 b 192.0.2.7 300"[..],
            b"a 1000 x 192.0.2.7 300",
            b"a 1000 b 192.0.2.7/24 300",
            b"a 1000 b 192.0.2.7 300 extra",
            b"a 1000 b 192.0.2.7 }; flush ruleset",
            b"a 1000 b 0.0.0.0 300",
            b"a 1000 a 127.0.0.1 300",
            b"a 1000 b 192.0.2.7",
            b"s",
            b"s x",
            b"",
            b"\xff\xfe",
        ] {
            assert_eq!(parse_report(bad, &users), None, "{bad:?}");
        }
    }
}
