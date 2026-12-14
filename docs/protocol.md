# Killjoy wire protocol

This is the contract between devices, clients and the relay. `docs/spec.md` says what the system does and why; this file says what goes over the wire. The Rust types in `crates/killjoy-model` are the source of truth for JSON shapes. If this file and the code disagree, fix one of them in the same change.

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
| Person | `p_` + base32(SHA-256(person public key)[0..16]); a person from before grant version 2 keeps the `p_` + base32(16 random bytes) it was given |
| Stream | `s_` + base32(16 bytes), see "Streams" |
| Rule | `r_` + base32(16 random bytes) |
| Event | ULID (26 characters, Crockford base32, upper case) |

A rule event must carry a rule id of the form above; a rule with any other id isn't valid and counts nowhere. Ids of other forms name blocks a device makes for itself, never sent in a rule: `m_` and a device's base32 is the block standing for the rules this device is missing from that device ("Giving up a revoked device's missing rules"). Such an id may appear where a device reports what it enforced, in a `core/receipt`'s `rule`.

A client id is derived from its key, so an id can't be claimed by another key. The same holds for a person id made since grant version 2 (see "Persons").

Where an id's form matters, readers check it. Every id joined into a signing input with line feeds (an envelope's `id`, `stream` and `sender`, and its `slot`) must have its exact form, or the envelope doesn't parse. In a signed grant, `client` must be derived from `sign_key`, `person` from `person_key` when there is one, `issuer` from the key that verifies the signature, and `account` must be the expected account. Every other id (a grant's `person` and the keys of its `streams`, the ids inside event bodies) is only compared with others and never joined into anything signed, so one in the wrong form matches nothing; the Rust model doesn't check those when it reads them. The relay checks the form of every id it stores, and the local API checks ids in its paths.

## Keys

Every client (device, app or agent) has:

- an Ed25519 signing key pair, and
- an X25519 encryption key pair.

Devices on one account also share a 32-byte **account secret**, handed over during pairing. The relay never sees it.

A person may also have an Ed25519 **person key**; see "Persons".

HPKE (RFC 9180) is used in base mode with DHKEM(X25519, HKDF-SHA256), HKDF-SHA256 and ChaCha20-Poly1305. An HPKE output is carried as `enc (32 bytes) || ciphertext`.

## Streams

A stream is an ordered set of events with one key pair per epoch. Core streams have ids derived from the account secret, so devices need no directory and the relay can't tell which stream is which:

```
stream id = "s_" + base32(HMAC-SHA256(account_secret, "killjoy/stream/v1\n" + class + "\n" + owner)[0..16])
```

| Class | `owner` | Carries |
|---|---|---|
| `summary` | empty | `core/total` |
| `rules` | empty | `core/rule`, `core/retire`, `core/cancel`, `core/release` (see "Giving up a revoked device's missing rules"), `core/mapping`, `core/place`, `core/unlock_request` (not in the rules log), and `core/attestation` of kinds `accept` (see "Accepting a rule about you") and `pass`, `scan` and `earned` (see "Using a way through") |
| `state` | empty | `core/contribution`, `core/heartbeat`, `core/capabilities`, `core/attestation`, `core/snapshot`, `core/directory`, `core/location` |
| `detail` | client id of the device | `core/foreground`, `core/floating`, `core/presence`, `core/usage`, `core/session`, `core/notification`, `core/context`, `core/receipt`, `core/report` |
| `ext` | none: see below | Whatever the connected device, app or agent adds, including `core/proposal`, `core/attestation` and `core/unlock_answer` |

`ext` streams are listed in a `core/directory` event in `state`. A device's own `ext` stream has a random id. An app's or agent's is derived from its client id, so that once the client is revoked the relay can tell the one stream a device may clear (see "Clearing a revoked client's stream"):

```
ext stream id = "s_" + base32(SHA-256("killjoy/ext/v1\n" + account + "\n" + client)[0..16])
```

The relay learns from this that the stream is that client's own, which it could already tell: the client's grant names it, and only that client writes to it. An app or agent admitted before this keeps the random stream its pairing answer named.

### Stream keys

Each stream epoch has an X25519 key pair. A device announces the public key with a signed record:

```json
{ "v": 1, "account": "a_…", "stream": "s_…", "epoch": 1, "enc_key": "b64", "issued_at": 0, "issuer": "c_…" }
```

carried as `payload_b64 + "." + sig_b64`, where the signature is Ed25519 over `"killjoy/streamkey/v1\n" + payload_b64` by the issuer, who must hold a valid device grant with `issue: true`. Clients verify this before encrypting to the key, so the relay can't substitute its own.

A record is checked one way for encrypting and another for reading.

- **To encrypt to it**, a record is judged at the client's current time when the client loads it (see "When now is" under Grants), not at its registration, which the relay doesn't list: its issuer must hold a valid device grant with `issue: true` then. A client encrypts to the newest epoch whose record passed. The SDK judges every record again on each refresh, so it stops encrypting to an epoch once its issuer is revoked or expires; the node keeps an epoch it has accepted until a newer one is announced.
- **To read under it**, a record must be signed by its issuer, and the issuer must have held a valid device grant with `issue: true` at the `registered_at` of one of its own grants; it needn't hold one now. The unwrapped private key must match the record's `enc_key`. So a device that joins after a device was revoked still reads what was sealed to that device's keys while it was valid. No time from the relay enters this check, and a record never makes an event count: every event is judged by its own sender's grant at its `received` time. A key that fails this check is asked for again at every refresh, and what was sealed to it is dropped until then; a device that drops a device's `rules` events this way says so (`GET /releases`, `unreadable`). Once the key arrives it reads the stream again from the start.

**Rotation.** The device that revokes another announces a new epoch of every stream at once, above every epoch listed for it, and wraps it to the remaining readers. Its record's `issued_at` is after every revocation it knows of. Any device that may issue also checks, whenever it refreshes the account, that the epoch it encrypts to wasn't announced (by `issued_at`) at or before the revocation of a client that could read the stream; if it was, it rotates that stream. So a rotation cut off half way, or never made by an older build, is made by the next device to refresh, and no device keeps encrypting to a key a removed client holds. An announcement refused because the epoch is taken is left to that check: if the record that took it is one to encrypt to, nothing more is needed; if it isn't (its issuer was revoked), the check finds the stream still stale and rotates above it.

**Asking for a key.** A device lists in its `core/heartbeat` the stream epochs it may read, whose records pass the reading check, but that it holds no key for:

```json
{ "wants_keys": [{ "stream": "s_…", "epoch": 3 }] }
```

The field is left out when the list is empty. A device that holds one of those keys wraps it to the asker, if the asker's grant lets it read the stream now, as it would for a device it admits. While its list isn't empty a device refreshes the account every 30 seconds, so it takes the key soon after it is wrapped. This is how a device admitted by a device that never gave it a key (an older build that refused a revoked device's keys, or one whose wraps didn't reach the relay) gets it from another. It gives the relay nothing it couldn't already see from which wrapped keys exist. Older builds ignore the field, as any unknown one: they neither ask nor answer.

`docs/security.md`, "Stream keys of a revoked device", says why these rules and what a relay can do with them.

The private key is wrapped to each reader with HPKE: `info = "killjoy/keywrap/v1"`, `aad = stream + "\n" + epoch + "\n" + reader client id`, plaintext = the 32-byte X25519 private key in its clamped form (RFC 7748: the low three bits of the first byte cleared, the top bit of the last byte cleared and the bit below it set). Clamping doesn't change the key, but it fixes its bytes, so every implementation wraps the same plaintext; `testdata/vectors/stream_key.json` has an example.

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

- **Body.** HPKE seal to the stream's public key for `epoch`. `info = "killjoy/event/v1"`. `aad = id + "\n" + stream + "\n" + sender + "\n" + epoch + "\n" + slot` (empty string when there is no slot). Plaintext is the JSON body `{ "type": "…", "time": ms, "data": { … } }`.
- **Signature.** Ed25519 by the sender over `"killjoy/event/v1\n" + id + "\n" + stream + "\n" + sender + "\n" + epoch + "\n" + slot + "\n" + b64(SHA-256(raw body bytes))`.
- **Slot.** Opaque to the relay. For one stream and sender, a new event with the same slot replaces the old one. Senders compute `b64(HMAC-SHA256(slot_secret, logical_key)[0..16])`, where `slot_secret = HKDF-SHA256(signing private key seed, info = "killjoy/slot/v1")`. A slot is 1 to 64 base64url characters; an empty slot is malformed, because it would sign the same as no slot. Only the core types the spec lists as replaced (`core/total`, `core/contribution`, `core/heartbeat`, `core/capabilities`, `core/snapshot`, `core/directory`, `core/location`) and non-core types may carry a slot. A device refuses any other core event that has one, such as a `core/rule`, since whoever sent it could delete it again by reusing the slot. The relay can't see types, so devices enforce this.
- **`seq`** is a per-account counter. A replaced event's successor gets a new `seq`.
- **`received`** is the relay's clock and is the reference for every delay in the rule model.
- **Clients check the relay's stamps.** `id`, `stream` and `sender` must have their exact forms, or the envelope is refused. In a read or a subscription, `seq` must rise strictly and `received` must not fall from one event to the next, and both must be present. A `received` more than 5 minutes ahead of the client's own clock is refused, in reads and in the answer to an append. A device also remembers the newest `received` it has processed and refuses a later event (higher `seq`) stamped earlier than that. An event that arrives below what it has processed (one the relay held back, fetched by a device catching up on the `rules` stream) must be stamped no earlier than the event it holds just before it in `seq` and no later than the one just after. Without these checks a relay could put a block off by stamping it far ahead, or let an allow skip a block's delay by stamping it in the past.

