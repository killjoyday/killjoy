//! The DNS worker: a filtering resolver that runs as an unprivileged account.
//!
//! The guard starts it as a child process and hands it listening sockets on
//! loopback, one set per managed user. A restricted user's port 53 traffic is
//! redirected to that user's sockets, so the socket a query arrives on says
//! whose policy applies. The worker:
//!
//! - answers "no such name" for a blocked domain, and in a lock-out for every
//!   name outside the allowlist;
//! - forwards everything else to the real resolvers;
//! - tells the guard which addresses leased domains resolve to, both from the
//!   answers it relays and by looking each leased domain up itself once a
//!   minute, so the firewall can act on addresses whatever resolved them.
//!
//! All DNS parsing happens here, never in the root process. The worst a
//! worker that has been taken over can do is report wrong addresses.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::mem::MaybeUninit;
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use rustix::net::{RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags};
use serde::{Deserialize, Serialize};

use crate::dns_wire as wire;
use crate::line::{read_line, Line};
use crate::net::{SetKind, MAX_ADDRESS_SECS, MIN_ADDRESS_SECS};
use crate::proto::domain_covers;

/// Firefox turns its built-in DNS over HTTPS off when this name doesn't resolve.
const CANARY: &str = "use-application-dns.net";
/// Most sockets the guard can hand over: four for each of eight users.
pub const MAX_SOCKETS: usize = 32;
const MAX_IN_FLIGHT: usize = 64;
const MAX_QUERY_BYTES: usize = 4096;
const UPSTREAM_TIMEOUT: Duration = Duration::from_secs(2);
const REFRESH_EVERY: Duration = Duration::from_secs(60);
const SYNC_TIMEOUT: Duration = Duration::from_secs(1);
/// Addresses remembered per leased domain.
const MAX_ADDRESSES_PER_DOMAIN: usize = 256;
const MAX_LINE: usize = 256 * 1024;

