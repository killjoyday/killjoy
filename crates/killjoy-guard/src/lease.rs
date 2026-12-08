//! The lease book: what stands for each user, and when it may end.
//!
//! This is the guard's whole policy and it does no I/O: requests and the time
//! go in, and the network plan, records and "restart the service" requests
//! come out. The daemon around it only carries those out.
//!
//! The rules:
//!
//! - A lease is a restriction plus the time until which the guard holds it
//!   whatever anyone says (`until_ms`). Asking again can move that time later,
//!   never earlier.
//! - A lease stands while it is inside its hold or the latest `set` asked for
//!   it. Dropping a lease from a `set` therefore releases it only once its
//!   hold is over.
//! - Silence is not a `set`. When the user's service stops talking, what it
//!   last asked for keeps standing (unless the policy is `release`).

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use serde::{Deserialize, Serialize};

use crate::config::{Config, SilencePolicy};
use crate::proto::{
    domain_covers, Event, EventKind, LeaseOutcome, LeaseRequest, LeaseResult, LeaseStatus,
    LockReason, Reply, Restriction, Status, UninstallStep, MAX_LEASES,
};

/// Records kept per user until its service collects them.
pub const MAX_EVENTS: usize = 128;
/// A wall clock that moves this far against the boot clock has been set.
const CLOCK_JUMP_MS: i64 = 120_000;
const MAX_RECOVER_MINUTES: u32 = 240;
const SAVED_VERSION: u32 = 1;

/// The three clocks the guard reads. All in milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Now {
    /// Since the Unix epoch. Lease ends are kept on this clock so they
    /// survive a reboot.
    pub wall_ms: i64,
    /// Since boot, counting time asleep. Compared with the wall clock to
    /// notice the wall clock being set.
    pub boot_ms: i64,
    /// Since boot, not counting time asleep. Silence is measured on this, so
    /// waking from suspend isn't mistaken for a stopped service.
    pub mono_ms: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lease {
    pub restriction: Restriction,
    pub until_ms: i64,
    pub asserted: bool,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct User {
    leases: Vec<Lease>,
    events: VecDeque<Event>,
    events_dropped: u64,
    /// The saved state was unreadable. Cleared by the first `set`.
    state_lost: bool,
    /// The last `set` asked for more than fits.
    full: bool,
    /// Lock-outs the guard imposes on its own are suspended until then.
    recover_until_ms: i64,
    #[serde(skip)]
    live: Live,
}

/// What the guard knows only while it runs.
#[derive(Debug, Default)]
struct Live {
    last_heard_mono: Option<i64>,
    silent_since_mono: Option<i64>,
    last_restart_mono: Option<i64>,
    silence_locked: bool,
}

/// What is written to disk.
#[derive(Debug, Serialize, Deserialize)]
pub struct Saved {
    version: u32,
    /// The kernel's id for the boot the guard last ran in.
    boot_id: String,
    /// When the guard last wrote this file.
    alive_ms: i64,
    next_seq: u64,
    uninstall_at_ms: Option<i64>,
    config_digest: String,
    users: BTreeMap<u32, User>,
}

/// What the network should look like for one user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserPlan {
    pub uid: u32,
    /// Domains (with their subdomains) the user can't reach.
    pub block: BTreeSet<String>,
    /// When set, the user can reach only these domains and their subdomains.
    pub lock: Option<BTreeSet<String>>,
    pub kbps: Option<u32>,
}

impl UserPlan {
    /// Whether the user's DNS goes through the guard's resolver.
    pub fn filters_dns(&self) -> bool {
        !self.block.is_empty() || self.lock.is_some()
    }

    pub fn is_unrestricted(&self) -> bool {
        !self.filters_dns() && self.kbps.is_none()
    }
}

/// One entry per managed user, in the configuration's order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Plan {
    pub users: Vec<UserPlan>,
}

pub struct Book {
    config: Config,
    saved: Saved,
    /// The difference between the wall and boot clocks the guard last accepted.
    clock_offset_ms: Option<i64>,
    dirty: bool,
}

/// What the daemon found on disk at start.
pub enum Loaded {
    /// No state file: a fresh install.
    Nothing,
    Saved(Saved),
    /// A state file that couldn't be read or parsed.
    Unreadable(String),
}

