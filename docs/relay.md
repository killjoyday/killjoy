# Relay limits, quotas and retention

The Killjoy relay (`relay/`) is a Cloudflare Worker with two SQLite-backed Durable Object classes (`Account` and `Pairing`), deployed at `relay.killjoy.day`. This document describes its rate limits, storage quotas, retention design, logging rules and rollout behaviour.

For deployment, local development and test commands, see [`relay/README.md`](../relay/README.md). For wire formats and endpoints, see [`docs/protocol.md`](protocol.md).

## Rate limiting mechanism and accuracy

Two mechanisms are used, matched to what each boundary needs:

1. **Per-address edge limits use Cloudflare's Workers Rate Limiting binding (`ratelimits` in `relay/wrangler.jsonc`).**
   - **Why not zone-level WAF rules:** the limits should travel with the code. The hosted relay answers only at `relay.killjoy.day`, where a zone rule would work, but a self-hosted deployment on `workers.dev` has no Cloudflare zone and would be left without limits.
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
| Stored event bytes per device | `MAX_CLIENT_BYTES` | `67108864` (64 MiB) | Per device | `507 quota_exceeded`, `quota: "client"` |
| Stored event bytes per app or agent | `MAX_LIMITED_CLIENT_BYTES` | `8388608` (8 MiB) | Per app or agent | `507 quota_exceeded`, `quota: "client"` |
| Stored event bytes of all apps and agents | `MAX_LIMITED_BYTES` | `33554432` (32 MiB) | Per account | `507 quota_exceeded`, `quota: "limited"` |
| Stored event bytes per account | `MAX_ACCOUNT_BYTES` | `268435456` (256 MiB) | Per account; devices together hold this less `MAX_LIMITED_BYTES` (224 MiB) | `507 quota_exceeded`, `quota: "devices"` |
| Youngest event a prune may delete | `PRUNE_MIN_AGE_MS` | `7776000000` (90 days) | Per prune request | Younger events are kept; the prune still succeeds |
| Accounts-service signup ticket public keys | `SIGNUP_TICKET_KEYS` | empty (disabled) | `POST /v1/accounts` | Comma-separated base64url Ed25519 public keys; accepts a valid, unexpired, unused `signup_ticket` in place of `signup_token`, otherwise `403 forbidden` |

Why these defaults:

- **Append rate (`1000` events / 60 s):** steady-state observation is ~2–60 events/min per device (`docs/node.md`). A ceiling of 1,000 events/min fits roughly four full 256-event catch-up batches per minute when a device comes back online, while keeping a runaway app or agent from flooding the account. Keep `APPEND_RATE_EVENTS >= 256` so a single maximum-size batch can always fit in a fresh window.
- **Per-device quota (`64 MiB`):** at ~0.7 KiB per encrypted envelope and ~200–500 events/day on an active desktop, 64 MiB holds roughly 6 months of single-device history while preventing one device from filling the whole account. A device that prunes keeps about 90 days of `detail` there (12–31 MiB) plus its slowly growing `rules`, `state` and `summary` events.
- **Per-account quota (`256 MiB`):** room for several active devices in one account while bounding Durable Object SQLite usage.
- **The share of apps and agents (`32 MiB` together, `8 MiB` each).** Apps and agents count against their own share of the account, and devices against the rest (224 MiB), so nothing an app or agent stores can stop a device sending a block, a cancellation, an acceptance or a heartbeat (`docs/security.md`, second review, finding 3). The numbers come from what limited clients write. The web app writes only when the person acts: a block, an allow, a retirement or a proposal, each about 1 KiB as an envelope. The SDK's `publish` is for an integration's own `app.*` events, such as one per workout or check-in, which a rule's `events` source can count; these are usually smaller. The MCP agent (`killjoy mcp`) works through a device's local API, so what it adds is the device's and doesn't count here. 8 MiB is 8,000 to 12,000 such envelopes: twenty actions a day for more than a year, or a few integration events a day for years. An app or agent can't prune, so one that reaches 8 MiB is admitted again (a new client and stream) and the old one revoked, which clears its stream. 32 MiB holds four apps or agents at their full limit, against the two or three a person usually uses, and is an eighth of the account, so devices keep room for three or more at their own full limit. An app or agent over its own limit gets `quota: "client"`; any of them while together they hold the share gets `quota: "limited"`; devices are unaffected by either.
- **Prune floor (`90 days`):** devices keep 90 days of history themselves, so the relay never deletes what a device still shows or counts, whatever a prune record asks. Raising it is always safe. Lowering it below the devices' history retention lets a device delete its own recent events from the relay; `just e2e-node` sets it to 1 ms on a local relay to see a prune free storage, and nothing else should.
- **Signup tickets (`SIGNUP_TICKET_KEYS`):** when set (comma-separated base64url Ed25519 public keys, supporting key rotation), `POST /v1/accounts` accepts `signup_ticket` (`payload_b64.sig_b64`, signed over `"killjoy/signup/v1\n" + payload_b64`) in place of `signup_token`. The relay checks that the signature verifies under one of the keys, `relay` matches the request origin, `exp` is ahead, and `jti` has not been used (tracked per-`jti` in the `Pairing` Durable Object namespace under key `"ticket:" + jti` until `exp` plus one minute, with no new Durable Object class or migration). `SIGNUP_TOKEN` keeps working alongside it.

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

