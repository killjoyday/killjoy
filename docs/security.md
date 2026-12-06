# Security review

A review of Mast's own design and code against what it claims, made on 2026-12-06 at commit `e5e5836`. It covers the relay (`relay/src`), `mast-crypto`, `mast-model`, `mast-store`, `mast-sync`, and, read-only, `mast-node` and `mast-engine`.

Every finding below was shown with a test that failed before its fix. Findings in the relay, the model, the cryptography, the store and the sync client are fixed. Findings in the node and the engine were other people's code to change while this review ran: for those, the failing tests are in `docs/security/patches/` and the fix is described here. They are **not fixed yet**.

## Threat model

### Who is involved, and what each must not be able to do

| Party | What they have | What they must not be able to do |
|---|---|---|
| **The person bound by a rule** | Their own devices, with every key on them, the local API, and usually the account's root key | Get out of a block sooner than its retirement terms say, without rooting a device or switching one off. Do it without leaving a trace other devices can see. |
| **Another person in the account** (partner, parent, child) | Their own devices, with full device grants | Speak as someone else: add, retire or approve as another person. |
| **A partner holding approval** | Whatever client the approval is expected from | Nothing extra. What matters is the reverse: nobody else may give their approval. |
| **An agent or app with a limited grant** | A signing key, and a grant for some streams and some rule rights | Read streams it wasn't granted. Loosen anything. Add a block that can't be retired within its cap. Make another client with more rights than it has. |
| **The relay operator** | All stored ciphertext and metadata, the clock, and the choice of what to deliver | Read event bodies or keys. Forge an event, grant or revocation. Loosen a rule by replaying, reordering, backdating, post-dating or dropping events. |
| **A network attacker** | Nothing, behind TLS. With TLS broken, the relay's position at most | More than the relay can. |
| **A thief of one device** | That device's keys and store, until it is revoked | Keep access after revocation. Read what is sent after the keys are rotated. |

### What Mast does not try to stop

- **Root or admin on your own machine.** You can stop the service, edit the store or replace the binary. The spec rates this "weak if you have admin rights". Mast's answer is that the other devices notice (next point), not that the device resists.
- **A device that is switched off, uninstalled or offline.** It can't enforce anything. The answer is the silence policy: devices publish heartbeats, and a rule's `on_silence` says what a silent device costs, for example counting silent time as usage on the others.
- **A relay that stops delivering.** A relay can always refuse service. Devices keep enforcing what they hold, and a silent relay must never loosen anything.
- **Traffic analysis.** The relay sees who sends how much, to which stream id, and when.

## Findings

Ordered by severity. "Fixed" means fixed on this branch with the named test. "Proposed" means the test is in `docs/security/patches/` and the code is not changed.

### 1. Setting the device's clock ahead ends every delay (high, proposed)

The spec says "changing a device's clock doesn't shorten a wait". The node evaluates rules at its estimate of the relay's time, which is the device's wall clock plus the last measured offset (`crates/mast-node/src/clock.rs`, `TimeKeeper::now`). The offset is only measured when the relay answers.

**What the person gains.** Start a retirement, or add an allow, while online so the relay stamps it. Go offline, set the clock ahead by the block's delay. The block lifts at once on that device and stays lifted for as long as the device stays offline. On Android and on most Linux desktops setting the clock needs no root. Standalone it is worse: a forward jump of the wall clock moves the loopback clock with it, so no network trick is needed.

A relay can do the same to every device at once by lying in `GET /v1/time`: the node takes the new offset and records a tamper receipt, but evaluates with it.

**Test.** `node-tests.patch`: `setting_the_wall_clock_ahead_does_not_move_relay_time` and `setting_the_wall_clock_ahead_does_not_move_standalone_time`.