Body types are listed in `docs/spec.md` and defined in `crates/killjoy-model/src/event.rs` (and rule types in `crates/killjoy-model/src/rule.rs`). A type only ever gains optional fields.

**Rule model version 2.** `MODEL_VERSION` is 2. Three optional rule fields extend the rule model:

- **`retire.or_event`** (`{ "type": "app.<name>/<event>", "from": "c_…", "matching"?: { "key": "value" } }`): an alternative to waiting out `delay_ms`, `not_before` and `approver`. The earliest stamped matching event received at or after the block's `received` retires the block at that event's `received` time. Older builds ignore the field and keep enforcing the primary terms (stricter, never looser).
- **`unless.label` and `unless.url`**: optional display hints on a custom `Exit` (such as a payment checkout or habit tracker link). `url` must be an `https://` URL with no whitespace or control characters. Older builds ignore them.
- **`aggregate.target`**: an optional `Target` on a `target_seconds`, `target_opens` or `target_items` aggregate, measuring a target other than the rule's own `target` (such as reading time inside a video block's `unless` exit). Requires `min_version >= 2` so version 1 builds fail closed as a plain block instead of measuring the rule's own target.

**Rule model version 3.** `MODEL_VERSION` is 3 to support unlock grants (`from_person` and `core/unlock_answer`):

- **`source.events.from_person`**: an optional `PersonId` (`p_…`) on an `events` source, mutually exclusive with `from` (`ClientId`). Matches events sent by any valid `device` client of that person (not apps or agents of that person). Requires `min_version >= 3` so older builds fail closed as a plain block rather than ignoring `from_person` and falling back to `from: null`.
- **`core/unlock_answer` sources**: any `events` source with `type: "core/unlock_answer"` also requires `min_version >= 3`, so every device enforces request expiry, sender checks, and single-answer deduplication uniformly (and older builds fail closed).

**Rule model version 4.** `MODEL_VERSION` is 4 to support device/platform conditions, reusable places with multiple geographic circles and Wi-Fi SSIDs, ephemeral location fixes, and fail-closed context checks:

- **`Condition::Device`** (`{ "device": { "client": "c_…" } }` or `{ "device": { "platform": "android" | "linux" | "windows" | "macos" | "ios" } }`): evaluates to true on the matching device or platform (using `Facts.this_platform`, falling back to the device's latest `core/heartbeat` platform). If a device's platform is unknown, it fails closed (strict). Requires `min_version >= 4`.
- **`core/place`** (in `rules`, non-slotted, included in the rules log): `{ "op": "add" | "remove", "name": "Office", "zone": { "kind": "circle", "lat": -33.8688, "lon": 151.2093, "radius_m": 200 } | { "kind": "wifi", "ssid": "OfficeWiFi" } }`. A named place holds a set of zones and matches if any active zone matches. Place edits follow the same commitment polarity as `core/mapping`: stricter edits take effect immediately, while looser edits wait out each dependent block's retirement terms (including inverted `Not(Place)` and `Allow` rules).
- **`core/location`** (in `state`, slotted under logical key `"location"`, so only one latest fix per device exists and no location history is retained): `{ "lat"?: f64, "lon"?: f64, "accuracy_m"?: f64 }`. Omitting `lat`/`lon` signals that location is unavailable (permission off, providers disabled, or no fix) so `Place` conditions fail closed.
- **`Condition::Place`** (`{ "place": { "name": "Office", "scope"?: "local" | "shared", "max_age_ms"?: 1800000 } }`): evaluates whether this device (`local`, default) or any of the rule subject's devices (`shared`) matches any active zone of `name`. Geographic fixes older than `max_age_ms` (default 30 minutes) or absent evaluate as unknown and fail closed (strict according to rule polarity). Requires `min_version >= 4`.
- **`ContextIs.fail_closed` and `ContextIs.max_age_ms`**: optional fields on `{ "context": { "key", "is", "fail_closed"?: true, "max_age_ms"?: ms } }`. When `fail_closed` is true, an absent or stale context observation fails closed (strict) instead of false; requires `min_version >= 4` when `fail_closed == true` or `max_age_ms` is set.

**Proposals.** A `core/proposal` names a rule to `add`, one to `retire`, a `mapping` to make (a `core/mapping` body), a `place` change to make (a `core/place` body), or any of these, with an optional `reason`. A proposal naming none of them is malformed. It changes nothing by itself: a device that accepts it makes the change as its own events. A proposal nobody has answered is offered only while its sender holds a valid grant: once a device removes the app or agent, or its grant runs out, every device stops offering it and none accepts it. A device that joins after the client's stream was cleared never sees it, so without this the devices would disagree about the inbox. An accepted proposal's change is the accepting device's own, in `rules`, and stays.

**Observation intervals.** `core/foreground`, `core/floating` and `core/presence` describe `[time, time + duration_ms)` on the sending device's clock. A device merges heartbeats into intervals before sealing them (`docs/node.md`, "Observation"), so an interval is one event however many reports made it; none is longer than an hour, and a device's intervals of one type don't overlap. Intervals of different types do: a `core/floating` interval runs beside the `core/foreground` interval of what was in front.

```jsonc
// core/foreground
{ "duration_ms": 754250, "app": "org.mozilla.firefox", "domain": "youtube.com", "service": "youtube",
  "category": "video", "section": "shorts", "title": "…", "audible": true, "video": true, "items": 12 }
// core/floating: what was in a floating mini viewer (picture-in-picture), and what was in front meanwhile
{ "duration_ms": 600000, "app": "com.google.android.youtube", "service": "youtube", "category": "video",
  "over": { "app": "com.android.chrome", "service": "chrome", "category": "browser" } }
// core/presence: state is "active", "idle" or "locked"
{ "duration_ms": 300000, "state": "idle" }
```

Only `duration_ms` (and `state`) are required. `audible` (it played sound) and `video` (a video the person could plainly see was playing, with or without sound; `docs/browser.md`, "Muted video") are omitted when false. A reader that predates `video` reads such an interval as playing nothing. `title` is sensitive and goes only in `detail` streams. None of these types may carry a slot.

A `core/floating` interval names what was in the viewer with the fields a `core/foreground` interval names what was in front with (`app`, `domain`, `service`, `category`, `section`), and has no title, sound or items. `over` is what was in front for the whole interval, in the form of an open's `from`; it is absent when nothing was in front (a home screen, a desktop). A device ends the interval and starts another when what is in front changes, so `over` is true throughout. Time in a viewer counts as use toward a target that matches the viewer and doesn't match `over` (`docs/engine.md`, "Mini viewers"). A reader that doesn't know the type counts no time for the viewer.

**Opens and unlocks.** A `core/session` of kind `open` says what came to the front at `time` and, in `from`, what was in front just before it. A device records one whenever the app, site or section in front changes (`docs/node.md`, "Observation").

```jsonc
// core/session: kind is "open" or "unlock"; cause is "notification", "link", "launcher" or "unknown"
{ "kind": "open", "app": "org.mozilla.firefox", "domain": "youtube.com", "service": "youtube",
  "category": "video", "section": "shorts", "cause": "link",
  "from": { "app": "org.mozilla.firefox", "domain": "youtube.com", "service": "youtube",
            "category": "video", "section": "feed" } }
```

Only `kind` is required; an unlock names nothing. A limit on opens of a target counts an open that the target matches and whose `from` it doesn't match: the moments the front moves into the target from outside it (`docs/engine.md`, "Aggregates"). An open with no `from` (nothing was in front, or a device recorded it before `from` existed) counts for every target it matches.

### Rules log

A relay could hold back one device's `rules` events from another: a retirement, an allow's cancellation or a stricter mapping. So each `core/heartbeat` carries a `rules` field counting what its sender has sent there:

```json
"rules": { "count": 3, "hash": "b64" }
```

`count` is how many `core/rule`, `core/retire`, `core/cancel`, `core/mapping`, `core/place`, `core/attestation` and `core/release` events the sender has in the `rules` stream with a `seq` and `received` from the relay. `hash` is `b64(h(count))` over those events in `seq` order, where `h(0)` is 32 zero bytes and

```
h(n) = SHA-256("killjoy/rules-log/v1\n" || h(n-1) || id(n) || "\n" || decimal received(n))
```

A device holds a sender's log when its own copies of that sender's counted events, in `seq` order, number at least `count` and the first `count` of them hash to `hash`. Events it read but refused (for example, a mapping from a client without the capability) count as held. An event it can't decrypt is not held. The log covers `received`, so a relay can't hand over a backdated copy of an event it held back.

A device that doesn't hold the log in a device's latest heartbeat treats that device's rules as unreadable. So does a device that has seen a prune record from that device naming a stream other than its own `detail` stream, or a clearing record from it naming anything but a revoked app's or agent's own `ext` stream (see "Pruning"), for good. Until it catches up, or a release of that device's missing rules takes effect (below), it enforces a block on everything that no allow lifts. It then reads the `rules` stream from the start and stores what it lacks. The relay sees only ciphertext and needs no change for this.

### Accepting a rule about you

A rule names an `owner`, who may retire it, and a `subject`, whose usage it covers. When they are different people, the rule counts only once a device of the subject has accepted it (`docs/security.md`, decision G). So two people who choose a partner-held commitment lose nothing, and one member of an account can't bind another unasked.

The acceptance is a `core/attestation` in the `rules` stream:

```json
{ "kind": "accept", "subject": "01JEF3K8Q2…" }
```

`subject` is the id of the `core/rule` event, not the rule id, so an acceptance can't carry over to a later event that reuses the rule id. It counts if:

- its sender is a `device` client whose person is the rule's subject. An app or agent of the subject can't accept, whatever its grant says, and neither can any client of the owner;
- the grant its sender held when the relay received the acceptance would have let it add the rule itself: `add_block` within its cap for a block, `add_allow` for an allow. A device revoked before the relay received the acceptance holds no grant then, and its acceptance counts for nothing. A device's own acceptance it hasn't sent yet is judged by its current grant, and counts at once for a block (it is a tightening change) but only once stamped for an allow.

**From when.** An accepted rule counts from the acceptance's `received` time (or the rule's, if that is later), as if it had been received then: an allow starts then and waits out each block's delay from then; a block is ordered against loosening changes from then. As for every block, one applies on a device from the moment that device holds its acceptance. Windows don't move: a daily limit accepted at 15:00 counts the whole day's usage, because the limit is about the day. Retirement runs as for any rule, from each retirement's own `received`. Of several events claiming one rule id, only those that count compete, ordered by the time they count from.

