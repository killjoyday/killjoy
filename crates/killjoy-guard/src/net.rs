//! Turning a [`Plan`] into firewall state.
//!
//! Everything lives in one nftables table, `inet killjoy_guard`, which is
//! replaced whole in a single transaction whenever the plan changes. Rules
//! match the socket's owning uid, so other users and system services never
//! enter them. Nothing from a client reaches `nft` except uids, ports and
//! addresses, each formatted from a parsed number.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};

use crate::config::Config;
use crate::lease::{Plan, UserPlan};

pub const TABLE: &str = "killjoy_guard";
/// Addresses learned from DNS stay in a set at least this long, so a short
/// answer lifetime can't open a gap between refreshes.
pub const MIN_ADDRESS_SECS: u32 = 300;
pub const MAX_ADDRESS_SECS: u32 = 3600;
const SET_SIZE: u32 = 16384;

/// Which of a user's address sets an address belongs in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum SetKind {
    Block,
    Allow,
}

/// An address the DNS worker saw a leased domain resolve to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Learned {
    pub uid: u32,
    pub kind: SetKind,
    pub address: IpAddr,
    pub ttl_secs: u32,
}

#[derive(Debug, thiserror::Error)]
pub enum NetError {
    #[error("running {0}: {1}")]
    Spawn(PathBuf, std::io::Error),
    #[error("nft refused the ruleset: {0}")]
    Refused(String),
    #[error("nft output wasn't understood")]
    Output,
}

pub trait Backend: Send {
    /// Replaces the guard's table with the one `plan` describes.
    fn apply(&mut self, plan: &Plan) -> Result<(), NetError>;
    /// Adds learned addresses to the sets of the plan last applied.
    fn learn(&mut self, plan: &Plan, addresses: &[Learned]) -> Result<(), NetError>;
    /// Whether the kernel still holds the table `plan` describes.
    fn intact(&mut self, plan: &Plan) -> Result<bool, NetError>;
    /// Removes the table. Only an uninstall does this.
    fn clear(&mut self) -> Result<(), NetError>;
}

/// The ruleset for a plan and, per chain, how many rules it has, which is
/// what [`Backend::intact`] compares against.
pub struct Ruleset {
    pub script: String,
    pub rules: BTreeMap<String, usize>,
}

struct Writer {
    script: String,
    rules: BTreeMap<String, usize>,
    chain: String,
}

impl Writer {
    fn line(&mut self, text: &str) {
        self.script.push_str(text);
        self.script.push('\n');
    }

    fn chain(&mut self, name: &str, header: &str) {
        self.chain = name.to_owned();
        self.rules.insert(name.to_owned(), 0);
        let _ = writeln!(self.script, "  chain {name} {{{header}");
    }

    fn rule(&mut self, text: &str) {
        if let Some(count) = self.rules.get_mut(&self.chain) {
            *count += 1;
        }
        let _ = writeln!(self.script, "    {text}");
    }

    fn end(&mut self) {
        self.line("  }");
    }
}

/// The connection-mark bit that tags a slowed user's connections, so their
/// incoming packets can be matched too.
fn mark_bit(index: usize) -> u32 {
    0x0100_0000 << index
}

/// Bytes per second and bucket size for a limit of `kbps` kilobits per second.
fn rate(kbps: u32) -> (u64, u64) {
    let bytes = (u64::from(kbps) * 1000 / 8).max(1);
    // A bucket of one second's traffic lets a connection start, and is never
    // smaller than a few full-sized packets.
    (bytes, bytes.max(16 * 1024))
}

