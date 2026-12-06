# The Linux guard

On Linux, `mastd` is a user service that watches the window in front and closes or hides what is blocked. Two things get around that: a program can use the network whatever window is in front, and the person can stop the service.

`mast-guard` (`crates/mast-guard`) is a small root service that closes both as far as a design can without pretending. It enforces on the network, per user, and it keeps restrictions standing when `mastd` is stopped, killed or lied about.

It is built and tested (see "Testing") but not yet wired into `mastd`: "Wiring it into mastd" lists what the next stage does.

## The split

| | Runs as | Does |
|---|---|---|
| `mastd` | the user | Everything it does today. Also tells the guard, at least every 15 seconds, what should be restricted now and how long each restriction is certain to last. |
| `mast-guard` | root, with `CAP_NET_ADMIN`, `CAP_SETUID`, `CAP_SETGID` only | Holds leases, turns them into firewall rules for that user, notices when `mastd` goes quiet, and records what it sees. |
| DNS worker | an unprivileged account, child of the guard | The filtering resolver. All DNS parsing is here. |

The guard knows nothing about rules, events, keys or the relay. It trusts `mastd` to tighten at once and never to loosen.

### Leases

A lease is a restriction and a hold.

| Restriction | Means |
|---|---|
| `block_domains { domains }` | No traffic to these domains or their subdomains. |
| `slow_network { kbps }` | At most this rate in each direction. |
| `lock_out { allow_domains }` | No traffic except to these domains and their subdomains. |

The hold (`hold_ms`) is how long from now the guard keeps the lease whatever anyone says afterwards. `mastd` gets it from the engine: a lock that ends at 9 pm holds until 9 pm, a daily limit until the 4 am reset, a block whose rule needs 24 hours to retire holds for 24 hours from every renewal.

- **`mastd` sends the whole wanted set each time** (`set`). There is no "release" message.
- **A lease stands while it is inside its hold or the latest `set` asked for it.** Leaving a lease out releases it only once its hold is over; before that it shows as "no longer asked for, held for another 3 h".
- **Asking again can only move a hold later.**
- **A lease is its restriction.** There are no lease ids to reuse, so nothing can be swapped for something weaker under the same name. A different restriction is a different lease, and the old one stands until its own hold ends.
- **Several leases combine to the strictest:** blocked domains add up, the lowest rate wins, and lock-outs allow only what all of them allow.
- **Restrictions with no known end** (a rule with an exit, a context condition, a zero retirement delay) get `hold_ms: 0`. They stand while `mastd` keeps asking, and silence doesn't end them (next section).

Leases are saved to `/var/lib/mast-guard/state.json` on every change and read back at start, so they survive a restart and a reboot. Ends are kept on the wall clock. While the guard runs it compares the wall clock with the boot clock; if the wall clock is set by more than two minutes, every end moves by the same amount and the jump is recorded, so setting the clock forward doesn't shorten a lease.

At most 64 leases per user, 256 domains per lease, 400 days per hold.

### Silence

Silence is not a `set`. If no `set` arrives for 45 seconds while the user is logged in (`/run/systemd/users/<uid>` exists), the guard:

1. records `service_silent`;
2. runs the restart command (`systemctl --user --machine=<uid>@.host start mastd.service`) and again every 30 seconds;
3. keeps every lease `mastd` last asked for, including those past their hold;
4. cuts the user's network down to the always-allowed hosts (the relay) and records `silence_lockout`: at once if any lease stands, after three minutes if none does.

The first `set` afterwards lifts the lock-out and records `service_returned` with how long the silence lasted.

Step 4 is what makes stopping `mastd` pointless even when nothing is leased yet, which is the case that matters: stopping the service before a limit is reached would otherwise stop the counting. `silence.policy` in the configuration can soften it: `hold` does steps 1 to 3 only, and `release` lets leases past their hold end after the grace period (not fail-closed; for a machine where being stuck matters more).

Silence is measured on a clock that stops during suspend, so waking a laptop isn't mistaken for it. A user who isn't logged in isn't silent; what `mastd` last asked for stands until it comes back and says otherwise.

