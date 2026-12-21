# Architecture

```
            ┌────────────────────────── device ──────────────────────────┐
            │  platform (Linux, Windows, macOS, Android)                    │
            │     observes usage, enforces actions                       │
            │              │ killjoy-platform traits                        │
            │  killjoy-node ──┼── killjoy-engine   rule evaluation (pure)      │
            │     │        ├── killjoy-store    local SQLite                │
            │     │        ├── killjoy-crypto   keys, sealing, grants       │
            │     │        └── killjoy-sync     relay client                │
            │  local API / MCP  (apps and agents on this device)         │
            └──────────────────────────┬─────────────────────────────────┘
                                       │ encrypted events
                              relay (Cloudflare Worker,
                              one Durable Object per account)
```

## Crates

| Crate | Job | Depends on |
|---|---|---|
| `killjoy-model` | Wire and rule types. No I/O, randomness or clock. | serde |
| `killjoy-crypto` | Identities, event sealing and signing, grants and their chains, stream keys, pairing boxes, request signing. | `killjoy-model` |
| `killjoy-engine` | Rule evaluation. Pure: events and the time go in, decisions and contributions come out. | `killjoy-model` |
| `killjoy-catalog` | The default catalogue: which service an app or domain is, each service's category, the category tree and site sections, compiled in from `data/catalog.json`. See `docs/catalogue.md`. | serde |
| `killjoy-store` | The device's SQLite database: decoded events, the outbox, sync cursor, keys. | `killjoy-model` |
| `killjoy-sync` | Relay client: signed HTTP requests and the subscribe WebSocket. Transport only. | `killjoy-model` |
| `killjoy-platform` | Traits a platform implements: observing activity and enforcing actions. | `killjoy-model` |
| `killjoy-linux` | Linux implementation of `killjoy-platform`. | `killjoy-platform` |
| `killjoy-api` | The local API: its request and response types, the `Backend` trait, the Unix-socket server (named pipe on Windows), the loopback server and the client. | `killjoy-model`, `killjoy-engine` |
| `killjoy-macos` | Bundle and idle observations, verified app hiding and the native login helper. See [Mac packaging](../packaging/macos/README.md). | `killjoy-platform` |
| `killjoy-windows` | Windows implementation of `killjoy-platform`, plus the named-pipe local API and a foreground service binary. See `docs/windows.md`. | `killjoy-platform` |
| `killjoy-view` | What a client makes of its events: the roster of clients and the engine's facts, the checks before an event counts, labels, and usage derived from devices' observed intervals, and the local API's read views (rules with their state, progress and explanation, usage, devices, events, proposals). No I/O; events come through a `History` trait. | `killjoy-model`, `killjoy-crypto`, `killjoy-engine`, `killjoy-api`, `killjoy-catalog` |
| `killjoy-web` | The web app's account in the browser, compiled to WebAssembly: events the SDK verified and decrypted, held in memory and read through `killjoy-view`. See `docs/web-app.md`. | `killjoy-view` |
| `killjoy-node` | The device node: wires store, engine, crypto, sync and a platform together, and implements the local API's `Backend`, serving its reads through `killjoy-view`. | all of the above except `killjoy-web` |
| `killjoy-ffi` | UniFFI bindings over `killjoy-node` for Kotlin and Swift: status, usage, rules and the rule editor's drafts, pairing, admitting apps and agents with a grant, clients' access in words, and the proposals inbox. | `killjoy-node` |
| `killjoyd` | The Linux and Mac service, serving the local API on a Unix socket. Also `killjoyd-e2e`, the end-to-end harness. See `docs/linux.md`. | `killjoy-node`, `killjoy-api`, `killjoy-linux` or `killjoy-macos` |
| `killjoy-cli` | The `killjoy` command, a client of the local API, the MCP server (`killjoy mcp`) and `killjoy service` for the systemd unit. | `killjoy-api`, `killjoy-model` |

`killjoy-model`, `killjoy-crypto`, `killjoy-engine`, `killjoy-view` and `killjoy-web` must build for `wasm32-unknown-unknown`: the web app runs `killjoy-web` in the browser (`docs/web-app.md`), and the browser extension and the relay can load the others later.

## Other directories

| Path | What |
|---|---|
| `relay/` | The Cloudflare Worker and Durable Object, in TypeScript. |
| `web/` | The dashboard a device serves, and the same screens built as the web app (`build:app`), which reads the account through the relay with `killjoy-web` and the SDK. See [web-app.md](web-app.md). |
| `sdk/ts/` | The TypeScript SDK for apps and agents. See [sdk.md](sdk.md). |
| `packaging/` | Files for packagers, such as the systemd user unit for `killjoyd`. |
| `plugins/killjoy/` | The plugin that lists the hosted connector in Anthropic's and OpenAI's AI app directories; OpenAI's manifest and MCP file are in `plugins/killjoy-openai/`. See [plugins.md](plugins.md). |
| `ios/` | SwiftUI iPhone app and Screen Time extensions. Only the app opens the node. The monitor stores opaque selections and threshold flags locally. Rust checks intervals, schedules, daily resets and bounded grants. A separate sandboxed extension renders usage reports. |
| `android/` | The Android app, in Kotlin. It observes and enforces; everything else is the core through `killjoy-ffi`. |
| `testdata/vectors/` | Test vectors for signatures, sealing and grants, shared by Rust and the relay. |
| `tests/` | End-to-end tests across crates and the relay. |
| `docs/decisions/` | Short records of decisions that aren't obvious from the code. |

## How a device works

1. The platform reports activity (which app or site is in front, whether the person is active, sessions, notifications). The node merges the reports into `core/foreground` and `core/presence` intervals and related events in the local store. Usage is derived from the intervals by `killjoy_model::observe`, in the engine and for the summaries alike, and summaries are shaped by `killjoy_model::summary` (flood, intersection, merge by key, sort by duration).
2. The node feeds events to the engine, asks it what is restricted now, and tells the platform what to enforce. The platform reports what it did as receipts.
3. The node seals new events to their streams, queues them in the outbox, and sends them to the relay. Events from other devices arrive over the subscription, are verified and decrypted, stored and fed to the engine.
4. The engine also produces this device's contributions to shared aggregates and its heartbeat, which go out like any other event.

## Adding a platform

Implement the `killjoy-platform` traits in a new crate, report honest capabilities, and add the crate to `killjoyd` behind a `cfg`. Nothing in the engine, store or node should need to change.

The platform crates report capabilities that match what the running session can actually do:

| Signal / action | Linux (Hyprland / wlroots / X11) | Windows (signed-in desktop) | macOS (Aqua session) |
|---|---|---| --- |
| Foreground app | Yes | Yes (packaged apps resolved to their AppUserModelID) | Yes (bundle ID) |
| Idle / active | Yes | Yes (last-input time) | Yes (system idle time) |
| Lock / unlock | Yes (logind) | Yes (session notifications) | No |
| Notifications from other apps | No | No | No |
| `inform` | Yes (desktop notification) | Yes (on-screen notice) | No |
| `block` | Yes (close window) | Yes (close, else minimise, + notice) | Yes (hide a regular app, preserving work) |
| `lock_out` | Yes | Yes (keep non-allowed windows minimised + lock workstation) | No |
| `screen_off` | Yes (DPMS) | Yes (monitor power) | No |
| `grayscale` | Hyprland only | Yes (Magnification colour effect) | No |
| `hold_notifications`, `slow_network`, `wait`/`intent`/`task`, `hide_section` | No | No | No |

Windows reports everything as unsupported when it isn't running in the signed-in desktop session (a service or an SSH session sees no windows); see `docs/windows.md`.
