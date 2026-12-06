# Mast wire protocol, version 1

This is the contract between devices, clients and the relay. `docs/spec.md` says what the system does and why; this file says what goes over the wire. The Rust types in `crates/mast-model` are the source of truth for JSON shapes. If this file and the code disagree, fix one of them in the same change.

## Conventions

- JSON, UTF-8.
- Binary values are base64url without padding (`b64`).
- Times are integer milliseconds since the Unix epoch (`ms`). The spec draft showed ISO strings; integers are simpler to compare across Rust, TypeScript and Kotlin.
- `base32` means RFC 4648 lower case without padding.
- `HKDF-SHA256(ikm, info = …)` uses no salt and produces 32 bytes.
- `\n` in a signing input is a single line feed. Signing inputs are UTF-8 strings built by concatenation, never serialized JSON, so no canonical JSON is needed.

## Identifiers

| Id | Form |
|---|---|
| Account | `a_` + base32(16 random bytes) |
| Client | `c_` + base32(SHA-256(signing public key)[0..16]) |
| Person | `p_` + base32(16 random bytes) |
| Stream | `s_` + base32(16 bytes), see "Streams" |
| Rule | `r_` + base32(16 random bytes) |
| Event | ULID (26 characters, Crockford base32, upper case) |

A client id is derived from its key, so an id can't be claimed by another key.

Where an id's form matters, readers check it. Every id joined into a signing input with line feeds (an envelope's `id`, `stream` and `sender`, and its `slot`) must have its exact form, or the envelope doesn't parse. In a signed grant, `client` must be derived from `sign_key`, `issuer` from the key that verifies the signature, and `account` must be the expected account. Every other id (a grant's `person` and the keys of its `streams`, the ids inside event bodies) is only compared with others and never joined into anything signed, so one in the wrong form matches nothing; the Rust model doesn't check those when it reads them. The relay checks the form of every id it stores, and the local API checks ids in its paths.

## Keys

Every client (device, app or agent) has:

- an Ed25519 signing key pair, and
- an X25519 encryption key pair.

Devices on one account also share a 32-byte **account secret**, handed over during pairing. The relay never sees it.

HPKE (RFC 9180) is used in base mode with DHKEM(X25519, HKDF-SHA256), HKDF-SHA256 and ChaCha20-Poly1305. An HPKE output is carried as `enc (32 bytes) || ciphertext`.

## Streams

A stream is an ordered set of events with one key pair per epoch. Core streams have ids derived from the account secret, so devices need no directory and the relay can't tell which stream is which:

```
stream id = "s_" + base32(HMAC-SHA256(account_secret, "mast/stream/v1\n" + class + "\n" + owner)[0..16])
```

| Class | `owner` | Carries |
|---|---|---|
| `summary` | empty | `core/total` |
| `rules` | empty | `core/rule`, `core/retire`, `core/cancel`, `core/mapping` |
| `state` | empty | `core/contribution`, `core/heartbeat`, `core/capabilities`, `core/attestation`, `core/snapshot`, `core/directory` |
| `detail` | client id of the device | `core/foreground`, `core/presence`, `core/usage`, `core/session`, `core/notification`, `core/context`, `core/receipt`, `core/report` |
| `ext` | none: the id is random | Whatever the connected app or agent adds, including `core/proposal` and `core/attestation` |

`ext` streams are listed in a `core/directory` event in `state`.

### Stream keys

Each stream epoch has an X25519 key pair. A device announces the public key with a signed record:

```json
{ "v": 1, "account": "a_…", "stream": "s_…", "epoch": 1, "enc_key": "b64", "issued_at": 0, "issuer": "c_…" }
```

carried as `payload_b64 + "." + sig_b64`, where the signature is Ed25519 over `"mast/streamkey/v1\n" + payload_b64` by the issuer, who must hold a valid device grant with `issue: true`. Clients verify this before encrypting to the key, so the relay can't substitute its own.

