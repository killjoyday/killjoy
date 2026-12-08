# Killjoy SDK

How apps and agents connect to a Killjoy account. The TypeScript SDK is in `sdk/ts`; its `README.md` has a five-minute start. This page explains the ideas behind it. They come from [spec.md](spec.md) section 5 and [protocol.md](protocol.md), and hold for a client in any language.

## Clients and grants

Everything that talks to an account is a **client**: a device, an app, or an agent. A client is a pair of keys it generates itself. Its id is derived from its signing key, so nobody can claim another client's id.

A client can do nothing until a device signs a **grant** for it. The grant says:

- **Which streams it may read and append to.** An account's events are split into streams: `summary` (daily totals), `rules`, `state`, one `detail` stream per device, and one `ext` stream per connected app or agent.
- **What it may do to rules**, if anything: add blocks, optionally only blocks that can be retired within some delay; add allows; start retirements.
- **When it expires**, if ever.
- **Whose client it is**: the person it acts for.

Typical grants:

| Client | Reads | Appends to | Rules |
|---|---|---|---|
| App | `summary` | its own `ext` stream | none |
| Agent | `summary`, perhaps `rules` and `detail` | its own `ext` stream, perhaps `rules` | none, or add blocks with a cap |
| Device | everything | everything | everything |

Two different parties enforce a grant:

- **The relay** enforces the stream part. It refuses to deliver or accept events for streams the grant doesn't name. It can't read any of them.
- **Devices** enforce the rule part. The relay accepts any event in the `rules` stream from a client that may append there; each device then ignores rules the sender's grant doesn't allow. A block over an agent's cap is stored and changes nothing.

A client also needs **keys**. Each stream has a key pair per epoch. A device wraps the private key to each client that may read the stream. A client that may only append needs just the public key, which is in a signed record. So read access is a real cryptographic limit, not only the relay's word: a client without the wrapped key can't decrypt.

`client.access()` reports all of this for the running client, and `client.access().describe()` says it in plain lines.

## Asking for a grant

A client never grants itself anything. It asks, and a person decides on a device.

1. The client calls `startPairing({ relay, name, kind })`. This puts its public keys in a pairing mailbox on the relay and returns a 16-character code. The code is the only secret; the relay sees neither it nor what is in the mailbox.
2. The client shows the code. The person enters it on one of their devices.
3. The device shows who is asking (`name` and `kind`) and the person chooses what to allow. The device signs a grant, wraps the keys of the streams the client may read, and answers through the mailbox.
4. `waitForAdmission()` returns once the answer arrives and has been checked. The mailbox expires ten minutes after it was opened.

The client can't choose its grant. What it can do is make the request easy to judge: use a `name` the person will recognise, and tell them beforehand what the client needs and why ("reads your daily totals; never sees which apps or sites").

To get more later, pair again for a new grant, or ask through a proposal.

A grant ends when it expires or when a device revokes it. The relay then refuses the client at once and devices rotate the keys of every stream it could read, so it can read nothing written afterwards. What it already read stays read. The SDK reports this as an error with code `revoked`. The device that revoked it then deletes what the client wrote in its own `ext` stream from the relay; what it wrote to `rules` stays.

## Storage on the relay

The relay keeps an account's apps and agents within a share of its storage, separate from its devices': each app or agent may store 8 MiB, and all of them together 32 MiB, by default (`docs/relay.md`). An app or agent can't delete what it stored. A write past either limit fails with a `RelayError` whose `relayCode` is `quota_exceeded`, `status` 507, `retryable` false, and `quota` `"client"` (this client's own limit) or `"limited"` (the share of all apps and agents); its message says so in plain words, and for the share, that revoking apps and agents no longer used, on a device, frees it. Devices are never affected by either. It is not a revocation: the client keeps its grant, reads as before, and can write again once there is room. Tell the person, rather than retrying.

## What a client can do

**Read.** `events()` returns the events the grant allows, oldest first; `subscribe()` and `live()` follow the account as events arrive. Every event handed to the application has been checked: the sender held a grant allowing it when the relay received the event, the signature is the sender's, and the body decrypted. An event that fails any check is left out and reported to `onSkip`. Each event says who signed it and which kind of stream it came from.

