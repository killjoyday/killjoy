# Local API

Each device's node serves readable data to apps and agents on that device. This is the open half of the system: what goes to the relay is encrypted, and what is served here is plain JSON.

The types below live in `crates/killjoy-api` and are shared by the server, the CLI (`crates/killjoy-cli`) and the MCP server. This document is the contract; where a type comes from `killjoy-model` it is named, and its JSON is as `docs/protocol.md` and `docs/spec.md` describe.

## Transport

- **Unix socket** on Linux and macOS: `$XDG_RUNTIME_DIR/killjoy/killjoy.sock`. The server creates the `killjoy` directory with mode 700 if it is missing, binds the socket with mode 600, replaces a stale socket left by a crashed run, refuses to start if another server answers on the path or something that isn't a socket is there, and removes the socket on a clean shutdown. Anything running as the same user is trusted with full access. This is what `killjoy` (the CLI) and the MCP server use. Clients look at `$KILLJOY_SOCKET` first, then the default path; the CLI also takes `--socket`.
- **Loopback TCP** on `127.0.0.1`, for the dashboard in a browser. It serves the same API plus the dashboard's files, and every API request needs a bearer token. See [Loopback and the dashboard](#loopback-and-the-dashboard).
- On Android the same operations are reached in-process through `killjoy-ffi`, using the same types (`killjoy-api` without its `server` and `client` features).

Requests and responses are JSON over HTTP/1.1. Paths are under `/v1`. Times are milliseconds since the Unix epoch (`TimeMs`); durations are milliseconds unless a field name says `seconds`. Query parameters are URL-encoded; absent optional fields are left out of responses rather than sent as `null`, except where noted.

Every list response is an object holding one named array, so fields can be added later.

### Loopback and the dashboard

The dashboard is a web page served by the node itself on `127.0.0.1:47310` (`killjoy_api::loopback::DEFAULT_PORT`). A browser can't open the Unix socket, and any web page the person visits can send requests to loopback addresses, so this transport carries its own checks:

- **Bound to `127.0.0.1` only.** `serve_tcp` refuses any other address.
- **A bearer token on every API request.** The token is 64 random hex characters in `loopback-token`, beside the socket, mode 600 in a mode-700 directory. The node creates it on first start and replaces it if it is malformed or readable by anyone else. Requests under `/v1` without `Authorization: Bearer <token>` get `401` with code `forbidden`. The comparison takes the same time whatever the token. A token in the query string is never accepted by the API.
- **Host and Origin.** `Host` must be `127.0.0.1:<port>` or `localhost:<port>`, which defeats DNS rebinding. A request carrying an `Origin` must come from that same origin, and an API request carrying `Sec-Fetch-Site` must be `same-origin` or `none`. Anything else gets `403`.
- **The dashboard's files** are embedded in the binary at build time (below) and served with their content types. Hashed files under `/assets/` are cached for a year; everything else must be revalidated. API responses are `no-store`.
- **Headers on every response:** a Content-Security-Policy that allows nothing but this origin (`default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; connect-src 'self'; …; frame-ancestors 'none'`), `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, `X-Frame-Options: DENY` and same-origin `Cross-Origin-Opener-Policy` and `Cross-Origin-Resource-Policy`.
- **`loopback-address`**, beside the socket, holds the address actually bound. The server writes it once it is listening and removes it on shutdown.

`killjoy open` reads both files and opens `http://127.0.0.1:<port>/?token=<token>` in the default browser (`--print` only prints it). The page takes the token from the address once, keeps it in `sessionStorage` for that tab, and removes it from the address bar and history. Closing the tab forgets it.

`/watch` is read by the page with `fetch` and a streamed body, because `EventSource` can't send an `Authorization` header.

**Starting it.** The node serves both transports from the same backend, each with its own shutdown future:

```rust
use killjoy_api::{loopback, server, tcp};

let token = tcp::Token::load_or_create(&loopback::token_path(&socket))?;
let options = tcp::LoopbackOptions::new(token).address_file(loopback::address_path(&socket));
let addr = std::net::SocketAddr::from(([127, 0, 0, 1], loopback::DEFAULT_PORT));
tokio::try_join!(
    server::serve_unix(&socket, backend.clone(), shutdown_signal()),
    tcp::serve_tcp(addr, backend, options, shutdown_signal()),
)?;
```

`backend` is the `Arc<dyn Backend>`; `shutdown_signal()` stands for whatever future the node already passes to `serve_unix`. `killjoyd` starts both by default (binding the Unix socket first, then binding `127.0.0.1:47310` via `tcp::LoopbackServer::bind`). If the loopback port is already taken, `killjoyd` logs a warning, removes any stale `loopback-address` file, and keeps running and enforcing over the Unix socket, since the dashboard is secondary. Pass `--dashboard-port <PORT>` (`KILLJOY_DASHBOARD_PORT`, or `dashboard_port` in `config.toml`; `0` picks any free port) to move it, or `--no-dashboard` (`KILLJOY_NO_DASHBOARD`, or `dashboard = false` in `config.toml`) to disable it.

**The dashboard's files.** `crates/killjoy-api/build.rs` embeds whatever is in `web/build` (or `$KILLJOY_WEB_BUILD`) when the `server` feature is on. Build it first with `pnpm install && pnpm build` in `web/`. Without it, a clean clone still compiles: the API works, and the dashboard's paths answer `503` with a page saying how to build it.

## Errors

A failed request gets the HTTP status below and the body:

```json
{ "error": { "code": "not_found", "message": "no rule r_…" } }
```

| `code` | Status | Meaning |
|---|---|---|
| `bad_request` | 400 | The request is malformed or breaks a rule of the API: bad JSON, a bad id, an invalid rule, a type `POST /events` doesn't take. Also unknown methods on a known path. |
| `forbidden` | 403 | The caller may not do this, such as a relay refusing a signup token. |
| `not_found` | 404 | No such rule, retirement, pairing, pairing code or path. |
| `conflict` | 409 | The request clashes with the current state: creating an account on a device that has one, retiring a rule that is already retired. |
| `unavailable` | 503 | The service can't do it now: no account, or the relay can't be reached. |
| `internal` | 500 | Anything else. |

## Status and setup

### `GET /status`

```jsonc
{
  "version": "0.1.0",              // the node's software version
  "model_version": 1,              // the rule model it understands
  "device": "c_…",                 // this device's client id
  "device_name": "laptop",
  "person": "p_…",                 // default owner and subject of new rules
  "capabilities": { "platform": "linux", "observe": ["foreground"], "enforce": ["block", "lock_out"] },
  "zone": "Australia/Melbourne",   // the device's IANA zone, if known
  "now": 1796500000000,            // relay-clock time as the node estimates it
  "clock_offset_ms": 12,           // add to the device's clock to get the relay's
  "account": {                     // absent when standalone
    "account": "a_…", "relay": "https://…", "connected": true, "last_heard": 1796499990000,
    "revoked": true                // absent when false; set once the relay confirms removal
  },
  "outbox": 0,                     // events made here and not yet accepted by the relay
  "rejected": 0,                   // events the relay refused for good (counted since the service started)
  "dropped": 0,                    // incoming events that failed checks and were not stored
  "relay_error": "…",              // the latest error talking to the relay; absent once it works again
  "clock": {                       // how the node keeps time
    "ahead_ms": 4500000,           // how far the device's clock is ahead of `now`: positive when Killjoy is behind
    "corrected": false,            // whether a relay's clock, or the system's network time, corrects `now`
    "measured_at": 1796499990000,  // when that was last measured since the service started; absent if never
    "time_relay": "https://…"      // with no account, the relay asked for the time; absent when that is off
  }
}
```