**Proposed fix.** Keep relay time as an anchor (the relay's time at the last measurement) plus time elapsed on a clock a person can't set, and never as wall clock plus offset.
- Use a clock that counts suspend (`CLOCK_BOOTTIME` on Linux and Android). `Instant` doesn't on Linux, which is why the current code lets a forward jump through.
- Persist the anchor. After a restart, relay time starts from the persisted value and doesn't advance past it until the relay is heard again (or, standalone, advances only with the boot-time clock). Delays that can't be verified don't run.
- When a new measurement is more than a few minutes ahead of anchor plus elapsed time, don't jump: move forward at most by the elapsed time, and record the tamper receipt as now. A relay that is truly ahead is caught up with over time, and one that lies gains nothing.
- Daily windows and schedules can keep using the wall clock; only delays and "has this started" must not.

See open decision A for standalone devices across a reboot.

### 2. A rule could be deleted through its slot (high, fixed)

A slot makes a later event from the same sender replace an earlier one, on the relay and in every device's store. Nothing limited which events could carry a slot.

**What the person gained.** Send a block as a `core/rule` with a slot. Later send any event with the same slot, and the block is deleted everywhere, with no retirement and no delay. The same worked for a `core/retire` they wanted to hide or a `core/cancel`.

**Fix.** Only the types the spec lists as replaced (`core/total`, `core/contribution`, `core/heartbeat`, `core/capabilities`, `core/snapshot`, `core/directory`) and non-core types may carry a slot (`mast_model::may_have_slot`). The store refuses any other core event that has one, so such a rule never counts in the first place. The relay can't see types, so this is checked on devices.

**Tests.** `mast-store`: `a_rule_cannot_be_taken_back_through_a_slot`. `mast-model`: `only_replaced_types_may_have_a_slot`.

### 3. A backdated revocation deleted a device's blocks (high, fixed)

A revocation took effect from `min(revoked_at, registered_at)`, where `revoked_at` is whatever the issuer wrote. The node then purged every event the revoked client had sent after that time.

**What the person gained.** Add blocks from the laptop. From the phone, revoke the laptop with `revoked_at` set to before those blocks (the node's `revoke_device` takes the time as a parameter). Every device deletes the laptop's blocks at once. Pair the laptop again.

**Fix.** A revocation takes effect when the relay registers it and never earlier, in `GrantSet` and in the relay. `revoked_at` stays in the payload, because the node still writes it, and decides nothing. The node's `purge` now only removes events stamped after the revocation was registered, which the relay should not have accepted anyway.

**Tests.** `mast-crypto`: `a_backdated_revocation_does_not_reach_into_the_past`, `a_revocation_takes_effect_when_it_is_registered`, and the shared vector `testdata/vectors/grants.json`. Relay: "takes effect when registered, however far back revoked_at is dated". `mast-interop` revokes with a time an hour back and checks the device is still valid just before the registration. `node-e2e-revocation.patch` changes the node's end-to-end scenario, which relied on the old behaviour; with it applied, all scenarios pass against a local relay.

**Left over.** `revoked_at` should be removed from the payload and from `RevokeDevice` (a node and API change). A relay could still lie about `registered_at`; see finding 5 and open decision C.

### 4. Re-issuing a client's grant rewrites what its past events may do (high, proposed)

The node tells the engine what each client may do from that client's newest grant (`crates/mast-node/src/account.rs`, `clients` and `facts`). The engine then applies that to every event the client ever sent.

**What the person gains.** Any device with `issue` can register a new grant for any client of its person, including itself.
- Register a grant for the laptop with no `rules`. Every block the laptop ever added stops counting on every device, at once. Register a full grant again later if wanted.
- The other way round: an agent that could not add allows sends one anyway (it is ignored). Much later its grant is widened. The old allow now counts with its old `received`, so it has already waited out any delay.

**Test.** `node-tests.patch`: `a_narrower_grant_does_not_reach_back`.

**Proposed fix.** Judge an event by the grant its sender held at the event's `received`, which is how `GrantSet::verify_event` already judges stream rights. `ClientFacts.rules` becomes a list of `(from, rules)` built from the grant list and the engine looks up the entry for the event's time; an unstamped event of this device uses the current grant. Kind and person can't differ between grants of one client once this is in, and the node should refuse a grant that changes them.

### 5. The relay's time stamps were taken on trust (high, fixed in the store and sync client; one part proposed)

Every delay is measured on `received`, which the relay sets, and clients checked nothing about it.

**What a relay gained** (or a person running their own relay, which the spec allows):
- Stamp an allow or a retirement in the past, and it has already waited out the block's delay.
- Stamp a block far in the future. The engine treats a rule as started only when `received <= now` (`eval.rs`, `live`), so the block is off, on the device that sent it too once the append is acknowledged.
- Reorder events, so a loosening change appears to be older than the block it is judged against.

**Fix.**
- The sync client refuses an append answer, a read or a subscription message whose `received` is more than 5 minutes ahead of the local clock, whose `seq` doesn't rise strictly, or whose `received` falls from one event to the next (`mast-sync`, `check_stamps`).
- The store remembers the newest `received` it has processed along with the sync cursor, and refuses a later event stamped earlier than that. The floor survives restarts.

**Tests.** `mast-sync`: `a_relay_that_stamps_an_event_in_the_future_is_refused`, `a_relay_that_stamps_events_out_of_order_is_refused`. `mast-store`: `a_relay_stamp_cannot_go_back_in_time`.

**Proposed, in the engine.** A block should apply from the moment a device holds it, whatever its stamp. `received` should only order it against loosening changes. Test: `engine-tests.patch`, `a_block_stamped_in_the_future_still_applies`. Fix: in `live`, drop `r.received <= self.now` for blocks and keep it for allows.

**Left over.** A relay can still stamp within 5 minutes of the truth either way, hold an event back and stamp it late (which only delays loosening), and lie consistently to a device that has never synced. These don't shorten a delay by more than minutes. The larger gap is the relay's clock itself: see finding 1 and open decision C.

### 6. A grant could hand out more than its issuer held, and a device could make a client for another person (medium, fixed)

A grant's issuer only needed a valid device grant with `issue: true`. Nothing compared the new grant with the issuer's own, and nothing tied `person` to the issuer.

**What an attacker gained.**
- A device given a narrow grant with `issue` (one stream, or capped rule rights) could issue itself or another client a grant for every stream with every rule right.
- Any issuing device could issue a grant whose `person` was someone else. A rule whose retirement needs the partner's approval could be approved by a client the bound person made for the purpose. In a family account, a child's device could make a client that speaks as the parent.

**Fix.**
- Only a `device` grant with `append` and `read` on `"*"` and uncapped `rules` may have `issue`; anything else with `issue: true` is malformed (`GrantPayload::check`, relay `parseGrant`). An issuer therefore always holds every right, and nothing it issues can exceed it.
- A grant's `person` must equal its issuer's, unless the issuer's grant is a root grant (`GrantSet::valid_at`, relay `grantChainValid` and a 403 at registration).

**Tests.** `mast-crypto`: `only_a_device_grant_with_every_right_may_issue`, `only_devices_with_issue_may_issue`, `only_the_root_may_issue_for_another_person`. Relay: "lets only a device grant with every right carry issue", "lets only the root issue a grant for another person". `mast-interop` checks both against a running relay.

**Left over.** Whoever holds a root key can still make clients for any person. In an account one person created, that person is the root. See open decision B.

### 7. Anyone's client could give an approval (medium, proposed)

The engine counts a `core/attestation` of kind `approval` from any client of the approver's person, of any kind, in any stream (`index.rs`).

**What an attacker gains.** A focus app or an agent that belongs to the partner, holding only an append grant on its own `ext` stream, can approve the retirement of a rule the partner was meant to guard. Whoever controls that app (its vendor, or the bound person if they set it up on the partner's behalf) holds the approval.

**Test.** `engine-tests.patch`: `only_a_device_of_the_approver_can_approve`.

**Proposed fix.** Count an approval only from a `device` client in the shared `state` stream, as heartbeats and contributions already are.

### 8. A subscriber could make the relay hold an unbounded backlog in memory (medium, fixed)

On subscribe the relay read the whole backlog after `after` into memory before sending it. A Durable Object has 128 MB.

**What an attacker gained.** Any client with a grant, including an append-only app, could fill an account with events and then subscribe from 0, or wait for a device to do so after a long absence. The account's object runs out of memory, and every device of the account loses the relay. Fail-closed rules hold, but so does every block on a schedule that depended on fresh counts.

**Fix.** A connection gets at most about 8 MiB of backlog, then the relay closes it with code 4008 and the client connects again from the last `seq` it received. `ResumingSubscription` already does that.

**Test.** Relay: "sends a large backlog in parts, closing with 4008 until none is left".

### 9. Envelope fields were not checked when read (low, fixed)

An `Envelope` deserialized with any strings as `id`, `stream`, `sender` and `slot`. The signing input joins these with newlines.

**What an attacker gained.** Little today, since the relay checks the forms. But a client reading from a relay it doesn't trust could be handed one signature that stands for two different envelopes (an `id` ending in a newline and part of the stream id, and so on), and an empty slot signs the same as no slot, so a relay could turn a kept event into one that replaces others.

**Fix.** `Envelope` checks its ids and slot when deserialized (`mast-model`), and the relay refuses an empty slot.

**Tests.** `mast-model`: `one_signature_cannot_stand_for_two_envelopes`, `envelopes_with_malformed_fields_do_not_parse`. Relay: "refuses an empty slot, which would sign the same as no slot".

## Open decisions

Each has a recommendation. None is implemented, except where it says so.

**A. What time is it on a standalone device after a reboot?** With no relay, the only clock that survives a reboot is the one the person can set. Options: (1) trust the wall clock after a reboot, as now, and accept that reboot plus clock change ends a delay; (2) after a reboot, resume from the persisted time and count only time the device is running, so delays take longer for a device that is often off but can't be skipped; (3) ask a public time source. *Recommendation: 2.* It fails closed and needs nothing new. It should also be what a device with a relay does while it can't reach it.

**B. Who is a person?** A person id is a random string, and a root key holder can make a client for any of them. So in an account one person set up, "approval by my partner" and "a rule my parent owns" hold only as long as that person doesn't use the root key against them. Options: (1) accept and say so in the spec: approvals and other people's rules bind only people who don't hold a root key; (2) give each person their own key, made on their first device, and make a grant for a person valid only if that person's key signed for it. *Recommendation: 2 before partner approval or parent and child accounts are offered as features, 1 until then.* The fix in finding 6 already closes this for every device that isn't a root.

**C. How far is the relay's clock trusted?** After finding 5 a relay can still move its own clock, and with it every stamp and the answer to `/v1/time`, as long as it stays consistent. A person who runs their own relay can end a delay that way. Options: (1) accept: you were told not to run the relay of someone you are trying to bind, and a hosted relay has no reason to; (2) bound it on the device: relay time never advances faster than the device's own boot-time clock since the last measurement (finding 1), and a stamp far ahead of that is refused. *Recommendation: 2.* With finding 1's fix, a lying relay gains at most what the device's own clock allows, and it costs nothing new.

**D. A relay can drop a block and pass everything else.** If the relay withholds one device's `core/rule` from the others, they never enforce it, and nothing looks wrong: heartbeats still arrive. Options: (1) accept; (2) each device's heartbeat carries the count and a running hash of the events it has sent to the `rules` stream, and a device that holds fewer than the heartbeat says treats the sender's rules as unreadable (fail closed) until it catches up. *Recommendation: 2.* It is small, and it turns silent dropping into the silence case the model already handles. The same goes for events a device can't decrypt in the `rules` stream, which are dropped silently today and should count as an unreadable rule from that sender.

**E. Any issuing device can revoke any other, including the first.** A stolen phone can lock every other device out of the account, and the owner can do the same to the thief; whoever is first wins. And removing a device removes a source of counts (spec open question 3). Options: (1) accept; (2) only a root key may revoke a root; (3) a revocation of a device takes a delay unless a second device confirms it. *Recommendation: 2 now*, because it is cheap and stops a thief taking the account. Whether revocation needs a delay belongs with the spec's open question.

**F. A capped agent can lock more than its cap through a mapping.** Adding a member to a category is instant and needs only `add_block`. An agent limited to blocks retirable within a day can add the dialer to a category that a week-long block covers, and only that block's terms get it out again. This is as designed (`adding_a_member_is_instant` uses the agent). Options: (1) accept; (2) a mapping from a capped client counts only against blocks whose retirement terms are within its cap. *Recommendation: 2*, so that a cap means what it says.

**G. A rule about someone else needs no authority.** A rule's owner must be the sender's person, but its subject can be anyone in the account, and nothing asks whether the owner may bind the subject. Between two people who chose this, that is the feature. In a larger account it lets any member bind any other. *Recommendation:* when a rule's subject is not its owner, require the subject's device to have accepted it once (an attestation naming the rule), and leave parent and child for decision B.

**H. What the relay learns from grants.** Grants are stored in the clear so the relay can check them. They contain each client's name ("Callum's phone"), kind, person id, stream ids and rule rights, and every client of the account can list them. Options: (1) accept; (2) move `name` out of the grant into an encrypted `core/directory` entry. *Recommendation: 2.* The relay needs none of it, and "the relay can't read events" reads more honestly without device names beside it.

**I. Rate limits and quotas.** There are none. Unauthenticated requests wake a Durable Object for any account or pairing id; an app with an append grant can fill the account's storage; nothing is ever deleted except through slots. *Recommendation:* a Cloudflare rate limiting rule per address on `/v1/pairings/*` and on unauthenticated account requests before the relay is public, and a per-client storage quota when retention is designed.

**J. Request signatures can be replayed for 5 minutes.** A signed request has no nonce. Replaying an append changes nothing (ids are idempotent), nor does registering the same record. A replayed read needs the reader's private key to mean anything. The WebSocket signature is in the URL, where logs may keep it; within 5 minutes it opens a subscription whose contents the holder can't decrypt. *Recommendation: accept*, and keep URLs out of relay logs.

## Examined and found sound

- **Event encryption.** HPKE base mode with X25519, HKDF-SHA256 and ChaCha20-Poly1305, a fresh ephemeral key per event, and associated data that binds id, stream, sender, epoch and slot. The relay stores only ciphertext, and no code path sends or logs a body, the account secret or a private key.
- **Signatures.** Ed25519 with strict verification. Every signed thing has its own context string, so a grant can't be passed off as a revocation, a stream key record, a request or an event. Client ids are derived from the signing key and checked wherever a key is introduced.
- **Encodings.** Base64url and base32 are decoded strictly, so one value has one form. Signed payloads are verified over the bytes that were sent, never over re-serialized JSON.
- **Keys and randomness.** Secrets come from the operating system's generator and are zeroized on drop. The store file is created with mode 0600.
- **Stream keys.** A device seals only to a key whose signed record verifies against a device grant with `issue` valid when it was registered. A wrapped key is not authenticated and isn't checked against the record when unwrapped, but a wrong one can only stop its reader from reading; it can't make a device seal to an attacker's key.
- **Pairing.** The code is 80 bits and is never sent; the mailbox id is a hash of it. A box reveals nothing without the code. The response carries the account secret, which only derives stream ids and decrypts nothing.
- **Request authentication.** Method, path with query, time and body hash are all signed, the time window is 5 minutes both ways, and the grant is looked up afresh on every request. Bodies are bounded before they are read. A client of one account can't act on another.
- **Revoked and expired clients.** Refused over HTTP at once. Open sockets are closed when the revocation is registered and checked again on every broadcast and ping.
- **The relay otherwise.** SQL is parameterized throughout. CORS allows any origin but no cookie or ambient credential exists to ride on. The signup token is compared in constant time. Slot replacement is scoped to one stream and sender, and a replaced id can't be brought back.
- **Leaving standalone mode.** A device refuses to join an account while it has blocks that are not retired, so joining can't be used to drop them.
- **Event signatures and accounts.** An event's signature doesn't name the account, only the stream id. Stream ids are derived from the account secret or random, so an event can't be moved between accounts.
