# Status

Updated as work lands. Newest first.

## 2026-12-06

- Desktop dashboard (`web/`, Preact) and its loopback transport in `mast-api` (`tcp::serve_tcp`: bearer token, Host/Origin checks, embedded files, strict CSP), with `mast open`. Screens: Today, History, Rules (with templates and a full rule builder), Activity, Categories and Devices. `cargo run -p mast-api --example dashboard-demo --features server,testing` serves it with a fortnight of fake data. `mastd` doesn't start the loopback server yet; `docs/local-api.md` gives the call.
- Stage 1 merged: `mast-crypto` (with test vectors in `testdata/vectors/`), `mast-engine` (see `docs/engine.md`), `mast-store`, `mast-sync`, `mast-platform`, `mast-linux` (Hyprland, wlroots, X11) and `relay/`.
- The relay is deployed at `https://mast-relay.callumalpass.workers.dev`. Signup needs the token in `~/.config/mast/relay.env`. `relay/README.md` covers deploying, rolling back and deleting.
- `mast-catalog` (default services, categories and sections) and the usage tracker in `mast-node` written and tested.
- Repository created. `docs/spec.md`, `docs/protocol.md` and `docs/architecture.md` written.
- `mast-model` written and tested: ids, envelope, core events, rule model, grants.

## In progress

- Android app shell with the bindings toolchain (`mast-ffi`).
- Stage 2: `mast-node`; `mast-api` with `mast-cli` and the MCP server; Rust clients checked against the real relay code.

## Next

Stage 3: `mastd` (the node, the local API server and the Linux platform in one service), Android wired to the node through `mast-ffi`, and an end-to-end test of two devices through the deployed relay.

## Known gaps

- The engine keeps every event and works everything out again on each call; no pruning or caching yet.
- The relay has no rate limiting.
- `mast-linux`: GNOME and KDE are detected but not supported; lock out, screen off and grayscale are tested only by unit test and dry run.
- `mast-sync` has its own copy of request signing; it should use `mast-crypto`.

- The dashboard restates rule readings, template building and catalogue membership in TypeScript for display; tests compare them with Rust output, but the service stays the authority.
- Device revocation in the dashboard is untested end to end: the demo backend has no revoke endpoint yet.

## Not started

Browser extension, Windows and macOS platform crates, iOS, router and DNS enforcement, payments, key recovery.