- **Rust (`killjoy-sync`, `killjoy-node`):** `SyncError::Relay` and `SyncError::UnexpectedStatus` parse `Retry-After` (delta-seconds or IMF-fixdate, capped at 300 s) and mark `RateLimited` retryable. `ResumingSubscription` waits `max(backoff, retry_after)`. `killjoy-node`'s send loop waits `max(backoff, retry_after)` without cutting the wait short when new observations enter the outbox, `wait_for_pairing` waits `max(poll, retry_after)`, and `confirm_revocation` never treats `429` as revocation. Outbox events are never dropped.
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

In protocol v1, **the relay cannot tell which stream id is `rules`, `summary`, `state`, `detail`, or `ext`**. Core stream ids are derived as `HMAC-SHA256(account_secret, "killjoy/stream/v1\n" + class + "\n" + owner)`, and full device grants allow `"*"`. Even an app or agent grant that lists individual stream ids can include the `rules` stream if it holds rule rights. Nor can the relay read event types or see how long an active rule's aggregation window is.

### What may be deleted

- **A revoked app's or agent's own `ext` stream, all of it.** Its id is derived from the client, so the relay can tell it from every other stream; nothing a block depends on lives there; and the client can't add more. A device that may issue asks, with a clearing record (`docs/protocol.md`, "Clearing a revoked client's stream"). Only that client's events in it go.
- **Never anything in `rules`.** Removing a `core/rule`, `core/cancel` or `core/mapping` directly weakens or lifts blocks. Removing any counted `rules` event also breaks decision D's rules log carried in heartbeats: any device catching up or joining later would never match the sender's log and would block everything for good.
- **Nothing in `state` or `summary`, and no grant, revocation, stream key, wrapped key or prune record.** `state` carries approvals and proposal answers that are kept for good; what in it is replaced is already replaced through slots. `summary` carries one slotted total a day per device.
- **`detail` only as far as every device would delete it itself.** Devices keep 90 days of history (`HISTORY_RETENTION_MS`, see `docs/node.md`), and a device keeps its own usage longer when a rule reads further back (`Engine::prune`). A relay that deleted `detail` at a fixed age without knowing rule windows could drop usage a long-window rule still counts.
- **`replaced` tombstones once old.** Events with a `slot` replace their predecessor in `events`, and the predecessor's id goes to `replaced` (~100 bytes a row) so that sending it again returns its original `seq` instead of bringing it back. Only its sender can send it again. After 90 days the sender's outbox has long forgotten it, and a sender that wanted an old value back could as well sign it again, so the tombstone can go.

### Pruning: a device-signed watermark

The relay deletes events only when their sender asks, with a signed prune record (`docs/protocol.md`, "Pruning"). In short:

