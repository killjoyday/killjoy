# Relay limits, quotas and retention

The Mast relay (`relay/`) is a Cloudflare Worker with two SQLite-backed Durable Object classes (`Account` and `Pairing`), deployed on `workers.dev` without a Cloudflare zone. This document describes its rate limits, storage quotas, retention design, logging rules and rollout behaviour.

For deployment, local development and test commands, see [`relay/README.md`](../relay/README.md). For wire formats and endpoints, see [`docs/protocol.md`](protocol.md).

## Rate limiting mechanism and accuracy

Two mechanisms are used, matched to what each boundary needs:

1. **Per-address edge limits use Cloudflare's Workers Rate Limiting binding (`ratelimits` in `relay/wrangler.jsonc`).**
   - **Why not zone-level WAF rules:** the relay runs on `workers.dev` (`mast-relay.callumalpass.workers.dev`) with no Cloudflare zone, and self-hosted deployments on `workers.dev` have no zone either.
   - **Why not a per-IP Durable Object:** routing every request through a second Durable Object per IP would double Durable Object requests and add cross-region latency to healthy authenticated sync traffic. The Workers Rate Limiting binding runs locally in each Cloudflare edge location (colo) with no Durable Object overhead, and stops pairing, signup and unsigned account floods before waking `Pairing` or `Account`.
   - **Accuracy and trade-offs:** Workers Rate Limiting counters are **per-colo and eventually consistent** (updated asynchronously in the background). A caller spread across multiple edge locations can get up to `limit` per colo per period, and tight bursts can slightly exceed the configured number while counts sync. Periods are fixed at `10` or `60` seconds, and the binding only supports check-and-increment (`limit()`), not peek-only queries. Because of that, failed-authentication counting (`RL_AUTH_FAIL`) runs only when authentication fails (missing credentials at the Worker edge, or a `401` returned from `Account`), so authenticated requests from another device behind the same NAT IP are never counted against it or blocked. The trade-off is that signed-but-invalid requests to an existing account still reach `Account` to verify before being answered with `429` once over the limit; completely unsigned requests are rejected at the Worker edge.
   - Client addresses come from Cloudflare's `CF-Connecting-IP` header only; `X-Forwarded-For` is ignored because callers can spoof it.

2. **Per-client append rate and storage byte quotas run inside the `Account` Durable Object.**
   - Every authenticated request for an account is already serialized through that account's single `Account` Durable Object, so per-client append rate and storage byte quotas are **strictly accurate** with no extra network hop.
   - Per-client append rate (`ClientAppendLimiter`) is kept in the Durable Object's memory (a fixed window per client) so a rate-limited client cannot cause SQLite write amplification on rejected appends.
   - Storage byte counters (`quota_state` and `client_usage`) live in SQLite alongside `events` and are updated inside the same synchronous transaction as every append.

## Limits and defaults

All operational limits live in `relay/wrangler.jsonc` (with fallback defaults in `relay/src/limits.ts`). Protocol structural ceilings live in `relay/src/protocol.ts` and `relay/src/account.ts`.

### Per-address edge limits (`ratelimits` in `relay/wrangler.jsonc`)

| Limit | Binding | Default | Scope | Answer when limited |
|---|---|---|---|---|
| Pairing mailbox (`/v1/pairings/*`, GET and PUT) | `RL_PAIRING` | `120` requests / `60` s | Per IP | `429 rate_limited`, `Retry-After: 60` |
| Account creation (`POST /v1/accounts`) | `RL_SIGNUP` | `10` requests / `60` s | Per IP | `429 rate_limited`, `Retry-After: 60` |
| Failed authentication (missing credentials, bad signature, unknown client, revoked/expired client) | `RL_AUTH_FAIL` | `20` failures / `60` s | Per IP | `429 rate_limited`, `Retry-After: 60` |

Why these defaults:

- **Pairing (`120 / 60s`):** a joining device polls `GET /v1/pairings/{id}/response` every 2 seconds (30/min) plus 1 `PUT`, and an admitting device on the same NAT adds 2 requests (about 33/min for one pairing). `120 / 60s` lets a household pair two or three things at once, a phone, a laptop and a browser, without any of them waiting out a window, while keeping code-guessing and unauthenticated mailbox creation slow (pairing codes are also 80 bits and expire after 10 minutes).
- **Account creation (`10 / 60s`):** account creation is rare; 10/min leaves room for retries or setting up family accounts behind one NAT while limiting signup spam even if `SIGNUP_TOKEN` is unset.
- **Failed authentication (`20 / 60s`):** authenticated requests never increment `RL_AUTH_FAIL`. Twenty failures per minute leaves room for clock-skew retries (the SDK syncs clock and retries once) while slowing revoked or misconfigured clients that keep failing.
- **`GET /v1/time`** is not limited by these rules so devices can always check clock skew (for example when distinguishing clock skew from revocation).

### Authenticated per-client and per-account limits (`vars` in `relay/wrangler.jsonc`)

| Limit | Config key | Default | Scope | Answer when exceeded |
|---|---|---|---|---|
| Append event rate | `APPEND_RATE_EVENTS` / `APPEND_RATE_WINDOW_MS` | `1000` events / `60000` ms | Per authenticated client | `429 rate_limited`, exact `Retry-After` in seconds |
| Stored event bytes per client | `MAX_CLIENT_BYTES` | `67108864` (64 MiB) | Per authenticated client | `507 quota_exceeded` |
| Stored event bytes per account | `MAX_ACCOUNT_BYTES` | `268435456` (256 MiB) | Per account | `507 quota_exceeded` |

Why these defaults:

- **Append rate (`1000` events / 60 s):** steady-state observation is ~2–60 events/min per device (`docs/node.md`). A ceiling of 1,000 events/min fits roughly four full 256-event catch-up batches per minute when a device comes back online, while keeping a runaway app or agent from flooding the account. Keep `APPEND_RATE_EVENTS >= 256` so a single maximum-size batch can always fit in a fresh window.
- **Per-client quota (`64 MiB`):** at ~0.7 KiB per encrypted envelope and ~200–500 events/day on an active desktop, 64 MiB holds roughly 6 months of single-device history while preventing one client from filling the whole account.
- **Per-account quota (`256 MiB`):** room for several active devices in one account while bounding Durable Object SQLite usage.

### Structural protocol limits (fixed by `docs/protocol.md`)

| Limit | Value | Where checked | Answer when exceeded |
|---|---|---|---|
| Event envelope JSON | `64 KiB` (`65536` bytes) | Per event in `Account.append` | Rejected in batch with `code: "too_large"` |
| Events per append request | `256` events | `Account.append` | `413 too_large` |
| Append request body | `256 * 64 KiB + 64 KiB` | Streaming cap in `readBody` | `413 too_large` |
| Other request bodies | `64 KiB` | Streaming cap in `readBody` | `413 too_large` |
| Wrapped stream key | `1 KiB` decoded | `Account.putWrapped` | `413 too_large` |
| Pairing box | `4 KiB` decoded (`8 KiB` body) | `index.ts` / `Pairing` | `413 too_large` |
| Read page size | `1000` events or ~`4 MiB` | `Account.read` | Sets `more: true` |
| Subscribe backlog per connection | ~`8 MiB` | `Account.subscribe` | Closes with `4008` so client resumes |

### Answers when limited

Every `429` response includes:

- HTTP status `429`
- `Retry-After: <seconds>` (positive integer seconds)
- `Access-Control-Expose-Headers: retry-after` so browser clients can read `Retry-After`
- The relay's standard error body: `{ "error": { "code": "rate_limited", "message": "..." } }`

Clients:

- **Rust (`mast-sync`, `mast-node`):** `SyncError::Relay` and `SyncError::UnexpectedStatus` parse `Retry-After` (delta-seconds or IMF-fixdate, capped at 300 s) and mark `RateLimited` retryable. `ResumingSubscription` waits `max(backoff, retry_after)`. `mast-node`'s send loop waits `max(backoff, retry_after)` without cutting the wait short when new observations enter the outbox, `wait_for_pairing` waits `max(poll, retry_after)`, and `confirm_revocation` never treats `429` as revocation. Outbox events are never dropped.
- **TypeScript SDK (`sdk/ts`):** `RelayError` parses `Retry-After` into `retryAfterMs` (capped at 5 minutes). `RelayClient` automatically waits and retries `429` up to twice when `retryAfterMs <= 60 s`. `Subscription` probes failed upgrades without auto-retrying, never treats `429` as revoked, and waits `max(backoff, retryAfterMs)` before reconnecting. `waitForAdmission` waits `max(pollMs, retryAfterMs)`.

