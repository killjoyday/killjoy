//! The guard's main loop.
//!
//! One thread owns the lease book and the firewall. Requests from clients
//! and reports from the DNS worker reach it over one channel, and after each
//! it brings the firewall in line with the book before answering. So when a
//! client's `set` returns, what it asked for is enforced.

use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use rustix::time::{clock_gettime, ClockId};

use crate::config::Config;
use crate::dns_link::{Link, Report};
use crate::lease::{Book, Loaded, Now, Plan, Saved};
use crate::net::{Backend, DryRun, NetError, Nft};
use crate::proto::{EventKind, Op, RefusalCode, Reply, Response, UninstallStep};
use crate::server::{self, Incoming};

/// The exit status that tells systemd not to start the guard again: it has
/// been uninstalled.
pub const EXIT_UNINSTALLED: u8 = 64;

const WAKE_EVERY: Duration = Duration::from_millis(500);
const CHECK_RULES_EVERY: Duration = Duration::from_secs(15);
const SAVE_EVERY: Duration = Duration::from_secs(30);
const WORKER_RETRY: Duration = Duration::from_secs(2);

pub struct Options {
    /// What changes the firewall.
    pub backend: Box<dyn Backend>,
    /// This program, for starting the DNS worker. `None` runs without one,
    /// which only makes sense with a backend that changes nothing.
    pub worker: Option<PathBuf>,
}

impl Options {
    /// The real thing: `nft`, and a DNS worker started from `exe`.
    pub fn live(config: &Config, exe: PathBuf) -> Self {
        Self {
            backend: Box::new(Nft::new(config.clone())),
            worker: Some(exe),
        }
    }

    /// Records the firewall changes it would make and makes none.
    pub fn dry_run(config: &Config) -> Self {
        Self {
            backend: Box::new(DryRun::new(config.clone())),
            worker: None,
        }
    }
}

enum Message {
    Request(Incoming),
    Report(Report),
}

pub fn now() -> Now {
    let read = |clock| {
        let time = clock_gettime(clock);
        time.tv_sec * 1000 + time.tv_nsec / 1_000_000
    };
    Now {
        wall_ms: read(ClockId::Realtime),
        boot_ms: read(ClockId::Boottime),
        mono_ms: read(ClockId::Monotonic),
    }
}

/// A moment `ago` in the past, or now if the machine hasn't been up that long.
fn long_ago(ago: Duration) -> Instant {
    let now = Instant::now();
    now.checked_sub(ago).unwrap_or(now)
}

fn load(path: &Path) -> Loaded {
    match std::fs::read(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Loaded::Nothing,
        Err(error) => Loaded::Unreadable(format!("state file unreadable: {error}")),
        Ok(bytes) => match serde_json::from_slice::<Saved>(&bytes) {
            Ok(saved) => Loaded::Saved(saved),
            Err(error) => Loaded::Unreadable(format!("state file damaged: {error}")),
        },
    }
}

/// Writes the state so that a crash leaves either the old file or the new.
fn save(path: &Path, saved: &Saved) -> io::Result<()> {
    let temporary = path.with_extension("json.new");
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&temporary)?;
    file.write_all(&serde_json::to_vec(saved)?)?;
    file.sync_all()?;
    std::fs::rename(&temporary, path)
}

struct Daemon {
    config: Config,
    exe: PathBuf,
    book: Book,
    backend: Box<dyn Backend>,
    /// The plan the firewall holds. `None` when the last attempt failed.
    applied: Option<Plan>,
    link: Option<Link>,
    link_tried: Instant,
    reports: Option<mpsc::Sender<Report>>,
    last_error: String,
}

impl Daemon {
    fn complain(&mut self, what: &str, error: &dyn std::fmt::Display) {
        let message = format!("{what}: {error}");
        // The loop retries twice a second; say each thing once.
        if message != self.last_error {
            eprintln!("killjoy-guard: {message}");
            self.last_error = message;
        }
    }

    /// Brings silence, lease ends and the firewall up to date.
    fn settle(&mut self, now: Now) -> Result<(), NetError> {
        let config = &self.config;
        let logged_in = |uid: u32| config.session_path_of(uid).exists();
        for uid in self.book.tick(now, &logged_in) {
            self.start_service(uid);
        }
        let plan = self.book.plan(now);
        if self.applied.as_ref() == Some(&plan) {
            return Ok(());
        }
        self.applied = None;
        self.backend.apply(&plan)?;
        // The new table starts with empty address sets; the worker fills
        // them again as soon as it has the policy.
        if let Some(link) = &mut self.link {
            if link.send_policy(&plan).is_err() {
                self.link = None;
            }
        }
        self.applied = Some(plan);
        Ok(())
    }

