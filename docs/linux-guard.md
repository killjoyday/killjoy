# The Linux guard

On Linux, `killjoyd` is a user service that watches the window in front and closes or hides what is blocked. Two things get around that: a program can use the network whatever window is in front, and the person can stop the service.

`killjoy-guard` (`crates/killjoy-guard`) is a small root service that closes both as far as a design can without pretending. It enforces on the network, per user, and it keeps restrictions standing when `killjoyd` is stopped, killed or lied about.

`killjoyd` talks to it automatically whenever `/run/killjoy-guard/guard.sock` is present (or a socket is given via `--guard-socket` / `KILLJOY_GUARD_SOCKET` / `guard_socket`), and stays unchanged when no guard is installed or `--no-guard` is set.

## The split

| | Runs as | Does |
|---|---|---|
| `killjoyd` | the user | Everything it does today. Also tells the guard, at least every 15 seconds, what should be restricted now and how long each restriction is certain to last. |
| `killjoy-guard` | root, with `CAP_NET_ADMIN`, `CAP_SETUID`, `CAP_SETGID` only | Holds leases, turns them into firewall rules for that user, notices when `killjoyd` goes quiet, and records what it sees. |
| DNS worker | an unprivileged account, child of the guard | The filtering resolver. All DNS parsing is here. |

The guard knows nothing about rules, events, keys or the relay. It trusts `killjoyd` to tighten at once and never to loosen.

### Leases

A lease is a restriction and a hold.

| Restriction | Means |
|---|---|
| `block_domains { domains }` | No traffic to these domains or their subdomains. |
| `slow_network { kbps }` | At most this rate in each direction. |
| `lock_out { allow_domains }` | No traffic except to these domains and their subdomains. |

The hold (`hold_ms`) is how long from now the guard keeps the lease whatever anyone says afterwards. `killjoyd` gets it from the engine: a lock that ends at 9 pm holds until 9 pm, a daily limit until the 4 am reset, a block whose rule needs 24 hours to retire holds for 24 hours from every renewal.

- **`killjoyd` sends the whole wanted set each time** (`set`). There is no "release" message.
- **A lease stands while it is inside its hold or the latest `set` asked for it.** Leaving a lease out releases it only once its hold is over; before that it shows as "no longer asked for, held for another 3 h".
- **Asking again can only move a hold later.**
- **A lease is its restriction.** There are no lease ids to reuse, so nothing can be swapped for something weaker under the same name. A different restriction is a different lease, and the old one stands until its own hold ends.
- **Several leases combine to the strictest:** blocked domains add up, the lowest rate wins, and lock-outs allow only what all of them allow.
- **Restrictions with no known end** (a rule with an exit, a context condition, a zero retirement delay) get `hold_ms: 0`. They stand while `killjoyd` keeps asking, and silence doesn't end them (next section).

Leases are saved to `/var/lib/killjoy-guard/state.json` on every change and read back at start, so they survive a restart and a reboot. Ends are kept on the wall clock. While the guard runs it compares the wall clock with the boot clock; if the wall clock is set by more than two minutes, every end moves by the same amount and the jump is recorded, so setting the clock forward doesn't shorten a lease.

At most 64 leases per user, 256 domains per lease, 400 days per hold.

### Silence

Silence is not a `set`. If no `set` arrives for 45 seconds while the user is logged in (`/run/systemd/users/<uid>` exists), the guard:

1. records `service_silent`;
2. runs the restart command (`systemctl --user --machine=<uid>@.host start killjoyd.service`) and again every 30 seconds;
3. keeps every lease `killjoyd` last asked for, including those past their hold;
4. cuts the user's network down to the always-allowed hosts (the relay) and records `silence_lockout`: at once if any lease stands, after three minutes if none does.

The first `set` afterwards lifts the lock-out and records `service_returned` with how long the silence lasted.

Step 4 is what makes stopping `killjoyd` pointless even when nothing is leased yet, which is the case that matters: stopping the service before a limit is reached would otherwise stop the counting. `silence.policy` in the configuration can soften it: `hold` does steps 1 to 3 only, and `release` lets leases past their hold end after the grace period (not fail-closed; for a machine where being stuck matters more).

Silence is measured on a clock that stops during suspend, so waking a laptop isn't mistaken for it. A user who isn't logged in isn't silent; what `killjoyd` last asked for stands until it comes back and says otherwise.