- **Who.** A `device` with `issue: true`, for its own events in one stream, signed under `"killjoy/prune/v1"`. Apps and agents can't ask, and nobody can ask for another client's events, except a revoked app's or agent's own `ext` stream, which a device clears with a record naming itself as `issuer` (below). The SDK has no call for it.
- **What.** Events in that stream from that client below the record's `before`, and only those the relay stamped at least 90 days (`PRUNE_MIN_AGE_MS`) before it registers the record, plus that client's `replaced` rows as old. The node asks only for its own `detail` stream, with `before` at the lowest `seq` it still stores there, after its daily prune.
- **What it reveals.** That one stream is the client's `detail` stream, which the relay could already guess from who sends to it and how much.
- **A dishonest asker.** The relay can't check that the stream is `detail`; devices can, from the account secret. They read the newest record of each client and stream with the grants. A record naming any other stream puts its client among those whose rules a device doesn't hold, for good, so the account blocks everything rather than miss a rule. What else a device could delete of its own (old usage, its own past heartbeats) is about itself, and it could already report anything it likes about itself.
- **A dishonest relay.** Deleting `rules` events without being asked is decision D: the sender's heartbeat still counts them, so devices block everything until they hold them. Deleting `detail`, `state` or `summary` events without being asked loses history and, for `state`, approvals or answers to proposals, which makes things stricter: an approval missing means a retirement waits. That is the same as a relay that stops delivering, which Killjoy does not try to stop.
- **Quotas.** The deletion lowers `client_usage` and `quota_state.total_bytes` in the same transaction, so a client or account at quota can send again once it has freed enough. The answer says what was freed and what is stored now.

### Clearing a revoked app's or agent's stream