**Rules that need none.** A rule whose owner is its subject. A rule the relay received before the account's first version 2 grant was registered: accounts made with grant version 1 keep the rules they had, since their persons could not be trusted to accept anything (see "Grant version 1"). In an account made with version 2 that grant is the root grant, so every rule about someone else needs acceptance. An account none of whose grants is version 2 needs no acceptance until it has one.

**Only the owner retires.** Accepting can't be withdrawn: withdrawing would be a way out of a block with no delay. The subject's way out of an accepted rule is the owner's retirement, on the rule's own terms. Owner and approver mean what they did; the only change is that the subject's acceptance is now needed before the rule counts. An owner who retires a rule nobody has accepted withdraws the request.

**In the rules log.** Withholding an acceptance keeps a rule from counting, which is the looser side, so acceptances go in the `rules` stream and its log counts them like rules. A device that is missing one blocks everything until it catches up (see "Rules log"). Other attestations sent to the `rules` stream count in the log too: the uses of a way through (below) for what they open, the rest for nothing else. A device running a version from before this doesn't count attestations, so once any device has sent an acceptance, it holds a shorter log than that device's heartbeat names and blocks everything until it is updated: stricter, never looser.

**Not decided here.** Who may bind a child without the child's consent: a root can't make a client for the child, so that consent can't be manufactured, and the account would have to say who stands in for whom. A rule's subject is one person; if a subject that covers several people is ever added, each of them accepts for themselves.

### Giving up a revoked device's missing rules

A device that is missing another device's rules blocks everything (see "Rules log"). Once that device is revoked its events may never come: it was lost, or its last heartbeat or a prune record claimed more than ever reached the relay. A `core/release` in the `rules` stream gives them up:

```jsonc
// core/release
{ "client": "c_…",                           // the revoked device X
  "rules": { "count": 41, "hash": "b64" } }  // the prefix of X's rules log the signer holds
```

`rules` is the log, as in "Rules log", of X's counted events the signer holds, in `seq` order. A device holds a release when its own copies of X's counted events hold that log, the same test as for a heartbeat.

**When it counts.** On a device D, a release counts if all of these hold:

- the relay has received it (a release loosens, so an unsent one never counts) and D holds it;
- its sender held a `device` grant that may add rules when the relay received it, and X is a device whose revocation the relay registered at or before that `received` stamp;
- it covers D: its signer (the sender's person) is X's person, or the sender is a root (a device whose signing key is one of the account's roots; see "Grants"), or D belongs to the signer's person. So X's person or a root gives X up for every device, and any other person only for their own devices.

A release takes effect `RELEASE_DELAY_MS` (7 days) after the relay's `received` stamp on it, which is never earlier than 7 days after X's revocation. From then on D retires the block on everything that stood for X. The earliest counting release decides; later ones change nothing. A release with no effect on D (X isn't missing there, or it doesn't count) is kept and does nothing.

**Cancelling.** A `core/cancel` whose `retire` names the release cancels it on D if the relay received it before the release took effect (an unsent one of D's own holds while the release hasn't), its sender held a device grant that may add rules when the relay received it, and:

- the sender is a device of the release's signer's person, which cancels it everywhere; or
- D doesn't belong to the signer's person, and the sender is a root or a device of X's person.

So nobody but the signer's person can keep the signer's own devices blocked by cancelling, and X's person or a root can stop a release from reaching anyone else's devices. A new release after a cancelled one starts its own week.

**What it doesn't do.** It retires one thing: the block on everything that stood for X. Every event of X that D holds keeps applying, those beyond the release's prefix included, and so does every event of X that arrives later: a block counts from then, an allow waits out its own delay from its own stamp. A device that holds less than the release names keeps blocking until it holds that much. What is lost is only what X sent that the device never receives.

**Older builds.** A build from before `core/release` ignores it, as any unknown type, and keeps blocking everything for X. It also doesn't count `core/release` in a rules log, so once a device has sent one, that build holds less than the device's heartbeat names and blocks everything because of it too, until it is updated: stricter, never looser.

**For testing**, a debug build of the node can shorten the wait (`NodeConfig::with_release_delay`, set only in code). A release build can't, and nothing a client sends can change it.

### Using a way through

A block can have a way through: an `unless` with `grants_ms` over `core/attestation` events naming the rule, which the Android app builds and `killjoy-view` reads back (`docs/node.md`, "Ways through"). A use is a `core/attestation` from a `device` of the rule's subject, in the `rules` stream:

```jsonc
{ "kind": "pass",   "subject": "r_…" }                     // a pass, or an ask that opens after a wait
{ "kind": "scan",   "subject": "<tag id>" }                 // the NFC tag, from the phone the rule names
{ "kind": "earned", "subject": "r_…", "detail": "<what earns it>", "day": ms }  // earned time, once a day
```

**A claim counts on its day.** `day` is the start of the rule-day the time was earned in, as the rule's `time` defines it on the claiming device (`killjoy_engine::day_start`). Engines count any `core/attestation` that has a `day` only while its `received` time (now, for this device's unsent one) falls within the rule-day that contains `day`, in the zone and with the reset the evaluating engine uses for the rule. Nothing is added for slow connections: a claim the relay takes after that day has ended opens nothing and doesn't count against the next day's cap, and one waiting to be sent stops counting when its day ends. A `day` that isn't a whole number counts on no day. An attestation without `day`, such as a claim from a build before December 2026, counts whenever it arrives, as before; builds from before then ignore `day` and still count a late claim.

**Only from the person's own device.** Engines count `core/attestation` events in an `events` source (these kinds, or any other a rule names) only from a `device` client of the rule's subject, in the `rules` stream or the `state` stream, where uses were recorded before December 2026. An app, an agent or a browser can't open a way through, whatever stream it writes to. Nodes check a use before recording it (the cap, the wait, the tag, what was earned) and the local API's generic attestation path refuses these kinds.

**In the rules log.** A use goes in `rules` so the log counts it, and a relay can't hide one device's uses from another to stretch a cap across them. Devices never prune attestations from `rules`.

### Unlock grants

An unlock grant is a way through a block where someone other than the bound person decides whether to open that one rule for its fixed duration: an AI agent or app connected as its own client (`c_…`), or another person on the account (`p_…`, such as a partner). Both use the same wire format and engine rules. Only self-set rules (`owner == subject`) are covered here; rules set for someone else remain under decision G.

Why not `core/attestation`: both engines restrict `core/attestation` in `events` sources to a `device` of `rule.subject` in `rules` or `state` ("Using a way through" above), which prevents apps and agents from forging passes or scans. Unlock requests and answers therefore use two dedicated appended `core/` types, neither of which may carry a `slot` (so neither side can delete or replace one):

```jsonc
// core/unlock_request — in the account's `rules` stream (NOT in RULES_LOG_TYPES)
{
  "rule": "r_…",                   // the block rule id
  "note": "Finished 500 words",    // optional, plain text, max 500 chars
  "expires_at": 1796503600000      // ms (Unix epoch), when the request expires
}

// core/unlock_answer — in the approver's own `ext` stream
{
  "rule": "r_…",                   // the block rule id
  "request": "01JEF3K8Q2…",        // optional: EventId of the core/unlock_request being answered
  "decision": "grant",             // "grant" | "decline"
  "note": "Checked Notion — done"  // optional, plain text, max 500 chars
}
```

**Why these streams.**

- **`core/unlock_request` in `rules`, outside `RULES_LOG_TYPES`.** Putting requests in `rules` lets a minimal-privilege approver agent hold only `read` on `rules` (plus its own `ext` stream) with no access to `summary`, `detail.*`, `state` or other clients' `ext` streams. Leaving `core/unlock_request` out of `RULES_LOG_TYPES` means older builds ignore it without tripping missing-rules blocks; withholding a request is always the stricter side (the block stays up). Only a `device` client of `rule.subject` may send a counting `core/unlock_request`; ingest checks reject requests from apps, agents or other people.
- **`core/unlock_answer` in the approver's own `ext` stream.** Every client — device, app or agent — already has an `ext` stream it may append to, and every device reads `"*"`. When an `app` or `agent` is admitted, its grant gives it both `append` and `read` on its own derived `ext` stream only (not other clients' `ext` streams; `GrantSummary` continues to report `read: ext` only when a client can read other `ext` streams). That lets a stateless agent read back which requests it has already answered and how much of a rule's cap it has used, while staying cryptographically isolated from usage and other apps.

**How the exit compiles.** An approval way through (`WayHow::Approval { approver, condition }`) compiles to an ordinary `Exit` with `grants_ms: null` and `label: condition` (the plain-text instruction the bound person wrote when making the rule, such as `"500 new words in the thesis doc"`; immutable on the rule, shown to the approver with every request and to the bound person on the block screen, and never interpreted by Killjoy):