/// What the guard sends the worker, one JSON object per line.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToWorker {
    /// First, right after the sockets: what each one is.
    Hello {
        sockets: Vec<SocketSpec>,
        upstream: Vec<SocketAddr>,
    },
    /// The names to block and allow per user. Sent after every change to the
    /// firewall, which starts with empty address sets: the worker reports
    /// everything it still knows again.
    Policy { users: Vec<UserPolicy> },
    /// The addresses reported before `sync` are in the firewall.
    Done { sync: u64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SocketSpec {
    pub uid: u32,
    pub tcp: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPolicy {
    pub uid: u32,
    pub block: Vec<String>,
    /// `Some` during a lock-out: only these names resolve.
    pub allow: Option<Vec<String>>,
}

#[derive(Debug, PartialEq, Eq)]
enum Verdict {
    /// Not restricted: relay the answer.
    Pass,
    /// Answer "no such name" without asking anyone.
    Refuse,
    /// Under a blocked domain: learn its addresses, answer "no such name".
    Blocked(String),
    /// Under an allowed domain in a lock-out: learn its addresses and relay.
    Allowed(String),
}

fn judge(policy: &UserPolicy, name: &str) -> Verdict {
    if domain_covers(CANARY, name) {
        return Verdict::Refuse;
    }
    let covering = |domains: &[String]| {
        domains
            .iter()
            .find(|domain| domain_covers(domain, name))
            .cloned()
    };
    if let Some(domain) = covering(&policy.block) {
        return Verdict::Blocked(domain);
    }
    match &policy.allow {
        None => Verdict::Pass,
        Some(allow) => covering(allow).map_or(Verdict::Refuse, Verdict::Allowed),
    }
}

type CacheKey = (u32, SetKind, String);

struct Worker {
    policy: RwLock<Vec<UserPolicy>>,
    configured_upstream: Vec<SocketAddr>,
    /// What each leased domain resolved to, and until when the firewall
    /// holds each address.
    cache: Mutex<HashMap<CacheKey, HashMap<IpAddr, Instant>>>,
    /// The line to the guard, and the number of the last sync sent on it.
    reports: Mutex<(UnixStream, u64)>,
    done: Mutex<u64>,
    done_changed: Condvar,
    in_flight: AtomicUsize,
}

impl Worker {
    fn upstream(&self) -> Vec<SocketAddr> {
        if !self.configured_upstream.is_empty() {
            return self.configured_upstream.clone();
        }
        let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") else {
            return Vec::new();
        };
        text.lines()
            .filter_map(|line| line.trim().strip_prefix("nameserver"))
            .filter_map(|rest| rest.trim().split('%').next()?.parse::<IpAddr>().ok())
            .map(|address| SocketAddr::new(address, 53))
            .take(3)
            .collect()
    }

    fn forward(&self, query: &[u8], tcp: bool) -> Option<Vec<u8>> {
        self.upstream().into_iter().find_map(|server| {
            if tcp {
                exchange_tcp(server, query).ok()
            } else {
                exchange_udp(server, query).ok()
            }
        })
    }

    /// The reply for one query from `uid`, or `None` to stay silent.
    fn answer(&self, uid: u32, query: &[u8], tcp: bool) -> Option<Vec<u8>> {
        let question = wire::parse_query(query)?;
        let verdict = match self.policy.read() {
            Ok(policy) => policy
                .iter()
                .find(|user| user.uid == uid)
                .map_or(Verdict::Pass, |user| judge(user, &question.name)),
            Err(_) => Verdict::Refuse,
        };
        let failed = || wire::empty_reply(query, &question, wire::RCODE_SERVFAIL);
        let refused = || wire::empty_reply(query, &question, wire::RCODE_NXDOMAIN);
        let wants_address = matches!(question.qtype, wire::TYPE_A | wire::TYPE_AAAA);
        Some(match verdict {
            Verdict::Pass => self.forward(query, tcp).unwrap_or_else(failed),
            Verdict::Refuse => refused(),
            Verdict::Blocked(domain) => {
                if wants_address {
                    if let Some(reply) = self.forward(query, tcp) {
                        self.learn(uid, SetKind::Block, &domain, &reply, true);
                    }
                }
                refused()
            }
            Verdict::Allowed(domain) => match self.forward(query, tcp) {
                Some(reply) => {
                    // The address must be let through before the asker
                    // hears of it, or its first connection is refused.
                    self.learn(uid, SetKind::Allow, &domain, &reply, true);
                    reply
                }
                None => failed(),
            },
        })
    }

    /// Remembers the addresses in `reply` for `domain` and reports the ones
    /// the firewall doesn't hold, or won't hold for much longer.
    fn learn(&self, uid: u32, kind: SetKind, domain: &str, reply: &[u8], wait: bool) {
        let now = Instant::now();
        let mut fresh = Vec::new();
        if let Ok(mut cache) = self.cache.lock() {
            let known = cache.entry((uid, kind, domain.to_owned())).or_default();
            known.retain(|_, until| *until > now);
            for (address, ttl) in wire::addresses(reply) {
                let ttl = ttl.clamp(MIN_ADDRESS_SECS, MAX_ADDRESS_SECS);
                let life = Duration::from_secs(u64::from(ttl));
                let renew = known
                    .get(&address)
                    .is_none_or(|until| *until < now + life / 2);
                if renew && (known.len() < MAX_ADDRESSES_PER_DOMAIN || known.contains_key(&address))
                {
                    known.insert(address, now + life);
                    fresh.push((uid, kind, address, ttl));
                }
            }
        }
        self.report(&fresh, wait);
    }

    /// Sends addresses to the guard. With `wait`, returns only once the
    /// guard says everything reported so far is in the firewall, including
    /// reports other threads sent: an address this call found already known
    /// may still be on its way there.
    fn report(&self, addresses: &[(u32, SetKind, IpAddr, u32)], wait: bool) {
        let mut text = String::new();
        for (uid, kind, address, ttl) in addresses {
            let kind = match kind {
                SetKind::Block => 'b',
                SetKind::Allow => 'a',
            };
            text.push_str(&format!("a {uid} {kind} {address} {ttl}\n"));
        }
        let sync = {
            let Ok(mut reports) = self.reports.lock() else {
                return;
            };
            if !addresses.is_empty() {
                reports.1 += 1;
                text.push_str(&format!("s {}\n", reports.1));
                if reports.0.write_all(text.as_bytes()).is_err() {
                    return;
                }
            }
            reports.1
        };
        if !wait {
            return;
        }
        if let Ok(done) = self.done.lock() {
            let _ = self
                .done_changed
                .wait_timeout_while(done, SYNC_TIMEOUT, |done| *done < sync);
        }
    }

    /// Takes a new policy: forgets domains no longer leased and reports
    /// every address still known for the rest.
    fn set_policy(&self, users: Vec<UserPolicy>) {
        let leased = |key: &CacheKey| {
            users.iter().any(|user| {
                user.uid == key.0
                    && match key.1 {
                        SetKind::Block => user.block.contains(&key.2),
                        SetKind::Allow => user.allow.as_ref().is_some_and(|a| a.contains(&key.2)),
                    }
            })
        };
        let now = Instant::now();
        let mut known = Vec::new();
        if let Ok(mut cache) = self.cache.lock() {
            cache.retain(|key, _| leased(key));
            for ((uid, kind, _), addresses) in cache.iter() {
                for (address, until) in addresses {
                    let left = until.saturating_duration_since(now).as_secs();
                    let left = u32::try_from(left).unwrap_or(MAX_ADDRESS_SECS);
                    known.push((*uid, *kind, *address, left));
                }
            }
        }
        if let Ok(mut policy) = self.policy.write() {
            *policy = users;
        }
        self.report(&known, false);
    }

    /// Looks up every leased domain, so the firewall knows its addresses
    /// even when the user's programs resolve names some other way.
    fn refresh(&self) {
        let policy = match self.policy.read() {
            Ok(policy) => policy.clone(),
            Err(_) => return,
        };
        for user in &policy {
            let allow = user.allow.iter().flatten().map(|d| (SetKind::Allow, d));
            let block = user.block.iter().map(|d| (SetKind::Block, d));
            for (kind, domain) in block.chain(allow) {
                for name in [domain.clone(), format!("www.{domain}")] {
                    for qtype in [wire::TYPE_A, wire::TYPE_AAAA] {
                        let reply = wire::query(0, &name, qtype)
                            .and_then(|query| self.forward(&query, false));
                        if let Some(reply) = reply {
                            self.learn(user.uid, kind, domain, &reply, false);
                        }
                    }
                }
            }
        }
    }

    /// Runs `work` on its own thread unless too much is already under way.
    fn spawn(self: &Arc<Self>, work: impl FnOnce(&Worker) + Send + 'static) {
        if self.in_flight.fetch_add(1, Ordering::SeqCst) >= MAX_IN_FLIGHT {
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        let worker = Arc::clone(self);
        std::thread::spawn(move || {
            work(&worker);
            worker.in_flight.fetch_sub(1, Ordering::SeqCst);
        });
    }

    fn serve_udp(self: Arc<Self>, uid: u32, socket: UdpSocket) {
        let socket = Arc::new(socket);
        let mut buffer = [0u8; MAX_QUERY_BYTES];
        loop {
            let Ok((length, peer)) = socket.recv_from(&mut buffer) else {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            let query = buffer[..length].to_vec();
            let socket = Arc::clone(&socket);
            self.spawn(move |worker| {
                if let Some(reply) = worker.answer(uid, &query, false) {
                    let _ = socket.send_to(&reply, peer);
                }
            });
        }
    }

    fn serve_tcp(self: Arc<Self>, uid: u32, listener: TcpListener) {
        loop {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            self.spawn(move |worker| {
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                // A few queries per connection is all a stub resolver sends.
                for _ in 0..16 {
                    let Ok(query) = read_framed(&mut stream, MAX_QUERY_BYTES) else {
                        return;
                    };
                    let Some(reply) = worker.answer(uid, &query, true) else {
                        return;
                    };
                    if write_framed(&mut stream, &reply).is_err() {
                        return;
                    }
                }
            });
        }
    }
}

fn random_id() -> Option<[u8; 2]> {
    let mut id = [0u8; 2];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut id))
        .ok()
        .map(|()| id)
}

/// Sends `query` to `server` under a fresh random id and returns the reply
/// with the asker's id put back.
fn exchange_udp(server: SocketAddr, query: &[u8]) -> io::Result<Vec<u8>> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let asked_id: [u8; 2] = query
        .get(..2)
        .and_then(|id| id.try_into().ok())
        .ok_or_else(invalid)?;
    let id = random_id().unwrap_or(asked_id);
    let local: SocketAddr = if server.is_ipv4() {
        ([0, 0, 0, 0], 0).into()
    } else {
        ([0u16; 8], 0).into()
    };
    let socket = UdpSocket::bind(local)?;
    socket.connect(server)?;
    socket.set_read_timeout(Some(UPSTREAM_TIMEOUT))?;
    let mut out = query.to_vec();
    out[..2].copy_from_slice(&id);
    socket.send(&out)?;
    let mut buffer = [0u8; 4096];
    // A stray packet with the wrong id is skipped, a few times at most.
    for _ in 0..4 {
        let length = socket.recv(&mut buffer)?;
        if length >= 12 && buffer[..2] == id {
            let mut reply = buffer[..length].to_vec();
            reply[..2].copy_from_slice(&asked_id);
            return Ok(reply);
        }
    }
    Err(invalid())
}