`clock` is for telling the person, never for deciding anything: the device's clock can be set, and `now` never follows it. `ahead_ms` grows when the device is off and nothing corrects the estimate, which is the case with no account, keeping time with a relay off (`POST /clock/relay`) and no network time from the system. `corrected` is true with an account (until the device is removed from it) and, with no account, while a time relay is set or the node has a reading of the time the operating system itself fetched from the network (Android; `docs/node.md`, "Time"). `clock_offset_ms` is the same difference with the opposite sign.

`capabilities` is a `killjoy_model::Capabilities`. Once a device's grant is revoked on the relay, the node confirms removal (ruling out clock skew), stops its send and receive loops while continuing to enforce existing rules, sets `account.revoked: true`, and sets `relay_error` to `"this device was removed from the account"`. This state persists across restarts until the device rejoins through `POST /pairing/start`.

### `POST /account`

Create an account on a relay and make this device its first. Without an account the node runs standalone and stamps events itself.

Body `{ "relay", "signup_token", "device_name" }`. Response `{ "account": "a_…", "person": "p_…", "device": "c_…" }`. `conflict` if the device already has an account.

### `GET /account/status`

Whether this device has an account, whether sign-in is active (`signed_in`, `keeper`), whether this device may turn on sign-in (`can_attach`, `attach_blocked_reason`), the configured `accounts_url`, and any active sign-in link (`link`).

### `POST /account/link/start`

Start a sign-in link against the accounts service (`docs/accounts.md`). Body:

```jsonc
{
  "purpose": "join",             // "join" or "attach"
  "accounts_url": "https://…",   // optional; defaults to https://accounts.killjoy.day
  "device_name": "laptop",       // optional
  "return": "http://127.0.0.1:47310/account/return" // optional same-device return target ("tab" or allowlisted URL)
}
```

Response `{ "id", "url", "check_code"?, "purpose", "expires_at" }`. When `"return"` is set, `check_code` is omitted and the node waits for `POST /account/link/complete` instead of polling `/answer` without a code. When `"return"` is omitted, `check_code` is included for other-device confirmation and the node polls until answered.

### `POST /account/link/complete`

Deliver the single-use return `code` for a waiting same-device link. Body `{ "id", "code" }`. Response `{}`. `not_found` if no matching link is waiting; `conflict` if the link is not a same-device link or already received a code; `bad_request` if `code` is empty.

On the loopback dashboard transport, `GET /account/return?link=<id>&code=<code>` is served without the bearer token so the browser can return directly from the accounts service. It calls `complete_account_link` and returns a plain HTML page ("Signed in — you can close this tab") that never echoes `code` or `link`.

### `GET /account/link`

Current state of the active sign-in link (`waiting` with optional `check_code`, `done`, `failed`, or `cancelled`). `not_found` if none has been started.

### `POST /account/link/cancel`

Cancel a waiting sign-in link. Response `{ "id" }`.

### `POST /account/detach`

Revoke this account's keeper on the relay and rotate stream keys so the accounts service can no longer read new data or admit new devices. Response `{ "revoked": ["c_…"] }`.

### `POST /pairing/start`

On a new device, or on a revoked device rejoining the account. Body `{ "relay", "device_name" }`. Response `{ "code": "WXYZ-2345", "expires_at": ms }`: the code to show, and when the relay forgets it. The node then waits for an existing device to accept. `conflict` if the device already has an active (non-revoked) account; a revoked device generates a fresh client identity for the pairing and still refuses to switch to a different account while unretired blocks exist.

### `GET /pairing`

The state of the pairing this device started, tagged by `state`:

```jsonc
{ "state": "waiting", "code": "WXYZ-2345", "expires_at": ms }
{ "state": "done", "account": "a_…", "person": "p_…" }
{ "state": "failed", "reason": "…" }
```

`not_found` if this device never started one, or cancelled it.

### `POST /pairing/cancel`

On the new device: stop waiting for the pairing (`POST /pairing/start`) or invitation (`POST /pairing/join`) it started, so another can start, say against the right relay. No body. The node closes the side of the relay's mailbox the other device would answer in (`docs/protocol.md`, "Withdrawing"), stops waiting, and forgets the pairing; the device keeps its identity, account (if any) and everything else. Response `{ "code", "withdrawn" }`: `withdrawn` is `false` if the relay couldn't be reached, in which case a device there could still answer until the code expires, though this device never takes the answer up. A pairing that is already joining finishes before this answers. `not_found` if no pairing is waiting; `conflict` if the other device has already answered, since this device is then joining.

### `POST /clock/relay`

With no account, turn keeping time with a relay on or off. Body `{ "relay": "https://…" }` to turn it on, `{ "relay": null }` to turn it off. Response: the `clock` object of `GET /status`. The choice is saved and outlives restarts; until the person makes one the node uses its configured default, which is off.

While it is on, the node asks that relay `GET /v1/time` when it starts, every hour, after a failure with backoff from 5 seconds to 10 minutes, and when the device's clock jumps. The request is unauthenticated and carries nothing about the device; the relay sees an address asking the time. The answer moves the estimate under the same bounds as an account's relay (`docs/node.md`, "Time"). A device with an account ignores this and keeps time with its account's relay. `bad_request` if the address isn't an `http` or `https` URL.

### `POST /pairing/inspect`

On a device already on the account: inspect the waiting pairing request for a code without admitting it, so the caller can show the claimed kind and name before confirming. Body `{ "code" }`. Response:

```jsonc
{ "client": "c_…", "kind": "agent", "name": "coach-agent" }
```

`not_found` if no client is waiting with that code; `unavailable` if this device has no account.

### `POST /pairing/accept`

On a device already on the account: admit the client showing this code. Body:

```jsonc
{
  "code": "WXYZ-2345",
  "kind": "agent",                 // optional; defaults to "device" (must match the request's kind)
  "grant": {                       // required for app/agent, forbidden for device
    "read": ["summary", "rules"],
    "write": [],                   // optional; only "rules" or "ext" (own ext stream is always writable)
    "rules": {
      "add_block": { "max_retire_ms": 86400000 },
      "add_allow": false,
      "retire": false
    },
    "expires_at": 1799092000000    // optional expiry TimeMs
  }
}
```

