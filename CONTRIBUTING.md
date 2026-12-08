# Contributing to Killjoy

Killjoy is a cross-device screen time system built around commitments you make ahead of time. Read [`docs/spec.md`](docs/spec.md) for what it does and why, [`docs/protocol.md`](docs/protocol.md) for the wire format, and [`docs/architecture.md`](docs/architecture.md) for how the codebase is laid out.

> **Licence status:** Killjoy has not chosen a licence yet, and no `LICENSE` file is committed. Everything is currently unpublished (`publish = false`). Until a licence is chosen, do not assume external redistribution rights, and do not add dependencies with licences that would constrain Killjoy's choice (see `deny.toml`).

## Quick start with `just`

Everyday tasks live in [`justfile`](justfile). Install [`just`](https://github.com/casey/just) and run `just` to list all recipes.

If your machine offloads Rust builds through a remote wrapper such as `rcargo`, override the Cargo command with `KILLJOY_CARGO`:

```sh
KILLJOY_CARGO=rcargo just test
KILLJOY_CARGO=rcargo just ci
```

File-editing and metadata-only commands (`just fmt`, `just fmt-check`, `just deny`) always run local `cargo`.

## Building each part

### Rust workspace (`crates/`)

Requires the stable Rust toolchain specified in [`rust-toolchain.toml`](rust-toolchain.toml) (with `clippy` and `rustfmt`), plus the `wasm32-unknown-unknown` target for the portable core crates:

```sh
rustup target add wasm32-unknown-unknown
just fmt-check
just lint
just test
just wasm-check
just deny
```

Direct equivalents without `just`:

```sh
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo check --target wasm32-unknown-unknown -p killjoy-model -p killjoy-crypto -p killjoy-engine
cargo deny check advisories bans sources
```

### Relay (`relay/`)

The relay is a Cloudflare Worker with SQLite-backed Durable Objects written in TypeScript. Requires Node 22+ and `pnpm`:

```sh
cd relay
pnpm install --frozen-lockfile
pnpm typecheck
pnpm test
pnpm dev   # local relay on http://localhost:8787
```

Or with `just`: `just relay-install`, `just relay-typecheck`, `just relay-test`, `just relay-dev`.

See [`relay/README.md`](relay/README.md) for deployment and rollback details.

### Local desktop service (`killjoyd`)

Once `crates/killjoyd` is present on your branch, run the service against a fresh temporary data directory and socket under `target/` (cleaned up on exit):

```sh
just service --dry-run -v
```

### Android (`android/` and `crates/killjoy-ffi`)

When working on the Android app, you need Java 17, Android SDK platform 36, build-tools 36, an NDK (`30.0.16248370`), the Rust Android targets, and `cargo-ndk`:

```sh
rustup target add aarch64-linux-android x86_64-linux-android
cargo install --locked cargo-ndk
just android-core   # builds libkilljoy_ffi.so and generates UniFFI Kotlin bindings
just android-app    # runs ./gradlew :app:assembleFullDebug
```

See `android/README.md` (on the Android branch / once merged) for emulator and device instructions.

### Web dashboard, browser extension and TypeScript SDK

As `web/`, `extension/`, and `sdk/ts/` land in the repository, each uses `pnpm` with its own `package.json` and `pnpm-lock.yaml`:

```sh
cd <subdir>
pnpm install --frozen-lockfile
pnpm run typecheck
pnpm run test
pnpm run build
```

CI runs each of those jobs automatically once the corresponding directory has a `package.json`.

## Running end-to-end checks

Killjoy has two live end-to-end suites that test the Rust crates against a real local Wrangler relay:

- `killjoy-interop` (`crates/killjoy-interop`): walks `killjoy-crypto` and `killjoy-sync` through the wire protocol, signatures, grants, revocations, pairing, and error codes.
- `killjoy-node-e2e` (`crates/killjoy-node/src/bin/killjoy-node-e2e.rs`): runs three device nodes with fake platforms through account creation, pairing, cross-device rule enforcement, shared limits, retirement delays, and device revocation.

Run both against an ephemeral local relay started and stopped by `just`:

```sh
just e2e             # runs both killjoy-interop and killjoy-node-e2e
just e2e-interop     # protocol interop only
just e2e-node        # three-node e2e only
```

If you use `rcargo`, run `KILLJOY_CARGO=rcargo just e2e` — the recipe builds and pulls the binaries from the build VM and executes them locally against the local Wrangler relay.

To run them manually against an already-running relay:

```sh
cargo run -p killjoy-interop -- http://127.0.0.1:8787 <signup-token>
cargo run -p killjoy-node --bin killjoy-node-e2e -- http://127.0.0.1:8787 <signup-token>
```

## Protocol changes

The Rust core is the single implementation of the model, and the TypeScript relay independently verifies envelopes, grants, revocations, stream key records, and request signatures.

**Every protocol change must land in three places in the same change:**

1. [`docs/protocol.md`](docs/protocol.md) — the wire specification.
2. `crates/killjoy-model` (and `crates/killjoy-crypto` if cryptographic inputs or encodings change).
3. `relay/` — the Worker and Durable Object implementation.

When cryptographic formats, signing inputs, or grant/envelope structures change, regenerate and update the shared test vectors in `testdata/vectors/` and verify that both `cargo test -p killjoy-crypto` and `cd relay && pnpm test` (`relay/test/vectors.test.ts`) pass, followed by `just e2e`.

## Adding a platform

OS-specific observation and enforcement live behind the traits in `crates/killjoy-platform`. To support a new desktop platform (such as Windows or macOS):

1. Create a new crate `crates/killjoy-<platform>` that depends on `killjoy-platform` and `killjoy-model`.
2. Implement the `Platform` trait and report honest `Capabilities` — never claim an enforcement action you cannot perform.
3. Wire the crate into `killjoyd` behind a `#[cfg(target_os = "...")]` gate.
4. Keep `killjoy-engine`, `killjoy-store`, and `killjoy-node` free of OS-specific code; nothing in those crates should need to change for a new platform.
5. Follow the fail-closed invariant: if the platform cannot observe or enforce reliably, report it and err on the stricter side.

## Code conventions

- **One model implementation:** event formats, cryptography, and rule evaluation live in Rust and are shared across platforms (including Android via UniFFI).
- **Fail closed:** missing devices, unreadable rules, or backwards clocks make enforcement stricter, never looser.
- **Zero-knowledge relay:** never send plaintext event bodies, the account secret, or private keys to the relay, and never log them.
- **Rust hygiene:**
  - `unsafe` is forbidden workspace-wide (`unsafe_code = "forbid"` in `Cargo.toml`; the sole exception is `killjoy-ffi`, where UniFFI macro scaffolding emits FFI glue).
  - Use `thiserror` error enums in library crates and `anyhow` in binaries.
  - Avoid `unwrap()` outside tests unless a comment explains why it cannot fail.
  - Represent timestamps as Unix epoch milliseconds (`TimeMs`); delays are measured against the relay's `received` time.
  - `killjoy-model`, `killjoy-crypto`, and `killjoy-engine` must keep building for `wasm32-unknown-unknown`.
- **Commits:** keep commits small and coherent, explaining what changed and why.