    /// Runs the configured command that starts a user's service.
    fn start_service(&mut self, uid: u32) {
        let argv: Vec<String> = self
            .config
            .restart_command
            .iter()
            .map(|argument| argument.replace("{uid}", &uid.to_string()))
            .collect();
        let Some((program, arguments)) = argv.split_first() else {
            return;
        };
        let spawned = Command::new(program)
            .args(arguments)
            .env_clear()
            // `systemctl --machine` itself runs `systemd-run`, by name.
            .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            // Wait for it on a thread of its own so it never holds the loop.
            Ok(mut child) => drop(std::thread::spawn(move || child.wait())),
            Err(error) => self.complain("starting the user's service", &error),
        }
    }

    fn ensure_worker(&mut self) {
        let Some(reports) = &self.reports else {
            return;
        };
        if self.link.is_some() || self.link_tried.elapsed() < WORKER_RETRY {
            return;
        }
        self.link_tried = Instant::now();
        match Link::start(&self.config, &self.exe, reports.clone()) {
            Ok(mut link) => {
                let sent = match &self.applied {
                    Some(plan) => link.send_policy(plan).is_ok(),
                    None => true,
                };
                self.link = sent.then_some(link);
            }
            Err(error) => self.complain("starting the DNS worker", &error),
        }
    }

    fn handle_report(&mut self, report: Report) {
        match report {
            Report::Gone => self.link = None,
            Report::Learned { addresses, sync } => {
                if let Some(plan) = &self.applied {
                    if let Err(error) = self.backend.learn(plan, &addresses) {
                        self.complain("adding addresses", &error);
                    }
                }
                if let Some(link) = &mut self.link {
                    if link.done(sync).is_err() {
                        self.link = None;
                    }
                }
            }
        }
    }

    /// Answers one request. The second value is true when the guard has
    /// uninstalled itself and must exit.
    fn handle_request(&mut self, uid: u32, op: Op, now: Now) -> (Response, bool) {
        let root = uid == 0;
        let mut finished = false;
        let reply = match op {
            Op::Set { leases } => self.book.set(uid, leases, now),
            Op::Status => self.book.status(uid, now).map(Reply::Status),
            Op::Events => self.book.events(uid),
            Op::Ack { through } => self.book.ack(uid, through),
            Op::Recover { uid, minutes } if root => self.book.recover(uid, minutes, now),
            Op::Uninstall { step } if root => {
                let allowed_in_ms = self.book.uninstall(step, now);
                finished = step == UninstallStep::Finish && allowed_in_ms == Some(0);
                Some(Reply::Uninstall {
                    allowed_in_ms,
                    finished,
                })
            }
            Op::Recover { .. } | Op::Uninstall { .. } => None,
        };
        let Some(reply) = reply else {
            let refusal = Response::refuse(RefusalCode::Forbidden, "not allowed for this user");
            return (refusal, false);
        };
        if finished {
            if let Err(error) = self.backend.clear() {
                return (
                    Response::refuse(RefusalCode::Internal, error.to_string()),
                    false,
                );
            }
            let _ = std::fs::remove_file(self.config.state_file());
            return (Response::ok(reply), true);
        }
        match self.settle(now) {
            Ok(()) => (Response::ok(reply), false),
            Err(error) => {
                self.complain("applying the firewall", &error);
                (
                    Response::refuse(RefusalCode::Internal, error.to_string()),
                    false,
                )
            }
        }
    }
}