fn exchange_tcp(server: SocketAddr, query: &[u8]) -> io::Result<Vec<u8>> {
    let mut stream = TcpStream::connect_timeout(&server, UPSTREAM_TIMEOUT)?;
    stream.set_read_timeout(Some(UPSTREAM_TIMEOUT))?;
    stream.set_write_timeout(Some(UPSTREAM_TIMEOUT))?;
    write_framed(&mut stream, query)?;
    read_framed(&mut stream, 65535)
}

/// DNS over TCP puts a two-byte length before each message.
fn read_framed(stream: &mut TcpStream, max: usize) -> io::Result<Vec<u8>> {
    let mut length = [0u8; 2];
    stream.read_exact(&mut length)?;
    let length = usize::from(u16::from_be_bytes(length));
    if length == 0 || length > max {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut message = vec![0u8; length];
    stream.read_exact(&mut message)?;
    Ok(message)
}

fn write_framed(stream: &mut TcpStream, message: &[u8]) -> io::Result<()> {
    let length = u16::try_from(message.len()).map_err(|_| io::ErrorKind::InvalidData)?;
    let mut framed = length.to_be_bytes().to_vec();
    framed.extend_from_slice(message);
    stream.write_all(&framed)
}

/// Receives the listening sockets the guard passes over the control socket.
fn receive_sockets(control: &UnixStream) -> io::Result<Vec<OwnedFd>> {
    let mut space = [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_SOCKETS))];
    let mut ancillary = RecvAncillaryBuffer::new(&mut space);
    let mut byte = [0u8; 1];
    rustix::net::recvmsg(
        control,
        &mut [io::IoSliceMut::new(&mut byte)],
        &mut ancillary,
        RecvFlags::CMSG_CLOEXEC,
    )?;
    let mut sockets = Vec::new();
    for message in ancillary.drain() {
        if let RecvAncillaryMessage::ScmRights(fds) = message {
            sockets.extend(fds);
        }
    }
    Ok(sockets)
}