A record with an `issuer` asks the relay to delete all of a revoked app's or agent's events in its own `ext` stream, whatever their age (`docs/protocol.md`, "Clearing a revoked client's stream"). The relay checks everything itself: the issuer is the caller and a device that may issue, the client is revoked and has only app or agent grants, and the stream is the one derived from the client's id (`extStreamFor`), which no `rules`, `state`, `summary` or `detail` stream can be. It deletes only that client's events there (a device's events in the stream stay), and that client's slot-replacement records in it, and lowers the counters, which frees the share of apps and agents. `before` may be past the head, since the client can't add more; the node sends 2^53 − 1. The node clears a client's stream right after revoking it and, if that failed, after each daily prune; it remembers which it has cleared, and takes a listed record from another device as done.

Other designs considered:

- **Deleting a client's events when its revocation is registered.** The relay can't tell a client's `ext` stream from `rules` by itself (an agent with rule rights writes both), so it would have to delete everything or nothing. A derived id makes the one stream recognisable instead.
- **Telling the relay which stream is `ext` in the grant.** A device could then name `rules` as an app's `ext` stream, and the relay couldn't tell. A derived id can't be steered.
- **Clearing with the 90-day floor.** That keeps the share full for 90 days after a revocation, for no gain: nothing a block depends on is in the stream.

The other design considered for pruning, a retention class declared on stream key records, was not taken: it reveals every stream's class to the relay up front, ties rule windows to the relay's retention, and existing streams have records without it that can't be changed.

### What is built now (quota enforcement)

`Account` tracks exact stored envelope bytes in two SQLite tables (`quota_state` for account totals and `client_usage` per sender):

- On `POST /v1/accounts/{a}/events`, each new event's net byte delta (`newBytes - replacedSlotBytes`) is checked inside the append transaction against the caller's own limit (`MAX_CLIENT_BYTES` for a device, `MAX_LIMITED_CLIENT_BYTES` for an app or agent) and against its share: what all apps and agents hold together against `MAX_LIMITED_BYTES`, or what all devices hold together (the account's total less what apps and agents hold) against `MAX_ACCOUNT_BYTES - MAX_LIMITED_BYTES`. A client counts as an app or agent if its first grant (earliest registered, then by `rowid`) is one: a client keeps the kind of its first grant, and the relay refuses a grant that changes it (`docs/protocol.md`, "Grants"). A later grant of another kind stored before that rule counts for nothing, so another member's device can't move one of this person's devices into the apps' share. What apps and agents hold is summed from `client_usage` and the grants on each append; accounts have few clients.
- If any event in a batch would push the client or its share over quota (`delta > 0`), the entire batch transaction rolls back atomically and the relay returns `507` `{ "error": { "code": "quota_exceeded", "quota": "client" | "limited" | "devices", "message": "..." } }`. No partial batch is stored, `seq` does not advance, and nothing is broadcast.
- **Slot replacements with `delta <= 0`** (such as a heartbeat or contribution replacing its previous value without growing storage) **still succeed when at quota**, so liveness and shared-aggregate updates keep working.
- **Idempotent retries** of already-stored or already-replaced event ids add `0` bytes and still return their original `seq` and `received`.
- Quota counters measure live `events.envelope` bytes (`LENGTH(CAST(envelope AS BLOB))`). `replaced` tombstones are not counted; pruning removes the old ones.
- A prune (above) subtracts what it deletes from both counters in its own transaction.

### What clients do on quota refusal

- **Device (`killjoy-node`):** refusing the whole append request with `507 quota_exceeded` (rather than per-event `rejected`, which `killjoy-store` marks permanently failed) ensures `killjoy-node` keeps all unsent events in its local outbox, records the error in `status.relay_error`, backs off up to 60 s, never marks itself revoked, and continues enforcing all rules locally. It also sends its prune watermark at once, at most once an hour, rather than waiting for its daily prune. That is safe because the watermark is the same one it would send after the prune: it covers only what the device has already deleted itself.
- **SDK (`sdk/ts`):** throws `RelayError` with `relayCode === "quota_exceeded"`, `status === 507`, `retryable === false` and `quota` saying which limit, so apps and agents surface the quota failure immediately without spinning. For `quota: "limited"` the message says that the account's apps and agents have used their share and that revoking unused ones on a device frees it. It is never taken as a revocation: the client keeps its grant and reads as before.

## No URL logging (decision J)

WebSocket subscriptions carry authentication parameters (`killjoy_client`, `killjoy_time`, `killjoy_sig`) in the URL query string. The relay avoids logging URLs in two layers:

- `relay/wrangler.jsonc` sets `observability.redact_query_string: true` (stripping query strings from Cloudflare logs and traces) and `observability.logs.invocation_logs: false` (disabling automatic per-request URL invocation logs).
- The relay samples 1% of traces to bound ingestion costs. This can miss individual failures. Error logs keep their own sampling policy.
- `relay/src/http.ts` logs only unhandled exceptions via `redactErrorForLog`, which strips any `?query` substring before writing to `console.error`. Request handlers and rate-limit error paths never log `request.url` or query parameters.

## Deploying and rolling back

### Impact on existing clients

- **Normal usage:** existing clients operating within the defaults (<= 1 pairing/min, <= 1,000 events/min, < 64 MiB/client, < 256 MiB/account) see no behaviour change.
- **Existing clients hitting `429` before upgrading:** older `killjoy-sync` and `sdk/ts` builds already classify `429 rate_limited` as retryable, keep outbox events, and never treat `429` as revocation. Upgrading adds `Retry-After` compliance so they wait the full window instead of retrying earlier on exponential backoff.
- **Existing clients hitting `507 quota_exceeded` before upgrading:** older `killjoy-sync` builds fall back to `SyncError::UnexpectedStatus { status: 507, body }` (events stay in the outbox, surfaced in `status.relay_error`, not treated as revocation); older `sdk/ts` builds receive `RelayError(null, 507, ...)`. Upgrading parses `QuotaExceeded` / `"quota_exceeded"` cleanly.
- **Pruning:** a new route, `POST /v1/accounts/{a}/prunes`, and a new `prunes` list in `GET /v1/accounts/{a}/grants`. Clients from before it never call the route and ignore the list (every client reads that response leniently). Reads skip deleted `seq`s as they already skip replaced ones. Nothing is deleted until an updated device asks, and then only its own `detail` events older than 90 days and its own `replaced` rows as old.
- **Shares of apps and agents:** two new settings with defaults (`MAX_LIMITED_CLIENT_BYTES`, `MAX_LIMITED_BYTES`) and a new `quota` field in `507` errors, which older clients ignore (they still see `quota_exceeded`). On existing accounts the counters already exist; what apps and agents hold is summed from them on each append, so nothing is migrated. An account whose apps and agents already hold more than 32 MiB together, or one of them more than 8 MiB, keeps all of it: nothing is deleted, and they can't add more until revoked ones are cleared. Its devices get their full 224 MiB whatever the apps hold, so such an account's total can exceed 256 MiB until then. A device on an account where devices already hold more than 224 MiB (only possible if apps held almost nothing) is refused until it prunes, as at the old account limit.
- **Clearing:** a new form of prune record (with `issuer`), accepted only by this relay. Apps and agents admitted by an updated device get a derived `ext` stream and can be cleared once revoked; those admitted before keep a random one and can't. An older device ignores a listed clearing record (its signature isn't the cleared client's). An older SDK client is admitted the same way: it uses whatever `ext_stream` the pairing answer names.
- **A client keeps the kind and person of its first grant:** `POST /grants` refuses with `forbidden` a grant that gives a client another kind or person than its earliest registered grant. No honest flow registers one: a revoked client rejoins with a new key, an app or agent is never re-admitted with its old key once joined, and a device moving from standalone onto an account has no earlier grant. An account that already holds such a pair keeps both in its table and its listing, nothing is migrated, and the relay judges the client by its first grant alone: it authenticates with the newest of the grants that keep the first one's kind and person, and counts in the apps' share only if the first was an app or agent. For the pair the third review describes (a device's own grant, then another member's `app` grant for it), the device counts as a device again and its bytes move back from the apps' share to the devices'. Keeping the first is the safe choice: on an honest relay the first grant is the one its own person's device made, and a grant that changes it can only come later; taking the newest, as before, is what let another member recast the device. A client whose first-kind grants have all expired or run out, and which held only the later one, would be refused; no honest flow makes such a client.
- **Pre-existing `Account` Durable Objects:** the `prunes` table is created when the first prune is registered or the grants are listed; no existing table is altered. `quota_state` and `client_usage` are created lazily as separate tables on the first append and backfilled once from `events` inside the transaction. No existing table (`meta`, `events`, `replaced`, etc.) is altered.

### Rolling back

Running `pnpm exec wrangler rollback` in `relay/` is safe:

- Edge `ratelimits` bindings are removed with the rolled-back Worker version.
- Existing `Account` Durable Objects keep working under the older code because no existing table schema was changed; the older code simply ignores `quota_state` and `client_usage`.
- Shares and clearing stop: the older code counts every client against `MAX_CLIENT_BYTES` and `MAX_ACCOUNT_BYTES` again (apps and agents back at 64 MiB each and able to fill the account), ignores the two new settings, and refuses clearing records with `forbidden` (it ignores `issuer`, so it sees a device asking for another client's events); updated nodes try again after their next daily prune. What was cleared stays deleted; it was only revoked clients' own streams. Updated devices keep deriving `ext` ids for new apps, which the older relay doesn't mind.
- The kind-and-person rule stops: the older code registers a grant that changes a client's kind or person again, takes the newest valid grant as the one in force, and counts a client in the apps' share if any of its grants is an app's. Grants registered meanwhile are unchanged. Devices and the SDK still judge every client by its first grant, so a grant registered while rolled back changes nothing for them, as before this change for devices.
- Pruning stops: the older code answers `POST /prunes` with `not_found`, which updated nodes take as a relay without pruning, and lists no `prunes`. What was already deleted stays deleted; it was only events every device had deleted itself. The `prunes` table is left as it is and is read again on redeploy.
- If the new version is later deployed again, `ensureQuotaCounters` compares `quota_state.seq` against `meta.seq` and automatically recomputes `client_usage` and `quota_state` from `events` if any appends happened while rolled back.

## Packed event storage (off by default)

`PACKED_ACCOUNTS` is a comma-separated list of exact account ids. Empty by default, with no wildcard. New accounts named there start packed. Listing an existing account only authorizes an explicit internal Account binding call, `changeEventStore(account, true)`. There is no public migration route. The operator must target the matching named object. Removing a name never changes an existing object's storage format. The presence of the `packed_v1` table selects the store after eviction.

The open row holds the head, last receipt time, quota counters and a bounded tail. Day, size and count boundaries seal pages by upper sequence. Slot retirement and authorized pruning can rewrite sealed pages. Pruning merges adjacent survivors under the later sequence bound when they fit. Id and slot suffixes locate candidate pages. Only an exact match counts. A retired slot keeps a receipt without its body. Quotas count the reconstructed wire envelope, including sequence and stamp. A transaction commits counters and history together before delivery. Grant, revocation, stream key, prune evidence and pairing storage are unchanged.

Conversion streams both live envelopes and replaced ids in sequence order within a single synchronous storage transaction. Rollback uses the same binding with `false` while the account remains selected. It reconstructs both legacy tables and counters from **current** packed history, including subsequent appends, holes and prunes. Verify head, exact retry receipts, quota counters, signed prune records and filtered cursors before removing the name. Never run an older binary against packed objects. Reverse every conversion first. There is no parallel writer or automatic fallback to old rows. Conversions must fit one object's CPU and storage limits. Rehearse representative sizes locally before selecting any cohort. A failed conversion must be investigated before retrying.

## Signed subscription requests (off by default)

`SOCKET_ACCOUNTS` selects exact comma-separated account ids independently of storage. Empty disables new offers. An existing socket also checks the list for every signed call. Removing an account makes calls fall back to HTTP. See the [wire format](protocol.md#optional-signed-calls-on-a-subscription) and [local evidence and rollback procedure](relay-rollout.md).