A record is judged at the client's current time when the client loads it (see "When now is" under Grants), not at its registration, which the relay doesn't list: its issuer must hold a valid device grant with `issue: true` then. A client encrypts to the newest epoch whose record passed. The SDK judges every record again on each refresh, so it stops encrypting to an epoch once its issuer is revoked or expires; the node keeps an epoch it has accepted until a newer one is announced, which the device that revokes another does at once by rotating. Reading is not limited this way: a reader keeps using the private keys wrapped to it for older epochs, since a wrong key can only stop it reading and every event is checked against its sender's grant anyway. The SDK also requires the record of such an epoch to be signed by a client of the account and to match the unwrapped key.

The private key is wrapped to each reader with HPKE: `info = "mast/keywrap/v1"`, `aad = stream + "\n" + epoch + "\n" + reader client id`, plaintext = the 32-byte X25519 private key in its clamped form (RFC 7748: the low three bits of the first byte cleared, the top bit of the last byte cleared and the bit below it set). Clamping doesn't change the key, but it fixes its bytes, so every implementation wraps the same plaintext; `testdata/vectors/stream_key.json` has an example.

Rotating a stream key means announcing epoch N+1 and wrapping it to the remaining readers.

## Events

```jsonc
{
  "id": "01JEF3K8Q2…",
  "stream": "s_…",
  "sender": "c_…",
  "epoch": 1,
  "slot": "b64",        // optional
  "body": "b64",        // HPKE output
  "sig": "b64",
  "seq": 1042,          // set by the relay
  "received": 1796500000000  // set by the relay
}
```

- **Body.** HPKE seal to the stream's public key for `epoch`. `info = "mast/event/v1"`. `aad = id + "\n" + stream + "\n" + sender + "\n" + epoch + "\n" + slot` (empty string when there is no slot). Plaintext is the JSON body `{ "type": "…", "time": ms, "data": { … } }`.
- **Signature.** Ed25519 by the sender over `"mast/event/v1\n" + id + "\n" + stream + "\n" + sender + "\n" + epoch + "\n" + slot + "\n" + b64(SHA-256(raw body bytes))`.
- **Slot.** Opaque to the relay. For one stream and sender, a new event with the same slot replaces the old one. Senders compute `b64(HMAC-SHA256(slot_secret, logical_key)[0..16])`, where `slot_secret = HKDF-SHA256(signing private key seed, info = "mast/slot/v1")`. A slot is 1 to 64 base64url characters; an empty slot is malformed, because it would sign the same as no slot. Only the core types the spec lists as replaced (`core/total`, `core/contribution`, `core/heartbeat`, `core/capabilities`, `core/snapshot`, `core/directory`) and non-core types may carry a slot. A device refuses any other core event that has one, such as a `core/rule`, since whoever sent it could delete it again by reusing the slot. The relay can't see types, so devices enforce this.
- **`seq`** is a per-account counter. A replaced event's successor gets a new `seq`.
- **`received`** is the relay's clock and is the reference for every delay in the rule model.
- **Clients check the relay's stamps.** `id`, `stream` and `sender` must have their exact forms, or the envelope is refused. In a read or a subscription, `seq` must rise strictly and `received` must not fall from one event to the next, and both must be present. A `received` more than 5 minutes ahead of the client's own clock is refused, in reads and in the answer to an append. A device also remembers the newest `received` it has processed and refuses a later event (higher `seq`) stamped earlier than that. Without these checks a relay could put a block off by stamping it far ahead, or let an allow skip a block's delay by stamping it in the past.

Body types are listed in `docs/spec.md` and defined in `crates/mast-model/src/event.rs`. A type only ever gains optional fields.

**Observation intervals.** `core/foreground` and `core/presence` describe `[time, time + duration_ms)` on the sending device's clock. A device merges heartbeats into intervals before sealing them (`docs/node.md`, "Observation"), so an interval is one event however many reports made it; none is longer than an hour, and a device's intervals of one type don't overlap.

```jsonc
// core/foreground
{ "duration_ms": 754250, "app": "org.mozilla.firefox", "domain": "youtube.com", "service": "youtube",
  "category": "video", "section": "shorts", "title": "…", "audible": true, "items": 12 }
// core/presence: state is "active", "idle" or "locked"
{ "duration_ms": 300000, "state": "idle" }
```

Only `duration_ms` (and `state`) are required. `audible` is omitted when false. `title` is sensitive and goes only in `detail` streams. Neither type may carry a slot.