The guard also cuts a user down to the always-allowed hosts when its saved state was unreadable (until that user's next `set`, which restores what should stand) and when a `set` asked for more leases than fit.

## Network enforcement

Everything is one nftables table, `inet mast_guard`, replaced whole in one transaction whenever the plan changes. Rules match the uid that owns the socket (`meta skuid`), in the output hook, so other users and system services never enter them. The uid rather than a cgroup, because a user owns their own cgroup subtree and can move a process around in it, but can't shed their uid. For a restricted user:

```
chain dns  (nat, output)     that user's port 53, TCP and UDP, IPv4 and IPv6 -> the guard's resolver on loopback
chain out  (filter, output)  that user's packets -> chain u<uid>_out
chain u<uid>_out
    to this machine's own addresses              accept
    port 853 (DNS over TLS)                      refuse   } while DNS is
    known DoH resolvers, port 443                refuse   } being filtered
    destination in the block sets                refuse
    destination not in the allow sets            refuse     (lock-out only)
    over the rate                                drop       (slow network only)
chain in   (filter, input)   packets of that user's connections over the rate -> drop
```

"Refuse" is a TCP reset or an ICMP error, so programs fail at once instead of hanging. IPv4 and IPv6 are handled the same way throughout; the table is in the `inet` family and every address set exists for both.

### Domains

The firewall sees addresses, not names. Two things connect them, both in the DNS worker:

- **The resolver.** A restricted user's DNS is redirected to it whatever server the query was addressed to, so a hard-coded `8.8.8.8` gets the same answers. It answers "no such name" for a blocked domain and, in a lock-out, for every name outside the allowlist. Everything else goes to the system's resolvers (`/etc/resolv.conf`). When it relays an answer for an allowed name it first tells the guard the addresses and waits until they are in the allow set, so the first connection works.
- **Its own lookups.** Once a minute, and whenever leases change, it looks up every leased domain (and `www.` of it) and reports the addresses. This is what makes the firewall hold when names are resolved some other way: `systemd-resolved` through its own socket, a DoH resolver the guard doesn't know, a hosts file, an address cached before the block.

Addresses stay in a set for the answer's lifetime, at least five minutes and at most an hour.

Because the block sets hold addresses, **a block also cuts connections that were already open**, which a resolver alone can't do.

DNS over HTTPS and TLS: port 853 is refused; a built-in list of public resolvers (Google, Cloudflare, Quad9, OpenDNS, AdGuard, and the host names of those plus NextDNS, CleanBrowsing and Mullvad) is refused on 443; and `use-application-dns.net` doesn't resolve, which turns Firefox's built-in DoH off. QUIC needs nothing special: the address sets apply to UDP as much as TCP.

### Slow network

`limit rate over <bytes>/second ... drop` on the user's outgoing packets, and the same on incoming packets of connections the user's sockets opened, found by one bit of the connection mark (one bit per managed user, `0x01000000` upwards). The bucket is one second of traffic. This is policing, not shaping: the rate is held by dropping, and TCP settles a little above the nominal rate (measured: 600 kB took 4.2 s at 800 kbit/s, where an exact limiter would take 5 s).

`tc` isn't used. Shaping would be smoother, but needs a queue on every interface and an extra device for incoming traffic, kept in step as interfaces come and go; the nftables limit is one rule in the same transaction as everything else and needs no capability beyond `CAP_NET_ADMIN`.

### What this does not catch

Said plainly, because a blocker's worth is how hard it is to get around.

- **Anyone with root.** See "Limits".
- **Traffic that isn't from the user's own sockets.** Docker containers (the `docker` group is root in effect), system-level libvirt VMs, a proxy or Tor daemon running as another user and listening on loopback, another user account. Rootless containers and Flatpak apps run as the user and are covered.
- **Another machine.** SSH or remote desktop to somewhere unrestricted.
- **For domain blocks: a tunnel.** A VPN, Tor, SSH tunnel or proxy the user runs carries blocked sites to an address the guard has no reason to refuse. A lock-out does stop these, because everything outside the allowlist is refused.
- **For domain blocks: addresses the guard hasn't seen.** A site behind a large rotating pool can hand a DoH resolver the guard doesn't list an address the worker's own lookups haven't met. The block sets catch up within a minute for what the system resolver returns, not for every address a CDN has.
- **Shared addresses, in both directions.** Blocking a site's addresses also refuses whatever else is served from them, for up to an hour: blocking one Google or Cloudflare-fronted site can break others. And in a lock-out, an allowed site's addresses let through anything else on them, to someone who connects by address with another host name. The relay is on `workers.dev`, so the always-allowed host is such a case. `block_by_address: false` in the configuration turns address blocking off for domain blocks, leaving them to the resolver: no collateral, but open connections survive and other resolvers get around it.
- **An allow for a subdomain of a blocked domain** can't be expressed; the guard blocks the whole domain (the strict direction).
- **`nss-resolve` users in a lock-out.** Programs that reach `systemd-resolved` over its socket rather than port 53 don't pass the resolver, so an allowed name works only if `systemd-resolved` returns an address the worker's own lookups also got. Usually it does, since the worker asks the same resolver; with rotating answers it can fail closed.
- **Per-app network rules.** Leases are per user. "Only this app may use the network" would need cgroups and isn't done.
- **Other software that compares the whole connection mark** will see a different value on a slowed user's connections.

## Keeping the service alive

The user's `mastd` unit should have `Restart=always`, which covers a kill. The guard covers the rest (stop, disable, mask) through silence, above: it runs the restart command, records the silence, and applies the fail-closed network state.

**What the person sees.** Names stop resolving and connections are refused. `mast-guard status` works without `mastd` and says why:

```
Mast guard, user 1000
  Network limited to the always-allowed hosts: mastd has been silent for 4 min.
  It lifts when mastd is running again: systemctl --user start mastd
  block youtube.com and 3 more: held for at least 5 h 12 min
```

**Recovering from a genuine fault.** If `mastd` is broken and won't start, `sudo mast-guard recover --user <uid>` lifts the guard's own lock-outs for an hour (`--minutes`, at most four hours) and releases leases that only silence was holding. It never touches a lease inside its hold. It needs root and is recorded, so a partner sees it; it is a way out of a fault, not a quiet one. The relay stays reachable throughout, so a working `mastd` can always sync.

## The protocol

A Unix stream socket, `/run/mast-guard/guard.sock`, mode 0666. One JSON object per line each way, at most 64 KiB.

- **Who is speaking comes from the kernel** (`SO_PEERCRED`), never from the message. A uid the guard doesn't manage is answered `forbidden` and closed before anything it sent is read. A managed uid can only affect itself. `recover` and `uninstall` are for uid 0.
- **Versioned:** every message carries `"v": 1`; anything else is refused with `version`.
- **Strict:** unknown fields and operations are refused (`bad_request`), a longer line is refused (`too_large`) without being buffered, and either ends the connection. Every list is bounded. Domain names must be plain host names of at least two labels; they are never passed to `nft`, which only ever sees uids, ports and parsed addresses.
- **Four connections per uid**, closed after two idle minutes.

```jsonc
// mastd -> guard
{"v":1,"op":{"set":{"leases":[
  {"restriction":{"block_domains":{"domains":["youtube.com","youtu.be"]}},"hold_ms":18720000},
  {"restriction":{"slow_network":{"kbps":64}},"hold_ms":0}]}}}
// guard -> mastd, once the firewall holds it
{"v":1,"reply":{"set":{
  "results":[{"outcome":"standing"},{"outcome":"standing"}],
  "standing":[{"restriction":{...},"held_ms":18720000,"asserted":true}, ...]}}}

{"v":1,"op":"status"}            // what stands, silence, lock-out and its reason
{"v":1,"op":"events"}            // records waiting to be published
{"v":1,"op":{"ack":{"through":17}}}
{"v":1,"op":{"recover":{"uid":1000,"minutes":60}}}      // root
{"v":1,"op":{"uninstall":{"step":"request"}}}           // root; also "cancel", "finish"
// a refusal
{"v":1,"error":{"code":"forbidden","message":"..."}}
```

`results` has one entry per lease sent, in order: `standing`, `invalid` (with why), or `full`. `mast_guard::client::Client` wraps all of this; the types are in `mast_guard::proto`.

The guard answers a `set` only after the firewall holds it, so a returned `set` means enforced.

### Records

The guard keeps up to 128 records per user until `mastd` collects them: `service_silent`, `service_returned`, `silence_lockout`, `guard_restarted` (stopped and started within one boot), `ruleset_changed` (its table was missing or altered; it checks every 15 seconds and puts it back), `clock_jump`, `state_lost`, `config_changed`, `recovered`, `uninstall_requested`, `uninstall_cancelled`, `leases_full`. `mastd` publishes each as a `core/receipt` of kind `tamper`, so they reach a partner through the normal event path, and then acknowledges them.

## Limits

Someone with root can remove any of this: stop the service, delete the table, edit the state file, set the clock, boot another system. No design on a machine the person administers changes that. What the guard does is make it deliberate, visible and recorded:

- **`systemctl stop` is refused** (`RefuseManualStop=yes`), and a kill is undone by `Restart=always` in a second. The firewall table stays in the kernel while the guard is down, and the user's DNS fails closed.
- **Uninstalling has a delay the guard keeps.** `sudo mast-guard uninstall` starts a 24-hour wait (`uninstall_delay_secs`) and records `uninstall_requested`; running it again after the wait makes the guard remove its table and state and exit with a status systemd doesn't restart. `--cancel` calls it off. Inside the wait, the only ways out are the ones below.
- **Going around it leaves tracks.** A restart within one boot, a missing or altered table, a changed configuration, a jumped clock, an unreadable state file: each becomes a record. A guard that is simply gone shows up on the other side: `mastd` can't reach it and records that itself (see wiring, below), and if `mastd` is gone too the device falls silent, which the rule's `on_silence` already prices.
- **Not recorded:** changes made while the guard is stopped and undone before it starts, a reboot into another system, and anything done by someone who also edits the state file carefully. The guard raises the cost; it doesn't make root honest.

Packaging options that raise the bar further, none of them done here:

- Mark the unit file, the program and the configuration immutable (`chattr +i`), so removing them is a separate, deliberate step.
- Take root away for the duration: a commitment where the root password or the sudo rule is held by a partner is the only version of this that actually holds, and it is a decision about the machine, not something the guard can do.
- A signed uninstall: the guard agrees to go only on a token signed by a partner's key. The delay is the version of this that needs no second person; the hook is the `finish` step.

Anything running as the user can speak to the guard as that user, so a program could send `set` with nothing in it. That releases only leases past their hold, which `mastd` re-asserts within 15 seconds; it can't touch a hold. Rules whose own terms let them end at any moment (an exit, a zero delay) are the ones this weakens, and they are also the ones the person could lawfully lift anyway. The same program could ask for restrictions the person didn't want; that harms only itself.

## Installing

`mast-guard install --user <uid> --allow <relay host>` (root) creates the `mast-guard` account for the DNS worker (sysusers), copies the program to `/usr/local/bin/mast-guard`, writes `/etc/mast-guard/config.json` unless one exists, writes `/etc/systemd/system/mast-guard.service` (the file in `packaging/systemd/`), and enables and starts it. Running it again upgrades in place; the leases are on disk and the table stays in the kernel across the restart.

The logic is `mast_guard::install::install`. `mast guard install` in `mast-cli` should be a thin call to it (or run `mast-guard install`) with the user's uid and the relay's host name from `mastd`'s configuration; it isn't wired in yet.

The configuration is JSON; only `users` is required. Fields: `users`, `always_allow`, `silence { grace_secs, policy, lockout_after_secs, restart_every_secs }`, `restart_command`, `session_path`, `upstream_dns`, `dns_port` (5370; one port per user), `worker_uid`, `worker_gid`, `doh_addresses`, `doh_hosts`, `block_by_address`, `uninstall_delay_secs`, `state_dir`, `socket`, `nft`.

Needs the `nft` program with the `destroy` command (nftables 1.0.7, Linux 6.3), which is how an address's lifetime in a set is renewed in one transaction. Tested with nftables 1.1.7 on Linux 7.2.

## Wiring it into mastd

Nothing in `mast-linux`, `mast-node`, `mast-engine` or `mast-cli` was changed. The steps, smallest first:

**1. Engine: say how long a block is certain to last.** Add `holds_until: Option<TimeMs>` to `mast_engine::ActiveBlock`: the earliest time this block could stop being in force with no new events, or `None` if that could be any moment. It is the earliest of:

- when its `when` could turn false: the end of the current schedule window, or the end of the current `day`, `week` or `hour` window of an aggregate that is over its threshold. A `rolling_ms` or `session` window, a `context` condition or `on_silence: enforce` makes it `None`.
- when it could retire: the effective time of a counted retirement, or with none pending the later of `now + retire.delay_ms` and `not_before`. An approver doesn't make it later. An unreadable term means never.
- when something could loosen it: the same formula for each allow and each loosening mapping received after the block that hasn't won yet, and `now + delay` for one that doesn't exist yet (so this term is never later than the retirement term).
- a rule with `unless` is `None`.

The places in `eval.rs` that call `wake` already compute most of these instants.

**2. Platform traits: let a platform hold restrictions itself.** In `mast-platform`:

```rust
/// One restriction in force, before blocks are merged.
pub struct Standing {
    pub rule: RuleId,
    pub state: DeviceState,
    /// Relay-clock time until which it is certain to last.
    pub holds_until: Option<TimeMs>,
}
pub struct HoldReport {
    pub outcomes: Vec<(RuleId, Outcome)>,
    /// Things the platform saw that should become `tamper` receipts.
    pub tamper: Vec<(u64, TimeMs, String)>,
}
// On Enforcer, both with default bodies that do nothing:
fn hold<'a>(&'a self, now: TimeMs, standing: &'a [Standing]) -> BoxFuture<'a, HoldReport>;
fn tamper_recorded(&self, through: u64) -> BoxFuture<'_, ()>;
```

and one new device state, `DeviceState::BlockDomains { matchers: Vec<Matcher> }`.

**3. Node: call it on every evaluation.** In the decide-and-enforce step (`mast-node/src/node.rs`, next to `enforce::plan`), build `standing` from `Evaluation::blocks`, one entry per block, using the first action the platform supports:

| The block's action and target | `Standing::state` | `holds_until` |
|---|---|---|
| `block` on `Target::Any(matchers)` | `BlockDomains { matchers }`, leaving out any domain for which `decide` says this rule doesn't restrict it (an allow has won) | the block's |
| `block` on `Target::AllExcept(matchers)` | `LockOut { active: true, allow: matchers }` | the block's |
| `lock_out { allow }` on `AllExcept(except)` | `LockOut { active: true, allow: allow + except }` | the block's |
| `slow_network { kbps }` on `AllExcept` | `SlowNetwork { kbps }` | the block's |
| `lock_out` or `slow_network` on `Any` (held only while the target is in front) | the same state, only while it is in front | `None` |

Call `hold` on each observation and tick (the node already ticks every 15 seconds, which is the heartbeat the guard needs). Record `outcomes` as `enforced` or `unenforced` receipts once per spell as for directives, record each `tamper` entry as a `core/receipt` of kind `tamper` with the text as `detail`, then call `tamper_recorded` with the highest id.

**4. Linux platform: map and send.** `mast-linux` depends on `mast-guard` with the `platform` feature. `LinuxEnforcer::hold`, in a blocking task:

- maps each `Standing` with `mast_guard::platform::leases_for_block` (for `BlockDomains`) or `lease_for_state` (for `LockOut` and `SlowNetwork`), passing `hold_ms = holds_until - now` (zero if `None` or past) and a `domains_of_label` that turns a `Service` or `Category` matcher into domains from `mast-catalog` (which needs a `domains_of(service)` accessor; today it only maps the other way) and the account's mappings;
- sends them all in one `Client::set` to `/run/mast-guard/guard.sock` (path from `mastd`'s configuration; no socket configured means no guard, and none of this runs);
- turns `results` into outcomes: `standing` is `Outcome::enforced_with("network")`, anything else `Outcome::failed`;
- calls `Client::events` and returns them as `tamper` entries, formatted `guard: <kind> <detail>`; `tamper_recorded` calls `Client::ack`;
- if the guard can't be reached, returns `Outcome::failed` for everything and one `tamper` entry, `guard unreachable`, per spell.

The existing window-level handling of `DeviceState::LockOut` in `apply` stays; `SlowNetwork` in `apply` can go on answering unsupported, since `hold` now carries it.

**5. Capabilities.** No new names. When the guard answers `status` at start, `mast-linux` adds `slow_network` to `Capabilities::enforce` (it is absent today). `block` and `lock_out` are already advertised where the desktop supports them; with the guard they are also advertised on desktops where windows can't be closed (GNOME, KDE), because the network half works there.

**6. `mastd` unit and CLI.** `Restart=always` in the user unit. `mast guard install | status | recover | uninstall` in `mast-cli` as thin calls to the `mast-guard` program.

`docs/status.md` and `docs/architecture.md` were left alone because other lanes are editing them; they need a line each for the new crate.

## Testing

`rcargo test -p mast-guard --all-features` runs on the build VM: the lease book with a hand-moved clock (holds, combining, silence, the three policies, recovery, clock jumps, restart, lost state, uninstall), the protocol's validation, the ruleset text, the DNS wire code against truncated and altered packets, the worker's verdicts, the report-line parser, install and remove under a scratch root, the directive mapping, and the whole daemon over its socket with a recording backend.

`crates/mast-guard/tests/netns.sh` needs this machine, not root:

```sh
rcargo --pull mast-guard --pull mast-guard-nstest build -p mast-guard
crates/mast-guard/tests/netns.sh
```

It runs the real daemon as root inside an unprivileged user, network, mount and pid namespace, with a veth to a second network namespace that plays the internet (DNS, HTTP and a UDP echo, on IPv4 and IPv6), and connects as two managed users, one unmanaged user and root. It takes about a minute and checks, with real packets:

- a leased domain block refuses that user's traffic to the domain's IPv4 and IPv6 addresses, TCP and UDP, and its name over UDP and TCP to IPv4 and IPv6 resolvers, and nothing else; another user and root are untouched; port 853 and listed DoH resolvers are refused;
- the block stands after the client is killed, and after another client disconnects having asked for nothing; it lifts at the lease's end with no client involved;
- a slow-network lease holds downloads and uploads to roughly the rate and nobody else's; a lease with no hold ends when dropped;
- a lock-out refuses everything but the allowlist and the always-allowed host, an allowed name is reachable the moment it resolves, loopback stays open;
- with the guard killed the block stands and that user's DNS fails closed; started again, the leases are back with their ends and the restart is on record;
- a table deleted behind the guard's back is put back and recorded;
- silence locks the network down to the always-allowed host, keeps the lease, and runs the restart command; a user who isn't logged in is left alone; `recover` lifts it; the records come out in order and are dropped when acknowledged;
- an unmanaged uid can change nothing and read nothing, a managed uid can't use root's operations or see another's leases;
- garbage, a 68 KiB line, 256 KiB with no newline, a wrong version, an unknown operation and an unknown field are each refused, and the guard carries on;
- uninstall is refused inside its delay and, after it, the guard removes its table and exits with status 64;
- the DNS worker runs as the unprivileged account.

### Not exercised

These need real root or a real session and have not been run:

- **The unit under systemd.** Whether the capability set and the system call filter in `mast-guard.service` are enough for `nft` and for starting the worker. `systemd-analyze verify` accepts the file and `systemd-analyze security --offline` scores it 2.5 ("OK"). To try it without touching the host's firewall (the service gets a network namespace of its own):

  ```sh
  crates/mast-guard/tests/systemd-sandbox.sh
  ```

  That script, which uses `sudo systemd-run`, has itself never been run.
- **The live half of `install` and `remove`:** `systemd-sysusers` and the `systemctl` calls (`install.rs`, the `if live` branches). The file-writing half is tested under a scratch root.
- **The default restart command** (`systemctl --user --machine=<uid>@.host start mastd.service`) and **the default session path** (`/run/systemd/users/<uid>`). The test uses a stand-in command and path.
- **The real internet:** CDNs, real DoH clients, browsers, `systemd-resolved`. The claims under "What this does not catch" about shared addresses are reasoning, not measurement.
- **A reboot.** Restart with the same boot id is tested with real processes; a different boot id only in the lease book's unit test.
- **Long holds on a real clock**, and **suspend**.