impl Book {
    pub fn open(
        config: Config,
        loaded: Loaded,
        boot_id: &str,
        config_digest: &str,
        now: Now,
    ) -> Self {
        let fresh = |users: BTreeMap<u32, User>| Saved {
            version: SAVED_VERSION,
            boot_id: boot_id.to_owned(),
            alive_ms: now.wall_ms,
            next_seq: 1,
            uninstall_at_ms: None,
            config_digest: config_digest.to_owned(),
            users,
        };
        let mut notes: Vec<(EventKind, String)> = Vec::new();
        let mut lost = false;
        let ran_before = matches!(loaded, Loaded::Saved(_));
        let mut saved = match loaded {
            Loaded::Nothing => fresh(BTreeMap::new()),
            Loaded::Saved(saved) if saved.version == SAVED_VERSION => saved,
            Loaded::Saved(saved) => {
                lost = true;
                notes.push((
                    EventKind::StateLost,
                    format!("saved state has version {}", saved.version),
                ));
                fresh(BTreeMap::new())
            }
            Loaded::Unreadable(why) => {
                lost = true;
                notes.push((EventKind::StateLost, why));
                fresh(BTreeMap::new())
            }
        };
        if ran_before && !lost {
            if saved.boot_id == boot_id {
                let down_s = (now.wall_ms - saved.alive_ms).max(0) / 1000;
                notes.push((
                    EventKind::GuardRestarted,
                    format!("last seen running {down_s} s earlier"),
                ));
            }
            if saved.config_digest != config_digest {
                notes.push((EventKind::ConfigChanged, String::new()));
            }
        }
        saved.boot_id = boot_id.to_owned();
        saved.config_digest = config_digest.to_owned();
        // A user removed from the configuration loses its leases; that takes
        // root, and is recorded for the others as a configuration change.
        saved.users.retain(|uid, _| config.users.contains(uid));
        for uid in &config.users {
            let user = saved.users.entry(*uid).or_default();
            user.state_lost |= lost;
        }
        let mut book = Self {
            config,
            saved,
            clock_offset_ms: None,
            dirty: true,
        };
        for (kind, detail) in notes {
            book.record_for_all(now, kind, &detail);
        }
        book
    }

    /// Applies a `set` from `uid`. `None` if the guard doesn't manage `uid`.
    pub fn set(&mut self, uid: u32, requests: Vec<LeaseRequest>, now: Now) -> Option<Reply> {
        self.follow_clock(now);
        let Saved {
            users, next_seq, ..
        } = &mut self.saved;
        let user = users.get_mut(&uid)?;
        self.dirty = true;

        if let Some(since) = user.live.silent_since_mono.take() {
            let detail = format!("silent for {} s", (now.mono_ms - since).max(0) / 1000);
            record(user, next_seq, now, EventKind::ServiceReturned, &detail);
        }
        user.live.last_heard_mono = Some(now.mono_ms);
        user.live.last_restart_mono = None;
        user.live.silence_locked = false;
        user.state_lost = false;

        let requests: Vec<_> = requests.into_iter().map(LeaseRequest::normalised).collect();
        for lease in &mut user.leases {
            lease.asserted = requests
                .iter()
                .flatten()
                .any(|request| request.restriction == lease.restriction);
        }
        user.leases
            .retain(|lease| lease.asserted || now.wall_ms < lease.until_ms);

        let mut full = false;
        let mut results = Vec::with_capacity(requests.len());
        for request in requests {
            let (outcome, detail) = match request {
                Err(invalid) => (LeaseOutcome::Invalid, Some(invalid.to_string())),
                Ok(request) => {
                    let until_ms = now.wall_ms.saturating_add_unsigned(request.hold_ms);
                    let existing = user
                        .leases
                        .iter()
                        .position(|lease| lease.restriction == request.restriction);
                    match existing {
                        Some(at) => {
                            let lease = &mut user.leases[at];
                            lease.until_ms = lease.until_ms.max(until_ms);
                            (LeaseOutcome::Standing, None)
                        }
                        None if user.leases.len() >= MAX_LEASES => {
                            full = true;
                            (LeaseOutcome::Full, None)
                        }
                        None => {
                            user.leases.push(Lease {
                                restriction: request.restriction,
                                until_ms,
                                asserted: true,
                            });
                            (LeaseOutcome::Standing, None)
                        }
                    }
                }
            };
            results.push(LeaseResult { outcome, detail });
        }
        if full && !user.full {
            record(user, next_seq, now, EventKind::LeasesFull, "");
        }
        user.full = full;
        Some(Reply::Set {
            results,
            standing: statuses(user, now),
        })
    }