### Rules log

A relay could hold back one device's `rules` events from another: a retirement, an allow's cancellation or a stricter mapping. So each `core/heartbeat` carries a `rules` field counting what its sender has sent there:

```json
"rules": { "count": 3, "hash": "b64" }
```

`count` is how many `core/rule`, `core/retire`, `core/cancel` and `core/mapping` events the sender has in the `rules` stream with a `seq` and `received` from the relay. `hash` is `b64(h(count))` over those events in `seq` order, where `h(0)` is 32 zero bytes and

```
h(n) = SHA-256("mast/rules-log/v1\n" || h(n-1) || id(n) || "\n" || decimal received(n))
```

A device holds a sender's log when its own copies of that sender's counted events, in `seq` order, number at least `count` and the first `count` of them hash to `hash`. Events it read but refused (for example, a mapping from a client without the capability) count as held. An event it can't decrypt is not held. The log covers `received`, so a relay can't hand over a backdated copy of an event it held back.

A device that doesn't hold the log in a device's latest heartbeat treats that device's rules as unreadable. Until it catches up, it enforces a block on everything that no allow lifts. It then reads the `rules` stream from the start and stores what it lacks. The relay sees only ciphertext and needs no change for this.

## Grants

A grant says what one client may do. It is `payload_b64 + "." + sig_b64`, with the signature over `"mast/grant/v1\n" + payload_b64` by the issuer.

```jsonc
{
  "v": 1,
  "account": "a_…",
  "client": "c_…",
  "sign_key": "b64",
  "enc_key": "b64",
  "kind": "device",              // device | app | agent
  "person": "p_…",               // whose client this is
  "name": "Pixel 9",
  "streams": { "*": ["append", "read"] },   // or per stream id
  "rules": { "add_block": { "max_retire_ms": null }, "add_allow": true, "retire": true },
  "issue": true,                 // may issue grants and stream key records; devices only
  "issued_at": 0,
  "expires_at": null,
  "issuer": "c_…"
}
```

- A **root grant** is self-issued (`issuer == client`) and is valid only if its `sign_key` is one of the account's roots, fixed when the account is created.
- Any other grant is valid if its signature verifies under the issuer's `sign_key`, the issuer's own grant is valid and has `issue: true`, it has not expired and its client has not been revoked. Chains are at most 4 long, counting the root grant and the client's own.
- **Only a grant with every right may have `issue`.** That is a `device` grant with `append` and `read` on `"*"` and `rules` of `{ "add_block": { "max_retire_ms": null }, "add_allow": true, "retire": true }`. Any other grant with `issue: true` is malformed. So nothing a client issues can be wider than what it holds itself.
- **A root holds its root grant and no other.** A grant for a client whose `sign_key` is a root is valid only if it is the self-issued root grant. Otherwise any device could register a narrower grant for the root, and as the newest it would apply.
- **Only a root grant may issue a grant for another person.** A grant's `person` must equal its issuer's `person` unless the issuer's grant is a root grant. A device can add devices, apps and agents for its own person, but can't make a client that speaks as someone else, for example as the approver of its own rules.
- "Valid" for an issuer means valid when the relay registered the grant it issued, using the `registered_at` times from `GET /accounts/{a}/grants`. A grant stays valid after its issuer expires or is revoked, as long as the issuer was valid at that moment.
- `rules` is absent for clients that may not touch rules. `add_block.max_retire_ms` caps the retirement delay of blocks the client adds; `null` means no cap. The relay ignores `rules`; devices enforce it.
- A **revocation** is `payload_b64 + "." + sig_b64` over `"mast/revoke/v1\n" + payload_b64`, with payload `{ "v": 1, "account", "client", "revoked_at", "issuer" }`, issued by a device with `issue: true`. A root can only be revoked by a root, so a stolen device can't take the account from its owner. A revoked client is refused at once. A revocation takes effect when the relay registers it and never earlier: what the client sent before that stands, and so do the grants it issued before that. `revoked_at` is the issuer's note of when it decided and decides nothing. If it could reach back, revoking a device with an early `revoked_at` would delete that device's blocks on every other device with no delay. `issued_at` is likewise only a claim, so a stolen key can't backdate grants. A grant registered in the same millisecond as the revocation counts as after it.