### How an operator changes limits

1. Edit `relay/wrangler.jsonc`:
   - Change `ratelimits[*].simple.limit` or `simple.period` (`10` or `60`) for edge limits. Keep the matching `RL_*_PERIOD_S` in `vars` equal to `simple.period` so `Retry-After` matches the window.
   - Change `APPEND_RATE_EVENTS`, `APPEND_RATE_WINDOW_MS`, `MAX_CLIENT_BYTES`, or `MAX_ACCOUNT_BYTES` in `vars`.
2. If bindings or env vars changed shape, run `pnpm types` in `relay/` to update `worker-configuration.d.ts` and check `pnpm typecheck`.
3. Deploy with `pnpm exec wrangler deploy` (see `relay/README.md`).

For local integration test suites that create many accounts or pairings from localhost, use the `test` Wrangler environment (`pnpm exec wrangler dev --env test`), which raises the per-IP and append-rate ceilings to `100000 / 60 s`. `relay/vitest.config.ts` and `sdk/ts/test/support/global-setup.ts` use `test` by default; `relay/test/limits.test.ts` tests the limits directly with small bounds and window recovery.

## Storage quota and retention design

Decision I in `docs/security.md` requires designing per-client storage quotas together with retention, because both have to answer what the relay may delete without weakening a block.

### What the relay can and cannot know

The relay never sees `account_secret` or any stream private key. For each stored event in `events`, the relay knows only:

- `sender` (client id) and the sender's grant (`kind`, `person`, and `streams` — note that full device grants use `"*"` rather than listing stream ids)
- `stream` (an opaque `s_...` id)
- `slot` (present or absent; opaque keyed hash)
- stored `envelope` byte length
- `received` (the relay's own stamp) and `seq`

In protocol v1, **the relay cannot tell which stream id is `rules`, `summary`, `state`, `detail`, or `ext`**. Core stream ids are derived as `HMAC-SHA256(account_secret, "mast/stream/v1\n" + class + "\n" + owner)`, and full device grants allow `"*"`. Even an app or agent grant that lists individual stream ids can include the `rules` stream if it holds rule rights. Nor can the relay read event types or see how long an active rule's aggregation window is.

### What the relay may and may not delete

- **Never delete from `rules`.** Removing a `core/rule`, `core/cancel` or `core/mapping` directly weakens or lifts blocks. Removing any counted `rules` event also breaks Decision D's running `rules` log hash carried in heartbeats: any device catching up or joining later would never match the sender's log and would enter fail-closed lock-out permanently.
- **Do not delete `detail` or `ext` blindly.** Devices prune local `detail` history after 90 days (`HISTORY_RETENTION_MS`, see `docs/node.md`), *except* `Engine::prune` keeps any longer window an active rule reads. A relay that deleted `detail` at a fixed age without knowing active rule windows could drop usage a long-window rule still counts.
- **Slotted events replace themselves.** Events with a `slot` (`core/total`, `core/contribution`, `core/heartbeat`, `core/capabilities`, `core/snapshot`, `core/directory`) already delete their predecessor from `events` on replacement, keeping only the latest per `(stream, sender, slot)`. Their ids are recorded in `replaced` (~100 bytes/row) so retrying an old id returns its original `seq` and cannot resurrect the replaced event. Pruning `replaced` requires a safe replay horizon so an old replaced event can never be accepted again as new.

### Why relay-side deletion is omitted here

Because protocol v1 gives the relay no safe way to distinguish `rules` from `detail` or `ext`, and no way to know active rule windows, **automatic relay-side deletion is intentionally left out of this change**. Deleting events without knowing the stream class risks deleting a block or tripping Decision D's rules-log lock-out.

Two safe designs for adding relay-side retention later (as a protocol addition):

1. **Device-signed prune watermark (recommended):** a device with `issue: true` periodically signs a prune request naming `(account, stream, before_seq)` for streams it knows are safe to trim (never `rules`, and never inside any active rule window, e.g. `detail` older than 90 days once no rule reads past it). The relay verifies the signature against a valid issuing device grant and deletes matching rows from `events`, updates `client_usage` and `quota_state`, and optionally compacts `replaced` once below a per-sender horizon. This keeps stream classes private from the relay until a device explicitly asks to prune a stream, and guarantees the relay never deletes `rules` or active rule history.
2. **Declared retention class on stream key records:** add a signed `retention` field (such as `"keep"` vs `"90d"`) to `StreamKeyPayload` (with `rules` and `summary` always `"keep"`). Simpler for the relay to execute via Durable Object alarms, but requires bounding rule windows to the retention period and reveals which stream ids are `detail`/`ext`.

### What is built now (quota enforcement)

`Account` tracks exact stored envelope bytes in two SQLite tables (`quota_state` for account totals and `client_usage` per sender):

- On `POST /v1/accounts/{a}/events`, each new event's net byte delta (`newBytes - replacedSlotBytes`) is checked against `MAX_CLIENT_BYTES` and `MAX_ACCOUNT_BYTES` inside the append transaction.
- If any event in a batch would push the client or account over quota (`delta > 0`), the entire batch transaction rolls back atomically and the relay returns `507` `{ "error": { "code": "quota_exceeded", "message": "..." } }`. No partial batch is stored, `seq` does not advance, and nothing is broadcast.
- **Slot replacements with `delta <= 0`** (such as a heartbeat or contribution replacing its previous value without growing storage) **still succeed when at quota**, so liveness and shared-aggregate updates keep working.
- **Idempotent retries** of already-stored or already-replaced event ids add `0` bytes and still return their original `seq` and `received`.
- Quota counters measure live `events.envelope` bytes (`LENGTH(CAST(envelope AS BLOB))`). `replaced` tombstone growth is tracked as part of the future retention design above.

### What clients do on quota refusal

- **Device (`mast-node`):** refusing the whole append request with `507 quota_exceeded` (rather than per-event `rejected`, which `mast-store` marks permanently failed) ensures `mast-node` keeps all unsent events in its local outbox, records the error in `status.relay_error`, backs off up to 60 s, never marks itself revoked, and continues enforcing all rules locally.
- **SDK (`sdk/ts`):** throws `RelayError` with `relayCode === "quota_exceeded"`, `status === 507`, and `retryable === false`, so apps and agents surface the quota failure immediately without spinning.

## No URL logging (decision J)

WebSocket subscriptions carry authentication parameters (`mast_client`, `mast_time`, `mast_sig`) in the URL query string. The relay avoids logging URLs in two layers:

- `relay/wrangler.jsonc` sets `observability.redact_query_string: true` (stripping query strings from Cloudflare logs and traces) and `observability.logs.invocation_logs: false` (disabling automatic per-request URL invocation logs).
- `relay/src/http.ts` logs only unhandled exceptions via `redactErrorForLog`, which strips any `?query` substring before writing to `console.error`. Request handlers and rate-limit error paths never log `request.url` or query parameters.

## Deploying and rolling back

### Impact on existing clients

- **Normal usage:** existing clients operating within the defaults (<= 1 pairing/min, <= 1,000 events/min, < 64 MiB/client, < 256 MiB/account) see no behaviour change.
- **Existing clients hitting `429` before upgrading:** older `mast-sync` and `sdk/ts` builds already classify `429 rate_limited` as retryable, keep outbox events, and never treat `429` as revocation. Upgrading adds `Retry-After` compliance so they wait the full window instead of retrying earlier on exponential backoff.
- **Existing clients hitting `507 quota_exceeded` before upgrading:** older `mast-sync` builds fall back to `SyncError::UnexpectedStatus { status: 507, body }` (events stay in the outbox, surfaced in `status.relay_error`, not treated as revocation); older `sdk/ts` builds receive `RelayError(null, 507, ...)`. Upgrading parses `QuotaExceeded` / `"quota_exceeded"` cleanly.
- **Pre-existing `Account` Durable Objects:** `quota_state` and `client_usage` are created lazily as separate tables on the first append and backfilled once from `events` inside the transaction. No existing table (`meta`, `events`, `replaced`, etc.) is altered.

### Rolling back

Running `pnpm exec wrangler rollback` in `relay/` is safe:

- Edge `ratelimits` bindings are removed with the rolled-back Worker version.
- Existing `Account` Durable Objects keep working under the older code because no existing table schema was changed; the older code simply ignores `quota_state` and `client_usage`.
- If the new version is later deployed again, `ensureQuotaCounters` compares `quota_state.seq` against `meta.seq` and automatically recomputes `client_usage` and `quota_state` from `events` if any appends happened while rolled back.