    /// Moves time forward: ends leases whose time has come and judges
    /// silence. `logged_in` says whether a user's service is expected to be
    /// running. Returns the users whose service should be started.
    pub fn tick(&mut self, now: Now, logged_in: &dyn Fn(u32) -> bool) -> Vec<u32> {
        self.follow_clock(now);
        let silence = &self.config.silence;
        let grace_ms = secs_to_ms(silence.grace_secs);
        let lockout_after_ms = secs_to_ms(silence.lockout_after_secs).max(grace_ms);
        let restart_every_ms = secs_to_ms(silence.restart_every_secs);
        let Saved {
            users, next_seq, ..
        } = &mut self.saved;
        let mut restart = Vec::new();
        for (&uid, user) in users.iter_mut() {
            let last_heard = *user.live.last_heard_mono.get_or_insert(now.mono_ms);
            if !logged_in(uid) {
                // Nobody is there to run the service, so this isn't silence,
                // and the grace period starts when they log in.
                user.live = Live {
                    last_heard_mono: Some(now.mono_ms),
                    ..Live::default()
                };
            } else if now.mono_ms - last_heard > grace_ms {
                if user.live.silent_since_mono.is_none() {
                    user.live.silent_since_mono = Some(last_heard);
                    record(user, next_seq, now, EventKind::ServiceSilent, "");
                    self.dirty = true;
                }
                let due = user
                    .live
                    .last_restart_mono
                    .is_none_or(|last| now.mono_ms - last >= restart_every_ms);
                if due {
                    user.live.last_restart_mono = Some(now.mono_ms);
                    restart.push(uid);
                }
                if silence.policy == SilencePolicy::Release {
                    for lease in &mut user.leases {
                        lease.asserted = false;
                    }
                }
            }

            let before = user.leases.len();
            user.leases
                .retain(|lease| lease.asserted || now.wall_ms < lease.until_ms);
            self.dirty |= user.leases.len() != before;

            let wait_ms = if user.leases.is_empty() {
                lockout_after_ms
            } else {
                grace_ms
            };
            let locked = silence.policy == SilencePolicy::LockOut
                && user
                    .live
                    .silent_since_mono
                    .is_some_and(|since| now.mono_ms - since > wait_ms);
            if locked && !user.live.silence_locked {
                record(user, next_seq, now, EventKind::SilenceLockout, "");
                self.dirty = true;
            }
            user.live.silence_locked = locked;
        }
        restart
    }

    /// Keeps lease lengths true when the wall clock is set: every end moves
    /// by as much as the clock did, and the jump is recorded.
    fn follow_clock(&mut self, now: Now) {
        let offset = now.wall_ms - now.boot_ms;
        let Some(accepted) = self.clock_offset_ms else {
            self.clock_offset_ms = Some(offset);
            return;
        };
        let jump = offset - accepted;
        if jump.abs() <= CLOCK_JUMP_MS {
            return;
        }
        self.clock_offset_ms = Some(offset);
        for user in self.saved.users.values_mut() {
            for lease in &mut user.leases {
                lease.until_ms = lease.until_ms.saturating_add(jump);
            }
            if user.recover_until_ms != 0 {
                user.recover_until_ms = user.recover_until_ms.saturating_add(jump);
            }
        }
        if let Some(at) = &mut self.saved.uninstall_at_ms {
            *at = at.saturating_add(jump);
        }
        self.record_for_all(
            now,
            EventKind::ClockJump,
            &format!("wall clock moved {} s", jump / 1000),
        );
    }

    fn lock_reason(user: &User, now: Now) -> Option<LockReason> {
        if now.wall_ms < user.recover_until_ms {
            None
        } else if user.state_lost {
            Some(LockReason::StateLost)
        } else if user.full {
            Some(LockReason::Full)
        } else if user.live.silence_locked {
            Some(LockReason::Silence)
        } else {
            None
        }
    }