Precisely, whether a client holds a valid grant at time T is decided from the relay's `registered_at` times (as `GET /accounts/{a}/grants` lists them), because `issued_at` and `revoked_at` are only the issuer's claims. `testdata/vectors/grants.json` has a worked example.

- A grant registered after T is not valid at T. A grant is not valid at or after its `expires_at`.
- The issuer's grant is judged at the grant's `registered_at`, not at T, and must be a `device` grant with `issue: true`, and either a root grant or one for the same `person`. So a grant stays valid after its issuer is revoked or expires, if it was registered before.
- A chain counts every grant up to and including the root grant: root alone is 1, root → device → app is 3.
- A client is revoked from the `registered_at` of a valid revocation naming it. A revocation is valid if its signature verifies and its issuer held a valid `device` grant with `issue: true` at the revocation's `registered_at`, judged with only the revocations registered before it. Only a root may revoke a root.
- If several of a client's grants are valid at T, the most recently registered one applies.
- A grant's `client` must equal the id derived from its `sign_key`, and its `account` must be the account it is registered to.

**When now is.** An event is judged at its `received` time. Anything a client judges "now" (its own grant, which clients are valid, a stream key record before encrypting to it) is judged at its estimate of the relay's clock, but no earlier than the newest `registered_at` among the grants it has listed. The relay's clock has passed every registration, so an estimate a few milliseconds slow must not make a grant registered a moment ago look not yet valid.

## Request authentication

Every relay request except `GET /v1/time` and the pairing mailbox carries:

```
Mast-Client: c_…
Mast-Time: <ms>
Mast-Signature: b64(Ed25519 signature)
```

over `"mast/request/v1\n" + METHOD + "\n" + path-and-query + "\n" + time + "\n" + b64(SHA-256(body bytes))`. The relay rejects a time more than 5 minutes from its own. For WebSocket upgrades the same three values may be sent as query parameters `mast_client`, `mast_time` and `mast_sig`, which are excluded from the signed path: the other parameters keep their order and encoding, and the `?` goes too if none remain. Sign `/v1/accounts/a_…/subscribe?after=5`, then send `/v1/accounts/a_…/subscribe?after=5&mast_client=…&mast_time=…&mast_sig=…`.

## Relay API

All paths are under `/v1`. Errors are `{ "error": { "code": "…", "message": "…" } }` with a matching HTTP status: `bad_request` (400), `unauthenticated` (401), `forbidden` (403), `not_found` (404), `conflict` (409), `too_large` (413), `rate_limited` (429), `quota_exceeded` (507). A `429` response includes a `Retry-After` header (integer seconds), exposed to browsers via `Access-Control-Expose-Headers`.

| Method and path | Purpose |
|---|---|
| `GET /time` | `{ "now": ms }` |
| `POST /accounts` | Create an account. Body `{ "account", "root_grant", "signup_token" }`. Signed by the root key. `signup_token` must match the relay's `SIGNUP_TOKEN` secret when one is set. |
| `GET /accounts/{a}` | `{ "account", "roots": ["b64"], "created_at" }` |
| `POST /accounts/{a}/grants` | Register a grant. Body `{ "grant" }`. |
| `GET /accounts/{a}/grants` | `{ "grants": [{ "grant", "registered_at" }], "revocations": [{ "revocation", "registered_at" }] }` |
| `POST /accounts/{a}/revocations` | Body `{ "revocation" }`. |
| `PUT /accounts/{a}/streams/{s}/keys/{epoch}` | Announce a stream key. Body `{ "record" }`. Caller must be a device. |
| `GET /accounts/{a}/streams` | `{ "streams": [{ "stream", "epoch", "record" }] }`, every epoch of every stream the caller may append to or read. |
| `PUT /accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}` | Store a wrapped private key. Body `{ "wrapped": "b64" }`. Caller must be a device. |
| `GET /accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}` | `{ "wrapped": "b64" }`. Caller must be `{client}` or a device. |
| `POST /accounts/{a}/events` | Append up to 256 events. Body `{ "events": [envelope] }`. Returns `{ "accepted": [{ "id", "seq", "received" }], "rejected": [{ "id", "code" }] }`. Appending an id that already exists returns its original `seq`. |
| `GET /accounts/{a}/events?after={seq}&limit={n}&stream={s}` | Events with `seq > after` in streams the caller may read, oldest first. `limit` is at most 1000. `stream` may repeat. Returns `{ "events", "next", "more" }`. |
| `GET /accounts/{a}/subscribe?after={seq}` | WebSocket. See below. |