```jsonc
"unless": {
  "when": {
    "all": [
      {
        "aggregate": {
          "source": {
            "events": {
              "type": "core/unlock_answer",
              "from": "c_agent…",               // for Approver::Client; OR "from_person": "p_partner…" (min_version: 3)
              "matching": { "rule": "r_…", "decision": "grant" }
            }
          },
          "window": { "rolling_ms": 1800000 },  // the rule's fixed opens_minutes * 60_000
          "scope": "local",
          "cmp": "at_least",
          "value": 1
        }
      }
      // Optional cap (same shape as passes/tags):
      // { "aggregate": { "source": <same>, "window": "day" | "week", "scope": "local", "cmp": "under", "value": cap + 1 } }
    ]
  },
  "label": "500 new words in the thesis doc"
}
```

Using a rolling window of `opens_minutes` without `grants_ms` (instead of a 60-second trigger + `exit_used` receipt) means an unlock starts cleanly at the answer's relay `received` time across every device simultaneously, even if the bound person's phone was asleep or offline when the approver answered, and avoids re-arm races on consecutive unlocks. The engine computes `lifted_until` for a lifted rolling-window exit from the latest counting grant's `received + rolling_ms`, so screens still show `"Open until HH:MM"`.

**Verification rules (engine and node).** An event of type `core/unlock_answer` counts in an `events` source only when all of these hold:

1. **Valid grant at `received`.** Checked at ingest and on revocation as for every event: an answer stamped at or after the approver's revocation or grant expiry is dropped and never counts.
2. **Stamped by the relay.** Only events with `received` set count (unsent local answers never lift a block).
3. **Named sender.**
   - `from: "c_…"` matches only `sender == from`. Another app, another agent or a device of the same person cannot answer for the named client.
   - `from_person: "p_…"` matches only a `device` client (`kind == device`) whose grant's `person == from_person`. Neither an app/agent of that person nor any client of the bound person can answer. `exit_of` refuses naming the rule's own `subject` as `from_person`.
4. **Decision and rule.** `matching` requires `decision == "grant"` and `rule == r_…`. A `"decline"` answer never lifts the rule and never consumes the cap; it only closes the request and surfaces its `note`.
5. **Request binding, expiry and single-answer deduplication.** When `request` is present on `core/unlock_answer`, the engine checks that:
   - `request` names a stored `core/unlock_request` in `rules` from a valid `device` of `rule.subject` for the same `rule`, with `request.received <= answer.received <= request.expires_at`; an answer received after `expires_at` (for example after a network delay) counts for nothing and does not burn the cap.
   - Among all `core/unlock_answer` events naming that `request` from senders matching the source's sender filter (`from` or `from_person`), only the earliest by `(received, id)` counts. A retry cannot double-count the cap or extend the window, and a later `grant` cannot flip an earlier `decline` on the same request.
   - When `request` is omitted (reserved for future unsolicited grants such as a payment service emitting a grant on checkout without a prior request event), the answer counts directly at `answer.received` subject to sender, grant validity, rolling window and cap.
6. **Cap and duration.** `core/unlock_answer` carries no duration; the rule fixes `opens_minutes` and any daily/weekly `cap` immutably. Even a misbehaving approver cannot grant longer than `opens_minutes` or exceed the cap (a grant past the cap makes `cmp: under` false and fails closed).
7. **Replays.** Every `core/unlock_answer` has a unique event `id` and relay-assigned `received` time. Re-submitting an envelope returns its original `seq` and `received`, so an answer can never re-enter the rolling window after `received + opens_ms`.

**What the approver can see today.**

- **Agent or app approver:** With a grant of `read: [rules]` (and automatic read+append on its own `ext` stream), it cryptographically reads only the `rules` stream (rules and unlock requests) and its own `ext` stream (its own past answers). It holds no stream keys for `summary`, `detail.*`, `state` or other clients' `ext` streams, so it cannot read usage, opens, notifications, contributions or other apps' events unless separately granted.
- **Partner's device (today):** A `device` grant on a multi-person account currently carries `streams: { "*": ["append", "read"] }` and receives keys for every stream. While the UI filters usage screens to each person's own devices, a partner's device is not cryptographically prevented from reading the bound person's usage streams today. Narrowing cross-person device grants (or splitting `summary` per person) is a separate change and requires no change to `core/unlock_request` or `core/unlock_answer`.

**Adversarial properties and limits.**

- An agent cannot make itself an approver of an existing rule (rules are immutable) or widen an existing exit. Adding a new block naming itself only tightens.
- A revoked or expired approver can no longer satisfy the exit; the block fails closed until retired on its normal terms (or `retire.or_event`). UIs show when the named approver is no longer valid.
- An unanswered request leaves the block in force and expires at `expires_at`.
- Request flooding is bounded: the asking device allows at most one open request per rule at a time and enforces a cooldown (5 minutes) after a decline or expiry before another request on the same rule; the approver's inbox also collapses to at most one open request per rule.
- If the bound person hosts an AI agent on their own machine, they hold its key file on disk and can prompt-inject their own agent; like an NFC tag, a self-hosted agent adds deliberate friction rather than cryptographic isolation from yourself, whereas a partner's device or a third-party service holds keys outside the bound person's control.

**Left for later (and what they will need).**

- **Delivery (push notifications, MCP Events SEP-3415, webhooks):** `core/unlock_request` is an ordinary event in `rules`, so `GET /watch` and relay `subscribe` already deliver it live; push/webhook wake-ups only need to watch for `core/unlock_request` without changing the wire format.
- **Paid exits:** A payment service pairs as an `app` client (`c_pay`) named in `Approver::Client`, with `unless.url` pointing to checkout and `unless.label` stating the price and duration; once paid it publishes `core/unlock_answer` (`decision: "grant"`, `request` optional) to its own `ext` stream.
- **Hosted connector / partner without a Killjoy install:** Either pairs as a minimal-grant `app`/`agent` client via `sdk/ts` holding `read: [rules]` + its own `ext` stream key, using the exact same events.

**Older builds.** A `from_person` rule carries `min_version: 3`, so v1/v2 devices fail closed as a plain block until updated. A `from: "c_…"` rule needs no new rule syntax; setting `min_version: 3` on it ensures every device enforces `request` expiry and single-answer deduplication uniformly (failing closed on older devices), whereas `min_version: 1` lets v1/v2 devices accept the client's `core/unlock_answer` immediately while relying on the approver client to check expiry and deduplication. *(Decision for review: pick `min_version: 3` for all approval exits, or only for `from_person`.)*

## Grants

A grant says what one client may do, and for whom. This is grant version 2. Version 1, which accounts made before it still hold, is described under "Grant version 1" below.

A grant is `payload_b64 + "." + sig_b64`, or `payload_b64 + "." + sig_b64 + "." + person_sig_b64` when it carries a person signature (see "Persons"). `sig` is the issuer's Ed25519 signature over `"killjoy/grant/v2\n" + payload_b64`.

```jsonc
{
  "v": 2,
  "account": "a_…",
  "client": "c_…",
  "sign_key": "b64",
  "enc_key": "b64",
  "kind": "device",              // device | app | agent
  "person": "p_…",               // whose client this is
  "person_key": "b64",           // the person's public key; absent for a person from before version 2
  "streams": { "*": ["append", "read"] },   // or per stream id
  "rules": { "add_block": { "max_retire_ms": null }, "add_allow": true, "retire": true },
  "issue": true,                 // may issue grants and stream key records; devices only
  "issued_at": 0,
  "expires_at": null,
  "issuer": "c_…"
}
```

A grant has no `name`. A version 2 payload that has one is malformed: names are in the encrypted `core/directory` (see "Names"), so the relay never learns what a device or app is called.

- A **root grant** is self-issued (`issuer == client`) and is valid only if its `sign_key` is one of the account's roots, fixed when the account is created, and it carries a person signature.
- Any other grant is valid if its signature verifies under the issuer's `sign_key`, the issuer's own grant is valid and has `issue: true`, it has not expired, its client has not been revoked, and it meets the person rule below. Chains are at most 4 long, counting the root grant and the client's own.
- **Only a grant with every right may have `issue`.** That is a `device` grant with `append` and `read` on `"*"` and `rules` of `{ "add_block": { "max_retire_ms": null }, "add_allow": true, "retire": true }`. Any other grant with `issue: true` is malformed. So nothing a client issues can be wider than what it holds itself.
- **A root holds its root grant and no other.** A grant for a client whose `sign_key` is a root is valid only if it is the self-issued root grant. Otherwise any device could register a narrower grant for the root, and as the newest it would apply.
- **The person rule.** A grant names a person, and it is valid only if that person signed for it, directly or through the device that issued it. Precisely, one of these holds:
  - **Same person.** The issuer's grant (judged at this grant's `registered_at`) names the same `person` and the same `person_key` (both absent counts as the same). A device adds devices, apps and agents for its own person this way, and its own grant is the person's delegation to it.
  - **Signed by the person.** The grant carries a person signature, and either it is a root grant or its issuer's grant is a root grant. This is how an account's first device joins, and how a root adds another person's first device (see "Adding a person").

  So a client for a person can only be made by a device of that person, or by a root with that person's signature. A root can no longer make a client for another person, and nobody can make one for a person from before version 2 except that person's own devices.