pub fn render(plan: &Plan, config: &Config) -> Ruleset {
    let mut w = Writer {
        script: String::new(),
        rules: BTreeMap::new(),
        chain: String::new(),
    };
    // Creating the table before deleting it makes the delete succeed whether
    // or not the table existed; all three steps are one transaction.
    w.line(&format!("add table inet {TABLE}"));
    w.line(&format!("delete table inet {TABLE}"));
    w.line(&format!("table inet {TABLE} {{"));

    let restricted: Vec<(usize, &UserPlan, u16)> = plan
        .users
        .iter()
        .filter(|user| !user.is_unrestricted())
        .filter_map(|user| {
            let index = config.users.iter().position(|uid| *uid == user.uid)?;
            Some((index, user, config.dns_port_of(user.uid)?))
        })
        .collect();

    for (family, name) in [("ipv4_addr", "doh4"), ("ipv6_addr", "doh6")] {
        let addresses: Vec<String> = config
            .doh_addresses
            .iter()
            .filter(|address| address.is_ipv4() == (name == "doh4"))
            .map(IpAddr::to_string)
            .collect();
        w.line(&format!("  set {name} {{ type {family};"));
        if !addresses.is_empty() {
            w.line(&format!("    elements = {{ {} }}", addresses.join(", ")));
        }
        w.line("  }");
    }
    for (_, user, _) in &restricted {
        if user.filters_dns() {
            for (kind, family) in [
                ("block4", "ipv4_addr"),
                ("block6", "ipv6_addr"),
                ("allow4", "ipv4_addr"),
                ("allow6", "ipv6_addr"),
            ] {
                w.line(&format!(
                    "  set u{}_{kind} {{ type {family}; flags timeout; size {SET_SIZE}; }}",
                    user.uid
                ));
            }
        }
    }

    w.chain("refuse", "");
    w.rule("meta l4proto tcp reject with tcp reset");
    w.rule("reject");
    w.end();

    w.chain("dns", " type nat hook output priority -100; policy accept;");
    for (_, user, port) in &restricted {
        if user.filters_dns() {
            w.rule(&format!(
                "meta skuid {} meta l4proto {{ tcp, udp }} th dport 53 redirect to :{port}",
                user.uid
            ));
        }
    }
    w.end();

    w.chain("out", " type filter hook output priority 0; policy accept;");
    for (_, user, _) in &restricted {
        w.rule(&format!("meta skuid {0} jump u{0}_out", user.uid));
    }
    w.end();

    w.chain("in", " type filter hook input priority 0; policy accept;");
    for (index, user, _) in &restricted {
        if let Some(kbps) = user.kbps {
            let (bytes, burst) = rate(kbps);
            let bit = mark_bit(*index);
            w.rule(&format!(
                "iifname != \"lo\" ct mark and {bit:#x} == {bit:#x} limit rate over {bytes} bytes/second burst {burst} bytes drop"
            ));
        }
    }
    w.end();

    for (index, user, _) in &restricted {
        let uid = user.uid;
        w.chain(&format!("u{uid}_out"), "");
        // Traffic to this machine's own addresses stays open: local
        // services, and the DNS just redirected to the resolver. Matching on
        // the destination, not the interface, because a redirected packet
        // still carries the interface it was first routed to.
        w.rule("fib daddr type local accept");
        if user.filters_dns() {
            // DNS over TLS anywhere, DNS over HTTPS to the well-known resolvers.
            w.rule("meta l4proto { tcp, udp } th dport 853 goto refuse");
            w.rule("ip daddr @doh4 meta l4proto { tcp, udp } th dport 443 goto refuse");
            w.rule("ip6 daddr @doh6 meta l4proto { tcp, udp } th dport 443 goto refuse");
            w.rule(&format!("ip daddr @u{uid}_block4 goto refuse"));
            w.rule(&format!("ip6 daddr @u{uid}_block6 goto refuse"));
        }
        if user.lock.is_some() {
            w.rule(&format!("ip daddr != @u{uid}_allow4 goto refuse"));
            w.rule(&format!("ip6 daddr != @u{uid}_allow6 goto refuse"));
        }
        if let Some(kbps) = user.kbps {
            let (bytes, burst) = rate(kbps);
            let bit = mark_bit(*index);
            w.rule(&format!("ct mark set ct mark or {bit:#x}"));
            w.rule(&format!(
                "limit rate over {bytes} bytes/second burst {burst} bytes drop"
            ));
        }
        w.end();
    }
    w.line("}");
    Ruleset {
        script: w.script,
        rules: w.rules,
    }
}

/// The commands that put learned addresses in their sets. An address already
/// present is replaced, which is what restarts its timeout. Addresses for a
/// set the plan doesn't have are left out, and so are blocked domains'
/// addresses when the configuration turns blocking by address off.
pub fn render_learned(plan: &Plan, addresses: &[Learned], config: &Config) -> String {
    let mut script = String::new();
    for learned in addresses {
        if learned.kind == SetKind::Block && !config.block_by_address {
            continue;
        }
        let Some(user) = plan.users.iter().find(|user| user.uid == learned.uid) else {
            continue;
        };
        if !user.filters_dns() {
            continue;
        }
        let set = format!(
            "u{}_{}{}",
            learned.uid,
            match learned.kind {
                SetKind::Block => "block",
                SetKind::Allow => "allow",
            },
            if learned.address.is_ipv4() { 4 } else { 6 }
        );
        let ttl = learned.ttl_secs.clamp(MIN_ADDRESS_SECS, MAX_ADDRESS_SECS);
        let address = learned.address;
        let _ = writeln!(script, "destroy element inet {TABLE} {set} {{ {address} }}");
        let _ = writeln!(
            script,
            "add element inet {TABLE} {set} {{ {address} timeout {ttl}s }}"
        );
    }
    script
}