/// The worker process. Its standard input is the control socket to the
/// guard. Returns when the guard closes it.
pub fn run() -> anyhow::Result<()> {
    let control = UnixStream::from(io::stdin().as_fd().try_clone_to_owned()?);
    let mut sockets = receive_sockets(&control)?.into_iter();
    let mut lines = BufReader::new(control.try_clone()?);
    let hello = read_message(&mut lines)?;
    let Some(ToWorker::Hello {
        sockets: specs,
        upstream,
    }) = hello
    else {
        anyhow::bail!("the guard didn't say hello");
    };

    let worker = Arc::new(Worker {
        policy: RwLock::new(Vec::new()),
        configured_upstream: upstream,
        cache: Mutex::new(HashMap::new()),
        reports: Mutex::new((control, 0)),
        done: Mutex::new(0),
        done_changed: Condvar::new(),
        in_flight: AtomicUsize::new(0),
    });
    for spec in specs {
        let socket = sockets
            .next()
            .ok_or_else(|| anyhow::anyhow!("fewer sockets than the guard described"))?;
        let worker = Arc::clone(&worker);
        if spec.tcp {
            let listener = TcpListener::from(socket);
            std::thread::spawn(move || worker.serve_tcp(spec.uid, listener));
        } else {
            let socket = UdpSocket::from(socket);
            std::thread::spawn(move || worker.serve_udp(spec.uid, socket));
        }
    }

    let (wake, woken) = mpsc::channel::<()>();
    let refresher = Arc::clone(&worker);
    std::thread::spawn(move || loop {
        match woken.recv_timeout(REFRESH_EVERY) {
            Ok(()) | Err(mpsc::RecvTimeoutError::Timeout) => refresher.refresh(),
            Err(mpsc::RecvTimeoutError::Disconnected) => return,
        }
    });

    while let Some(message) = read_message(&mut lines)? {
        match message {
            ToWorker::Policy { users } => {
                worker.set_policy(users);
                let _ = wake.send(());
            }
            ToWorker::Done { sync } => {
                if let Ok(mut done) = worker.done.lock() {
                    *done = (*done).max(sync);
                }
                worker.done_changed.notify_all();
            }
            ToWorker::Hello { .. } => {}
        }
    }
    Ok(())
}