For `kind: "device"`, the admitted device gets full access (`issue: true`, all streams) and all stream keys. For `kind: "app"` or `"agent"`, the admitting device creates and announces the client's `ext` stream, wraps only the keys the grant allows it to read, sets `issue: false`, and never grants `add_allow` or `retire` unless explicitly requested in `grant.rules`. Response:

```jsonc
{ "device": "c_…", "name": "coach-agent", "kind": "agent", "grant": { …GrantSummary… } }
```

`bad_request` if `kind` disagrees with the pairing request or `grant` is invalid; `not_found` if no client is waiting with that code; `conflict` if the new device cancelled the pairing or it was already answered; `unavailable` if this device has no account. If the new device cancels between the check and the answer, the node revokes the grant it has just registered and answers `conflict`.

The admitted client's name goes in this device's `core/directory`, not in its grant (`docs/protocol.md`, "Names").

### `POST /persons/invite`

On a root device: invite another person to the account (`docs/protocol.md`, "Adding a person"). No body. Response `{ "code", "expires_at" }`, as for `POST /pairing/start`: give the code to the new person. `forbidden` if this device isn't a root; `unavailable` if it has no account.

### `POST /pairing/join`

On the new person's first device: answer an invitation. Body `{ "relay", "code", "device_name" }`. The node reads the invitation, makes the person's key, signs its own grant with it, erases the key, and answers. Response `{ "code", "expires_at" }`; the node then waits for the root to admit it, and `GET /pairing` reports the outcome as for `POST /pairing/start`. `bad_request` if the code is malformed; `not_found` if no invitation is waiting with it; `conflict` as for `POST /pairing/start`.

### `POST /persons/admit`

On the root that made the invitation, once the new person's device has answered: admit it as the first device of a new person. Body `{ "code" }`. The node checks that the answer asks for exactly a new person's first device (every right, `issue`, no expiry, a person key that signed it, a person other than this device's), countersigns, registers the grant and wraps the stream keys to the device. Response as for `POST /pairing/accept`, with `kind: "device"`. `not_found` if nobody has answered; `bad_request` if the answer asks for anything else; `forbidden` if this device isn't a root; `conflict` if the new device cancelled (with the grant revoked again, as for `POST /pairing/accept`).

### `GET /devices`

The account's clients, including apps and agents (told apart by `kind`):

```jsonc
{ "devices": [ {
  "id": "c_…", "kind": "device",          // device, app or agent
  "name": "laptop", "person": "p_…",     // name: from directories; empty if nobody named it
  "this_device": true,                    // the device serving the API
  "valid": true,                          // false once its grant was revoked
  "last_heartbeat": ms,                   // received time of its latest heartbeat; absent if none
  "capabilities": { … },                  // its latest core/capabilities; absent if none
  "grant": {                              // summary of the client's grant; absent if unknown
    "read": ["summary", "rules"],
    "write": ["rules", "ext"],
    "rules": { "add_block": { "max_retire_ms": 86400000 }, "add_allow": false, "retire": false },
    "issue": false,
    "expires_at": ms                      // absent if no expiry
  }
} ] }
```

### `POST /devices/{id}/revoke`

On a device already on the account: revoke another client's grant, as `docs/protocol.md` describes, so the relay stops accepting its events and new stream keys are not shared with it. Takes no body. Response `{ "device": "c_…", "revoked_at": ms }`. `bad_request` for this device's own id (revoke it from another device), `not_found` for a client the account doesn't have, `unavailable` without an account or relay.

This is not offered through MCP: an agent can't remove a device.

### `GET /releases`

The devices this device is missing `rules` events from, which make it block everything (`docs/security.md`, decision D), and every `core/release` that gives up a revoked device's missing rules (`docs/protocol.md`, "Giving up a revoked device's missing rules"):

```jsonc
{
  "missing": [ {
    "device": "c_…", "name": "Old phone", "person": "p_…",
    "revoked": true,            // only a revoked device's missing rules can be given up
    "pruned": true,             // absent unless it asked the relay to delete what it may not
    "unreadable": true,         // absent unless some of its rules reached this device sealed to a key it doesn't hold
    "blocking": true,           // everything is blocked here because of it now
    "released_at": ms           // absent unless a release lifts the block here at that time
  } ],
  "releases": [ {
    "event": "01J…",            // the core/release event, for cancelling
    "device": "c_…", "device_name": "Old phone",
    "by": "c_…", "by_name": "Laptop",
    "requested": ms, "at": ms,  // when the relay received it, and a week later; absent while unsent
    "counts_here": true,        // it covers this device and this device holds the rules it names
    "cancelled": true,          // absent unless a cancellation counts here
    "can_cancel": true          // absent unless a cancellation from this device would count somewhere
  } ]
}
```

### `POST /devices/{id}/release`

Give up the `rules` events of another device of the account that devices are missing. Revokes the device first, as `POST /devices/{id}/revoke` does, if it isn't revoked yet; then records a `core/release` naming every counted `rules` event of it this device holds, and sends it at once. Takes no body. Response `{ "event": "01J…", "device": "c_…", "revoked_at": ms, "at": ms }`, where `at`, when the release takes effect, is absent if the relay hasn't received it yet. It takes effect a week after the relay receives it, on each device it covers that holds those events; until then it can be cancelled. Rules of the device that reach no device before then are lost. `bad_request` for this device or a client that isn't a device, `not_found` for a client the account doesn't have, `forbidden` if this device has been revoked, `unavailable` without an account or relay when the device still has to be revoked.

This is not offered through MCP.

### `POST /releases/{event}/cancel`

Cancel a release during its week, named by its `core/release` event. Takes no body. Response `{ "event": "01J…" }`, the `core/cancel` event. Each device judges whether it counts: the release's signer's person can cancel it everywhere; the released device's person, and a root, everywhere but on the signer's person's own devices. `not_found` if there's no such release, `conflict` if it has already taken effect.

## Usage and events

### `GET /usage/summary?from&to&group_by&active`

Seconds of use in `[from, to)`, across all devices this one has data for: the pieces of `core/foreground` and `core/floating` intervals that count as use, derived with presence by the core's rule (`docs/engine.md`, "Usage from observation" and "Mini viewers"), plus `core/usage` events recorded before devices recorded intervals. Time in a floating mini viewer adds to its own group unless what was in front at the time is in that group too. `total_seconds` counts each minute of a device once, so it leaves out a viewer with something in front and can be less than the groups add up to. This device's open intervals count up to its last tick. A piece that only partly overlaps the window counts for the overlapping part; pieces are summed in milliseconds and the sums rounded down to seconds. `from` and `to` are required; `group_by` is `category` (default), `service`, `app`, `domain`, `section` or `device`. Grouping by `app` uses the domain for intervals without an app; `section` keys are `service/section` (`youtube/shorts`). Groups are merged by key and sorted longest first (`docs/engine.md`, "Summaries"). With `active=true`, only time the person was active counts: each piece is intersected with its device's `active` presence periods, which leaves out idle time with sound, time with no presence report and `core/usage` events. Rules don't use this; it is a view.

```jsonc
{
  "from": ms, "to": ms, "group_by": "category",
  "groups": [ { "key": "video", "seconds": 5400 },          // largest first
              { "key": "c_…", "name": "phone", "seconds": 60 },  // name: devices only
              { "key": null, "seconds": 30 } ],             // null: intervals without that label
  "total_seconds": 5490
}
```

`bad_request` if `to` is before `from`.

### `GET /usage/detail?from&to&device&app&service&category&limit&active&flood`

The stretches of use overlapping `[from, to)` that make up the summary, each clipped to the window, filtered by exact matches, oldest first. `limit` (default 1000) keeps the latest ones. A foreground interval cut by idle time gives several pieces with the same `event`, so a piece is identified by `event` and `start`. `active=true` keeps only active time, as in the summary. `flood=true` joins stretches of the same activity on one device that touch (same labels and basis; the title may differ), such as an interval split at the hour: the joined stretch names its first event and title, and its `items` are the sum. No gap is filled, so the time is the same either way.

```jsonc
{ "intervals": [ {
  "event": "01J…",             // the core/foreground (or core/usage) event
  "device": "c_…",
  "start": ms, "end": ms,      // by the device's clock, inside [from, to)
  "basis": "active",           // why it counted: active, audible (idle but playing sound), video (idle but a video playing in view) or unobserved (no presence report); absent for core/usage
  "seconds": 300,              // whole seconds of [start, end)
  "app": "…", "domain": "…", "service": "…", "category": "…", "section": "…", "title": "…",
  "items": 12,                 // only on the piece that starts its interval
  "media": true,               // the interval was playing sound or a video in view
  "over": { "app": "…", "service": "…", "category": "…" }  // only for a mini viewer with something in front: what was in front
} ] }
```

A stretch with `over` overlaps the stretch of what was in front. A reader that sums stretches leaves it out of a device's total, and out of any group that `over` falls in too.

### `GET /events?type&stream_class&sender&from&to&limit&order`

Any stored events, decoded.

- `type`: an exact type, or a prefix ending in `*` such as `app.focus/*`.
- `stream_class`: `summary`, `rules`, `state`, `detail` or `ext`.
- `from` and `to` bound the body `time`, `[from, to)`.
- `limit`: default 100, at most 1000. `order`: `asc` (default, earliest first) or `desc` (latest first); with a limit, `asc` returns the earliest matching events and `desc` the latest. Ties on `time` are ordered by event id.

```jsonc
{ "events": [ {
  "id": "01J…", "stream": "s_…", "stream_class": "ext", "sender": "c_…",
  "seq": 42, "received": ms,          // both absent while unsent
  "type": "app.focus/session", "time": ms, "data": { … },
  "trusted": false                    // false for events from ext streams
} ] }
```

### `POST /events`

Add an event to this client's `ext` stream. Body `{ "type", "time"?, "data" }`; `time` defaults to now. The type must be `app.<name>/<event>`, where both parts are lowercase letters, digits, `-`, `_` or `.`, or `core/proposal` with data that parses as a `killjoy_model::Proposal` naming a rule to add, one to retire, a mapping, or any of these (a rule to add must be valid, and a mapping's member must be an app, domain, service or section with non-empty names). Any other `core/` type is `bad_request`. Response `{ "event": "01J…" }`.