/// Counts the rules in each chain of `nft -j list table` output.
fn rules_per_chain(json: &[u8]) -> Result<BTreeMap<String, usize>, NetError> {
    let value: serde_json::Value = serde_json::from_slice(json).map_err(|_| NetError::Output)?;
    let items = value
        .get("nftables")
        .and_then(|items| items.as_array())
        .ok_or(NetError::Output)?;
    let mut counts = BTreeMap::new();
    for item in items {
        if let Some(name) = item.pointer("/chain/name").and_then(|name| name.as_str()) {
            counts.entry(name.to_owned()).or_insert(0);
        }
        if let Some(chain) = item.pointer("/rule/chain").and_then(|name| name.as_str()) {
            *counts.entry(chain.to_owned()).or_insert(0) += 1;
        }
    }
    Ok(counts)
}

/// The real backend: runs `nft`.
pub struct Nft {
    config: Config,
}

impl Nft {
    pub fn new(config: Config) -> Self {
        Self { config }
    }

    fn run(&self, args: &[&str], script: Option<&str>) -> Result<Vec<u8>, NetError> {
        let spawn_error = |error| NetError::Spawn(self.config.nft.clone(), error);
        let mut child = Command::new(&self.config.nft)
            .args(args)
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(spawn_error)?;
        if let Some(mut stdin) = child.stdin.take() {
            // A failed write shows up as nft's own error below.
            let _ = stdin.write_all(script.unwrap_or_default().as_bytes());
        }
        let output = child.wait_with_output().map_err(spawn_error)?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            let mut message = String::from_utf8_lossy(&output.stderr).into_owned();
            message.truncate(2000);
            Err(NetError::Refused(message))
        }
    }
}

impl Backend for Nft {
    fn apply(&mut self, plan: &Plan) -> Result<(), NetError> {
        let ruleset = render(plan, &self.config);
        self.run(&["-f", "-"], Some(&ruleset.script)).map(drop)
    }

    fn learn(&mut self, plan: &Plan, addresses: &[Learned]) -> Result<(), NetError> {
        let script = render_learned(plan, addresses, &self.config);
        if script.is_empty() {
            return Ok(());
        }
        self.run(&["-f", "-"], Some(&script)).map(drop)
    }

    fn intact(&mut self, plan: &Plan) -> Result<bool, NetError> {
        let expected = render(plan, &self.config).rules;
        match self.run(&["-j", "list", "table", "inet", TABLE], None) {
            Ok(json) => Ok(rules_per_chain(&json)? == expected),
            // nft fails when the table is gone.
            Err(NetError::Refused(_)) => Ok(false),
            Err(other) => Err(other),
        }
    }

    fn clear(&mut self) -> Result<(), NetError> {
        let script = format!("add table inet {TABLE}\ndelete table inet {TABLE}\n");
        self.run(&["-f", "-"], Some(&script)).map(drop)
    }
}

/// A backend that only records the scripts it would have run.
#[derive(Clone)]
pub struct DryRun {
    config: Config,
    pub scripts: Arc<Mutex<Vec<String>>>,
}

impl DryRun {
    pub fn new(config: Config) -> Self {
        Self {
            config,
            scripts: Arc::default(),
        }
    }

    fn push(&self, script: String) {
        if let Ok(mut scripts) = self.scripts.lock() {
            scripts.push(script);
        }
    }
}

impl Backend for DryRun {
    fn apply(&mut self, plan: &Plan) -> Result<(), NetError> {
        self.push(render(plan, &self.config).script);
        Ok(())
    }

    fn learn(&mut self, plan: &Plan, addresses: &[Learned]) -> Result<(), NetError> {
        let script = render_learned(plan, addresses, &self.config);
        if !script.is_empty() {
            self.push(script);
        }
        Ok(())
    }

    fn intact(&mut self, _: &Plan) -> Result<bool, NetError> {
        Ok(true)
    }