**Write its own events.** `publish("app.<name>/<event>", data)` appends to the client's own `ext` stream. Every device can read it. An `ext` stream is untrusted: nothing in it can change a rule. But a rule can *name* events in it, which is how an app becomes useful to the person. A rule's exit can say "lifted for an hour once `app.workout/finished` events from this client add up to 30 minutes today". The person adds that rule; the app only reports workouts. A rule can't be made to count an app's `core/attestation` events: those count only from the person's own devices (`docs/engine.md`, "Which events count"), so an app can't use a block's way through (a pass, an ask, a tag or earned time). The SDK has no call to attest; `publish` takes only `app.*` types.

**Propose.** `propose({ add, retire, mapping, reason })` files a `core/proposal`. It changes nothing by itself. A device shows it to the person, with the blocks a mapping would bring the thing under or take it out of, and if they confirm, the device makes the change with its own authority, on the normal terms. This is how an agent asks for an allow, a retirement, a block beyond its cap, or a category change it may not make itself.

**Add a block**, if the grant has `rules.add_block` and append on the `rules` stream. Devices count the rule only if its owner is the grant's person and, where the grant sets a cap, the rule can be retired within it: a `retire.delay_ms` no longer than the cap, and no `not_before` or `approver`. `addBlock()` checks the same conditions first and refuses with a `NotAllowedError` that says what the grant allows, instead of sending a rule that devices would silently ignore.

**Add an allow or start a retirement**, if the grant has `rules.add_allow` or `rules.retire` and append on the `rules` stream: `addAllow()` and `retire(ruleId)`. Few grants have these, and devices still apply them on the rule's own terms: an allow counts only from when the relay stamped it, and a retirement takes the rule's full delay. Without the right, `propose` is the way to ask.

**Cancel a retirement or change a category**, with `cancelRetirement(retireEventId)` (needs `rules.retire`) and `changeMapping(mapping)` (adding to a category or service needs `rules.add_block`, and taking something out needs `rules.add_allow`, as for rules, since taking something out of a category loosens every block on it). A capped `add_block` is enough to add, but devices count the addition only against blocks the client could have added itself: retirable within the cap, with no `not_before` or approver.

**Answer unlock requests**, with `listUnlockRequests({ status?, forMe?, rule? })` and `answerUnlockRequest(requestEventId, { decision, note? })` (`docs/protocol.md`, "Unlock grants"). An approver client needs only `read` on `rules` — admitting an app or agent automatically grants `read` and `append` on its own `ext` stream (without exposing other clients' `ext` streams), so it can read back its own prior answers across restarts while seeing zero usage data.

**Judge the account itself.** `accountRecords()` returns the roots, the account secret, the relay's list of grants and revocations, and the cut-off for version 1 grants this client saved (`firstV2`, to pin before taking in the list), for a second implementation to check again. The web app hands them to the Rust core in WebAssembly. Each event carries its `slot`, the keyed hash the relay sees, so a reader that holds events can replace them as the relay does. `relayNow()` is the relay's clock as the client estimates it.

**Know what it can't do.** Operations outside the grant fail with `NotAllowedError`, whose `needs` and `has` can be shown to the person or used to decide what to ask for.

## Trust

- **The relay is not trusted with content or authority.** It can withhold or delay events. It can't read them, forge them, or make a client accept a grant: the SDK verifies every grant chain back to the account's root keys itself, including the person rule of grant version 2: a client counts as a person's only if a device of that person issued its grant, or a root did with that person's signature (`docs/protocol.md`, "Grants").
- **Grants carry no names.** A client is known by its id, kind and person; names are in the devices' encrypted `core/directory`, which the web app's core reads. `access().name` is this client's own name, from its pairing request.
- **What it has accepted stays accepted.** The SDK saves the account's cut-off for version 1 grants with its stored account once it learns it, and starts from it on every load, so a relay can't move it by listing grants differently (`docs/protocol.md`, "Grant version 1"). A listing that contradicts it is reported in `access().problems` and not followed. A client joining starts from the cut-off the admitting device put in the pairing answer, saved with the account as it joins; if the relay's listing contradicts it, `waitForAdmission` fails with `cut_off_disputed` and the client stays unjoined (`docs/security.md`, question F). `TestDevice` hands over its own cut-off when it admits a client (`withoutCutOff` answers as an older device would).
- **The root keys come from pairing.** The device's answer carries them, sealed with the pairing code. The SDK stores them and never accepts roots from the relay. So the pairing code must reach the device by a channel the person controls (they read it off the client's own screen or terminal).
- **Devices are judged at the time they acted.** An event counts if its sender held a valid grant when the relay received it. A stream key counts if its issuer is a device that may issue now.
- **`ext` streams are other clients' word.** If a client reads another app's stream, the events are verified to be from that app and nothing more. Check `event.senderKind` and `event.streamClass` before treating something as a device's measurement.

