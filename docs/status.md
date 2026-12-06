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
- A security review (`docs/security.md`): six findings fixed (slot deletion of rules, backdated revocation, relay time trust in store/sync, grants exceeding their issuer, unbounded subscribe backlog, envelope validation) and the relay redeployed with them and with "only a root may revoke or re-grant a root". Four findings need node/engine work and are not fixed: setting the clock ahead ends delays; re-issuing a grant rewrites what past events may do; a future-stamped block; approvals from a non-device client. Their failing tests are in `docs/security/patches/`. Ten design decisions recorded under "Decisions".

## In progress

- `mastd`: the Linux service (node behind the local API, systemd unit), one set of API types, device revocation in the contract, end-to-end tests through the `mast` command.
- Desktop dashboard (`web/`) served by the service on loopback.
- Browser extension (`extension/`) with a native messaging host, for domains and sections on desktops.
- Android app: UI and the real core through `mast-ffi`.

## Next

- Wire the dashboard's loopback server and the browser calls into `mastd` and the node.
- `mast-ffi` over `mast-node`, so Android gets accounts, pairing and sync.
- A Linux service and an Android device on one account through the deployed relay.

## Known gaps

- The engine keeps every event and works everything out again on each call; no pruning or caching yet.
- The relay has no rate limiting.
- `mast-linux`: GNOME and KDE are detected but not supported; lock out, screen off and grayscale are tested only by unit test and dry run.
- A revoked device keeps retrying its rejected appends.
- Moving a standalone device onto an account keeps its identity but its earlier events stop counting.

- The dashboard restates rule readings, template building and catalogue membership in TypeScript for display; tests compare them with Rust output, but the service stays the authority.
- Device revocation in the dashboard is untested end to end: the demo backend has no revoke endpoint yet.

## Not started

Browser extension, Windows and macOS platform crates, iOS, router and DNS enforcement, payments, key recovery.