### `GET /watch?type`

Server-sent events. Each message is one SSE event whose `event` field is the message's `kind` and whose `data` is the message as JSON:

```jsonc
{ "kind": "event", "event": { …as in GET /events… } }      // an event was stored, here or from the relay
{ "kind": "decision", "activity": { … }, "decision": { …as in GET /decide… } }  // what is enforced on the activity in front changed
{ "kind": "rules" }                                          // the rule set or a rule's state changed: fetch GET /rules
```

`type` filters `event` messages as in `GET /events`; `decision` and `rules` notices are always sent. Messages start from the moment of subscribing; there is no replay. The server sends SSE comments as keep-alives and ends the stream when it shuts down.

## Rules

### `GET /rules`

Every rule the node knows that counts (see "Which events count" in `docs/engine.md`), retired ones included, and every rule waiting for its subject's acceptance, ordered by rule id:

```jsonc
{ "rules": [ {
  "rule": { … },                 // a killjoy_model::Rule
  "event": "01J…",              // the core/rule event
  "sender": "c_…",              // client that added this rule, if known
  "received": ms,                // absent while unsent
  "in_force": true,              // block: its `when` holds, it isn't lifted or retired. allow: it isn't retired
  "in_force_until": ms,          // when an active block stops applying if nothing changes; absent if not in force or until further notice
  "next_start": ms,              // when an inactive scheduled/one-off block next starts; absent otherwise
  "progress": {                  // current progress toward the rule's first aggregate condition (absent when none)
    "value": 1200.0,
    "limit": 2700.0,
    "shared": true,              // absent when false
    "by_device": [               // shared aggregates only, largest first (absent when empty)
      { "device": "c_…", "name": "laptop", "this_device": true, "value": 900.0 }
    ]
  },
  "lifted": true,                // the exit holds now (absent when false)
  "lifted_until": ms,            // when a granted exit's lift ends; absent if it lasts while the exit condition holds
  "retiring": [ {                // pending retirements, earliest effective first (absent when none)
    "event": "01J…",            // the core/retire event, for cancelling
    "requested": ms,             // absent while unsent
    "at": ms,                    // when it takes effect; absent while it waits for the relay's time or an approval
    "needs_approval": true       // absent when false
  } ],
  "retired": ms,                 // when it stopped applying for good
  "wins_against": ["r_…"],       // allows only: blocks it currently wins against
  "unreadable": true,            // newer model or unknown zone: applied as a plain block (absent when false)
  "awaiting_acceptance": true,   // its subject isn't its owner and no device of the subject has accepted it: it doesn't count yet (absent when false)
  "accepted": ms,                // when the subject's acceptance was received, for a rule that needed one (absent otherwise)
  "way_through": { … }           // a block's way through and where it stands (absent when it has none; see below)
} ] }
```

`way_through` is present for a live block made with a way through (in the Android app, or any rule whose `unless` is exactly what the app builds):

```jsonc
{
  "way": {
    "how": { "kind": "ask", "wait_minutes": 0 },     // a pass; with a wait, an ask that opens that long after the relay takes it
        // or { "kind": "tag", "id": "04a2…" }          // the NFC tag, scanned on the phone that made the rule
        // or { "kind": "earn", "apps": ["…"], "categories": ["reading"], "minutes": 30 }
    "opens_minutes": 10,                              // how long each use opens the rule
    "cap": { "count": 2, "per": "day" }              // or "week"; absent with no cap (earned time is once a day)
  },
  "used": 1,                     // uses counted in the cap's current day or week, unsent ones included (absent with no cap)
  "opens_at": ms,                // when a waiting ask opens the rule
  "earned_seconds": 1200,        // earned time only: what earns it today, on this device (absent on a client that isn't a device of the subject)
  "waiting_for_relay": "ask",    // or "use": the ask's wait, or the opening, starts once the relay has it
  "arrived_late": true           // earned time only: a claim reached the relay today after the day it was earned for, so it opened nothing (absent when false)
}
```

