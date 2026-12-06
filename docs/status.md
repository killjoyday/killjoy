# Status

Updated as work lands. Newest first.

## 2026-12-06

- Stage 2 merged: `mast-node` (observe, record, enforce, sync, account create, join and admit, standalone mode; `mast-node-e2e` passes against a local relay with three nodes), `mast-api` (local API types, `Backend` trait, Unix socket server and client), `mast-cli` (the `mast` command and the MCP server), and `mast-interop` (the Rust clients walked through the whole protocol against the relay; eleven steps pass). The relay's shared-vector test now checks the Rust vectors.
- Relay fixes from the interoperability check, deployed: only the most recently registered valid grant applies, and a revocation needs an `issue: true` device grant.
- Stage 1 merged: `mast-crypto` (with test vectors in `testdata/vectors/`), `mast-engine` (see `docs/engine.md`), `mast-store`, `mast-sync`, `mast-platform`, `mast-linux` (Hyprland, wlroots, X11) and `relay/`.
- The relay is deployed at `https://mast-relay.callumalpass.workers.dev`. Signup needs the token in `~/.config/mast/relay.env`. `relay/README.md` covers deploying, rolling back and deleting.
- `mast-catalog` (default services, categories and sections) and the usage tracker in `mast-node` written and tested.
- Repository created. `docs/spec.md`, `docs/protocol.md` and `docs/architecture.md` written.
- `mast-model` written and tested: ids, envelope, core events, rule model, grants.

- Stage 3 merged so far: the Linux service (`mastd`, `mast service`), the desktop dashboard (`web/`, Preact, served on loopback from `mast-api` with a bearer token; `mast open`), the browser extension with its native host, `mast-guard` (root network-level enforcement with leases, tested in namespaces, not yet wired into `mastd`), and packaging and CI.
- A security review (`docs/security.md`): six findings fixed (slot deletion of rules, backdated revocation, relay time trust in store/sync, grants exceeding their issuer, unbounded subscribe backlog, envelope validation) and the relay redeployed with them and with "only a root may revoke or re-grant a root". Ten design decisions recorded under "Decisions".

## Merged since (evening of 2026-12-06)