    /// The network state that follows from what stands now. Call after
    /// [`Book::tick`].
    pub fn plan(&self, now: Now) -> Plan {
        let mut plan = Plan::default();
        for uid in &self.config.users {
            let Some(user) = self.saved.users.get(uid) else {
                continue;
            };
            let mut block = BTreeSet::new();
            let mut lock: Option<BTreeSet<String>> = None;
            let mut kbps: Option<u32> = None;
            for lease in &user.leases {
                match &lease.restriction {
                    Restriction::BlockDomains { domains } => block.extend(domains.iter().cloned()),
                    Restriction::SlowNetwork { kbps: wanted } => {
                        kbps = Some(kbps.map_or(*wanted, |have| have.min(*wanted)));
                    }
                    Restriction::LockOut { allow_domains } => {
                        let allow: BTreeSet<String> = allow_domains.iter().cloned().collect();
                        lock = Some(match lock {
                            None => allow,
                            Some(have) => allowed_by_both(&have, &allow),
                        });
                    }
                }
            }
            if Self::lock_reason(user, now).is_some() {
                lock = Some(BTreeSet::new());
            }
            if let Some(allow) = &mut lock {
                allow.extend(self.config.always_allow.iter().cloned());
            }
            if !block.is_empty() || lock.is_some() {
                block.extend(self.config.doh_hosts.iter().cloned());
            }
            plan.users.push(UserPlan {
                uid: *uid,
                block,
                lock,
                kbps,
            });
        }
        plan
    }

    pub fn status(&self, uid: u32, now: Now) -> Option<Status> {
        let user = self.saved.users.get(&uid)?;
        Some(Status {
            uid,
            leases: statuses(user, now),
            silent_ms: user
                .live
                .silent_since_mono
                .map(|since| ms_between(since, now.mono_ms)),
            locked: Self::lock_reason(user, now),
            events_waiting: u32::try_from(user.events.len()).unwrap_or(u32::MAX),
            uninstall_allowed_in_ms: self.uninstall_allowed_in(now),
        })
    }

    pub fn events(&self, uid: u32) -> Option<Reply> {
        let user = self.saved.users.get(&uid)?;
        Some(Reply::Events {
            events: user.events.iter().cloned().collect(),
            dropped: user.events_dropped,
        })
    }

    pub fn ack(&mut self, uid: u32, through: u64) -> Option<Reply> {
        let user = self.saved.users.get_mut(&uid)?;
        user.events.retain(|event| event.seq > through);
        user.events_dropped = 0;
        self.dirty = true;
        Some(Reply::Acked)
    }

    /// Root's way out of a genuine fault: for `minutes`, the guard's own
    /// lock-outs don't apply to `uid`, and leases that only silence was
    /// holding are released. Leases inside their hold are untouched.
    pub fn recover(&mut self, uid: u32, minutes: u32, now: Now) -> Option<Reply> {
        let Saved {
            users, next_seq, ..
        } = &mut self.saved;
        let user = users.get_mut(&uid)?;
        let minutes = minutes.clamp(1, MAX_RECOVER_MINUTES);
        user.recover_until_ms = now.wall_ms + i64::from(minutes) * 60_000;
        let before = user.leases.len();
        user.leases.retain(|lease| now.wall_ms < lease.until_ms);
        let released = u32::try_from(before - user.leases.len()).unwrap_or(u32::MAX);
        let detail = format!("for {minutes} min; {released} leases released");
        record(user, next_seq, now, EventKind::Recovered, &detail);
        self.dirty = true;
        Some(Reply::Recovered { released })
    }

    /// Starts the uninstall delay, calls it off, or asks whether it is
    /// over. Returns how long is left (`None` if no uninstall is pending);
    /// `Finish` is allowed when that is zero.
    pub fn uninstall(&mut self, step: UninstallStep, now: Now) -> Option<u64> {
        match (step, self.saved.uninstall_at_ms) {
            (UninstallStep::Cancel, Some(_)) => {
                self.saved.uninstall_at_ms = None;
                self.record_for_all(now, EventKind::UninstallCancelled, "");
            }
            (UninstallStep::Request, None) => {
                let delay = secs_to_ms(self.config.uninstall_delay_secs);
                self.saved.uninstall_at_ms = Some(now.wall_ms.saturating_add(delay));
                self.record_for_all(now, EventKind::UninstallRequested, "");
            }
            _ => {}
        }
        self.uninstall_allowed_in(now)
    }

    fn uninstall_allowed_in(&self, now: Now) -> Option<u64> {
        self.saved
            .uninstall_at_ms
            .map(|at| ms_between(now.wall_ms, at))
    }

    /// Records something for every managed user.
    pub fn record_for_all(&mut self, now: Now, kind: EventKind, detail: &str) {
        let Saved {
            users, next_seq, ..
        } = &mut self.saved;
        for user in users.values_mut() {
            record(user, next_seq, now, kind, detail);
        }
        self.dirty = true;
    }