/// Runs the guard until it is killed. Returns only on a startup failure or
/// after an uninstall, with the exit status to use.
pub fn run(config: Config, options: Options) -> anyhow::Result<u8> {
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&config.state_dir)?;
    let boot_id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
        .map(|id| id.trim().to_owned())
        .unwrap_or_default();
    // The configuration itself, in canonical form, is what a later run
    // compares against to notice it was changed.
    let digest = serde_json::to_string(&config)?;
    let start = now();
    let book = Book::open(
        config.clone(),
        load(&config.state_file()),
        &boot_id,
        &digest,
        start,
    );

    let (messages, inbox) = mpsc::channel::<Message>();
    let listener = server::bind(&config.socket)?;
    let mut allowed = config.users.clone();
    allowed.push(0);
    let requests = messages.clone();
    std::thread::spawn(move || server::serve(listener, allowed, requests, Message::Request));

    // The worker's reports are forwarded into the same inbox.
    let reports = if options.worker.is_none() {
        None
    } else {
        let (reports, from_worker) = mpsc::channel::<Report>();
        let messages = messages.clone();
        std::thread::spawn(move || {
            for report in from_worker {
                if messages.send(Message::Report(report)).is_err() {
                    return;
                }
            }
        });
        Some(reports)
    };

    let mut daemon = Daemon {
        config,
        exe: options.worker.unwrap_or_default(),
        book,
        backend: options.backend,
        applied: None,
        link: None,
        link_tried: long_ago(WORKER_RETRY),
        reports,
        last_error: String::new(),
    };
    let mut rules_checked = Instant::now();
    let mut saved_at = long_ago(SAVE_EVERY);

    loop {
        daemon.ensure_worker();
        let message = inbox.recv_timeout(WAKE_EVERY);
        let now = now();
        match message {
            Ok(Message::Request(incoming)) => {
                let (response, finished) =
                    daemon.handle_request(incoming.uid, incoming.request.op, now);
                let _ = incoming.reply.send(response);
                if finished {
                    // Let the answer reach the client before the socket goes.
                    std::thread::sleep(Duration::from_millis(200));
                    let _ = std::fs::remove_file(&daemon.config.socket);
                    return Ok(EXIT_UNINSTALLED);
                }
            }
            Ok(Message::Report(report)) => daemon.handle_report(report),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => anyhow::bail!("the inbox closed"),
        }

        if rules_checked.elapsed() >= CHECK_RULES_EVERY {
            rules_checked = Instant::now();
            if let Some(plan) = daemon.applied.clone() {
                match daemon.backend.intact(&plan) {
                    Ok(true) => {}
                    Ok(false) => {
                        daemon
                            .book
                            .record_for_all(now, EventKind::RulesetChanged, "");
                        daemon.applied = None;
                    }
                    Err(error) => daemon.complain("checking the firewall", &error),
                }
            }
        }
        if let Err(error) = daemon.settle(now) {
            daemon.complain("applying the firewall", &error);
        }

        let force = saved_at.elapsed() >= SAVE_EVERY;
        if let Some(saved) = daemon.book.to_save(now, force) {
            saved_at = Instant::now();
            if let Err(error) = save(&daemon.config.state_file(), saved) {
                daemon.complain("saving state", &error);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::{Client, ClientError};
    use crate::proto::{LeaseOutcome, LeaseRequest, Restriction};

    /// The daemon with a recording backend, serving the user running the tests.
    fn start(name: &str) -> (Config, DryRun) {
        let dir = std::env::temp_dir().join(format!("killjoy-guard-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let mut config = Config::for_users(vec![rustix::process::getuid().as_raw()]);
        config.state_dir = dir.join("state");
        config.socket = dir.join("guard.sock");
        config.session_path = dir.join("nobody-logged-in").display().to_string();
        let backend = DryRun::new(config.clone());
        let options = Options {
            backend: Box::new(backend.clone()),
            worker: None,
        };
        let running = config.clone();
        std::thread::spawn(move || run(running, options));
        for _ in 0..200 {
            if config.socket.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        (config, backend)
    }

    fn block(domain: &str, hold_ms: u64) -> LeaseRequest {
        LeaseRequest {
            restriction: Restriction::BlockDomains {
                domains: vec![domain.into()],
            },
            hold_ms,
        }
    }

    #[test]
    fn a_set_is_in_the_firewall_and_on_disk_before_it_is_answered() {
        let (config, backend) = start("daemon");
        let uid = config.users[0];
        let mut client = Client::connect(&config.socket).unwrap();
        let (results, standing) = client
            .set(vec![block("video.example.com", 60_000), block("x", 0)])
            .unwrap();
        assert_eq!(results[0].outcome, LeaseOutcome::Standing);
        assert_eq!(results[1].outcome, LeaseOutcome::Invalid);
        assert_eq!(standing.len(), 1);
        let last = backend.scripts.lock().unwrap().last().cloned().unwrap();
        assert!(
            last.contains(&format!("meta skuid {uid} jump u{uid}_out")),
            "{last}"
        );

        // A second connection sees the same state; dropping the lease
        // doesn't release it inside its hold, and the firewall is untouched.
        let applied = backend.scripts.lock().unwrap().len();
        let mut second = Client::connect(&config.socket).unwrap();
        let (_, standing) = second.set(vec![]).unwrap();
        assert!(!standing[0].asserted && standing[0].held_ms > 50_000);
        assert_eq!(second.status().unwrap().leases.len(), 1);
        assert_eq!(backend.scripts.lock().unwrap().len(), applied);

        // Root-only operations are refused for anyone else.
        if uid != 0 {
            let refused = client.call(Op::Recover { uid, minutes: 1 });
            assert!(
                matches!(&refused, Err(ClientError::Refused(r)) if r.code == RefusalCode::Forbidden),
                "{refused:?}"
            );
        }

        // The lease is on disk once the loop has come round.
        let state = config.state_file();
        for _ in 0..100 {
            if state.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let saved = std::fs::read_to_string(&state).unwrap();
        assert!(saved.contains("video.example.com"), "{saved}");
        let _ = std::fs::remove_dir_all(config.state_dir.parent().unwrap());
    }
}