The guard also cuts a user down to the always-allowed hosts when its saved state was unreadable (until that user's next `set`, which restores what should stand) and when a `set` asked for more leases than fit.

## Network enforcement

Everything is one nftables table, `inet killjoy_guard`, replaced whole in one transaction whenever the plan changes. Rules match the uid that owns the socket (`meta skuid`), in the output hook, so other users and system services never enter them. The uid rather than a cgroup, because a user owns their own cgroup subtree and can move a process around in it, but can't shed their uid. For a restricted user:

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

The user's `killjoyd` unit should have `Restart=always`, which covers a kill. The guard covers the rest (stop, disable, mask) through silence, above: it runs the restart command, records the silence, and applies the fail-closed network state.

**What the person sees.** Names stop resolving and connections are refused. `killjoy-guard status` works without `killjoyd` and says why:

```
Killjoy guard, user 1000
  Network limited to the always-allowed hosts: killjoyd has been silent for 4 min.
  It lifts when killjoyd is running again: systemctl --user start killjoyd
  block youtube.com and 3 more: held for at least 5 h 12 min
```

**Recovering from a genuine fault.** If `killjoyd` is broken and won't start, `sudo killjoy-guard recover --user <uid>` lifts the guard's own lock-outs for an hour (`--minutes`, at most four hours) and releases leases that only silence was holding. It never touches a lease inside its hold. It needs root and is recorded, so a partner sees it; it is a way out of a fault, not a quiet one. The relay stays reachable throughout, so a working `killjoyd` can always sync.

## The protocol

A Unix stream socket, `/run/killjoy-guard/guard.sock`, mode 0666. One JSON object per line each way, at most 64 KiB.

- **Who is speaking comes from the kernel** (`SO_PEERCRED`), never from the message. A uid the guard doesn't manage is answered `forbidden` and closed before anything it sent is read. A managed uid can only affect itself. `recover` and `uninstall` are for uid 0.
- **Versioned:** every message carries `"v": 1`; anything else is refused with `version`.
- **Strict:** unknown fields and operations are refused (`bad_request`), a longer line is refused (`too_large`) without being buffered, and either ends the connection. Every list is bounded. Domain names must be plain host names of at least two labels; they are never passed to `nft`, which only ever sees uids, ports and parsed addresses.
- **Four connections per uid**, closed after two idle minutes.

```jsonc
// killjoyd -> guard
{"v":1,"op":{"set":{"leases":[
  {"restriction":{"block_domains":{"domains":["youtube.com","youtu.be"]}},"hold_ms":18720000},
  {"restriction":{"slow_network":{"kbps":64}},"hold_ms":0}]}}}
// guard -> killjoyd, once the firewall holds it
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

`results` has one entry per lease sent, in order: `standing`, `invalid` (with why), or `full`. `killjoy_guard::client::Client` wraps all of this; the types are in `killjoy_guard::proto`.

The guard answers a `set` only after the firewall holds it, so a returned `set` means enforced.

### Records

The guard keeps up to 128 records per user until `killjoyd` collects them: `service_silent`, `service_returned`, `silence_lockout`, `guard_restarted` (stopped and started within one boot), `ruleset_changed` (its table was missing or altered; it checks every 15 seconds and puts it back), `clock_jump`, `state_lost`, `config_changed`, `recovered`, `uninstall_requested`, `uninstall_cancelled`, `leases_full`. `killjoyd` publishes each as a `core/receipt` of kind `tamper`, so they reach a partner through the normal event path, and then acknowledges them.

## Limits

Someone with root can remove any of this: stop the service, delete the table, edit the state file, set the clock, boot another system. No design on a machine the person administers changes that. What the guard does is make it deliberate, visible and recorded:

- **`systemctl stop` is refused** (`RefuseManualStop=yes`), and a kill is undone by `Restart=always` in a second. The firewall table stays in the kernel while the guard is down, and the user's DNS fails closed.
- **Uninstalling has a delay the guard keeps.** `sudo killjoy-guard uninstall` starts a 24-hour wait (`uninstall_delay_secs`) and records `uninstall_requested`; running it again after the wait makes the guard remove its table and state and exit with a status systemd doesn't restart. `--cancel` calls it off. Inside the wait, the only ways out are the ones below.
- **Going around it leaves tracks.** A restart within one boot, a missing or altered table, a changed configuration, a jumped clock, an unreadable state file: each becomes a record. A guard that is simply gone shows up on the other side: `killjoyd` can't reach it and records that itself (see wiring, below), and if `killjoyd` is gone too the device falls silent, which the rule's `on_silence` already prices.
- **Not recorded:** changes made while the guard is stopped and undone before it starts, a reboot into another system, and anything done by someone who also edits the state file carefully. The guard raises the cost; it doesn't make root honest.

Packaging options that raise the bar further, none of them done here:

- Mark the unit file, the program and the configuration immutable (`chattr +i`), so removing them is a separate, deliberate step.
- Take root away for the duration: a commitment where the root password or the sudo rule is held by a partner is the only version of this that actually holds, and it is a decision about the machine, not something the guard can do.
- A signed uninstall: the guard agrees to go only on a token signed by a partner's key. The delay is the version of this that needs no second person; the hook is the `finish` step.

Anything running as the user can speak to the guard as that user, so a program could send `set` with nothing in it. That releases only leases past their hold, which `killjoyd` re-asserts within 15 seconds; it can't touch a hold. Rules whose own terms let them end at any moment (an exit, a zero delay) are the ones this weakens, and they are also the ones the person could lawfully lift anyway. The same program could ask for restrictions the person didn't want; that harms only itself.

## Installing and CLI commands

`killjoy` wraps `killjoy-guard` with four subcommands:

```sh
sudo killjoy guard install [--user UID ...] [--allow HOST ...]   # install or upgrade killjoy-guard (root)
killjoy guard status [--json]                                     # show standing leases, holds, lock state and queued records (no killjoyd needed)
sudo killjoy guard recover [--user UID] [--minutes N]             # emergency recovery after a fault (root; recorded as tamper)
sudo killjoy guard uninstall [--cancel]                           # request or complete delayed removal (root; recorded as tamper)
```

Each subcommand delegates to the `killjoy-guard` binary (looked up next to `killjoy`, in `/usr/local/bin/killjoy-guard`, on `PATH`, or passed via `--guard-bin`) and accepts `--guard-socket` (and `--root` on `install` / `uninstall`).

- **`install`** (root): if `--user` is omitted, uses `$SUDO_UID` (or the real uid); if `--allow` is omitted, asks a running `killjoyd` for the account's relay host name so the relay stays reachable during lock-outs. Calls `killjoy_guard::install::install`, which creates the `killjoy-guard` account for the DNS worker (`sysusers`), copies the binary to `/usr/local/bin/killjoy-guard`, writes `/etc/killjoy-guard/config.json` unless one exists, writes `/etc/systemd/system/killjoy-guard.service` (from `packaging/systemd/`), and enables and starts it. Running it again upgrades in place; leases stay on disk and the firewall table stays in the kernel across the restart.
- **`status`**: connects directly to the guard socket as the managed user, so it works even while `killjoyd` is stopped or locked out.
- **`recover`** (root, default 60 minutes): meant for genuine faults when `killjoyd` cannot start. It is **not** a way out of an active block:
  - it requires root (`sudo`);
  - it lifts only the guard's own lock-outs (`silence`, `state_lost`, `leases_full`) for the requested window and releases leases kept standing *only* by silence;
  - it **never** releases or shortens any lease still inside its hold (`holds_until`);
  - it is recorded as a `recovered` event (with the duration and count of released silence-only leases) and published by `killjoyd` as a `core/receipt` of kind `tamper` visible to partners.
- **`uninstall`** (root): starts the configured uninstall delay (24 hours by default) and records `uninstall_requested`. Calling it again before the delay passes is refused; `--cancel` cancels it and records `uninstall_cancelled`. Calling it again after the delay tells the guard to drop its firewall table, delete its state and exit with status 64 (which `killjoy-guard.service` does not restart), then removes the installed files.

The configuration is JSON; only `users` is required. Fields: `users`, `always_allow`, `silence { grace_secs, policy, lockout_after_secs, restart_every_secs }`, `restart_command`, `session_path`, `upstream_dns`, `dns_port` (5370; one port per user), `worker_uid`, `worker_gid`, `doh_addresses`, `doh_hosts`, `block_by_address`, `uninstall_delay_secs`, `state_dir`, `socket`, `nft`.

Needs the `nft` program with the `destroy` command (nftables 1.0.7, Linux 6.3), which is how an address's lifetime in a set is renewed in one transaction. Tested with nftables 1.1.7 on Linux 7.2.

## How it works with killjoyd

The guard is wired through six layers:

1. **Engine (`crates/killjoy-engine`).** `ActiveBlock` carries `holds_until: Option<TimeMs>`: the earliest relay-clock time the block could stop being in force with no new events, or `None` if it could end at any moment. Both the indexed engine and `killjoy_engine::reference` compute the exact same value, and `tests/properties.rs` checks that `holds_until` never outlives a block in any no-new-events continuation. Because erring late would lock a person out past their own terms, the engine returns `None` whenever uncertain (rules with `unless`, rolling/session/context/under conditions, `on_silence`-driven enforcement, catch-up blocks for missing rules, unretirable/unreadable rules with no finite window end).
2. **Platform traits (`crates/killjoy-platform`).** `DeviceState::BlockDomains { matchers }`, `Standing { rule, state, holds_until }`, `HoldReport { outcomes, tamper }`, and default no-op methods `Enforcer::hold` and `Enforcer::tamper_recorded` let platforms with a standing enforcer hold restrictions independently while platforms without one (Windows, Android) stay unchanged.
3. **Node (`crates/killjoy-node`).** On every evaluation (observations, 15-second ticks, `next_change`, and rule changes), `enforce::standing` maps each active block (using the first action the platform supports) to a `Standing` restriction:

   | The block's action and target | `Standing::state` | `holds_until` |
   |---|---|---|
   | `block` on `Target::Any(matchers)` | `BlockDomains { matchers }` expanded from `killjoy-catalog` + account `core/mapping` events, excluding domains freed by a winning allow (`Engine::decide`) | the block's |
   | `block` on `Target::AllExcept(matchers)` | `LockOut { active: true, allow: matchers }` (expanded + winning allows) | the block's |
   | `lock_out { allow }` on `AllExcept(except)` | `LockOut { active: true, allow: allow + except }` (expanded + winning allows) | the block's |
   | `slow_network { kbps }` on `AllExcept` | `SlowNetwork { kbps }` | the block's |
   | `lock_out` or `slow_network` on `Any` | the same state, only while a matching activity is in front | `None` |

   The node calls `Enforcer::hold(now, &standing)`, records each outcome once per spell (`enforced` / `unenforced`, suppressing a redundant `Unsupported` `slow_network` receipt from `apply` when `hold` answered for that rule), stores every returned tamper entry as a `core/receipt` of kind `tamper`, and acknowledges the highest non-zero guard sequence id via `Enforcer::tamper_recorded`.
4. **Linux platform (`crates/killjoy-linux`).** `LinuxEnforcer::hold` runs in a blocking task against the configured guard socket. It converts each `Standing` into guard leases via `killjoy_guard::platform::leases_for_block` / `lease_for_state` with `hold_ms = (holds_until - now)` clamped to `[0, MAX_HOLD_MS]`, sends them in one `Client::set`, maps `standing` results to `Outcome::enforced_with("network")` (and rejected leases to `Outcome::failed`), fetches queued tamper records with `Client::events` (formatting each as `guard: <kind> <detail>` plus a synthetic dropped-count warning if `dropped > 0`), and calls `Client::ack` in `tamper_recorded`. If the guard cannot be reached, it fails the standing rules and emits one `guard unreachable` tamper entry per unreachable spell. If no guard socket is configured, `hold` is a no-op.
5. **Capabilities and `killjoyd` configuration (`crates/killjoy-linux`, `crates/killjoyd`).** `killjoyd` resolves the guard socket with normal precedence: `--guard-socket` / `KILLJOY_GUARD_SOCKET` / `guard_socket` (`--no-guard` / `KILLJOY_NO_GUARD` / `guard = false` disables it), falling back to `/run/killjoy-guard/guard.sock` automatically when that socket exists at startup. When `killjoy-guard` answers `status` at startup, `killjoy-linux` adds `slow_network` to `Capabilities::enforce` and also advertises `block` and `lock_out` on desktops that cannot close windows (such as GNOME without its extension or read-only wlroots), while keeping `CapabilityGap` notices honest that desktop window closing is unavailable and enforcement is network-only.
6. **Systemd user unit and CLI (`packaging/systemd/killjoyd.service`, `crates/killjoy-cli`).** `killjoyd.service` sets `Restart=always` so a user-side kill brings `killjoyd` back promptly alongside the guard's own restart command, and `killjoy guard install | status | recover | uninstall` expose the guard from `killjoy`.

## Testing

- **Unit and property tests** (`rcargo test --workspace` and `rcargo test -p killjoy-engine --all-features`):
  - `killjoy-engine`: `tests/holds_until.rs` and `tests/properties.rs` (`holds_until_never_outlives_a_block` across generated histories, verifying exact agreement between the indexed engine and `killjoy_engine::reference` and that `holds_until` never exceeds actual block lifetime with no new events).
  - `killjoy-node`: `enforce::tests` covering the full block-to-standing mapping table (including allows, `core/mapping` expansion, `AllExcept`, `LockOut` allowlists, and `Any`-target foreground gating) and `node_tests.rs` end-to-end tests of `hold`, receipt deduplication, tamper recording and acking.
  - `killjoy-linux`, `killjoyd`, `killjoy-cli`: mock Unix-socket guard tests (leases, tamper ack, once-per-spell `guard unreachable`, capabilities with/without guard), config precedence and default-socket auto-detection, and `killjoy guard` argument/uid/relay-host resolution.
  - `killjoy-guard` (`rcargo test -p killjoy-guard --all-features`): the lease book with a hand-moved clock (holds, combining, silence, the three policies, recovery, clock jumps, restart, lost state, uninstall), protocol validation, ruleset text, DNS wire code, worker verdicts, report-line parser, install/remove under a scratch root, directive mapping, and daemon over a socket with a recording backend.

- **End-to-end `killjoy` + `killjoyd` + `killjoy-guard` in a disposable sandbox** (Ubuntu XFCE container via `desk`, running real `killjoyd` on X11 `:1` and real `killjoy-guard --dry-run` as root on `/run/killjoy-guard/guard.sock`): verified no-guard baseline, auto-detection and `slow_network`/`lock_out`/`block` capabilities, 25s domain focus block held across `kill -9 killjoyd` and `silence` lockout, `sudo killjoy guard recover` lifting the silence lockout while leaving the held lease intact and recording `recovered`, release on time after expiry and `killjoy rule retire` with all tamper receipts (`service_silent`, `silence_lockout`, `recovered`, `service_returned`) delivered and acknowledged (`events_waiting: 0`), `slow_network` enforced without contradictory `unenforced` receipt, once-per-spell `guard unreachable` when `killjoy-guard` is killed, `killjoy guard install --root` (`SUDO_UID` auto-detection), `killjoy guard uninstall` delay and clean exit, and `killjoy service install` writing `Restart=always`.

- **Packet-level namespace test (`crates/killjoy-guard/tests/netns.sh`)** — needs this machine (no root):

```sh
rcargo --pull killjoy-guard --pull killjoy-guard-nstest build -p killjoy-guard
crates/killjoy-guard/tests/netns.sh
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

These need real root with `CAP_NET_ADMIN` or a real systemd session (the `desk` Docker sandbox drops `CAP_NET_ADMIN`, blocks `unshare`, and runs `s6-svscan` instead of `systemd`) and have not been run end-to-end with `killjoyd`:

- **Live nftables + DNS packet blocking and manual `nft` table flush (`ruleset_changed`) driven from `killjoyd`.** Both are exercised in isolation by `netns.sh` and unit tests, and the full IPC/lease/tamper-receipt path from `killjoyd` is exercised in the sandbox with `killjoy-guard --dry-run`.
- **The unit under systemd.** Whether the capability set and the system call filter in `killjoy-guard.service` are enough for `nft` and for starting the worker. `systemd-analyze verify` accepts the file and `systemd-analyze security --offline` scores it 2.5 ("OK"). To try it without touching the host's firewall (the service gets a network namespace of its own):

  ```sh
  crates/killjoy-guard/tests/systemd-sandbox.sh
  ```

  That script, which uses `sudo systemd-run`, has itself never been run.
- **The live half of `install` and `remove`:** `systemd-sysusers` and the `systemctl` calls (`install.rs`, the `if live` branches). The file-writing half is tested under a scratch root.
- **The default restart command** (`systemctl --user --machine=<uid>@.host start killjoyd.service`) and **the default session path** (`/run/systemd/users/<uid>`). Tests use a stand-in command and path.
- **The real internet:** CDNs, real DoH clients, browsers, `systemd-resolved`. The claims under "What this does not catch" about shared addresses are reasoning, not measurement.
- **A reboot.** Restart with the same boot id is tested with real processes; a different boot id only in the lease book's unit test.
- **Long holds on a real clock**, and **suspend**.
