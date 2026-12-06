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
| `mast-catalog` | The default catalogue: which service an app or domain is, each service's category, the category tree and site sections, compiled in from `data/catalog.json`. See `docs/catalogue.md`. | serde |
| `mast-store` | The device's SQLite database: decoded events, the outbox, sync cursor, keys. | `mast-model` |
| `mast-sync` | Relay client: signed HTTP requests and the subscribe WebSocket. Transport only. | `mast-model` |
| `mast-platform` | Traits a platform implements: observing activity and enforcing actions. | `mast-model` |
| `mast-linux` | Linux implementation of `mast-platform`. | `mast-platform` |
| `mast-api` | The local API: its request and response types, the `Backend` trait, the Unix-socket server (named pipe on Windows), the loopback server and the client. | `mast-model`, `mast-engine` |
| `mast-windows` | Windows implementation of `mast-platform`, plus the named-pipe local API and a foreground service binary. See `docs/windows.md`. | `mast-platform` |
| `mast-view` | What a client makes of its events: the roster of clients and the engine's facts, the checks before an event counts, labels, and usage derived from devices' observed intervals, and the local API's read views (rules with their state, progress and explanation, usage, devices, events, proposals). No I/O; events come through a `History` trait. | `mast-model`, `mast-crypto`, `mast-engine`, `mast-api`, `mast-catalog` |
| `mast-web` | The web app's account in the browser, compiled to WebAssembly: events the SDK verified and decrypted, held in memory and read through `mast-view`. See `docs/web-app.md`. | `mast-view` |
| `mast-node` | The device node: wires store, engine, crypto, sync and a platform together, and implements the local API's `Backend`, serving its reads through `mast-view`. | all of the above except `mast-web` |
| `mast-ffi` | UniFFI bindings over `mast-node` for Kotlin and, later, Swift: status, usage, rules and the rule editor's drafts, pairing, admitting apps and agents with a grant, clients' access in words, and the proposals inbox. | `mast-node` |
| `mastd` | The Linux service: the node on `mast-linux`, serving the local API on a Unix socket. Also `mastd-e2e`, the end-to-end harness. See `docs/linux.md`. | `mast-node`, `mast-api`, `mast-linux` |
| `mast-cli` | The `mast` command, a client of the local API, the MCP server (`mast mcp`) and `mast service` for the systemd unit. | `mast-api`, `mast-model` |

`mast-model`, `mast-crypto`, `mast-engine`, `mast-view` and `mast-web` must build for `wasm32-unknown-unknown`: the web app runs `mast-web` in the browser (`docs/web-app.md`), and the browser extension and the relay can load the others later.

## Other directories

| Path | What |
|---|---|
| `relay/` | The Cloudflare Worker and Durable Object, in TypeScript. |
| `web/` | The dashboard a device serves, and the same screens built as the web app (`build:app`), which reads the account through the relay with `mast-web` and the SDK. See [web-app.md](web-app.md). |
| `sdk/ts/` | The TypeScript SDK for apps and agents. See [sdk.md](sdk.md). |
| `packaging/` | Files for packagers, such as the systemd user unit for `mastd`. |
| `android/` | The Android app, in Kotlin. It observes and enforces; everything else is the core through `mast-ffi`. |
| `testdata/vectors/` | Test vectors for signatures, sealing and grants, shared by Rust and the relay. |
| `tests/` | End-to-end tests across crates and the relay. |
| `docs/decisions/` | Short records of decisions that aren't obvious from the code. |

## How a device works

1. The platform reports activity (which app or site is in front, whether the person is active, sessions, notifications). The node merges the reports into `core/foreground` and `core/presence` intervals and related events in the local store. Usage is derived from the intervals by `mast_model::observe`, in the engine and for the summaries alike, and summaries are shaped by `mast_model::summary` (flood, intersection, merge by key, sort by duration).
2. The node feeds events to the engine, asks it what is restricted now, and tells the platform what to enforce. The platform reports what it did as receipts.
3. The node seals new events to their streams, queues them in the outbox, and sends them to the relay. Events from other devices arrive over the subscription, are verified and decrypted, stored and fed to the engine.
4. The engine also produces this device's contributions to shared aggregates and its heartbeat, which go out like any other event.

## Adding a platform

Implement the `mast-platform` traits in a new crate, report honest capabilities, and add the crate to `mastd` behind a `cfg`. Nothing in the engine, store or node should need to change.

The platform crates report capabilities that match what the running session can actually do:

| Signal / action | Linux (Hyprland / wlroots / X11) | Windows (signed-in desktop) |
|---|---|---|
| Foreground app | Yes | Yes (packaged apps resolved to their AppUserModelID) |
| Idle / active | Yes | Yes (last-input time) |
| Lock / unlock | Yes (logind) | Yes (session notifications) |
| Notifications from other apps | No | No |
| `inform` | Yes (desktop notification) | Yes (on-screen notice) |
| `block` | Yes (close window) | Yes (close, else minimise, + notice) |
| `lock_out` | Yes | Yes (keep non-allowed windows minimised + lock workstation) |
| `screen_off` | Yes (DPMS) | Yes (monitor power) |
| `grayscale` | Hyprland only | Yes (Magnification colour effect) |
| `hold_notifications`, `slow_network`, `wait`/`intent`/`task`, `hide_section` | No | No |

Windows reports everything as unsupported when it isn't running in the signed-in desktop session (a service or an SSH session sees no windows); see `docs/windows.md`.