- `mast-windows` and the Windows service, checked live on a Windows 11 machine.
- Engine rewrite with an index and caches (`decide` in microseconds), `Engine::prune`, property tests against the old engine kept as `mast_engine::reference`. See `docs/engine.md`.
- Node: browser observation and heartbeat calls, admitting apps and agents with limited grants, a revoked device that stops retrying and can rejoin, a proposals inbox. See `docs/node.md`.
- `mast-ffi` and the Android app on `mast-node`: accounts, pairing, sync, shared limits and revocation, checked in both directions through the deployed relay.
- TypeScript SDK in `sdk/ts` for apps and agents. See `docs/sdk.md`.
- The rest of the security review in the node and engine: findings 1, 4, 5 and 7 are fixed and decisions A, C, D and F are done. Relay time is now a saved anchor plus the device's boot clock, events are judged by the grant in force when they were received, a block applies as soon as a device holds it, and approvals count only from the approver's devices. Heartbeats carry a rules log, and a device missing another device's rules events blocks everything until it catches up.
- Service wiring: `mastd` serves the dashboard on loopback (`mast open`), the node prunes daily and keeps 90 days of history, the secret store is injectable and Android keeps keys behind the Keystore, and the node API gaps the Android app worked around are closed (`set_zone`, restartable `run`, capability refresh, richer rule state).
- The SDK follows the tightened grant rules and agrees with Rust on every shared vector, has `addAllow` and `retire`, and is tested against a real `mastd` admitting an SDK agent and app. The pairing answer names the client's own `ext` stream.
- Linux desktops beyond Hyprland: X11, KDE Plasma (a KWin script loaded at run time) and GNOME (a Shell extension in `packaging/gnome-shell/`), each checked live in a sandbox; recovery when the compositor restarts; app identity for Flatpak, Snap, Electron and terminal programs. See `docs/linux.md` for what each desktop can observe and enforce.
- Observation: devices record `core/foreground` and `core/presence` intervals, merged with ActivityWatch's heartbeat rule, where they used to record `core/usage` each minute: about 2 events in a steady hour, down from 60. Usage is derived by one function that both engines, the summaries and the dashboard use, and `GET /rules/{id}/explain` shows what a limit counted. Idle time counts only while a browser tab plays sound. Categories are paths (`social/messaging`) and a mapping can name a section of a service; people see labels chosen by specificity, while rules match any label. Summaries can group by site or section, show active time only, and join touching intervals. Old `core/usage` events are still read. See `docs/engine.md` and `docs/node.md`.
- `mast-guard` is wired in: blocks carry `holds_until`, the node hands the platform its standing restrictions, and `mast-linux` turns them into guard leases that outlive `mastd` being killed. With the guard running, a desktop that can't close windows can still block and lock out through the network. `mast guard install | status | recover | uninstall`, and the systemd unit restarts always. See `docs/linux-guard.md`.
- The dashboard caught up with the CLI: devices, apps and agents with their access in plain words, admitting an app or agent with a grant, a proposals inbox, the removed-device banner and rejoin flow, rule progress and timing read from the service, and quiet counts of dropped and refused events.
- The Windows cross-build compiles again (`scripts/windows-build.sh --check`).
- The web app: the dashboard as static files that join the account as an `app` client and decrypt in the browser. The node's read side is now `mast-view`, shared with the node and compiled to WebAssembly as `mast-web`, so the browser derives usage and rule state with the code a device uses. Strict CSP, SRI, a reproducible build, and an end-to-end suite against a real `mastd`. It is published at `https://mast-web-app.callumalpass.workers.dev` (Worker `mast-web-app`, static files only), built from `1f56321`; `build.txt` there lists the hash of every file. See `docs/web-app.md`.
- Relay rate limits and quotas (decision I, `docs/relay.md`), deployed: per address, 120 pairing requests, 10 account creations and 20 failed authentications a minute (requests that authenticate are never counted); per client, 1,000 events a minute and 64 MiB stored, with 256 MiB per account. A limited client gets `429` with `Retry-After`, and one over quota gets `507`; the node and the SDK wait and retry, and never treat either as a revocation or drop what they have to send. The relay no longer logs query strings (decision J).
- Person keys and names out of grants (decisions B and H), as grant version 2, deployed. Each person has a key that signs their first device's grant once and is then erased; after that a grant is valid only if a device of its person issued it, or a root did with the person's signature, so a root can no longer make a client for someone else. A root adds a person by invitation (`mast person invite`, `mast pair join`, `mast person admit`). Device names live in the encrypted directory. The relay registers only version 2 grants; version 1 grants registered before an account's first version 2 grant stay valid, so an existing account loses nothing, but every device has to update before it can admit anything. See `docs/protocol.md`.
- The Android app has the dashboard's client screens: devices, apps and agents with what each may do in the core's words, admitting an app or agent through presets or per-right details, an Inbox for proposals with a count and a notification, and a removed phone that says so and can rejoin. The Keystore upgrade from an older install was run on an emulator and kept the account and all twelve secrets.
- Web: a pinned clock for the demo backend (the midnight e2e failure), a CI job that builds and tests the web app, "What counted" on a rule, nested categories and section mappings on the Categories screen, a sealed cache so a visit fetches only new events, and the web app's e2e suite passing in Firefox as well as Chromium.
- `mast-node-e2e` spends real time on its shared limit, which interval observation needs, and passes against the deployed relay.
- Windows: `mast-windows-service` serves the loopback dashboard, the dashboard's token and address files go under `%LOCALAPPDATA%\Mast` (a named pipe has no directory to put them beside), and `mast open` opens a browser on Windows. Cross-built and checked for the Windows target only.
- Rules about someone else (decision G). A rule whose owner isn't its subject counts only once a device of the subject accepts it, with a `core/attestation` of kind `accept` naming the rule's event. It counts from the later of the rule's and the acceptance's `received` time; only the owner retires it, and an acceptance can't be withdrawn. Rules received before the account's first version 2 grant need no acceptance. Acceptances are in the rules log, so a device on an older build blocks everything until it is updated. Accept through `POST /rules/{id}/accept`, `mast rule accept`, the dashboard's Proposals screen or `mast-ffi`'s `Device::accept_rule`; the web app shows waiting rules but can't accept them. See `docs/protocol.md`, "Accepting a rule about you".
- A shared limit no longer lags: a device sends its count when its own or another device's brings the total within reach of the limit, when its count crosses it, and when counting stops, otherwise once a minute. With n devices each overshoots by at most (n−1)(5 s + relay delay); `mast-node-e2e` sees well under a second and fails past 7 s. A contribution replaced before it was sent is dropped from the outbox and the engine. See `docs/node.md`.
- A waiting pairing or invitation can be cancelled (`POST /pairing/cancel`, `mast pair cancel`, the dashboard and Android). Cancelling leaves a withdrawal where the answer would go, so the other device refuses to go on, and revokes the grant if it had just made one.
- The Android app can add a person from a root, join as a new person, cancel while waiting, and lists devices by whose they are. Built and unit-tested; not yet tried on a device.
- An app action is sent again when its block lifts and comes back while the app stays in front (a way through running out, a schedule starting again); it used to be sent once per time the app came to the front.
- The web app's cache no longer discards itself on every reload (it still required the sender name that grant version 2 removed).

