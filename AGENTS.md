# Repository guidance

Killjoy is a cross-device screen time system. Read `docs/spec.md` for what it does and why, `docs/protocol.md` for the wire format, and `docs/architecture.md` for where code lives. `docs/status.md` says what is built and what is next; update it when you finish a piece of work.

## Principles

- **One implementation of the model.** Event formats, cryptography and rule evaluation live in the Rust core and are reused everywhere, including on Android through generated bindings. Don't reimplement them per platform. The relay is the exception: it is TypeScript and verifies signatures itself, checked against shared test vectors in `testdata/vectors/`.
- **Platform code stays behind traits.** Anything that touches an operating system goes in a platform crate (`killjoy-linux`, later `killjoy-windows`, `killjoy-macos`) or in `android/`, behind the traits in `killjoy-platform`. The engine, store and node must build for every target.
- **Fail closed.** A missing device, an unreadable rule or a wrong clock makes things stricter, never looser. Nothing may weaken a rule except the paths the spec describes.
- **The relay can't read events.** Never send plaintext event bodies, the account secret or private keys to it, and never log them.
- **Keep it simple.** Prefer strong invariants to defensive branches, and deleting to adding. No compatibility shims: nothing is released yet, so change the format and its users together. No speculative abstraction: add a trait when there are two implementations or a real platform boundary.
- **Protocol changes are made in three places at once:** `docs/protocol.md`, `crates/killjoy-model`, and the relay.

## Commands

- Rust builds and tests run on the build VM: `rcargo test -p <crate>`, `rcargo clippy --all-targets`. Run `cargo fmt --all` and anything that edits files (including `Cargo.lock`) with local `cargo`.
- Relay: `pnpm install` in `relay/`, then `pnpm test` and `pnpm typecheck`.
- Android: `./gradlew :app:assembleFullDebug` in `android/` (or `:app:assemblePlayDebug` / `:app:bundlePlayRelease`).
- Never put checkouts, installs or build output under `/tmp`.

## Conventions

- Rust: `unsafe` is forbidden workspace-wide. Errors are `thiserror` enums in libraries and `anyhow` in binaries. No `unwrap` outside tests, except where a comment says why it can't fail.
- Times are milliseconds since the Unix epoch (`TimeMs`). Delays in the rule model are measured on the relay's `received` time.
- Tests sit next to the code they test. Cross-crate and end-to-end tests go in `tests/` at the repository root.
- Write comments and docs in plain language, for a reader who has not seen the conversation that produced the code.
- Commit small, coherent changes with a message that says what changed and why.