## Storing the identity

The client's identity is two private keys. With the account details stored next to them, whoever holds them **is** the client: they can read everything its grant allows, back to the oldest retained event, and write as it. They can't exceed the grant, and revoking the client on a device ends it.

The SDK keeps this in a `Storage` you pass in: three string operations (`get`, `set`, `remove`). What it stores:

| Key | Contents |
|---|---|
| `killjoy/identity` | The Ed25519 seed and the X25519 private key. |
| `killjoy/account` | The relay URL, account id, person id, root public keys and the account secret. The account secret derives stream ids; it encrypts nothing. |
| `killjoy/pairing` | While pairing only: the pairing code. |

Stream private keys are not stored. They are fetched and unwrapped each time the client opens.

The adapters, and what each protects against:

- **`FileStorage`** (Node, Deno, Bun): one JSON file, created with mode `0600` and replaced atomically. This protects against other users of the machine, not against other programs running as the same user. Keep the file out of version control, container images and shared backups. On a server, prefer a secret store and implement `Storage` over it.
- **`IndexedDbStorage`** (browsers): readable by any script running on the page's origin. A cross-site scripting bug hands the identity to the attacker. Serve the page with a strict content security policy, and keep third-party scripts off that origin.
- **`SealedIndexedDbStorage`** (browsers): the same, with every value encrypted with AES-GCM under a WebCrypto key that is made non-extractable and kept in the same database. A copy of the stored values alone is ciphertext, and no script can read the key's bytes. It does not stop a script on the page, which can decrypt through the key, nor a copy of the whole browser profile, which carries the key. `destroy()` deletes the database. The web app uses it ([web-app.md](web-app.md)).
- **`MemoryStorage`**: nothing survives a restart. The client is a new one each time and must be admitted again. Use it for tests.

For anything long-lived, implement `Storage` over what the platform offers: the system keychain, Android's Keystore-backed preferences, a Worker's secret binding or an encrypted Durable Object row.

Practical rules:

- Give each installation its own identity. Don't copy one identity to several machines: they would be indistinguishable, and revoking one revokes all.
- Ask for the smallest grant that does the job. A stolen identity is worth exactly its grant.
- Never log the stored values, the pairing code, or decrypted event bodies.
- If the identity may have leaked, revoke the client on a device and pair again.
- `client.forget()` deletes the stored identity. The grant stays valid until a device revokes it, so revoke as well.

## Being admitted

A Killjoy device admits an app or agent with `killjoy pair accept <code> --kind app|agent`, choosing what it may read (`--read summary,rules,state,detail,ext`), append to (`--write ext,rules`) and do to rules (`--rule-cap add-block:24h,add-allow,retire`). The device makes the client an `ext` stream of its own and names it in the pairing answer (`ext_stream`), and the SDK writes there. The device then enforces the grant on what the client sends: a rule beyond its rights is dropped and counted in `killjoy status`, and its proposals show in `killjoy proposals`. `sdk/ts/test/interop/killjoyd.test.ts` runs exactly this against a real `killjoyd`. The dashboard and the Android app do the same from a screen: they show the client's name and kind from the code, offer presets (for an app, sending events only or also reading daily totals; for an agent, reading and proposing only, a coach that may add blocks removable within a day, or a detailed coach that may also read detailed usage), let each right and an expiry be set by hand, and state the result in words before admitting. The words come from `GrantSummary::describe_capabilities` in `killjoy-api`, which `killjoy-ffi` exposes as `describe_grant`.

For tests without a device, `TestDevice` (in `@killjoy/client/testing`) plays one: it creates an account, announces stream keys, admits clients with whatever grant a test asks for, revokes them and rotates keys. `examples/dev-device.ts` wraps it in a small command-line program. It enforces no rules and shows no proposals.

## Other languages

The SDK's protocol layer is exported on its own (`@killjoy/client/protocol`) and follows [protocol.md](protocol.md) function for function. A client in another language needs the same pieces. `testdata/vectors/` has known-answer vectors for all of them, and `killjoy-interop handoff` (in `crates/killjoy-interop`) will share an account with it over a relay: create an account and admit the new client, or be admitted by it, and report what each side read.