A rule about someone else counts only once a device of that person accepts it (`docs/protocol.md`, "Accepting a rule about you"). While it waits, `in_force` is false and nothing else is reported for it. Compare `rule.subject` with `person` in `GET /status`: if they are the same, it is waiting for you; otherwise for the subject.

While this device is missing `rules` events from another device (`GET /releases`), the list also holds the block on everything that stands for them. Its `rule.id` is `m_` and that device's id without its `c_`, a form no rule event may carry, so it never shares an id with a real rule; it is `unreadable`, has no retirement terms, and its `event` is all zeros. The `/rules/{id}/…` endpoints below refuse it with `bad_request`: it lifts only when the events arrive or a release of that device takes effect.

### `POST /rules/{id}/accept`

Accept a rule about this device's person that is waiting for acceptance. Takes no body. Sends a `core/attestation` of kind `accept` naming the rule's `core/rule` event to the `rules` stream. A block applies here at once; an allow once the relay has stamped the acceptance. Response `{ "event": "01J…", "rule_event": "01J…" }`: the acceptance, and the rule event it names. `not_found` if no rule with this id is waiting for this device's person. Acceptance can't be withdrawn; only the owner retires the rule, on its terms.

### `POST /rules/{id}/way`

Use a block's way through on this device. Body `{ "use": "pass" }`, `{ "use": "ask" }` or `{ "use": "claim" }` (earned time); it must match the rule's way through. A tag can't be used here: only the Android app reads tags. The node checks the use before recording it, all under one lock: the rule applies and is about this device's person, the cap has room, no ask is already waiting, the last use isn't still waiting for the relay, and, for earned time, this device's own use of what earns it today has reached the rule's minutes. It then records a `core/attestation` of kind `pass` or `earned` naming the rule in the `rules` stream and sends it at once; a claim of earned time carries `day`, the start of the rule-day it was earned for, and counts only if the relay takes it within that day. Response `{ "event": "01J…", "way": { … } }`: the use, and the way through's state after it. The rule opens once the relay has stamped the use (a pass or a claim) or once the wait has passed since then (an ask). `bad_request` with a message to show the person when the check fails (`"None left today."`, `"That isn't earned yet."`, …); `not_found` for a rule that doesn't apply; `forbidden` for a rule about someone else.

Only a device of the rule's subject can open a way through: the engine counts these attestations from nowhere else (`docs/engine.md`, "Which events count"). The MCP server has no tool for it.

### `POST /rules`

Add a rule. The body is a `killjoy_model::Rule` in which `id`, `owner` and `subject` may be left out; they default to a new id and this device's person. The rule must pass `Rule::validate`. A field a `Rule` doesn't have is refused with `bad_request` rather than dropped, so a misnamed `unless` can't leave a block with no way through. Blocks apply at once; allows wait as the spec describes. Response:

```jsonc
{ "rule": { … }, "event": "01J…" }   // the rule as recorded, every default filled in
```

### `POST /rules/from-template`

Body `{ "template": "<name>", "params": { … } }`. Each template builds an ordinary rule through `killjoy_engine::templates`, owned by and covering this device's person, and the response is as for `POST /rules`.

Every template's params also take `time` (a `RuleTime`: `{ "zone": "device" | IANA name, "day_resets": minute }`, default device zone and 04:00), `name` (shown in listings and in the notice when something is blocked; default none) and `retire` (`RetireTerms`: `{ "delay_ms", "not_before"?, "approver"? }`). Without `retire`, the commitments (`daily_limit`, `bedtime`, `break_the_loop`, `earn_it`) take 24 hours to retire, so a rule set in a calm moment can't be undone on impulse; give `{ "delay_ms": 0 }` for none. Focus sessions and locks are never retirable before they end, whatever `retire` says. Targets are `killjoy_model::Target` (`{ "any": [matchers] }` or `{ "all_except": [matchers] }`), matchers are `killjoy_model::Matcher` (`{ "category": "video" }`, `{ "app": "…" }`, …), and actions are `killjoy_model::Action` (`{ "do": "block" }`, …).

| `template` | `params` | Builds |
|---|---|---|
| `daily_limit` | `target`, `limit_seconds`, `action` (default `[{ "do": "block", "close": true }]`) | A block when the target's shared daily seconds exceed the limit. |
| `bedtime` | `start`, `end` (minutes of the day; an end before the start runs past midnight), `days` (ISO weekdays 1–7, default every day), `allow` (matchers still usable) | A lock-out of everything except `allow` (on both `target` and `lock_out.allow`, so a fallback `block` honours `allow` too) on that schedule. |
| `focus_session` | `target`, `duration_ms`, `from` (default now) | A block of the target from `from` for `duration_ms`, not retirable before it ends. |
| `break_the_loop` | `target`, `opens`, `within_ms`, `action` (default block and close) | A block once the target was opened `opens` times within `within_ms` on one device. |
| `earn_it` | `target`, `limit_seconds`, `earned` (a `killjoy_model::Source`, usually `{ "events": { "type": "app.focus/session", "field": "minutes" } }`), `at_least`, `grants_ms` | A daily limit that lifts for `grants_ms` once `earned` reaches `at_least` today. |
| `lock_now` | `duration_ms`, `allow` | A lock-out of everything except `allow` (on both `target` and `lock_out.allow`) from now for `duration_ms`, not retirable before it ends. |

A zero `duration_ms`, `opens` or `within_ms` is `bad_request`.

### `POST /rules/{id}/retire`

Ask to retire a rule. Takes no body. Response:

```jsonc
{ "event": "01J…",          // the core/retire event, for cancelling
  "at": ms,                 // when it stops applying, by the node's estimate of the relay's clock; absent if it also waits for an approval with no time yet
  "needs_approval": false }
```

`not_found` for an unknown rule, `conflict` for one already retired. Retiring an allow is instant.

### `GET /rules/{id}/explain`

What each of the rule's aggregates over its target counts now on this device, piece by piece, as the engine counts it, so a number on the dashboard can be checked by hand. Aggregates over events aren't explained.

```jsonc
{ "rule": "r_…", "at": ms,
  "aggregates": [ {
    "index": 0,                 // which aggregate, counting every aggregate in when then unless from 0
    "source": "target_seconds", "limit": 2700,
    "window_start": ms, "window_end": ms,   // window_end absent for session and rolling windows
    "value": 1200,              // own plus every contribution
    "own": 900,                 // this device: seconds, items or opens
    "contributions": [ { "device": "c_…", "name": "phone", "this_device": false, "value": 300 } ],
    "counted": [ { "event": "01J…", "start": ms, "end": ms, "basis": "active",
                   "app": "…", "domain": "…", "service": "…", "category": "…", "section": "…", "items": 4 } ],
    "other_counted": [ { "event": "01J…", "device": "c_…", "start": ms, "end": ms, "basis": "audible",
                         "app": "…", "domain": "…", "service": "…", "category": "…", "section": "…" } ]
  } ] }
```