    /// The state to write to disk, if it changed since the last call or
    /// `force` is set (the daemon forces one now and then to keep `alive_ms`
    /// fresh).
    pub fn to_save(&mut self, now: Now, force: bool) -> Option<&Saved> {
        if !self.dirty && !force {
            return None;
        }
        self.dirty = false;
        self.saved.alive_ms = now.wall_ms;
        Some(&self.saved)
    }

    pub fn config(&self) -> &Config {
        &self.config
    }
}

fn record(user: &mut User, next_seq: &mut u64, now: Now, kind: EventKind, detail: &str) {
    if user.events.len() >= MAX_EVENTS {
        user.events.pop_front();
        user.events_dropped += 1;
    }
    user.events.push_back(Event {
        seq: *next_seq,
        at_ms: now.wall_ms,
        kind,
        detail: detail.to_owned(),
    });
    *next_seq += 1;
}

fn statuses(user: &User, now: Now) -> Vec<LeaseStatus> {
    user.leases
        .iter()
        .map(|lease| LeaseStatus {
            restriction: lease.restriction.clone(),
            held_ms: ms_between(now.wall_ms, lease.until_ms),
            asserted: lease.asserted,
        })
        .collect()
}

/// The names two allowlists both allow: each entry of one that the other covers.
fn allowed_by_both(a: &BTreeSet<String>, b: &BTreeSet<String>) -> BTreeSet<String> {
    let covered =
        |name: &String, by: &BTreeSet<String>| by.iter().any(|domain| domain_covers(domain, name));
    a.iter()
        .filter(|name| covered(name, b))
        .chain(b.iter().filter(|name| covered(name, a)))
        .cloned()
        .collect()
}

fn secs_to_ms(secs: u64) -> i64 {
    i64::try_from(secs.saturating_mul(1000)).unwrap_or(i64::MAX)
}