fn read_message(lines: &mut impl BufRead) -> anyhow::Result<Option<ToWorker>> {
    match read_line(lines, MAX_LINE)? {
        Line::Text(line) => Ok(Some(serde_json::from_slice(&line)?)),
        Line::TooLong => anyhow::bail!("a message from the guard was too long"),
        Line::End => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(block: &[&str], allow: Option<&[&str]>) -> UserPolicy {
        let owned = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        UserPolicy {
            uid: 1000,
            block: owned(block),
            allow: allow.map(owned),
        }
    }

    #[test]
    fn a_block_refuses_its_domains_and_passes_the_rest() {
        let policy = policy(&["video.example.com"], None);
        assert_eq!(
            judge(&policy, "video.example.com"),
            Verdict::Blocked("video.example.com".into())
        );
        assert_eq!(
            judge(&policy, "cdn.video.example.com"),
            Verdict::Blocked("video.example.com".into())
        );
        assert_eq!(judge(&policy, "example.com"), Verdict::Pass);
        assert_eq!(judge(&policy, "notvideo.example.com"), Verdict::Pass);
        assert_eq!(judge(&policy, CANARY), Verdict::Refuse);
    }

    #[test]
    fn a_lock_out_resolves_only_the_allowlist_and_blocks_still_win() {
        let policy = policy(&["video.example.com"], Some(&["example.com"]));
        assert_eq!(
            judge(&policy, "docs.example.com"),
            Verdict::Allowed("example.com".into())
        );
        assert_eq!(
            judge(&policy, "video.example.com"),
            Verdict::Blocked("video.example.com".into())
        );
        assert_eq!(judge(&policy, "example.org"), Verdict::Refuse);
        // A name with bytes that aren't host-name bytes can't match.
        assert_eq!(judge(&policy, "x?example.com"), Verdict::Refuse);
    }
}