`own` is the sum of `end - start` over `counted` (or of `items`, or the number of opens). `other_counted` (absent when empty) holds matching pieces from other devices whose `detail` stream this client holds, for shared aggregates; it may differ from `contributions` if another device has an unsynced open interval or its `detail` stream isn't readable. `not_found` for a rule that isn't held.

### `POST /retirements/{event}/cancel`

Cancel a pending retirement, named by its `core/retire` event. Takes no body. Response `{ "event": "01J…" }`, the `core/cancel` event. `not_found` if no such retirement is pending.

### `POST /mappings`

Add or remove a member under a category or service. The body is a `killjoy_model::Mapping`:

```json
{ "op": "add", "member": { "domain": "nebula.tv" }, "label": { "category": "video" } }
```

`op` is `add` or `remove`; `member` is an `app`, `domain`, `service` or `section` matcher (`{ "section": { "service": "youtube", "section": "shorts" } }`); `label` is `{ "category" }` or `{ "service" }`. Categories are paths: `video/short-form` is under `video`. Response `{ "event": "01J…" }`.

The labels in `GET /usage/*` and totals follow mappings at once, resolved by specificity (`docs/node.md`, "Labels"). Rules follow them on each rule's terms: an add at once, a removal after each block's delay.

### `GET /decide?app&domain`

What the engine would do about this activity right now. At least one of `app` and `domain` is required.

```jsonc
{
  "allowed": false,
  "activity": { "app": null, "domain": "youtube.com", "service": "youtube", "category": "video", "section": null, "local": null },
  "restrictions": [ { "rule": "r_…", "action": [ { "do": "block" } ] } ]   // every restricting block, by rule id
}
```

`activity` is the `killjoy_engine::Activity` the node resolved from the catalogue and the account's mappings (its fields are always present, `null` when unknown); each restriction is a `killjoy_engine::Restriction`. The device enforces the first action of each restriction that it can.

### `POST /attestations`

Record that something happened on this device, such as a task done or a payment made. The body is a `killjoy_model::Attestation`: `{ "kind", "subject"?, "value"?, "detail"? }`. It is recorded in the `state` stream. Response `{ "event": "01J…" }`. The kinds `pass`, `scan` and `earned` are refused with `bad_request`: they are the uses of a way through, which go through `POST /rules/{id}/way` so they are checked.

## Proposals

Apps and agents file `core/proposal` events in their `ext` stream to suggest adding a rule, retiring one, changing a category or service (a mapping), or any of these. A person reviews and answers them on a device; answers are recorded as `core/attestation` events in `state` (`kind: "proposal_accepted"` or `"proposal_declined"`, `subject: "<proposal event id>"`) so all devices share the same inbox state.

### `GET /proposals`

Open `core/proposal` events that have not yet been accepted or declined by a device, oldest first. A proposal from a client that no longer holds a valid grant (a device removed it, or its grant ran out) isn't listed: what an app or agent asked for and nobody answered goes with it, so devices that read it and a device that joins after the client's stream was cleared agree. The `killjoy_model::Proposal` fields (`add`, `retire`, `mapping`, `reason`) are flattened onto each item:

```jsonc
{ "proposals": [ {
  "event": "01J…",
  "sender": "c_…",
  "sender_name": "coach-agent",           // absent if unknown
  "sender_kind": "agent",                 // device, app or agent; absent if unknown
  "time": ms,                             // proposal body time
  "received": ms,                         // absent while unsent
  "add": { … },                           // optional Rule to add
  "retire": "r_…",                        // optional RuleId to retire
  "mapping": { "op": "add", "member": { "domain": "nebula.tv" }, "label": { "category": "video" } },  // optional
  "mapping_effect": {                     // present when mapping is
    "service": "…", "category": "video",  // the member's labels as people see them now (apps and domains only)
    "brings_under": [ { "id": "r_…", "name": "Video budget", "delay_ms": 86400000 } ],
    "takes_out_of": []
  },
  "reason": "…"                           // optional explanation (absent when empty)
} ] }
```

`mapping_effect` says what the mapping would do if a device accepted it now: the blocks that would start to cover the member (`brings_under`, at once on acceptance) and those that would stop (`takes_out_of`, each after its own retirement delay, which `delay_ms` gives). Blocks that are retired, awaiting someone's acceptance, need an approver or can't be retired don't appear under `takes_out_of`. It is worked out as `docs/node.md`, "Proposed mappings", describes.

### `POST /proposals/{event}/accept`