fn ms_between(from: i64, to: i64) -> u64 {
    u64::try_from(to.saturating_sub(from)).unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UID: u32 = 1000;
    const HOUR: u64 = 3_600_000;

    fn at(ms: i64) -> Now {
        Now {
            wall_ms: 1_800_000_000_000 + ms,
            boot_ms: 50_000 + ms,
            mono_ms: 50_000 + ms,
        }
    }

    fn config() -> Config {
        let mut config = Config::for_users(vec![UID, 1001]);
        config.always_allow = vec!["relay.example.net".into()];
        config.doh_hosts = vec!["dns.google".into()];
        config
    }

    fn book() -> Book {
        Book::open(config(), Loaded::Nothing, "boot-a", "digest", at(0))
    }

    fn block(domain: &str, hold_ms: u64) -> LeaseRequest {
        LeaseRequest {
            restriction: Restriction::BlockDomains {
                domains: vec![domain.into()],
            },
            hold_ms,
        }
    }

    fn slow(kbps: u32) -> LeaseRequest {
        LeaseRequest {
            restriction: Restriction::SlowNetwork { kbps },
            hold_ms: 0,
        }
    }

    fn lock(allow: &[&str], hold_ms: u64) -> LeaseRequest {
        LeaseRequest {
            restriction: Restriction::LockOut {
                allow_domains: allow.iter().map(|d| (*d).to_owned()).collect(),
            },
            hold_ms,
        }
    }

    fn plan_of(book: &Book, now: Now) -> UserPlan {
        book.plan(now)
            .users
            .into_iter()
            .find(|user| user.uid == UID)
            .unwrap()
    }

    fn kinds(book: &Book) -> Vec<EventKind> {
        match book.events(UID).unwrap() {
            Reply::Events { events, .. } => events.iter().map(|event| event.kind).collect(),
            other => panic!("{other:?}"),
        }
    }

    fn yes(_: u32) -> bool {
        true
    }

    #[test]
    fn a_lease_blocks_its_domains_and_the_doh_hosts() {
        let mut book = book();
        book.set(UID, vec![block("video.example.com", HOUR)], at(0));
        let plan = plan_of(&book, at(0));
        assert!(plan.block.contains("video.example.com"));
        assert!(plan.block.contains("dns.google"));
        assert_eq!(plan.lock, None);
        // The other user is untouched.
        assert!(book.plan(at(0)).users[1].is_unrestricted());
    }

    #[test]
    fn dropping_a_lease_releases_it_only_after_its_hold() {
        let mut book = book();
        book.set(UID, vec![block("video.example.com", HOUR)], at(0));
        book.set(UID, vec![], at(1000));
        book.tick(at(2000), &yes);
        assert!(plan_of(&book, at(2000)).block.contains("video.example.com"));
        let reply = book.set(UID, vec![], at(3000)).unwrap();
        let Reply::Set { standing, .. } = reply else {
            panic!()
        };
        assert_eq!(standing.len(), 1);
        assert!(!standing[0].asserted);
        assert_eq!(standing[0].held_ms, HOUR - 3000);

        // (Logged out by then, so the silence that follows isn't judged.)
        let later = at(i64::try_from(HOUR).unwrap() + 1);
        book.tick(later, &|_| false);
        assert!(plan_of(&book, later).is_unrestricted());
    }

    #[test]
    fn a_lease_with_no_hold_ends_when_dropped() {
        let mut book = book();
        book.set(UID, vec![slow(64)], at(0));
        assert_eq!(plan_of(&book, at(0)).kbps, Some(64));
        book.set(UID, vec![], at(1000));
        assert!(plan_of(&book, at(1000)).is_unrestricted());
    }

    #[test]
    fn renewing_never_shortens_a_hold() {
        let mut book = book();
        book.set(UID, vec![block("a.example.com", 2 * HOUR)], at(0));
        let reply = book.set(UID, vec![block("a.example.com", 0)], at(1000));
        let Some(Reply::Set { standing, .. }) = reply else {
            panic!()
        };
        assert_eq!(standing[0].held_ms, 2 * HOUR - 1000);
        book.set(UID, vec![block("a.example.com", 3 * HOUR)], at(2000));
        let status = book.status(UID, at(2000)).unwrap();
        assert_eq!(status.leases[0].held_ms, 3 * HOUR);
    }

    #[test]
    fn several_leases_combine_to_the_strictest() {
        let mut book = book();
        book.set(
            UID,
            vec![
                slow(512),
                slow(64),
                lock(&["example.com", "maps.example.org"], 0),
                lock(&["docs.example.com"], 0),
                block("video.example.com", 0),
            ],
            at(0),
        );
        let plan = plan_of(&book, at(0));
        assert_eq!(plan.kbps, Some(64));
        // Only what both lock-outs allow, plus the always-allowed host.
        let allow: Vec<_> = plan.lock.unwrap().into_iter().collect();
        assert_eq!(allow, ["docs.example.com", "relay.example.net"]);
        assert!(plan.block.contains("video.example.com"));
    }

    #[test]
    fn invalid_leases_are_refused_one_by_one() {
        let mut book = book();
        let reply = book.set(UID, vec![block("nodots", 0), slow(64)], at(0));
        let Some(Reply::Set { results, standing }) = reply else {
            panic!()
        };
        assert_eq!(results[0].outcome, LeaseOutcome::Invalid);
        assert_eq!(results[1].outcome, LeaseOutcome::Standing);
        assert_eq!(standing.len(), 1);
    }

    #[test]
    fn an_unmanaged_user_changes_nothing() {
        let mut book = book();
        assert!(book.set(4242, vec![slow(1)], at(0)).is_none());
        assert!(book.status(4242, at(0)).is_none());
        assert!(book.recover(4242, 10, at(0)).is_none());
        assert!(book.plan(at(0)).users.iter().all(UserPlan::is_unrestricted));
    }

    #[test]
    fn more_leases_than_fit_lock_the_network() {
        let mut book = book();
        let many: Vec<_> = (0..=MAX_LEASES)
            .map(|i| block(&format!("d{i}.example.com"), HOUR))
            .collect();
        let Some(Reply::Set { results, .. }) = book.set(UID, many, at(0)) else {
            panic!()
        };
        assert_eq!(results.last().unwrap().outcome, LeaseOutcome::Full);
        let plan = plan_of(&book, at(0));
        assert_eq!(
            plan.lock.unwrap().into_iter().collect::<Vec<_>>(),
            ["relay.example.net"]
        );
        assert_eq!(
            book.status(UID, at(0)).unwrap().locked,
            Some(LockReason::Full)
        );
        assert!(kinds(&book).contains(&EventKind::LeasesFull));
        // A set that fits lifts the lock; the held leases still stand.
        book.set(UID, vec![], at(1000));
        assert_eq!(plan_of(&book, at(1000)).lock, None);
        assert_eq!(book.status(UID, at(1000)).unwrap().leases.len(), MAX_LEASES);
    }

    #[test]
    fn silence_keeps_leases_and_locks_the_network_then_lifts_on_return() {
        let mut book = book();
        book.set(UID, vec![block("video.example.com", 0)], at(0));
        assert!(book.tick(at(40_000), &yes).is_empty());
        assert_eq!(plan_of(&book, at(40_000)).lock, None);

        // Past the grace period: silent, restart asked for, and because a
        // lease stands the network is cut down at once.
        assert_eq!(book.tick(at(46_000), &yes), vec![UID]);
        let plan = plan_of(&book, at(46_000));
        assert!(plan.block.contains("video.example.com"));
        assert!(plan.lock.is_some());
        let status = book.status(UID, at(46_000)).unwrap();
        assert_eq!(status.locked, Some(LockReason::Silence));
        assert_eq!(status.silent_ms, Some(46_000));
        // Restarts are spaced out.
        assert!(book.tick(at(50_000), &yes).is_empty());
        assert_eq!(book.tick(at(77_000), &yes), vec![UID]);

        book.set(UID, vec![block("video.example.com", 0)], at(80_000));
        book.tick(at(80_500), &yes);
        let plan = plan_of(&book, at(80_500));
        assert_eq!(plan.lock, None);
        assert!(plan.block.contains("video.example.com"));
        assert_eq!(
            kinds(&book),
            [
                EventKind::ServiceSilent,
                EventKind::SilenceLockout,
                EventKind::ServiceReturned
            ]
        );
    }

    #[test]
    fn silence_with_nothing_standing_locks_later() {
        let mut book = book();
        book.set(UID, vec![], at(0));
        book.tick(at(60_000), &yes);
        assert_eq!(plan_of(&book, at(60_000)).lock, None);
        book.tick(at(181_000), &yes);
        assert!(plan_of(&book, at(181_000)).lock.is_some());
    }

    #[test]
    fn a_logged_out_user_is_not_silent() {
        let mut book = book();
        book.set(UID, vec![block("video.example.com", 0)], at(0));
        let out = |_: u32| false;
        assert!(book.tick(at(600_000), &out).is_empty());
        let plan = plan_of(&book, at(600_000));
        assert_eq!(plan.lock, None);
        // What the service last asked for still stands.
        assert!(plan.block.contains("video.example.com"));
        // After logging in, the grace period starts afresh.
        assert!(book.tick(at(630_000), &yes).is_empty());
        assert_eq!(book.tick(at(646_000), &yes), vec![UID, 1001]);
    }

    #[test]
    fn the_hold_and_release_policies() {
        let mut config = config();
        config.silence.policy = SilencePolicy::Hold;
        let mut book = Book::open(config, Loaded::Nothing, "b", "d", at(0));
        book.set(UID, vec![slow(64)], at(0));
        book.tick(at(500_000), &yes);
        let plan = plan_of(&book, at(500_000));
        assert_eq!((plan.kbps, plan.lock), (Some(64), None));

        let mut config = self::config();
        config.silence.policy = SilencePolicy::Release;
        let mut book = Book::open(config, Loaded::Nothing, "b", "d", at(0));
        book.set(UID, vec![slow(64), block("a.example.com", HOUR)], at(0));
        book.tick(at(46_000), &yes);
        let plan = plan_of(&book, at(46_000));
        // The lease past its hold went; the held one stays.
        assert_eq!(plan.kbps, None);
        assert!(plan.block.contains("a.example.com"));
    }

    #[test]
    fn recover_suspends_the_lock_and_spares_held_leases() {
        let mut book = book();
        book.set(UID, vec![slow(64), block("a.example.com", HOUR)], at(0));
        book.tick(at(46_000), &yes);
        assert!(plan_of(&book, at(46_000)).lock.is_some());
        assert_eq!(
            book.recover(UID, 30, at(47_000)),
            Some(Reply::Recovered { released: 1 })
        );
        book.tick(at(48_000), &yes);
        let plan = plan_of(&book, at(48_000));
        assert_eq!((plan.kbps, plan.lock.clone()), (None, None));
        assert!(plan.block.contains("a.example.com"));
        // Still silent when the half hour is up: locked again.
        let later = at(47_000 + 30 * 60_000);
        book.tick(later, &yes);
        assert!(plan_of(&book, later).lock.is_some());
        assert!(kinds(&book).contains(&EventKind::Recovered));
    }

    #[test]
    fn setting_the_clock_forward_does_not_shorten_a_lease() {
        let mut book = book();
        book.set(UID, vec![block("a.example.com", HOUR)], at(0));
        book.tick(at(1000), &yes);
        // Ten seconds pass, and the wall clock is put two hours ahead.
        let mut jumped = at(11_000);
        jumped.wall_ms += 2 * i64::try_from(HOUR).unwrap();
        book.set(UID, vec![], jumped);
        book.tick(jumped, &yes);
        assert!(plan_of(&book, jumped).block.contains("a.example.com"));
        assert_eq!(
            book.status(UID, jumped).unwrap().leases[0].held_ms,
            HOUR - 11_000
        );
        assert!(kinds(&book).contains(&EventKind::ClockJump));
    }

    #[test]
    fn leases_and_records_survive_a_restart() {
        let mut book = book();
        book.set(UID, vec![block("a.example.com", HOUR), slow(64)], at(0));
        book.tick(at(1000), &yes);
        let json = serde_json::to_string(book.to_save(at(1000), false).unwrap()).unwrap();
        assert!(book.to_save(at(1000), false).is_none());

        let saved: Saved = serde_json::from_str(&json).unwrap();
        let mut again = Book::open(config(), Loaded::Saved(saved), "boot-a", "digest", at(9000));
        again.tick(at(9000), &yes);
        let plan = plan_of(&again, at(9000));
        assert!(plan.block.contains("a.example.com"));
        assert_eq!(plan.kbps, Some(64));
        // Same boot: the restart is recorded. After a reboot it wouldn't be.
        assert_eq!(kinds(&again), [EventKind::GuardRestarted]);

        let saved: Saved = serde_json::from_str(&json).unwrap();
        let rebooted = Book::open(config(), Loaded::Saved(saved), "boot-b", "other", at(9000));
        assert_eq!(kinds(&rebooted), [EventKind::ConfigChanged]);
    }

    #[test]
    fn unreadable_state_locks_until_the_service_speaks() {
        let mut book = Book::open(
            config(),
            Loaded::Unreadable("bad json".into()),
            "b",
            "d",
            at(0),
        );
        book.tick(at(0), &yes);
        assert_eq!(
            book.status(UID, at(0)).unwrap().locked,
            Some(LockReason::StateLost)
        );
        assert!(plan_of(&book, at(0)).lock.is_some());
        book.set(UID, vec![], at(1000));
        assert!(plan_of(&book, at(1000)).is_unrestricted());
        assert_eq!(kinds(&book), [EventKind::StateLost]);
    }

    #[test]
    fn records_are_bounded_and_acknowledged() {
        let mut book = book();
        for i in 0..(MAX_EVENTS + 5) {
            book.record_for_all(at(0), EventKind::RulesetChanged, &i.to_string());
        }
        let Some(Reply::Events { events, dropped }) = book.events(UID) else {
            panic!()
        };
        assert_eq!((events.len(), dropped), (MAX_EVENTS, 5));
        let through = events[9].seq;
        book.ack(UID, through);
        let Some(Reply::Events { events, dropped }) = book.events(UID) else {
            panic!()
        };
        assert_eq!((events.len(), dropped), (MAX_EVENTS - 10, 0));
    }

    #[test]
    fn uninstall_waits_out_its_delay() {
        let mut book = book();
        let day = 24 * HOUR;
        // Finishing before asking does nothing.
        assert_eq!(book.uninstall(UninstallStep::Finish, at(0)), None);
        assert_eq!(book.uninstall(UninstallStep::Request, at(0)), Some(day));
        // Asking again doesn't restart or shorten the wait.
        assert_eq!(
            book.uninstall(UninstallStep::Request, at(1000)),
            Some(day - 1000)
        );
        assert_eq!(
            book.uninstall(UninstallStep::Finish, at(2000)),
            Some(day - 2000)
        );
        let later = at(i64::try_from(day).unwrap());
        assert_eq!(book.uninstall(UninstallStep::Finish, later), Some(0));
        assert_eq!(book.uninstall(UninstallStep::Cancel, later), None);
        assert_eq!(
            kinds(&book),
            [EventKind::UninstallRequested, EventKind::UninstallCancelled]
        );
    }
}
