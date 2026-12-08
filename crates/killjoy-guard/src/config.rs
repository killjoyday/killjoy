//! The guard's configuration: a small JSON file only root can write.

use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::proto::normalise_domain;

pub const DEFAULT_CONFIG_PATH: &str = "/etc/killjoy-guard/config.json";
/// Most users one guard manages. Each needs one bit of the connection mark.
pub const MAX_USERS: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// The uids whose network the guard may restrict, and the only uids
    /// (besides root) it listens to.
    pub users: Vec<u32>,
    /// Hosts that stay reachable in every lock-out, so the user's service can
    /// still sync. Normally just the relay.
    #[serde(default)]
    pub always_allow: Vec<String>,
    #[serde(default)]
    pub silence: Silence,
    /// Run when a logged-in user's service is silent, at most every
    /// `silence.restart_every_secs`. `{uid}` is replaced in each argument.
    #[serde(default = "default_restart_command")]
    pub restart_command: Vec<String>,
    /// A path that exists while the user is logged in (or lingering), which is
    /// when their service should be running. `{uid}` is replaced. The default
    /// is logind's record of the user.
    #[serde(default = "default_session_path")]
    pub session_path: String,
    /// Resolvers the DNS worker forwards to. Empty means the `nameserver`
    /// lines of `/etc/resolv.conf`.
    #[serde(default)]
    pub upstream_dns: Vec<SocketAddr>,
    /// The first loopback port the DNS worker listens on; each managed user
    /// gets the next one.
    #[serde(default = "default_dns_port")]
    pub dns_port: u16,
    /// The account the DNS worker runs as.
    #[serde(default = "default_worker_id")]
    pub worker_uid: u32,
    #[serde(default = "default_worker_id")]
    pub worker_gid: u32,
    /// Well-known public DNS-over-HTTPS and DNS-over-TLS resolvers, refused
    /// on ports 443 and 853 while a user's DNS is being filtered.
    #[serde(default = "default_doh_addresses")]
    pub doh_addresses: Vec<IpAddr>,
    /// Their host names, blocked like any leased domain while filtering.
    #[serde(default = "default_doh_hosts")]
    pub doh_hosts: Vec<String>,
    /// Whether a domain block also refuses the addresses the domain resolves
    /// to. On, a block cuts connections that are already open and holds
    /// against other resolvers, but also hits unrelated sites served from the
    /// same addresses. Off, a block is the resolver's "no such name" only.
    #[serde(default = "default_true")]
    pub block_by_address: bool,
    /// How long after `killjoy-guard uninstall` the guard agrees to be removed.
    #[serde(default = "default_uninstall_delay")]
    pub uninstall_delay_secs: u64,
    #[serde(default = "default_state_dir")]
    pub state_dir: PathBuf,
    #[serde(default = "default_socket")]
    pub socket: PathBuf,
    #[serde(default = "default_nft")]
    pub nft: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Silence {
    /// How long without a `set` before a logged-in user's service counts as silent.
    pub grace_secs: u64,
    pub policy: SilencePolicy,
    /// With the `lock_out` policy and no lease standing, how long silence may
    /// last before the network is cut down. With a lease standing it is cut
    /// down as soon as the service counts as silent.
    pub lockout_after_secs: u64,
    pub restart_every_secs: u64,
}

impl Default for Silence {
    fn default() -> Self {
        Self {
            grace_secs: 45,
            policy: SilencePolicy::LockOut,
            lockout_after_secs: 180,
            restart_every_secs: 30,
        }
    }
}

/// What silence from a logged-in user's service means for that user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SilencePolicy {
    /// Leases the service was still asking for stand until it comes back, and
    /// the network is cut down to the always-allowed hosts.
    LockOut,
    /// Leases the service was still asking for stand until it comes back.
    Hold,
    /// Leases past their hold end with the grace period. Not fail-closed:
    /// for machines where being stuck matters more than being strict.
    Release,
}