- "Valid" for an issuer means valid when the relay registered the grant it issued, using the `registered_at` times from `GET /accounts/{a}/grants`. A grant stays valid after its issuer expires or is revoked, as long as the issuer was valid at that moment.
- `rules` is absent for clients that may not touch rules. `add_block.max_retire_ms` caps the retirement delay of blocks the client adds; `null` means no cap. The relay ignores `rules`, except to check the "every right" condition above; devices enforce it.
- A **revocation** is `payload_b64 + "." + sig_b64` over `"killjoy/revoke/v1\n" + payload_b64`, with payload `{ "v": 1, "account", "client", "revoked_at", "issuer" }`, issued by a device with `issue: true`. A root can only be revoked by a root, so a stolen device can't take the account from its owner. Any other client may be revoked by any device that may issue, of any person: revoking takes nothing back (below), so a person removing another's lost phone loosens nothing. A revoked client is refused at once. A revocation takes effect when the relay registers it and never earlier: what the client sent before that stands, and so do the grants it issued before that. `revoked_at` is the issuer's note of when it decided and decides nothing. If it could reach back, revoking a device with an early `revoked_at` would delete that device's blocks on every other device with no delay. `issued_at` is likewise only a claim, so a stolen key can't backdate grants. A grant registered in the same millisecond as the revocation counts as after it.

Precisely, whether a client holds a valid grant at time T is decided from the relay's `registered_at` times (as `GET /accounts/{a}/grants` lists them), because `issued_at` and `revoked_at` are only the issuer's claims. `testdata/vectors/grants.json` has a worked example.

- A grant registered after T is not valid at T. A grant is not valid at or after its `expires_at`.
- The issuer's grant is judged at the grant's `registered_at`, not at T, and must be a `device` grant with `issue: true` and meet the person rule. So a grant stays valid after its issuer is revoked or expires, if it was registered before.
- A chain counts every grant up to and including the root grant: root alone is 1, root → device → app is 3.
- A client is revoked from the `registered_at` of a valid revocation naming it. A revocation is valid if its signature verifies and its issuer held a valid `device` grant with `issue: true` at the revocation's `registered_at`, judged with only the revocations registered before it. Only a root may revoke a root.
- If several of a client's grants are valid at T, the most recently registered one applies.
- **A client keeps the kind and person of its first grant**: its earliest registered, the first registered among equals, valid or not. A grant that gives it another `kind` or `person` is refused by the relay with `forbidden`, and if a relay lists one anyway (one registered before the relay refused them, or a relay that doesn't refuse) it is never valid: the relay, `GrantSet` and the SDK skip it and judge the client by its other grants. Otherwise another member's issuing device could register an `app` grant for one of this person's devices under its own person, and have it counted as an app, in the apps' share, by the newest-grant rule (`docs/security.md`, first review finding 4 and third review question B). A revoked client is never granted again, so a removed device that rejoins does so with a new key, as a new client with a first grant of its own.
- A grant's `client` must equal the id derived from its `sign_key`, and its `account` must be the account it is registered to.
- A version 1 grant is valid only if it was registered before the account's first version 2 grant (see "Grant version 1"), as the reader first learned that time.

**When now is.** An event is judged at its `received` time. Anything a client judges "now" (its own grant, which clients are valid, a stream key record before encrypting to it) is judged at its estimate of the relay's clock, but no earlier than the newest `registered_at` among the grants it has listed. The relay's clock has passed every registration, so an estimate a few milliseconds slow must not make a grant registered a moment ago look not yet valid.

**What each reader checks.** The relay, `killjoy-crypto`'s `GrantSet` (used by the node, `killjoy-view` and the web app's core) and the TypeScript SDK apply the rules above, and agree on `testdata/vectors/grants.json`.

- A grant whose person signature is present but doesn't verify under its `person_key`, whose `person` isn't derived from its `person_key`, or that has a person signature but no `person_key`, is malformed. The relay refuses it with `bad_request`; `GrantSet` and the SDK don't take it in.
- A grant that lacks a person signature it needs (a root grant, or a grant from a root for another person) is refused by the relay with `forbidden`. A reader that is handed one anyway, by a relay it doesn't trust, takes it in but never finds it valid. Its client then holds no grant: the relay refuses its requests, every device drops its events and counts them as dropped, the SDK skips them, and nothing it issued is valid.
- A grant that changes its client's kind or person is refused by the relay with `forbidden`; `GrantSet` and the SDK take one in if listed, which can set the cut-off for version 1 grants as any version 2 grant does, but never find it valid.
- The engine is not told about grants, only each client's kind, person and rule rights over time (`ClientFacts`), so it doesn't change. What changes is that the person in those facts can no longer be one another person's root made up.

### Persons

A person is someone the account's rules can name as owner, subject or approver. Each person made since version 2 has a **person key**, an Ed25519 key pair, and an id derived from its public half:

```
person id = "p_" + base32(SHA-256(person public key)[0..16])
```

so the id can't be claimed with another key, and a relay that puts another key in a grant changes the id with it.

**What it signs.** The person key signs exactly one thing: a grant for the person's first device, as `"killjoy/person/v2\n" + payload_b64`, over the same payload bytes the issuer signs. That payload binds the account, the client id and its keys, the person id and key, the kind, the streams and rule rights, `issue`, the issue time, the expiry and the issuer, so the signature can't be used for another client, another account or a wider grant. The context string differs from the issuer's (`"killjoy/grant/v2"`), so neither signature can pass for the other.

**Where it lives.** Nowhere, after that. The person key is made in memory on the person's first device, when it creates an account or joins one as a new person, signs that device's grant, and is erased. It is never stored, wrapped or sent. A person's later devices, apps and agents act for them through the same-person rule: each is issued by a device of that person, so its grant is a delegation that leads back, grant by grant, to the one the person key signed. The browser never holds a person key; the web app is an `app` client admitted by a device of its person, as every app and agent is.

Why not keep it, or copy it to every device of the person: a person key that outlives its use is a standing right to make clients for that person, which revoking a device doesn't take away. A thief of the device holding it, with a root's help, could keep making clients for the person after the device was revoked. Delegation through grants has no such right outside the devices themselves, and revoking a device ends what it can issue.

**Losing a device.** Losing the first device costs nothing: its grant was only the first delegation. The person's other devices keep their grants (a grant stays valid after its issuer is revoked) and keep admitting devices, apps and agents for the person. A lost device is revoked from any other device that may issue. Each device admitted by a later device sits one link further down the chain, and chains are at most 4 long, so a person who replaces devices one from another eventually needs a device admitted again by a root.

**Losing every device.** As before, nothing of the person's can be recovered, and nobody, a root included, can make a new client for that person again. Rules they own can't be retired, which is stricter, not looser. The person can join again as a new person with a new id. Key recovery remains an open question (`docs/spec.md`); what person keys would make possible is this: if the person key were kept offline by the person when it is made (written down as a recovery code, rather than erased), a root could later admit a replacement device for the *same* person by issuing it a grant the person key signs, under the rule above, and the person's rules would follow. Nothing of this is built, and what it costs (a long-lived secret on paper, which is exactly the standing right described above) is the decision to be made.

**A root's own account.** The root of a new account makes a person key with its identity and signs its own root grant with it: `person` is derived from the key, and the grant carries both signatures.

### Adding a person

A person's first device joins through an invitation that a root makes, because only a root may issue for another person, and the new person's key must sign the grant before the root can register it. Two pairing mailboxes are used, addressed by one secret `S` (10 random bytes, shown as 16 base32 characters) that the inviting root makes and shows:

```
invite id  = base32(SHA-256("killjoy/invite/v2\n" + S)[0..10]),        key = HKDF-SHA256(S, info = "killjoy/invite/v2")
grant id   = base32(SHA-256("killjoy/invite/v2/grant\n" + S)[0..10]),  key = HKDF-SHA256(S, info = "killjoy/invite/v2/grant")
```

Boxes are sealed as in "Pairing mailbox" under each mailbox's key.

1. **Invite.** The root `PUT /pairings/{invite id}/request` with `{ "relay", "account", "roots", "account_secret", "issuer" }`, where `issuer` is its own client id, and shows the code.
2. **Answer.** On the new person's device the code is typed in. It reads the invitation, makes its person key, and builds its own grant payload: a `device` grant with every right and `issue: true`, no expiry, `person` derived from the person key, `issuer` from the invitation. It signs the payload with the person key, erases the key, and `PUT /pairings/{invite id}/response` with `{ "name", "payload": payload_b64, "person_sig": b64 }`.
3. **Admit.** On the root the code is entered again. It reads the answer and checks that the payload is exactly such a grant (this account, issued by itself, a client derived from the keys, every right, no expiry, the person derived from the person key) and that the person signature verifies. It signs the payload as issuer, registers `payload_b64.sig.person_sig`, wraps the stream keys to the new device as for any device, and `PUT /pairings/{grant id}/request` with `{ "grant", "first_v2" }`, where `first_v2` is the root's cut-off for version 1 grants, handed over as in a pairing answer ("The cut-off in the answer" under "Pairing mailbox").
4. **Join.** The new device polls the grant mailbox, checks that the grant is the payload it made with the root's signature and that the relay lists it as valid, and carries on as a joining device does, pinning `first_v2` as one does.

What the code authenticates: everything in both mailboxes, in both directions. The invitation tells the new device which relay and account it is joining, with the account's real root keys, so the relay can't put the device in an account of its own. The answer tells the root the new device's keys and the new person's key, so the relay can't substitute its own person key: the boxes are authenticated encryption under a key only holders of the code have, and the person id is derived from the key in any case. Existing members learn the new person's key from the registered grant, which the root signed over it; there is nothing else to learn it from, so there is nothing for the relay to swap. The relay can't introduce a person at all: that takes a root's signature on the grant.

The invitation hands the account secret to whoever holds the code before the root has seen who answered. The account secret derives stream ids and decrypts nothing; the root still decides, at step 3, whether to admit.

### Names