Accept an open proposal. Takes no body. Performs the proposed `add` (with this device's rights and person as owner/subject), `retire` (with the rule's normal retirement delay and approval terms) and `mapping` (as this device's own `core/mapping`, which counts against every block on the normal terms), and records a `proposal_accepted` attestation in `state`. Response:

```jsonc
{
  "proposal": "01J…",
  "event": "01J…",                        // core/attestation recording acceptance
  "added": { "rule": { … }, "event": "01J…" },          // present when proposal.add was set
  "retired": { "event": "01J…", "at": ms, "needs_approval": false },  // present when proposal.retire was set
  "mapped": { "event": "01J…" },                        // present when proposal.mapping was set
  "placed": { "event": "01J…" }                         // present when proposal.place was set
}
```

`not_found` for an unknown proposal; `conflict` if already answered, if its sender no longer holds a valid grant, or if the proposed retirement is already retired.

### `POST /proposals/{event}/decline`

Decline an open proposal. Optional body `{ "reason": "…" }`. Records a `proposal_declined` attestation in `state` without applying any rule change. Response `{ "event": "01J…" }`. `not_found` for an unknown proposal; `conflict` if already answered.

## Unlock grants

Endpoints for blocks with `WayHow::Approval` (`docs/protocol.md`, "Unlock grants").

### `POST /rules/{id}/unlock-requests`

Send a `core/unlock_request` in the `rules` stream asking the approver named by rule `id` for a temporary unlock. Optional body `{ "note"?: "…", "expires_in_ms"?: 3600000 }` (`note` at most 500 characters; `expires_in_ms` between 1 minute and 24 hours, default 1 hour). Refused if the rule is retired, already lifted, has an open request, has hit its daily/weekly cap, is within the 5-minute cooldown after a decline or expiry, or its approver is no longer valid. Response `{ "event", "expires_at", "way" }`.

### `GET /unlock-requests?status&for_me&rule`

List unlock requests on live approval rules, newest first. Optional query parameters: `status` (`pending_sync`, `open`, `granted`, `declined`, `expired`), `for_me=true` (only requests this device/person may answer), and `rule` (`r_…`). Response `{ "requests": [ UnlockRequestView ] }`. Carries no usage data.

### `POST /unlock-requests/{event}/answer`

Grant or decline an open `core/unlock_request`, recording a `core/unlock_answer` in this client's `ext` stream. Body `{ "decision": "grant" | "decline", "note"?: "…" }`. Refused (`forbidden`) if the caller is not the rule's approver, or (`conflict`) if the request is expired, unsynced, already answered, or the rule's cap is exhausted. Response `{ "event", "request", "decision", "lifted_until"? }`.

## Places and context

Endpoints for named places (`core/place`), ephemeral location fixes (`core/location`), and live device context (`core/context`, such as `network` Wi-Fi SSID and `focus_mode`).

### `GET /places`

List named places with their active zones, live match status (`inside`, per-zone `matched`), pending removal maturity (`removing_at` when waiting out a block's retirement delay), and dependent `rule_count`. Response `{ "places": [ PlaceView ] }`.

### `POST /places`

Add or remove a zone on a named place. Body `{ "op": "add" | "remove", "name": "Office", "zone": { "kind": "circle", "lat": -33.8688, "lon": 151.2093, "radius_m": 200 } | { "kind": "wifi", "ssid": "OfficeWiFi" } }`. Response `{ "event": "01J…" }`.

### `GET /context`

Current context entries (`entries`: `key`, `value`, `observed_at`), latest geographic fixes per device (`locations`), currently matched place names (`inside_places`), and `needs_location` (true when any live rule on this device uses a `Place` condition with geographic circles).

## Browser

Endpoints called by the browser extension's native messaging host (`killjoy native-host`) to report the active site inside a browser and receive enforcement decisions. See `docs/browser.md` for how the node wires these into tracking, silence handling and rule re-checks.

### `POST /browser/observation`

Report the active tab of the focused browser window and receive the decision for that activity in one round trip. The extension reports it while the person is idle too, and sends a new observation when the tab starts or stops playing sound or a video in view: idle time in front of either counts as use (`docs/engine.md`, "Usage from observation").

Body:

```jsonc
{
  "browser": "firefox",          // the browser's app identity as the platform reports it (required, non-empty)
  "domain": "youtube.com",       // registrable host of the active tab, or null / absent when showing no web page
  "section": "shorts",           // catalogue section id within the service, or null / absent
  "title": "Short title",        // optional tab title
  "at": 1796500000000,           // when observed (TimeMs)
  "incognito": false,            // whether the active tab is in a private/incognito window
  "audible": true,               // whether the active tab is playing sound; absent means false
  "video": false                 // whether a video the person can plainly see plays in the tab, muted or not (docs/browser.md, "Muted video"); absent means false
}
```

Response:

```jsonc
{
  "allowed": false,
  "activity": {
    "app": "firefox", "domain": "youtube.com",
    "service": "youtube", "category": "video", "section": "shorts", "local": null
  },
  "restrictions": [ {
    "rule": "r_…",
    "name": "No Shorts",                     // absent when empty
    "reason": "Blocked by rule",             // optional short explanation
    "action": [ { "do": "block" } ],         // ordered by preference; browser enforces the first it supports
    "ends_at": 1796503600000                 // when the block lifts, if known
  } ],
  "hidden_sections": ["shorts"]              // section ids on activity.service to hide via CSS (absent when empty)
}
```

`bad_request` if `browser` is empty. Backends that do not implement browser endpoints return `unavailable`.

### `POST /browser/decide`

Check a site without changing the browser's last observation, usage tracker, or heartbeat. The request and response have the same shape as `/browser/observation`. The native host supplies its browser identity and sends only the domain, section and time of the check. A saved address or another window can therefore be checked without recording a visit.

### `POST /browser/heartbeat`

Report that the Killjoy extension is installed, enabled and whether it is allowed in private windows. Sent when the extension starts and every 30 seconds thereafter.

Body:

```jsonc
{
  "browser": "firefox",
  "enabled": true,
  "incognito_allowed": false,
  "extension_version": "0.1.0",  // optional
  "at": 1796500000000
}
```

Response:

```jsonc
{
  "now": 1796500000000,          // the node's current time estimate
  "can_decide": true             // supports /browser/decide, false if absent
}
```

`bad_request` if `browser` is empty. Backends that do not implement browser endpoints return `unavailable`.

## The `killjoy` command

`killjoy` is a client of the socket. It prints plain aligned text by default (durations as `1h 20m`, times in the local zone), the raw response with `--json`, and exits non-zero with a message on failure, including when the service isn't running. `--socket` overrides the socket path.

| Command | Calls |
|---|---|
| `killjoy status` | `GET /status` |
| `killjoy account create --relay --signup-token --device-name` | `POST /account` |
| `killjoy account status` | `GET /account/status` |
| `killjoy account sign-in [--no-open --accounts-url --device-name]` | Binds an ephemeral `127.0.0.1:<port>/return` listener when a browser can open, calls `POST /account/link/start` with `return`, opens the browser, forwards `?link=&code=` to `POST /account/link/complete`, and waits for `GET /account/link`; falls back to printing the URL and check code with `--no-open` or no browser |
| `killjoy account attach [--no-open --accounts-url]` | Same as `sign-in`, with `purpose: "attach"` for an existing account |
| `killjoy account detach [--yes]` | Prompts unless `--yes`, then `POST /account/detach` |
| `killjoy account cancel` | `POST /account/link/cancel` |
| `killjoy pair start --relay --device-name` | `POST /pairing/start`, then polls `GET /pairing` each second until done, failed or expired |
| `killjoy pair accept <code> [--kind --read --write --rule-cap --expires --yes]` | `POST /pairing/inspect` (displays kind, name and grant summary and prompts unless `--yes`), then `POST /pairing/accept` |
| `killjoy pair join <code> --relay --device-name` | `POST /pairing/join`, then polls `GET /pairing` as `killjoy pair start` does |
| `killjoy pair cancel` | `POST /pairing/cancel` |
| `killjoy person invite` | `POST /persons/invite` |
| `killjoy person admit <code>` | `POST /persons/admit` |
| `killjoy devices` | `GET /devices` |
| `killjoy device revoke <id>` | `POST /devices/{id}/revoke` |
| `killjoy device release <id> [--yes]` | Says what giving up a device's missing rules does and prompts unless `--yes`, then `POST /devices/{id}/release` |
| `killjoy releases` | `GET /releases` |
| `killjoy release cancel <event>` | `POST /releases/{event}/cancel` |
| `killjoy proposals` | `GET /proposals` |
| `killjoy proposal accept <event>` | `POST /proposals/{event}/accept` |
| `killjoy proposal decline <event> [--reason <text>]` | `POST /proposals/{event}/decline` |
| `killjoy usage [--from --to --by --active]` | `GET /usage/summary`, default from the start of today to now, by category |
| `killjoy usage detail [--from --to --device --app --service --category --limit --active --flood]` | `GET /usage/detail` |
| `killjoy events [--type --class --sender --from --to --limit --latest]` | `GET /events` |
| `killjoy event add <type> --data <json> [--time]` | `POST /events` |
| `killjoy watch [--type]` | `GET /watch` |
| `killjoy rules` | `GET /rules` |
| `killjoy rule add <file.json or ->` | `POST /rules` |
| `killjoy limit`, `bedtime`, `focus`, `loop`, `earn`, `lock` | `POST /rules/from-template` with `daily_limit`, `bedtime`, `focus_session`, `break_the_loop`, `earn_it`, `lock_now` |
| `killjoy rule retire <id>` | `POST /rules/{id}/retire` |
| `killjoy rule accept <id>` | `POST /rules/{id}/accept` |
| `killjoy rule way <id>` | `GET /rules`: the block's way through and where it stands, in the Android app's words |
| `killjoy rule pass <id>`, `ask <id>`, `claim <id>` | `POST /rules/{id}/way` with `pass`, `ask` or `claim` |
| `killjoy unlock request <rule> [--note --expires-in]` | `POST /rules/{id}/unlock-requests` |
| `killjoy unlock list [--status --for-me --rule]` | `GET /unlock-requests` |
| `killjoy unlock grant/decline <event> [--note]` | `POST /unlock-requests/{event}/answer` |
| `killjoy agent pair --relay <url> --name <name> [--dir <dir>]` | Pairs a standalone `ClientKind::Agent` identity directly with the relay and writes `<dir>/agent.json` (mode 0600) |
| `killjoy agent status [--dir <dir>]` | Shows the paired agent's client id, grant summary and readable streams |
| `killjoy retirement cancel <event>` | `POST /retirements/{event}/cancel` |
| `killjoy map add/remove <member> --category or --service` | `POST /mappings` |
| `killjoy place list \| add-circle \| remove-circle \| add-wifi \| remove-wifi` | `GET /places`, `POST /places` |
| `killjoy context` | `GET /context` |
| `killjoy decide --app/--domain` | `GET /decide` |
| `killjoy attest <kind> [--subject --value --detail]` | `POST /attestations`; refuses `pass`, `scan` and `earned`, pointing to `killjoy rule pass`, `ask` or `claim` |
| `killjoy open [--print]` | Opens the dashboard, signed in (see [Loopback and the dashboard](#loopback-and-the-dashboard)) |
| `killjoy mcp [--max-retire-hours N] [--agent <dir>]` | The MCP server below (local `killjoyd` mode by default, or paired agent-identity mode against the relay with `--agent`) |
| `killjoy service install/uninstall/status` | Nothing: manages the systemd user unit for `killjoyd`; `status` also calls `GET /status`. See `docs/linux.md` |

Times on the command line are `now`, `today`, `yesterday`, `-2h` (that long ago), `HH:MM` (today), `YYYY-MM-DD`, `YYYY-MM-DD HH:MM` or milliseconds. Durations are like `90s`, `45m`, `1h20m`, `2d`. Matchers are `category:video`, `service:youtube`, `app:…`, `domain:…`, `section:youtube/shorts` or `device:c_…`. Actions are `block`, `block-close`, `inform`, `intent`, `grayscale`, `hide-section`, `hold-notifications`, `lock-out`, `wait:30s`, `slow:150` (kbps) or `task:math`. Template commands take `--target` (repeatable), `--all-except` or `--everything`, plus `--retire-delay` (default as for the templates above), `--name`, `--zone` and `--day-resets`. `killjoy limit` and `killjoy loop` default to `block-close`.

## MCP

`killjoy mcp` is an MCP server over stdio, built on the official Rust SDK (`rmcp`), that calls this API. Its tools advertise full JSON Schemas derived from `killjoy-model` and `killjoy-api` (including rules, templates and mappings) and return the API's response as structured content (and as JSON text); a refusal or an API error is a tool result with `isError: true` and a message the agent can read.

| Tool | Calls |
|---|---|
| `status()` | `GET /status`: current relay-clock time (`now`), timezone, device/person ids, capabilities and clock status |
| `usage_summary(from, to, group_by?, active?)` | `GET /usage/summary` |
| `usage_detail(from, to, device?, app?, service?, category?, limit?, active?, flood?)` | `GET /usage/detail` |
| `list_events(type?, from, to?, limit?, latest_first?)` | `GET /events` |
| `add_event(type, time?, data)` | `POST /events`, refusing anything but `app.*` types |
| `list_rules()` | `GET /rules`, including each block's `way_through` state, to read only |
| `decide(app?, domain?)` | `GET /decide`: resolved activity labels and currently restricting rules |
| `explain_rule(rule)` | `GET /rules/{id}/explain`: piece-by-piece breakdown of what a rule's target aggregates counted |
| `lookup_catalog(query?, category?, limit?)` | Built-in `killjoy-catalog`: search category paths, services, domains and site sections |
| `list_unlock_requests(status?, for_me?, rule?)` | `GET /unlock-requests` (or relay `rules` + own `ext` in `--agent` mode); defaults to `status: "open"`, `for_me: true` |
| `answer_unlock_request(request, decision, note?)` | `POST /unlock-requests/{event}/answer` (or seals `core/unlock_answer` to own `ext` in `--agent` mode) |
| `list_places()` | `GET /places`: named places, their zones, live match status and pending removals |
| `change_place(op, name, zone)` | `POST /places`: add or remove a circle or Wi-Fi zone on a named place |
| `get_context()` | `GET /context`: current device context entries, latest location fixes and matched places |
| `add_block(rule)` | `POST /rules`, refusing anything but a block within the limits below |
| `add_block_from_template(template, params)` | `POST /rules/from-template`, enforcing the same retirement cap (timed `focus_session` and `lock_now` templates must end within the cap) |
| `propose(add?, retire?, mapping?, place?, reason)` | `POST /events` with a `core/proposal`; `add` is filled in like `POST /rules` (new id, this device's person); `mapping` and `place` are checked before filing |

Run from a device's own account the MCP server has the device's full rights, so the server itself enforces the agent limits in the spec:

- It adds only blocks. An allow is refused, with a pointer to `propose`.
- A block's `retire.delay_ms` must be at most the cap: 24 hours unless started with a higher `--max-retire-hours`.
- A block may not set `retire.not_before` or `retire.approver`, which outlast any cap (the engine treats a capped client the same way), or need a newer `min_version` than the device understands.
- It can't use a way through: there is no tool for `POST /rules/{id}/way`, and `add_event` won't post the attestations a way through counts.
- It never starts retirements or cancels them, and `add_event` won't post `core/` types; changes of that kind go through `propose`, which files a `core/proposal` for a person to confirm on a device. The normal waits then apply.

A remote agent with its own key and grant is limited by its grant instead.

Live events use the MCP Events extension once the Rust SDK supports it (`rmcp` 3.12 doesn't). Until then `list_events` with a `from` time is the way to poll.

## Implementing the API

The node (`crates/killjoy-node`) implements `killjoy_api::Backend`, one async method per endpoint plus `watch`, and `killjoyd` serves it with `killjoy_api::server::serve_unix(path, backend, shutdown)`. The server checks request shapes before calling the backend (`NewEvent::check`, `DecideQuery::check`, ids in paths, `to` not before `from`) and applies the `/watch` type filter itself. The backend fills in a new rule's defaults with `NewRule::into_rule` and builds templates with `Template::into_rule`, so every implementation does both the same way. `killjoy_api::testing::FakeBackend` is an in-memory backend for tests of the server and its clients; it doesn't run the engine.
