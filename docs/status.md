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

## In progress

- The observation model and the guard wiring (see Next).

## Next

- Wire `mast-guard` into the engine, node and `mast-linux` as `docs/linux-guard.md` describes, once the Linux desktops work has landed.
- The observation model: separate foreground and active intervals, heartbeat merging, hierarchical categories with pattern mappings, an `audible` signal from the browser, and summary transforms.
- Dashboard and Android screens for grants, proposals and admitting apps and agents.
- Person keys (decision B) with grant names moved out of the relay's sight (H), then rules about someone else (G).

## Known gaps

- `mast-guard` is built and tested but nothing calls it.
- The Android Keystore store is covered by unit tests; its upgrade from an older install has not been run on a device.
- Decision F changes nothing on devices yet: the node still drops every mapping from a capped client, which is stricter.
- The node's catch-up read after a missing rules event is not tested against a relay that withholds an event and later delivers it.
- Linux: lock out on KDE and GNOME under Wayland, screen off on real X11 hardware, and the systemd user unit across a real login are covered by unit tests and dry runs only.
- Opens on domain or section targets never count, and usage in a local selection is never counted (`docs/engine.md`, "Open").
- The relay has no rate limiting (decision I).
- Moving a standalone device onto an account keeps its identity but its earlier events stop counting.
- The dashboard restates rule readings, template building and catalogue membership in TypeScript for display; tests compare them with Rust output, but the service stays the authority.
- No licence is chosen, and the application id `dev.mast.app` is a placeholder.

## Not started

macOS and iOS, router and DNS enforcement, payments, key recovery, a remote MCP endpoint for agents.