A client's display name is not in its grant. Each device lists names in its `core/directory` in `state`, which is encrypted like every event body: its own name on the entry for its own `ext` stream, and the name of each app and agent it admitted on the entry for that client's `ext` stream. A reader takes a name from an entry it accepts as it accepts the stream's owner (a device naming itself, or a device that may issue naming an app or agent whose grant lets it append to that stream), and the newest accepted name for a client wins. Readers keep `core/directory` entries and re-check them when grants arrive so a directory event arriving before a newly admitted client's grant still names it. A client nobody has named, or whose namer's `state` stream a reader can't see, has an empty name; screens show its client id, as they do beside every name. A device on a version from before this reads the name from the grant, finds none in a version 2 grant, and shows an empty name.

### Keepers

A **keeper** is a `device` client of a person that exists only as keys in an account sign-in bundle (`docs/accounts.md`), never on a running device. On the wire a keeper is indistinguishable from any other `device` client: it holds a version 2 `device` grant with every right and `issue: true`, issued by a device of the same person under the same-person rule, with no extra fields in the grant and no change to the relay.

Because a keeper never runs on a device, it never sends a heartbeat, never appends `rules` or usage events, and never asks for keys with `wants_keys`. When admitting an app or agent from a bundle (`admitWithBundle`), the admitting browser appends a single `core/directory` event in `state` as the keeper, using a per-client slot (`directory:<client>`), naming that client on its derived `ext` stream so devices list it by name without replacing earlier clients' entries. Devices handle keepers through the encrypted `core/directory` in `state`:

- **Marking a keeper.** `core/directory` carries an optional `keepers` list of client ids (`["c_…"]`, omitted when empty). A device lists all keepers of its person (both active and revoked) so that a device joining later still knows earlier keepers even after the creating device's directory was replaced. A reader accepts a keeper id from a `core/directory` only if the sender is a `device` client with `issue: true` of the same person, the named client is a non-root `device` client with `issue: true` of that same person, and the named client is not the sender itself. A device joining from a bundle also knows the bundle's keeper immediately before reading `state`.
- **Silence and reporting.** Keepers are excluded from `on_silence` checks (`Enforce` and `CountAsUsage`), from the Devices list (`GET /devices`), from shared-limit device counts, from the `detail` streams included in limited grants, and from per-device progress in the web app. A keeper has no `detail` stream of its own. An honest keeper sends no heartbeats, `rules` events or prune records and therefore never triggers missing-rules blocks; if a compromised keeper key were ever used to append a `rules` event, a heartbeat or a bad prune record, devices still check it as any device's.
- **Stream keys.** A keeper's grant allows reading `*`, so devices wrap new stream epochs to it on every rotation and when announcing a new device's streams. Because a keeper can't ask with `wants_keys`, any device that may issue checks on account refresh that every valid keeper holds a wrapped key for every stream epoch the device holds, and wraps any that are missing.
- **Chain length.** Grant chains are at most 4 grants long (`MAX_CHAIN = 4`). A keeper admitted by a root (depth 1) sits at depth 2, so the devices it admits sit at depth 3 and can still admit apps, agents or devices at depth 4. A keeper admitted by a depth-2 device sits at depth 3, so devices it admits sit at depth 4. Devices refuse to create a keeper at depth 3 or deeper (a keeper at depth 4 could admit nothing), naming the shallowest valid issuing device of the person to use instead.
- **One keeper per person and detaching.** A person has at most one active keeper. Creating a new keeper revokes any existing valid keeper for that person and rotates stream keys. Detaching a sign-in revokes the person's active keeper and rotates stream keys, taking nothing back.

### Grant version 1, and accounts made with it

Version 1 grants are as above except: `"v": 1`; signed over `"killjoy/grant/v1\n" + payload_b64`, with no person signature; a `name` field; no `person_key`; and person ids were random. Their person rule was weaker: a grant had to name its issuer's person unless the issuer's grant was a root grant, so a root could make a client for anyone.

The relay registers only version 2 grants, and creates accounts only with a version 2 root grant. Readers judge version 1 grants by the version 1 rules, and only those registered before the account's first version 2 grant. A version 1 grant registered later is never valid.

**Upgrading an account.** An account made with version 1 needs no step to upgrade. Its version 1 grants stay valid as they were, its person ids stay as they are, and every rule, retirement and approval that names them means the same. From the moment the relay runs version 2 it registers only version 2 grants, so new clients get version 2 grants and nothing else can be added in the old form. A device of a person from version 1 (who has no person key) issues version 2 grants for that person with no `person_key`, under the same-person rule; no other person's root can issue for them at all, since that would need a person signature.

Persons from version 1 get no key, for two reasons. Their ids are random, so a key can't be tied to one by derivation: a key would have to be bound by whichever device of the person claimed it first, and a root that had already made itself a client for the person under version 1 could claim it first. And replacing their ids with derived ones would change the person every rule names, so blocks would stop applying to the devices they covered. A person key is needed only for a root to add a device for a person, which is what should no longer happen; for a person from version 1, it now can't.

Nothing makes a device lose a block in the upgrade: no grant that was valid becomes invalid, no person id changes, and the engine's facts don't change.

**The cut-off is learned once.** The relay sets `registered_at`, so a reader can't check the cut-off (the `registered_at` of the account's first version 2 grant), only hold it steady. What a reader has once accepted stays accepted (`docs/security.md`, second review, finding 4):

