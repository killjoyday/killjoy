# Local API

Each device's node serves readable data to apps and agents on that device. This is the open half of the system: what goes to the relay is encrypted, and what is served here is plain JSON.

## Transport

- **Unix socket** on Linux and macOS: `$XDG_RUNTIME_DIR/mast/mast.sock` (mode 600). Anything running as the same user is trusted with full access. This is what `mast` (the CLI) and the MCP server use.
- **Loopback TCP** on `127.0.0.1`, off by default, for clients that can't open a Unix socket, such as a browser extension. Every request then needs `Authorization: Bearer <token>`, where the token names a local client with a scope. Not built yet.
- On Android the same operations are reached in-process through `mast-ffi`.

Requests and responses are JSON over HTTP/1.1. Paths are under `/v1`. Errors are `{ "error": { "code": "…", "message": "…" } }`. Times are milliseconds since the Unix epoch. The request and response types live in `crates/mast-api`, shared by the server, the CLI and the MCP server.

## Endpoints

### Status and setup

| Method and path | Purpose |
|---|---|
| `GET /status` | Service state: version, platform and its capabilities, account and relay connection, clock offset, device id, outbox depth. |
| `POST /account` | Create an account on a relay. Body `{ "relay", "signup_token", "device_name" }`. Without an account the node runs standalone and stamps events itself. |
| `POST /pairing/start` | On a new device: returns `{ "code" }` to show, and begins waiting. Body `{ "relay", "device_name" }`. |
| `GET /pairing` | The state of a pairing this device started: `waiting`, `done` or `failed`. |
| `POST /pairing/accept` | On an existing device: admit the device showing this code. Body `{ "code" }`. |
| `GET /devices` | The account's clients, with kind, name, last heartbeat and capabilities. |

### Usage

| Method and path | Purpose |
|---|---|
| `GET /usage/summary?from&to&group_by` | Seconds of use grouped by `category`, `service`, `app` or `device`, across all devices this one has data for. |
| `GET /usage/detail?from&to&device&app&service&category&limit` | Individual foreground intervals. |
| `GET /events?type&stream_class&sender&from&to&limit&order` | Any stored events, decoded. Events from `ext` streams carry `"trusted": false`. |
| `POST /events` | Add an event of an `app.*` type to this client's `ext` stream. Body `{ "type", "time", "data" }`. |
| `GET /watch?type` | Server-sent events: each stored event as it arrives, plus `decision` and `rules` change notices. |

### Rules

| Method and path | Purpose |
|---|---|
| `GET /rules` | Every rule with its state: `in_force`, `lifted_until`, `retiring_at`, `retired`, and for allows, which blocks they currently win against. |
| `POST /rules` | Add a rule. Body is a `Rule` without `id`, `owner` and `subject`, which default to a new id and this device's person. Blocks apply at once. Allows wait as the spec describes. |
| `POST /rules/from-template` | Body `{ "template": "daily_limit" | "bedtime" | "focus_session" | "break_the_loop" | "earn_it" | "lock_now", "params": { … } }`. |
| `POST /rules/{id}/retire` | Ask to retire a rule. Returns when it will take effect. |
| `POST /retirements/{event}/cancel` | Cancel a pending retirement. |
| `POST /mappings` | Add or remove a member under a category or service. |
| `GET /decide?app&domain` | What the engine would do about this activity right now. |
| `POST /attestations` | Record that something happened on this device, such as a scanned tag. Body `{ "kind", "subject", "value" }`. |

## MCP

`mast mcp` is an MCP server over stdio that calls this API. Its tools:

| Tool | Calls |
|---|---|
| `usage_summary(from, to, group_by)` | `GET /usage/summary` |
| `usage_detail(from, to, device?, app?, service?, category?)` | `GET /usage/detail` |
| `list_events(type?, from, to)` | `GET /events` |
| `add_event(type, time, data)` | `POST /events` |
| `list_rules()` | `GET /rules` |
| `add_block(rule)` | `POST /rules`, refusing anything but a block |
| `propose(add?, retire?, reason)` | `POST /events` with a `core/proposal` |

Run from a device's own account the MCP server has the device's full rights, so the server itself enforces the agent limits in the spec: it adds blocks whose retirement delay is at most 24 hours unless started with a higher cap, and it never adds allows or starts retirements. A remote agent with its own key and grant is limited by its grant instead.

Live events use the MCP Events extension once the Rust SDK supports it. Until then `list_events` with a `from` time is the way to poll.
