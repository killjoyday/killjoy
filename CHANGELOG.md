# Changelog

All notable changes to Killjoy are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/). Killjoy is currently pre-release (`0.1.0`); nothing has been released yet.

## [Unreleased]

### Added

- Core Rust workspace (`crates/`):
  - `killjoy-model`: wire types, event envelopes, rule model, and grants.
  - `killjoy-crypto`: Ed25519/X25519 identities, HPKE event sealing and key wrapping, grant chains, pairing boxes, request signing, and shared test vectors in `testdata/vectors/`.
  - `killjoy-engine`: pure rule evaluation engine.
  - `killjoy-catalog`: default mapping from apps and domains to services and categories.
  - `killjoy-store`: local SQLite event store, outbox, and sync state.
  - `killjoy-sync`: signed HTTP and WebSocket client for the relay.
  - `killjoy-platform` and `killjoy-linux`: platform traits and Linux backend (Hyprland, wlroots, X11, Wayland idle, logind).
  - `killjoy-node`: device node tying store, engine, crypto, sync, and platform together, plus `killjoy-node-e2e`.
  - `killjoy-api`: local API types, `Backend` trait, and Unix socket server/client.
  - `killjoy-cli`: the `killjoy` command-line client and MCP server.
  - `killjoy-interop`: live protocol interoperability suite against the relay.
- Cloudflare Worker relay (`relay/`) with SQLite-backed `Account` and `Pairing` Durable Objects, verified against shared Rust test vectors.
- GitHub Actions CI workflows (`.github/workflows/ci.yml` and manual `.github/workflows/deploy-relay.yml`).
- Developer task runner (`justfile`) supporting local `cargo` and remote `KILLJOY_CARGO=rcargo`, including local-relay end-to-end checks (`just e2e`).
- Arch Linux packaging (`packaging/arch/PKGBUILD`, `packaging/arch/PKGBUILD-git`) and Linux packaging guide (`packaging/README.md`).
- Release build profile in `Cargo.toml`, `deny.toml` dependency policy, `.editorconfig`, `CONTRIBUTING.md`, `SECURITY.md`, and this `CHANGELOG.md`.

### Changed

- Upgraded `rusqlite` to `0.43` (bundling SQLite >= 3.54.0 via `libsqlite3-sys 0.40.0`) to resolve `RUSTSEC-2026-0459` (CVE-2026-119375) and unify `hashbrown` on `0.17`.