- The cut-off is set by the first version 2 grant the reader takes in, and never moves after that, earlier or later. Version 2 grants listed later with an earlier `registered_at` don't move it.
- If the first version 2 grant is listed as registered at or before a version 1 grant the reader already holds as valid, the cut-off is one millisecond after the newest such version 1 grant instead. An honest relay registers every version 1 grant before any version 2 grant, so only a relay that lies lists one so; following it would make valid version 1 grants invalid and drop what their clients sent, blocks included.
- A reader saves the cut-off and starts from it on every load (the node in its store, the SDK with its stored account), so a relay listing the grants anew can neither cut off version 1 grants by backdating the first version 2 grant, nor move the cut-off later to let a version 1 grant it made up count, or to move which rules about someone else need acceptance (`consent_from`, "Accepting a rule about you"). The saved cut-off is the account's: a device that joins another account, or makes one, replaces it, and drops it if the new account has none yet.
- A client that joins by pairing starts from the cut-off in the pairing answer, before its first listing ("The cut-off in the answer" under "Pairing mailbox").
- A version 2 grant listed before the cut-off, and a version 1 grant listed at or after it, are recorded as tampering (a `tamper` receipt on a device; a problem in the SDK's `access()`) and not followed: the version 1 grant doesn't count.

A reader that learns the cut-off from the same listing as the version 1 grants (a client admitted by a device that handed over none, or a device that was in the account before it had any version 2 grant and has seen none since) has nothing to hold it against. It takes the relay's order, so a version 1 grant listed at or after the first version 2 grant doesn't count. It records that listing as tampering, since an honest relay never gives it, but can't tell whether the version 2 grant was backdated or the version 1 grant made up. Devices that were in the account before keep what they accepted.

What the upgrade doesn't do:

- A client that a root made for another person under version 1 stays valid, and that client's device can issue version 2 grants for that person. The person can see it in `killjoy devices` and revoke it from any of their devices.
- A relay run by a root can stamp a version 1 grant it made after the upgrade as registered before the account's first version 2 grant, and so before any check can tell. In accounts made with version 2 no version 1 grant is valid at all, so this applies only to accounts made before.
- A device still running a version from before this can't read version 2 grants. It drops the events of every client admitted since, including blocks they add, and can't admit anything: the relay refuses its version 1 grants. Update every device.
- Names in version 1 grants stay where they are, inside the signed bytes the relay stores and lists. Only version 2 grants are free of them.

## Request authentication

Every relay request except `GET /v1/time` and the pairing mailbox carries:

```
Killjoy-Client: c_…
Killjoy-Time: <ms>
Killjoy-Signature: b64(Ed25519 signature)
```

over `"killjoy/request/v1\n" + METHOD + "\n" + path-and-query + "\n" + time + "\n" + b64(SHA-256(body bytes))`. The relay rejects a time more than 5 minutes from its own. For WebSocket upgrades the same three values may be sent as query parameters `killjoy_client`, `killjoy_time` and `killjoy_sig`, which are excluded from the signed path: the other parameters keep their order and encoding, and the `?` goes too if none remain. Sign `/v1/accounts/a_…/subscribe?after=5`, then send `/v1/accounts/a_…/subscribe?after=5&killjoy_client=…&killjoy_time=…&killjoy_sig=…`.

## Relay API

All paths are under `/v1`. Errors are `{ "error": { "code": "…", "message": "…" } }` with a matching HTTP status: `bad_request` (400), `unauthenticated` (401), `forbidden` (403), `not_found` (404), `conflict` (409), `too_large` (413), `rate_limited` (429), `quota_exceeded` (507). A `429` response includes a `Retry-After` header (integer seconds), exposed to browsers via `Access-Control-Expose-Headers`. A `quota_exceeded` error also has `"quota"`: `"client"` (the client's own limit), `"limited"` (the share the account's apps and agents hold together) or `"devices"` (the share its devices hold); see "Limits". A relay from before shares leaves it out. Running out of storage is never a revocation.

| Method and path | Purpose |
|---|---|
| `GET /time` | `{ "now": ms }` |
| `POST /accounts` | Create an account. Body `{ "account", "root_grant", "signup_token"?, "signup_ticket"? }`. Signed by the root key. The root grant must be a version 2 root grant with its person signature. When `SIGNUP_TOKEN` or `SIGNUP_TICKET_KEYS` is set, either `signup_token` must match `SIGNUP_TOKEN`, or `signup_ticket` must verify under one of `SIGNUP_TICKET_KEYS` (comma-separated base64url Ed25519 public keys) with `relay` equal to the relay's origin, `exp` in the future and an unused `jti` (`docs/accounts.md`, "A new account"). |
| `GET /accounts/{a}` | `{ "account", "roots": ["b64"], "created_at" }` |
| `POST /accounts/{a}/grants` | Register a grant. Body `{ "grant" }`. Only version 2 grants; a version 1 grant is `bad_request`. |
| `GET /accounts/{a}/grants` | `{ "grants": [{ "grant", "registered_at" }], "revocations": [{ "revocation", "registered_at" }], "prunes": [{ "prune", "registered_at" }] }`. A relay from before pruning leaves out `prunes`. |
| `POST /accounts/{a}/revocations` | Body `{ "revocation" }`. |
| `PUT /accounts/{a}/streams/{s}/keys/{epoch}` | Announce a stream key. Body `{ "record" }`. Caller must be a device. |
| `GET /accounts/{a}/streams` | `{ "streams": [{ "stream", "epoch", "record" }] }`, every epoch of every stream the caller may append to or read. |
| `PUT /accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}` | Store a wrapped private key. Body `{ "wrapped": "b64" }`. Caller must be a device. |
| `GET /accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}` | `{ "wrapped": "b64" }`. Caller must be `{client}` or a device. |
| `POST /accounts/{a}/events` | Append up to 256 events. Body `{ "events": [envelope] }`. Returns `{ "accepted": [{ "id", "seq", "received" }], "rejected": [{ "id", "code" }] }`. Appending an id that already exists returns its original `seq`. |
| `GET /accounts/{a}/events?after={seq}&limit={n}&stream={s}` | Events with `seq > after` in streams the caller may read, oldest first. `limit` is at most 1000. `stream` may repeat. Returns `{ "events", "next", "more" }`. |
| `GET /accounts/{a}/subscribe?after={seq}` | WebSocket. See below. |
| `POST /accounts/{a}/prunes` | Ask the relay to delete some of the caller's own old events, or a revoked app's or agent's own stream. Body `{ "prune" }`. Caller must be a device that may issue. See "Pruning". |

For each appended event the relay checks that the sender is the authenticated client, its grant allows `append` on the stream, the signature verifies and the stream epoch has been announced. A rejected event's `code` is `bad_request` (malformed), `too_large`, `forbidden` (another sender, no `append` grant, or a bad signature), `not_found` (epoch not announced) or `conflict` (the id is already used in another stream or by another sender). An id that was replaced through its slot still counts as existing: sending it again returns its original `seq` and `received` and doesn't bring it back.

Reads: asking for a `stream` the caller may not read is `forbidden`. `limit` of 0 is `bad_request`; values above 1000 are clamped to 1000. The relay may return fewer than `limit` events; `more` says whether more follow, and `next` is the `seq` of the last event returned (or `after` if none).

Writes return `{ "registered_at": ms }` (account creation returns the same shape as `GET /accounts/{a}`). Registering the same grant, revocation or stream key record again returns its original `registered_at`; a different record for an epoch that already has one is a `conflict`. A wrapped key may be replaced.

### Subscribe

After the upgrade the relay sends `{ "t": "hello", "now": ms, "head": seq }`, then the backlog after `after`, then live events, each as `{ "t": "events", "events": [envelope] }`. The client may send `{ "t": "ping" }` and gets `{ "t": "pong", "now": ms }`. The relay uses WebSocket hibernation, so idle connections cost nothing. Events are split across messages of about 512 KiB. The relay closes the socket with code 4003 when the client no longer has a valid grant. It sends at most about 8 MiB of backlog on one connection, then closes with code 4008; the client connects again with `after` set to the last `seq` it received.

#### Optional signed calls on a subscription

A relay may include `"requests": 1` in `hello`. A client opts in by sending a request only on a connection with that offer. Ignore unknown hello fields. Without the offer, or on another account, use HTTP. No event, grant or key format changes.

```json
{"t":"request","id":1,"op":"events","time":1796100060000,"signature":"…","body":"{\"events\":[]}"}
{"t":"result","id":1,"status":200,"body":"{\"accepted\":[],\"rejected\":[]}"}
```

The socket supplies the authenticated client and account. The only operations are `events` (POST), `grants` (GET) and `streams` (GET), targeting exactly `/v1/accounts/{account}/{op}` without query. Each call has a fresh HTTP request signature over the usual method, path, millisecond time and digest of the UTF-8 **contents** of the body string. GET uses an empty string. The relay repeats the HTTP freshness, grant and operation checks, including append rate and storage limits. See [signed frames](../testdata/vectors/socket.json). The unsigned positive uint32 id correlates one outstanding call per socket. Never reuse an id on that socket. A result carries the HTTP status, exact JSON response as a string and optional `retry_after` string in seconds. Apply ordinary HTTP error and stamp checks. Live events can precede the result. Only event frames advance the subscription cursor. Pings and the server clock are unchanged.

Use HTTP for a busy channel or frames exceeding 512 KiB of UTF-8 including JSON escaping. Status zero asks for HTTP fallback, including when an offer is withdrawn or a result is too large. After disconnect, send failure or a missing reply (at most three seconds), retry over HTTP with the same body and event ids. The first append may have committed. Match replies to the original socket and id, discard late replies and keep ordinary errors including 429 and 507. Malformed requests can close with 1008, oversized frames with 1009, and failed authentication with 1008 after a 401 result. A 4003 revocation is terminal.

### Pairing mailbox

A new device has no grant, so pairing goes through a short-lived mailbox addressed by a secret.

1. The new device makes a random 10-byte pairing secret `S` and shows it as 16 base32 characters.
2. `pairing id = base32(SHA-256("killjoy/pairing/v1\n" + S)[0..10])`, hashing the 10 raw bytes of `S`, and `key = HKDF-SHA256(S, info = "killjoy/pairing/v1")`.
3. The new device `PUT /pairings/{id}/request` with `{ "box": "b64" }`. A box is a 12-byte random nonce followed by ChaCha20-Poly1305 ciphertext under `key`, with no associated data. The plaintext is `{ "sign_key", "enc_key", "name", "kind" }`.
4. An existing device is given `S`, reads `GET /pairings/{id}/request`, issues a grant for its own person (the same-person rule in "Grants"), registers it, wraps the stream keys, and `PUT /pairings/{id}/response` with a box holding `{ "relay", "account", "person", "grant", "roots", "account_secret", "ext_stream", "first_v2" }`. `ext_stream` is present only for an app or agent: it is the `ext` stream the device made for the new client's own events, with the id derived from the client (see "Streams"), which the grant lets it append to. A device makes its own `ext` stream, with a random id, when it joins. `first_v2` is the admitting device's cut-off for version 1 grants (below).
5. The new device polls `GET /pairings/{id}/response`.

This is how a person adds their own devices, and how a device admits an app or agent: the name in the request goes into the admitting device's `core/directory` (for an app or agent) or the new device's own (for a device), not into the grant. A new person's first device joins differently, through an invitation; see "Adding a person".

**The cut-off in the answer.** `first_v2` is the `registered_at` of the account's first version 2 grant as the admitting device has it pinned (see "The cut-off is learned once" under "Grant version 1"). The relay can neither read nor change it: the box is sealed under the code. So the new client doesn't have to learn the cut-off from the relay's listing, where a relay withholding the first version 2 grant would move it later (`docs/security.md`, question F):

- The admitting device hands over the cut-off it holds. A device that holds none has seen no version 2 grant, so the grant it has just registered may be the account's first: it lists the grants again after registering, pins the cut-off from that listing as on any listing, and hands over that. If even then it holds none, the answer leaves `first_v2` out.
- The new client pins `first_v2` before it reads the listing, and then takes in the listing as a reader with a pinned cut-off does. It joins only if the listing agrees: its earliest version 2 grant is registered at exactly `first_v2`, and no version 1 grant at or after it. Otherwise it doesn't join, and says why; the pairing fails. An honest relay and an honest admitting device always agree. When they don't, the new client can't tell which one isn't telling the truth (a relay that withholds the first version 2 grant looks exactly like a device that hands over too early a cut-off), and a client that hasn't joined loses nothing by staying out. The grant the admitting device registered stays unused; it can be revoked like any other.
- An answer without `first_v2` (from a device that has none, or a build from before it) is taken as before: the first listing sets the cut-off. A build from before it ignores the field.

A mailbox lives for 10 minutes from its first write. Each side can be written once: writing the same box again succeeds, a different one is a `conflict`. `GET` returns `{ "box" }`, or `not_found` until that side is written. The relay learns nothing but the timing.

**Withdrawing.** A device that stops waiting (a pairing started against the wrong relay, say) writes the side the other device would answer in with a box holding `{ "withdrawn": true }`, sealed under that side's key: the response side of a pairing mailbox, or the request side of an invitation's grant mailbox. A `conflict` means the other device answered first, and the waiting device goes on to join. Before it registers a grant, a device about to answer reads that side, and if anything is written there it doesn't answer: a withdrawal, or an answer already given. If it finds the side written only when it answers (a `conflict`), it revokes the grant it has just registered. A root that withdraws an invitation it made writes the same withdrawal to the invitation's grant mailbox: a device about to answer the invitation reads that side first and doesn't answer, and one already waiting to be admitted stops. The relay needs nothing new for this: boxes are opaque to it.

### Pruning

The relay keeps every event that hasn't been replaced through its slot, until a device asks it to delete some. It can't decide for itself what is safe to delete: it can't tell the `rules` stream from the others, and it can't see which rules read how far back. So a device that knows asks, for its own events only.

A **prune record** is `payload_b64 + "." + sig_b64`, where the signature is Ed25519 by `client` over `"killjoy/prune/v1\n" + payload_b64`:

```json
{ "v": 1, "account": "a_…", "client": "c_…", "stream": "s_…", "before": 1042, "issued_at": 0 }
```

It asks the relay to delete `client`'s own events in `stream` whose `seq` is below `before`. A record may also have an `issuer`, a device clearing another client's stream; that is described under "Clearing a revoked client's stream" below, and everything else in this section is about records without one. An `issuer` equal to `client` is malformed, so each record has one form. `POST /accounts/{a}/prunes` with `{ "prune" }`. The relay registers it only if all of these hold, and otherwise answers `bad_request` (a malformed record, another account, `issued_at` too far off, `before` past the head) or `forbidden`:

- the request is signed by `client`, whose grant now is a `device` grant with `issue: true`, and the record's signature verifies under that grant's `sign_key`;
- `account` is this account;
- `issued_at` is within 5 minutes of the relay's clock;
- `before` is at least 1 and at most one more than the newest `seq` the relay has given.

It then deletes, in one transaction, the events in `stream` from sender `client` with `seq < before` and a `received` time at least 90 days (`PRUNE_MIN_AGE_MS`) before the registration, and `client`'s slot-replacement records (see "Events": an id replaced through its slot still counts as existing) whose `received` is that old, in any stream. It lowers the client's and the account's stored bytes by what it deleted. The answer is `201` with

```json
{ "registered_at": 0, "events": 1200, "bytes": 840000, "tombstones": 30, "client_bytes": 1000000, "account_bytes": 5000000 }
```

saying what this request deleted (`bytes` is stored envelope bytes) and the bytes the client and the account have stored afterwards, which are what the quotas count. Registering the same record again deletes nothing and answers `200` with its original `registered_at` and zeros. The relay keeps the newest record for each client and stream and lists them with the grants.

**What a device asks for.** A device asks only for its own `detail` stream, with `before` set to the lowest `seq` among its own events there that it still stores. It stores its own history for 90 days and longer when a rule reads further back (see `docs/node.md`, "Pruning and retention"), so `before` never reaches anything a rule of its own still counts; other devices count this device through contributions and keep its `detail` events no longer than 90 days themselves. The 90-day floor on the relay holds whatever `before` says. So the relay deletes only what every device would have deleted on its own. Nothing in `rules`, `state` or `summary` is ever asked for, nor any grant, revocation, stream key, wrapped key or prune record.

**Who may ask, and replay.** Only a device that may issue, for its own events: an app or agent can't ask at all, and no device can delete another client's events, except a revoked app's or agent's own stream (below). The record is checked as a revocation is, but only the relay's times count: the 90-day floor is measured on the `received` stamps against the relay's own clock at registration, so a record can't be backdated to reach further, and `issued_at` has to be fresh, so a record can't be kept and registered later.

**What other devices check.** The relay can't tell which stream is a client's `detail` stream; every device can, since stream ids are derived from the account secret. A device reads the listed `prunes` with the grants. It takes in a record whose signature verifies under the grant its client held at `registered_at`, if that grant is a `device` grant with `issue`; a record that fails this was never accepted by an honest relay and is ignored. If the record names any stream other than its client's own `detail` stream, that client has asked the relay to delete events that may carry rules, and the device can't know what it lost. It treats the client as one whose rules it doesn't hold (see "Rules log"): it blocks everything no allow lifts, from then on. Revoking the client doesn't lift this, because what the relay deleted can't be brought back; once it is revoked, a release of its missing rules does (see "Giving up a revoked device's missing rules"). A device that asked for the wrong stream named itself in a signed record, and it got nothing looser for it. This is the same as what a device that may issue can already do by sending a heartbeat that counts more `rules` events than it sent.

**A device that was away.** Reading from a cursor below a deleted `seq` just skips it, as reads already skip events replaced through their slot. What a returning device never sees is other devices' `detail` events older than 90 days, which it would have deleted itself on its next prune. Nothing in `rules` is gone, so it holds every sender's rules log as before.

**What the relay learns.** That `stream` is one the client sends to and is willing to have trimmed, which says it is that client's `detail` stream. The relay could already guess that: it is the stream only that client sends to, and the busiest. It learns no class of any other stream and nothing about rules. Prune records list stream ids to every client that may list grants, which reveals nothing an id doesn't.

**Old and new.** A relay from before this answers `not_found` to `POST /prunes` and lists no `prunes`; a device then keeps everything on the relay, as before. A device from before this never asks and doesn't check listed records; it reads past deleted events as it reads past replaced ones.

### Clearing a revoked client's stream

Apps and agents can't prune, and revoking one deletes nothing, so without this what a revoked app stored would count against the account's share for apps and agents for good (see "Limits"). A device that may issue can clear it instead, with a prune record that names the device as `issuer`:

```json
{ "v": 1, "account": "a_…", "client": "c_<the app>", "stream": "s_<its ext stream>", "before": 9007199254740991, "issued_at": 0, "issuer": "c_<the device>" }
```

signed by `issuer` over `"killjoy/prune/v1\n" + payload_b64`, and posted by `issuer`. The relay registers it only if all of these hold, and otherwise answers `forbidden` (or `bad_request` as for any prune record):

- the request is signed by `issuer`, whose grant now is a `device` grant with `issue: true`, and the record's signature verifies under its `sign_key`;
- `client` has been revoked (a revocation is registered and has taken effect);
- `client` has grants, and none of them is a `device` grant;
- `stream` is `client`'s own `ext` stream as derived from its id ("Streams");
- `issued_at` is within 5 minutes of the relay's clock, and `before` is at least 1. It may be past the head: the client can't add more, so a device asks for everything without knowing the head.

It then deletes, in one transaction, `client`'s events in `stream` below `before`, whatever their age, and `client`'s slot-replacement records in that stream, and lowers the client's and the account's stored bytes. It answers as for a prune, with `client_bytes` the cleared client's, and keeps and lists the record as it does prune records, under `client` and `stream`.

**Why no age floor.** The 90-day floor keeps what a device still counts. Nothing a block depends on lives in an app's own `ext` stream: rules, retirements, cancellations, mappings and acceptances are in `rules`, approvals and contributions in `state`, and what the stream holds (the app's own events, proposals and attestations) can change nothing once the client is revoked, since it can't add more. Devices that read the events keep their copies; only a device that joins later never sees them. Devices still agree on everything that counts: what an accepted proposal did is the accepting device's own events in `rules`, and a proposal nobody answered stops being offered once its sender is revoked ("Proposals" above). `killjoy-node-e2e` checks a device that joins after a revoked agent's stream was cleared against the devices that read it. A rule's `events` source that counted the app's events in a window keeps what each device already holds.