    fn clear(&mut self) -> Result<(), NetError> {
        self.push(format!("delete table inet {TABLE}\n"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn config() -> Config {
        Config::for_users(vec![1000, 1001])
    }

    fn user(uid: u32) -> UserPlan {
        UserPlan {
            uid,
            block: BTreeSet::new(),
            lock: None,
            kbps: None,
        }
    }

    #[test]
    fn nothing_restricted_leaves_empty_hooks() {
        let plan = Plan {
            users: vec![user(1000), user(1001)],
        };
        let ruleset = render(&plan, &config());
        assert!(!ruleset.script.contains("skuid"));
        assert_eq!(ruleset.rules["out"], 0);
        assert_eq!(ruleset.rules["dns"], 0);
    }

    #[test]
    fn a_domain_block_redirects_dns_and_refuses_the_block_sets() {
        let mut blocked = user(1001);
        blocked.block.insert("video.example.com".into());
        let plan = Plan {
            users: vec![user(1000), blocked],
        };
        let script = render(&plan, &config()).script;
        // The second user's resolver port, and only that user's rules.
        assert!(script
            .contains("meta skuid 1001 meta l4proto { tcp, udp } th dport 53 redirect to :5371"));
        assert!(script.contains("ip daddr @u1001_block4 goto refuse"));
        assert!(script.contains("ip6 daddr @u1001_block6 goto refuse"));
        assert!(!script.contains("1000"));
        assert!(!script.contains("allow4 goto refuse"));
        // Domain names never reach nft.
        assert!(!script.contains("example"));
    }

    #[test]
    fn a_lock_out_refuses_everything_outside_the_allow_sets() {
        let mut locked = user(1000);
        locked.lock = Some(BTreeSet::new());
        let ruleset = render(
            &Plan {
                users: vec![locked],
            },
            &config(),
        );
        assert!(ruleset
            .script
            .contains("ip daddr != @u1000_allow4 goto refuse"));
        assert!(ruleset
            .script
            .contains("ip6 daddr != @u1000_allow6 goto refuse"));
        assert_eq!(ruleset.rules["u1000_out"], 8);
    }

    #[test]
    fn a_slow_network_limits_both_directions() {
        let mut slowed = user(1001);
        slowed.kbps = Some(800);
        let script = render(
            &Plan {
                users: vec![slowed],
            },
            &config(),
        )
        .script;
        assert!(script.contains("ct mark set ct mark or 0x2000000"));
        assert!(script.contains("limit rate over 100000 bytes/second burst 100000 bytes drop"));
        assert!(script.contains(
            "iifname != \"lo\" ct mark and 0x2000000 == 0x2000000 limit rate over 100000"
        ));
        assert!(!script.contains("redirect"));
    }

    #[test]
    fn learned_addresses_go_to_the_right_set_with_a_bounded_timeout() {
        let mut blocked = user(1000);
        blocked.block.insert("video.example.com".into());
        let plan = Plan {
            users: vec![blocked, user(1001)],
        };
        let learned = |uid, kind, address: &str, ttl_secs| Learned {
            uid,
            kind,
            address: address.parse().unwrap(),
            ttl_secs,
        };
        let addresses = [
            learned(1000, SetKind::Block, "192.0.2.7", 5),
            learned(1000, SetKind::Allow, "2001:db8::1", 999_999),
            // No sets for this user, and a user the guard doesn't manage.
            learned(1001, SetKind::Block, "192.0.2.8", 60),
            learned(4242, SetKind::Block, "192.0.2.9", 60),
        ];
        let script = render_learned(&plan, &addresses, &config());
        assert_eq!(
            script,
            "destroy element inet killjoy_guard u1000_block4 { 192.0.2.7 }\n\
             add element inet killjoy_guard u1000_block4 { 192.0.2.7 timeout 300s }\n\
             destroy element inet killjoy_guard u1000_allow6 { 2001:db8::1 }\n\
             add element inet killjoy_guard u1000_allow6 { 2001:db8::1 timeout 3600s }\n"
        );

        let mut names_only = config();
        names_only.block_by_address = false;
        let script = render_learned(&plan, &addresses, &names_only);
        assert!(!script.contains("block4") && script.contains("allow6"));
    }

    #[test]
    fn rule_counts_are_read_from_nft_json() {
        let json = br#"{"nftables":[{"metainfo":{}},{"table":{"name":"killjoy_guard"}},
            {"chain":{"name":"out"}},{"chain":{"name":"dns"}},
            {"rule":{"chain":"out","expr":[]}},{"rule":{"chain":"out","expr":[]}}]}"#;
        let counts = rules_per_chain(json).unwrap();
        assert_eq!(counts["out"], 2);
        assert_eq!(counts["dns"], 0);
        assert!(rules_per_chain(b"not json").is_err());
    }
}