## In progress

- `lane/android-accept`: merging `lane/android` (more rule options and four ways through a block, built against the node before interval observation and running on a real phone as `net.callumalpass.mast`), then a screen for accepting a rule about you, then every Android flow since the Keystore upgrade walked on a fresh emulator.
- `lane/relay-retention`: devices telling the relay what it may delete.
- `lane/mappings`: decision F on devices, and mappings in proposals.
- `lane/native-sound`: sound from native apps on Linux and Windows.
- `lane/web-deployed`: the web app's suite against the published page and the deployed relay, WebKit, and per-device rule progress in the browser.
- `lane/standalone-time`: a device with no account losing time at every restart, so schedules drift.

## Next

- An app icon: `design/icons/` holds the proposals and `design/icons/lashing.html` the variations on the one preferred so far; none is exported to the apps yet.
- An Android screen for accepting a rule about you (`Device::accept_rule` is in `mast-ffi`).
- Sound from native apps, and mappings in proposals.
- Letting devices tell the relay what it may delete (`docs/relay.md`).
- Who may bind a child (`docs/security.md`, decision G).

## Known gaps

- The guard was checked live with `mast-guard --dry-run` in a sandbox: leases, the silence lock-out, recovery and tamper receipts. Real nftables and DNS blocking, a changed ruleset, and the guard under systemd have not been run, since the sandbox has no network administration rights or systemd.
- Only the browser reports sound; desktop apps, Windows and Android don't, so passive video in a native app stops counting when the person goes idle.
- Fast page changes produce many short foreground intervals when the browser briefly reports no site.
- A shared limit across three or more devices is covered by node tests on a fake clock, not end to end.
- A relay that withholds an account's first version 2 grant from a device moves that device's cut-off for needing acceptance later, so older rules about someone else count there unasked. The rules log doesn't catch it and nothing tests it.
- Android has no screen for accepting a rule about you, and `mast-ffi`'s `accept_rule` is tested on a device's own rule only; acceptance between two people is covered by the node tests and `mast-node-e2e`.
- Accounts made before grant version 2: clients a root already made for another person stay valid, a relay run by a root could backdate a version 1 grant, and names stay in the version 1 grants the relay already holds. A person who loses every device rejoins as a new person; key recovery is not built.
- Nothing since the afternoon of 2026-12-06 has run on Windows: the ThinkPad was offline. Its installed service is on that day's build, which keeps its account but can't admit anything under grant version 2. Still to run there: the Windows test programs, the upgrade in place, interval observation, a block, the dashboard and its token file's access list, and pairing under version 2.
- None of the Android app's changes since the Keystore upgrade have been seen on a device: adding a person, joining as one, cancelling, the grouped devices list and the name prefilled on rejoin. The emulator's `/data` is 98% full and the app is not installed on it now.
- Decision F changes nothing on devices yet: the node still drops every mapping from a capped client, which is stricter.
- The node's catch-up read after a missing rules event is not tested against a relay that withholds an event and later delivers it.
- Linux: lock out on KDE and GNOME under Wayland, screen off on real X11 hardware, and the systemd user unit across a real login are covered by unit tests and dry runs only.
- Opens on domain or section targets never count, and usage in a local selection is never counted (`docs/engine.md`, "Open").
- The relay never deletes anything on its own: it can't tell the `rules` stream from the others, so a quota is the only bound on what an account stores. `docs/relay.md` has two designs for letting devices tell it what may go. The per-address limits are counted per Cloudflare location and take a few seconds to bite.
- Moving a standalone device onto an account keeps its identity but its earlier events stop counting.
- The dashboard restates rule readings, template building and catalogue membership in TypeScript for display; tests compare them with Rust output, but the service stays the authority.
- The web app is tested in Chromium and Firefox against a local relay: not in Safari, and the published page has not joined an account on the deployed relay. In the browser, proposals are read-only, rules counted per device show no progress, and it keeps a sealed copy of the events it has verified, described in `docs/web-app.md`.
- No licence is chosen, and the application id `dev.mast.app` is a placeholder.

## Not started

macOS and iOS, router and DNS enforcement, payments, key recovery, a remote MCP endpoint for agents.
