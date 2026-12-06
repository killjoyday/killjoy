# Architecture

```
            ┌────────────────────────── device ──────────────────────────┐
            │  platform (mast-linux, android/)                           │
            │     observes usage, enforces actions                       │
            │              │ mast-platform traits                        │
            │  mast-node ──┼── mast-engine   rule evaluation (pure)      │
            │     │        ├── mast-store    local SQLite                │
            │     │        ├── mast-crypto   keys, sealing, grants       │
            │     │        └── mast-sync     relay client                │
            │  local API / MCP  (apps and agents on this device)         │
            └──────────────────────────┬─────────────────────────────────┘
                                       │ encrypted events
                              relay (Cloudflare Worker,
                              one Durable Object per account)
```

## Crates

| Crate | Job | Depends on |
|---|---|---|
| `mast-model` | Wire and rule types. No I/O, randomness or clock. | serde |
| `mast-crypto` | Identities, event sealing and signing, grants and their chains, stream keys, pairing boxes, request signing. | `mast-model` |
| `mast-engine` | Rule evaluation. Pure: events and the time go in, decisions and contributions come out. | `mast-model` |
| `mast-store` | The device's SQLite database: decoded events, the outbox, sync cursor, keys. | `mast-model` |
| `mast-sync` | Relay client: signed HTTP requests and the subscribe WebSocket. Transport only. | `mast-model` |
| `mast-platform` | Traits a platform implements: observing activity and enforcing actions. | `mast-model` |
| `mast-linux` | Linux implementation of `mast-platform`. | `mast-platform` |
| `mast-node` | The device node: wires store, engine, crypto, sync and a platform together, and serves the local API. | all of the above |
| `mast-ffi` | UniFFI bindings over `mast-node` for Kotlin and, later, Swift. | `mast-node` |
| `mastd` | The desktop service binary. | `mast-node`, a platform crate |
| `mast-cli` | The `mast` command, a client of the local API. | `mast-model` |

`mast-model`, `mast-crypto` and `mast-engine` must build for `wasm32-unknown-unknown`, so the browser extension and the relay can load them later.

## Other directories

| Path | What |
|---|---|
| `relay/` | The Cloudflare Worker and Durable Object, in TypeScript. |
| `android/` | The Android app, in Kotlin. It observes and enforces; everything else is the core through `mast-ffi`. |
| `testdata/vectors/` | Test vectors for signatures, sealing and grants, shared by Rust and the relay. |
| `tests/` | End-to-end tests across crates and the relay. |
| `docs/decisions/` | Short records of decisions that aren't obvious from the code. |

## How a device works

1. The platform reports activity (which app or site is in front, sessions, notifications). The node turns it into `core/usage` and related events in the local store.
2. The node feeds events to the engine, asks it what is restricted now, and tells the platform what to enforce. The platform reports what it did as receipts.
3. The node seals new events to their streams, queues them in the outbox, and sends them to the relay. Events from other devices arrive over the subscription, are verified and decrypted, stored and fed to the engine.
4. The engine also produces this device's contributions to shared aggregates and its heartbeat, which go out like any other event.

## Adding a platform

Implement the `mast-platform` traits in a new crate, report honest capabilities, and add the crate to `mastd` behind a `cfg`. Nothing in the engine, store or node should need to change.
