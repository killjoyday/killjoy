//! The messages `killjoyd` and the guard exchange over the guard's Unix socket.
//!
//! One JSON object per line in each direction, at most [`MAX_MESSAGE_BYTES`]
//! long. Every type refuses unknown fields and every list has a limit, so the
//! root side never holds more than a small, fixed amount per client.

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
/// Longest request or response line, including the newline.
pub const MAX_MESSAGE_BYTES: usize = 64 * 1024;
/// Most leases one user can have standing.
pub const MAX_LEASES: usize = 64;
pub const MAX_DOMAINS_PER_LEASE: usize = 256;
/// Longest hold a lease can ask for: 400 days.
pub const MAX_HOLD_MS: u64 = 400 * 24 * 3600 * 1000;
pub const MAX_KBPS: u32 = 10_000_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub v: u32,
    pub op: Op,
}

impl Request {
    pub fn new(op: Op) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            op,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Op {
    /// Everything that should be restricted for the calling user right now.
    /// Also the heartbeat: the guard counts the user's service as silent when
    /// no `set` has arrived for the configured grace period.
    Set { leases: Vec<LeaseRequest> },
    /// What stands for the calling user and why. Changes nothing.
    Status,
    /// Records the guard is holding for the calling user, oldest first.
    Events,
    /// Drops records up to and including `through`, once they are published.
    Ack { through: u64 },
    /// Root only. Suspends the silence lock-out for `uid` for `minutes` and
    /// releases its leases that only silence is holding. Recorded.
    Recover { uid: u32, minutes: u32 },
    /// Root only. See [`UninstallStep`].
    Uninstall { step: UninstallStep },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UninstallStep {
    /// Starts the delay if none is running, and reports what is left of it.
    Request,
    /// Calls a pending uninstall off.
    Cancel,
    /// Once the delay is over: the guard removes its firewall table and its
    /// state and exits for good. Before that, it only reports what is left.
    Finish,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseRequest {
    /// A lease is its restriction: asking again for the same restriction
    /// renews it, and anything else is a different lease.
    pub restriction: Restriction,
    /// How long from now the guard must keep this lease whatever the client
    /// says later. Zero means "only while I keep asking".
    pub hold_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Restriction {
    /// No traffic to these domains or their subdomains.
    BlockDomains { domains: Vec<String> },
    /// At most `kbps` kilobits per second in each direction.
    SlowNetwork { kbps: u32 },
    /// No traffic except to these domains and their subdomains.
    LockOut { allow_domains: Vec<String> },
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Invalid {
    #[error("hold is longer than 400 days")]
    Hold,
    #[error("not a domain name: {0:?}")]
    Domain(String),
    #[error("too many domains in one lease")]
    TooManyDomains,
    #[error("a domain block needs at least one domain")]
    NoDomains,
    #[error("kbps must be between 1 and {MAX_KBPS}")]
    Kbps,
}

impl LeaseRequest {
    /// Checks the lease and puts its domain lists in a canonical form, so two
    /// leases that mean the same thing compare equal.
    pub fn normalised(mut self) -> Result<Self, Invalid> {
        if self.hold_ms > MAX_HOLD_MS {
            return Err(Invalid::Hold);
        }
        match &mut self.restriction {
            Restriction::BlockDomains { domains } => {
                normalise_domains(domains)?;
                if domains.is_empty() {
                    return Err(Invalid::NoDomains);
                }
            }
            Restriction::LockOut { allow_domains } => normalise_domains(allow_domains)?,
            Restriction::SlowNetwork { kbps } => {
                if *kbps == 0 || *kbps > MAX_KBPS {
                    return Err(Invalid::Kbps);
                }
            }
        }
        Ok(self)
    }
}

fn normalise_domains(domains: &mut Vec<String>) -> Result<(), Invalid> {
    if domains.len() > MAX_DOMAINS_PER_LEASE {
        return Err(Invalid::TooManyDomains);
    }
    for domain in domains.iter_mut() {
        *domain = normalise_domain(domain).ok_or_else(|| Invalid::Domain(domain.clone()))?;
    }
    domains.sort();
    domains.dedup();
    Ok(())
}

/// Lower case, no trailing dot, at least two labels of letters, digits,
/// hyphens and underscores. Anything else is refused rather than guessed at.
pub fn normalise_domain(domain: &str) -> Option<String> {
    let domain = domain.strip_suffix('.').unwrap_or(domain);
    if domain.is_empty() || domain.len() > 253 {
        return None;
    }
    let mut labels = 0;
    for label in domain.split('.') {
        let ok = !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return None;
        }
        labels += 1;
    }
    (labels >= 2).then(|| domain.to_ascii_lowercase())
}

/// True if `name` is `domain` or one of its subdomains. Both are normalised.
pub fn domain_covers(domain: &str, name: &str) -> bool {
    name == domain
        || name
            .strip_suffix(domain)
            .is_some_and(|rest| rest.ends_with('.'))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Response {
    pub v: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply: Option<Reply>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<Refusal>,
}

impl Response {
    pub fn ok(reply: Reply) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            reply: Some(reply),
            error: None,
        }
    }

    pub fn refuse(code: RefusalCode, message: impl Into<String>) -> Self {
        Self {
            v: PROTOCOL_VERSION,
            reply: None,
            error: Some(Refusal {
                code,
                message: message.into(),
            }),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Refusal {
    pub code: RefusalCode,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefusalCode {
    /// The line wasn't a request this version understands.
    BadRequest,
    /// The request is longer than [`MAX_MESSAGE_BYTES`].
    TooLarge,
    /// The request's `v` isn't [`PROTOCOL_VERSION`].
    Version,
    /// The caller's uid isn't one the guard manages, or the operation is for root.
    Forbidden,
    /// The guard couldn't carry the request out.
    Internal,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Set {
        /// One entry per requested lease, in the order sent.
        results: Vec<LeaseResult>,
        /// Everything standing after this request, including leases the
        /// client no longer asks for that are still being held.
        standing: Vec<LeaseStatus>,
    },
    Status(Status),
    Events {
        events: Vec<Event>,
        /// Records lost because the client didn't collect them in time.
        dropped: u64,
    },
    Acked,
    Recovered {
        released: u32,
    },
    Uninstall {
        /// `None` when no uninstall is pending.
        allowed_in_ms: Option<u64>,
        /// The guard has taken itself down and is about to exit.
        finished: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseResult {
    pub outcome: LeaseOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeaseOutcome {
    /// New or renewed.
    Standing,
    /// The lease didn't pass validation.
    Invalid,
    /// The user already has [`MAX_LEASES`] leases. The guard cuts the user's
    /// network down to the always-allowed hosts until a `set` fits.
    Full,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LeaseStatus {
    pub restriction: Restriction,
    /// How much longer the guard holds it whatever the client says.
    pub held_ms: u64,
    /// Whether the latest `set` still asked for it.
    pub asserted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub uid: u32,
    pub leases: Vec<LeaseStatus>,
    /// How long the user's service has been silent, if it counts as silent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub silent_ms: Option<u64>,
    /// Why the network is cut down to the always-allowed hosts, if it is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub locked: Option<LockReason>,
    pub events_waiting: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uninstall_allowed_in_ms: Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockReason {
    /// The user's service has been silent for too long.
    Silence,
    /// The guard's saved state was unreadable and no `set` has arrived since.
    StateLost,
    /// The last `set` had leases the guard had no room for.
    Full,
}

/// Something the guard saw that a partner should be able to see too. The
/// user's service publishes each as a `core/receipt` of kind `tamper`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub seq: u64,
    /// The guard's wall clock, in milliseconds since the Unix epoch.
    pub at_ms: i64,
    pub kind: EventKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// No `set` for the grace period while the user was logged in.
    ServiceSilent,
    /// The first `set` after a silence. The detail says how long it lasted.
    ServiceReturned,
    /// Silence went on long enough that the network was cut down.
    SilenceLockout,
    /// The guard was stopped and started again without a reboot.
    GuardRestarted,
    /// The guard's firewall table was missing or altered and was put back.
    RulesetChanged,
    /// The wall clock jumped. Lease ends were moved by the same amount.
    ClockJump,
    /// The saved state couldn't be read, so the leases in it are lost.
    StateLost,
    /// The guard's configuration differs from the last run.
    ConfigChanged,
    /// Root used `killjoy-guard recover`.
    Recovered,
    UninstallRequested,
    UninstallCancelled,
    /// A `set` asked for more leases than fit.
    LeasesFull,
}

impl EventKind {
    pub fn name(self) -> &'static str {
        match self {
            Self::ServiceSilent => "service_silent",
            Self::ServiceReturned => "service_returned",
            Self::SilenceLockout => "silence_lockout",
            Self::GuardRestarted => "guard_restarted",
            Self::RulesetChanged => "ruleset_changed",
            Self::ClockJump => "clock_jump",
            Self::StateLost => "state_lost",
            Self::ConfigChanged => "config_changed",
            Self::Recovered => "recovered",
            Self::UninstallRequested => "uninstall_requested",
            Self::UninstallCancelled => "uninstall_cancelled",
            Self::LeasesFull => "leases_full",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(domains: &[&str]) -> LeaseRequest {
        LeaseRequest {
            restriction: Restriction::BlockDomains {
                domains: domains.iter().map(|d| (*d).to_owned()).collect(),
            },
            hold_ms: 0,
        }
    }

    #[test]
    fn domains_are_put_in_canonical_form() {
        let lease = block(&["YouTube.com.", "a.example.org", "youtube.com"])
            .normalised()
            .unwrap();
        assert_eq!(
            lease.restriction,
            Restriction::BlockDomains {
                domains: vec!["a.example.org".into(), "youtube.com".into()]
            }
        );
    }

    #[test]
    fn bad_leases_are_refused() {
        for domain in [
            "com",
            "",
            "a..b",
            "exa mple.com",
            "a.b;drop",
            "*.example.com",
        ] {
            assert!(
                matches!(block(&[domain]).normalised(), Err(Invalid::Domain(_))),
                "{domain}"
            );
        }
        assert_eq!(block(&[]).normalised(), Err(Invalid::NoDomains));
        let many: Vec<String> = (0..=MAX_DOMAINS_PER_LEASE)
            .map(|i| format!("d{i}.example.com"))
            .collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert_eq!(block(&many).normalised(), Err(Invalid::TooManyDomains));

        let mut lease = block(&["example.com"]);
        lease.hold_ms = MAX_HOLD_MS + 1;
        assert_eq!(lease.clone().normalised(), Err(Invalid::Hold));
        lease.hold_ms = 0;
        lease.restriction = Restriction::SlowNetwork { kbps: 0 };
        assert_eq!(lease.normalised(), Err(Invalid::Kbps));
    }

    #[test]
    fn a_domain_covers_itself_and_its_subdomains_only() {
        assert!(domain_covers("example.com", "example.com"));
        assert!(domain_covers("example.com", "a.b.example.com"));
        assert!(!domain_covers("example.com", "notexample.com"));
        assert!(!domain_covers("a.example.com", "example.com"));
    }

    #[test]
    fn unknown_fields_and_operations_are_refused() {
        assert!(serde_json::from_str::<Request>(r#"{"v":1,"op":"status"}"#).is_ok());
        assert!(serde_json::from_str::<Request>(r#"{"v":1,"op":"status","x":1}"#).is_err());
        assert!(serde_json::from_str::<Request>(r#"{"v":1,"op":"release"}"#).is_err());
        assert!(serde_json::from_str::<Request>(
            r#"{"v":1,"op":{"set":{"leases":[{"restriction":{"slow_network":{"kbps":64,"x":1}},"hold_ms":0}]}}}"#
        )
        .is_err());
    }
}