For each appended event the relay checks that the sender is the authenticated client, its grant allows `append` on the stream, the signature verifies and the stream epoch has been announced. A rejected event's `code` is `bad_request` (malformed), `too_large`, `forbidden` (another sender, no `append` grant, or a bad signature), `not_found` (epoch not announced) or `conflict` (the id is already used in another stream or by another sender). An id that was replaced through its slot still counts as existing: sending it again returns its original `seq` and `received` and doesn't bring it back.

Reads: asking for a `stream` the caller may not read is `forbidden`. `limit` of 0 is `bad_request`; values above 1000 are clamped to 1000. The relay may return fewer than `limit` events; `more` says whether more follow, and `next` is the `seq` of the last event returned (or `after` if none).

Writes return `{ "registered_at": ms }` (account creation returns the same shape as `GET /accounts/{a}`). Registering the same grant, revocation or stream key record again returns its original `registered_at`; a different record for an epoch that already has one is a `conflict`. A wrapped key may be replaced.

### Subscribe

After the upgrade the relay sends `{ "t": "hello", "now": ms, "head": seq }`, then the backlog after `after`, then live events, each as `{ "t": "events", "events": [envelope] }`. The client may send `{ "t": "ping" }` and gets `{ "t": "pong", "now": ms }`. The relay uses WebSocket hibernation, so idle connections cost nothing. Events are split across messages of about 512 KiB. The relay closes the socket with code 4003 when the client no longer has a valid grant. It sends at most about 8 MiB of backlog on one connection, then closes with code 4008; the client connects again with `after` set to the last `seq` it received.

### Pairing mailbox

A new device has no grant, so pairing goes through a short-lived mailbox addressed by a secret.

1. The new device makes a random 10-byte pairing secret `S` and shows it as 16 base32 characters.
2. `pairing id = base32(SHA-256("mast/pairing/v1\n" + S)[0..10])`, hashing the 10 raw bytes of `S`, and `key = HKDF-SHA256(S, info = "mast/pairing/v1")`.
3. The new device `PUT /pairings/{id}/request` with `{ "box": "b64" }`. A box is a 12-byte random nonce followed by ChaCha20-Poly1305 ciphertext under `key`, with no associated data. The plaintext is `{ "sign_key", "enc_key", "name", "kind" }`.
4. An existing device is given `S`, reads `GET /pairings/{id}/request`, issues a grant, registers it, wraps the stream keys, and `PUT /pairings/{id}/response` with a box holding `{ "relay", "account", "person", "grant", "roots", "account_secret", "ext_stream" }`. `ext_stream` is present only for an app or agent: it is the `ext` stream the device made for the new client's own events, which the grant lets it append to. A device makes its own `ext` stream when it joins.
5. The new device polls `GET /pairings/{id}/response`.

A mailbox lives for 10 minutes from its first write. Each side can be written once: writing the same box again succeeds, a different one is a `conflict`. `GET` returns `{ "box" }`, or `not_found` until that side is written. The relay learns nothing but the timing.

## Limits

- An envelope is at most 64 KiB.
- An append request holds at most 256 events.
- Other request bodies are at most 64 KiB, a wrapped key at most 1 KiB and a pairing box at most 4 KiB, decoded.
- The relay enforces per-address rate limits (pairings, account creation, authentication failures), a per-client append rate limit, and per-client / per-account stored event byte quotas (refusing appends atomically with `507 quota_exceeded`, while still allowing idempotent retries and non-growing slot replacements). Defaults and operator settings are in `docs/relay.md`.
- The relay keeps every event that has not been replaced through its slot. Automatic relay-side deletion is not yet defined in the protocol; see `docs/relay.md` for the retention design.

## Local API

Each device serves readable data to local apps and agents. Its shape is defined in `docs/local-api.md` once the device node exists.