**What it can't reach.** Only the derived stream, so nothing in `rules`, `state`, `summary` or any `detail` stream: those ids are derived from the account secret with HMAC, and an `ext` id from the client with SHA-256, so neither can be made to equal the other. Only `client`'s own events in it: a device that wrote into an app's stream keeps what it wrote. An agent's blocks and proposals in `rules` stay, and so do the rules logs that decision D checks. Not a device's stream, revoked or not, and not the stream of a client that isn't revoked. An app or agent admitted before `ext` ids were derived has a random stream, which the relay can't tell from `rules`, so it can't be cleared; what it stored stays in the share.

**What the relay learns.** That the stream is the revoked client's own, which the derived id already says.

**What other devices check.** A device takes in a listed record with an `issuer` as it does any prune record, under the issuer's grant at `registered_at`. It then checks what the relay checked: the client was an app or agent revoked by `registered_at`, and the stream is its derived `ext` stream. A record that passes counts nobody as missing rules. One whose signed content is wrong (the stream isn't `client`'s derived `ext` stream, or `client` holds a `device` grant) could only have been listed by a relay that registered what it should have refused, and its issuer signed it, so the issuer counts as missing rules for good, as for a prune record naming another stream. One that fails only on time (the revocation isn't listed, or is listed after the record) is set aside and judged again on a later listing: when the client was revoked is the relay's word, not the issuer's, and a relay must not be able to mark an honest issuer by listing the revocation late.

**What a dishonest device gains.** Nothing beyond deleting what an already revoked app or agent wrote into its own stream: the relay refuses anything else, and a record that names another stream or a device, if a dishonest relay registered it, marks its signer on every device.

**Old and new.** A relay from before this ignores `issuer` and refuses the record with `forbidden`, as a device asking for another client's events; the device tries again after its next daily prune. A device from before this can't verify such a record (it checks the signature against `client`'s key) and ignores it.

## Limits

- An envelope is at most 64 KiB.
- An append request holds at most 256 events.
- Other request bodies are at most 64 KiB, a wrapped key at most 1 KiB and a pairing box at most 4 KiB, decoded.
- The relay enforces per-address rate limits (pairings, account creation, authentication failures), a per-client append rate limit, and stored event byte quotas (refusing appends atomically with `507 quota_exceeded`, while still allowing idempotent retries and non-growing slot replacements). An account's storage is split in two shares: its apps and agents together may hold one, smaller share, each with a smaller limit than a device's, and its devices hold the rest, so nothing an app or agent stores can stop a device sending. A client counts as an app or agent if its first grant is one, as its kind is fixed by that grant ("Grants"). Defaults and operator settings are in `docs/relay.md`.
- The relay keeps every event that has not been replaced through its slot, until its sender asks for it to be deleted (see "Pruning"). It deletes nothing on its own; see `docs/relay.md`.

## Local API

Each device serves readable data to local apps and agents. Its shape is defined in `docs/local-api.md` once the device node exists.