fn default_restart_command() -> Vec<String> {
    [
        "/usr/bin/systemctl",
        "--user",
        "--machine={uid}@.host",
        "start",
        "killjoyd.service",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn default_session_path() -> String {
    "/run/systemd/users/{uid}".to_owned()
}

fn default_dns_port() -> u16 {
    5370
}

fn default_worker_id() -> u32 {
    65534
}

fn default_true() -> bool {
    true
}

fn default_uninstall_delay() -> u64 {
    24 * 3600
}

fn default_state_dir() -> PathBuf {
    "/var/lib/killjoy-guard".into()
}

fn default_socket() -> PathBuf {
    "/run/killjoy-guard/guard.sock".into()
}

fn default_nft() -> PathBuf {
    "/usr/bin/nft".into()
}

fn default_doh_hosts() -> Vec<String> {
    [
        "dns.google",
        "cloudflare-dns.com",
        "mozilla.cloudflare-dns.com",
        "chrome.cloudflare-dns.com",
        "one.one.one.one",
        "dns.quad9.net",
        "doh.opendns.com",
        "dns.adguard-dns.com",
        "dns.nextdns.io",
        "doh.cleanbrowsing.org",
        "dns.mullvad.net",
    ]
    .map(str::to_owned)
    .to_vec()
}

fn default_doh_addresses() -> Vec<IpAddr> {
    [
        "8.8.8.8",
        "8.8.4.4",
        "1.1.1.1",
        "1.0.0.1",
        "9.9.9.9",
        "149.112.112.112",
        "208.67.222.222",
        "208.67.220.220",
        "94.140.14.14",
        "94.140.15.15",
        "2001:4860:4860::8888",
        "2001:4860:4860::8844",
        "2606:4700:4700::1111",
        "2606:4700:4700::1001",
        "2620:fe::fe",
        "2620:fe::9",
    ]
    .iter()
    .filter_map(|address| address.parse().ok())
    .collect()
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("reading {0}: {1}")]
    Read(PathBuf, std::io::Error),
    #[error("{0} is not a valid configuration: {1}")]
    Parse(PathBuf, serde_json::Error),
    #[error("configuration: {0}")]
    Invalid(String),
}

impl Config {
    /// A configuration with every default, managing `users`.
    pub fn for_users(users: Vec<u32>) -> Self {
        Self {
            users,
            always_allow: Vec::new(),
            silence: Silence::default(),
            restart_command: default_restart_command(),
            session_path: default_session_path(),
            upstream_dns: Vec::new(),
            dns_port: default_dns_port(),
            worker_uid: default_worker_id(),
            worker_gid: default_worker_id(),
            doh_addresses: default_doh_addresses(),
            doh_hosts: default_doh_hosts(),
            block_by_address: true,
            uninstall_delay_secs: default_uninstall_delay(),
            state_dir: default_state_dir(),
            socket: default_socket(),
            nft: default_nft(),
        }
    }

    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path)
            .map_err(|error| ConfigError::Read(path.to_owned(), error))?;
        let config: Config = serde_json::from_str(&text)
            .map_err(|error| ConfigError::Parse(path.to_owned(), error))?;
        config.checked()
    }

    /// Normalises host names and refuses a configuration the guard can't run.
    pub fn checked(mut self) -> Result<Self, ConfigError> {
        let invalid = |message: String| Err(ConfigError::Invalid(message));
        if self.users.is_empty() || self.users.len() > MAX_USERS {
            return invalid(format!("users must list 1 to {MAX_USERS} uids"));
        }
        let mut seen = self.users.clone();
        seen.sort_unstable();
        seen.dedup();
        if seen.len() != self.users.len() || self.users.contains(&0) {
            return invalid("users must be distinct and can't include root".into());
        }
        for list in [&mut self.always_allow, &mut self.doh_hosts] {
            for host in list.iter_mut() {
                match normalise_domain(host) {
                    Some(normal) => *host = normal,
                    None => return invalid(format!("not a host name: {host:?}")),
                }
            }
        }
        if self.dns_port < 1024 || usize::from(self.dns_port) + self.users.len() > 65535 {
            return invalid("dns_port must leave room above 1024".into());
        }
        if self.worker_uid == 0 || self.users.contains(&self.worker_uid) {
            return invalid("worker_uid must be an account of its own".into());
        }
        Ok(self)
    }

    /// The loopback port the DNS worker serves `uid` on.
    pub fn dns_port_of(&self, uid: u32) -> Option<u16> {
        let index = self.users.iter().position(|user| *user == uid)?;
        Some(self.dns_port + u16::try_from(index).ok()?)
    }

    pub fn session_path_of(&self, uid: u32) -> PathBuf {
        self.session_path.replace("{uid}", &uid.to_string()).into()
    }

    pub fn state_file(&self) -> PathBuf {
        self.state_dir.join("state.json")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_minimal_file_gets_the_defaults() {
        let config: Config = serde_json::from_str(r#"{"users":[1000]}"#).unwrap();
        let config = config.checked().unwrap();
        assert_eq!(config, Config::for_users(vec![1000]));
        assert_eq!(config.dns_port_of(1000), Some(5370));
        assert_eq!(config.dns_port_of(1001), None);
        assert_eq!(
            config.session_path_of(1000),
            PathBuf::from("/run/systemd/users/1000")
        );
        assert!(config.doh_addresses.len() >= 16);
    }

    #[test]
    fn unusable_configurations_are_refused() {
        assert!(Config::for_users(vec![]).checked().is_err());
        assert!(Config::for_users(vec![0]).checked().is_err());
        assert!(Config::for_users(vec![1000, 1000]).checked().is_err());
        assert!(Config::for_users((1..=9).collect()).checked().is_err());
        assert!(Config::for_users(vec![65534]).checked().is_err());
        let mut config = Config::for_users(vec![1000]);
        config.always_allow = vec!["not a host".into()];
        assert!(config.checked().is_err());
        assert!(serde_json::from_str::<Config>(r#"{"users":[1000],"extra":1}"#).is_err());
    }
}
