# Security review

A review of Mast's own design and code against what it claims, made on 2026-12-06 at commit `e5e5836`. It covers the relay (`relay/src`), `mast-crypto`, `mast-model`, `mast-store`, `mast-sync`, and, read-only, `mast-node` and `mast-engine`.

Every finding below was shown with a test that failed before its fix. Findings in the relay, the model, the cryptography, the store and the sync client were fixed with the review. Findings in the node and the engine were fixed afterwards, on `lane/security-fixes`, with the review's failing tests added to the tree unchanged in what they check.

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

Ordered by severity. Every finding is fixed, with the named tests.

### 1. Setting the device's clock ahead ends every delay (high, fixed)

The spec says "changing a device's clock doesn't shorten a wait". The node evaluates rules at its estimate of the relay's time, which is the device's wall clock plus the last measured offset (`crates/mast-node/src/clock.rs`, `TimeKeeper::now`). The offset is only measured when the relay answers.

**What the person gains.** Start a retirement, or add an allow, while online so the relay stamps it. Go offline, set the clock ahead by the block's delay. The block lifts at once on that device and stays lifted for as long as the device stays offline. On Android and on most Linux desktops setting the clock needs no root. Standalone it is worse: a forward jump of the wall clock moves the loopback clock with it, so no network trick is needed.

A relay can do the same to every device at once by lying in `GET /v1/time`: the node takes the new offset and records a tamper receipt, but evaluates with it.

**Fix.** Relay time is an anchor plus time elapsed on a clock a person can't set (`crates/mast-node/src/clock.rs`, `TimeKeeper`), never wall clock plus offset.
- The running clock is `CLOCK_BOOTTIME` on Linux and Android, which counts suspend and can't be set. Elsewhere it is `Instant`; there a forward jump of the wall clock while running counts only as time the device couldn't count (below).
- The estimate is saved every tick and after each measurement (`node/clock`), with the running clock's reading and the boot id. After a restart it resumes from the saved value plus what the running clock can vouch for since: everything within the same boot, the time since the boot after a reboot. It never uses the wall clock for this (decision A).
- A measurement from the relay moves the estimate back whenever the relay is behind it, which is stricter. It moves it forward at most by 2% of the running time since the previous measurement, plus the time the device couldn't count: how long it was off according to the wall clock across a restart (never more than the wall clock moved forward since the last save), and, where the running clock doesn't count suspend, a forward jump of the wall clock. The first measurement after creating or joining an account is taken whole. A relay further ahead than that, or more than two minutes behind, is recorded as a `tamper` receipt, as before (decision C).
- An event stamped more than 5 minutes ahead of the estimate plus the uncounted time is dropped.
- Windows and schedules use the same estimate.

**Tests.** `mast-node` `clock`: `a_restart_within_the_same_boot_loses_nothing`, `restarts_within_a_boot_do_not_add_up`, `after_a_reboot_the_time_since_the_boot_counts`, `without_a_boot_id_the_running_clock_still_counts`, `a_standalone_device_makes_up_the_time_it_was_off`, `a_standalone_device_makes_up_no_more_than_the_wall_clock_moved`, `setting_the_wall_clock_ahead_gains_nothing_from_an_honest_relay`, `a_lying_relay_gains_no_more_standalone_than_with_an_account`, `trusting_the_next_measurement_takes_it_whole`, `time_saved_before_still_loads`, the review's `setting_the_wall_clock_ahead_does_not_move_relay_time` and `setting_the_wall_clock_ahead_does_not_move_standalone_time`, and `a_restart_resumes_from_the_saved_time`, `a_relay_ahead_of_the_running_clock_is_not_followed`, `a_relay_close_to_the_estimate_is_followed`, `a_relay_makes_up_the_time_a_device_was_off`, `setting_the_clock_back_before_a_restart_gains_nothing`, `without_suspend_a_forward_jump_counts_as_time_off`, `stamps_far_ahead_of_the_estimate_are_not_believed`. `mast-node` node: `setting_the_clock_ahead_and_restarting_does_not_end_a_delay`, `a_standalone_device_keeps_time_with_a_relay_only_when_turned_on`, `a_measurement_after_time_off_skips_nothing_and_counts_nothing_twice`, `setting_the_clock_ahead_gains_nothing_with_a_time_relay`, `a_device_with_no_block_takes_the_relays_time_whole`, `the_run_loop_keeps_time_with_the_relay`.

**Left over.** A device that is off for a long time and has an honest relay catches up all of it on the first measurement after the restart, which is how a device off for a week sees the week's delays end. The allowance comes from the wall clock, which the person can set while the device is off, but it is only an upper bound: the estimate moves only as far as the relay's answer, and an honest relay answers the true time. A relay run by the bound person, together with a wall clock set ahead before a restart, can therefore move a device's estimate ahead by as much as they like, once per restart. A device whose running clock doesn't count suspend (none in this repository yet) trusts the wall clock for time asleep. A device with no account that keeps time with a relay is in the same position as an account's device whose bound person runs the relay, since the person picks the address: setting the wall clock ahead while it is off and answering with a matching lie moves its estimate ahead by that much, once per restart. Nothing beyond that.

### 2. A rule could be deleted through its slot (high, fixed)

A slot makes a later event from the same sender replace an earlier one, on the relay and in every device's store. Nothing limited which events could carry a slot.

**What the person gained.** Send a block as a `core/rule` with a slot. Later send any event with the same slot, and the block is deleted everywhere, with no retirement and no delay. The same worked for a `core/retire` they wanted to hide or a `core/cancel`.

**Fix.** Only the types the spec lists as replaced (`core/total`, `core/contribution`, `core/heartbeat`, `core/capabilities`, `core/snapshot`, `core/directory`) and non-core types may carry a slot (`mast_model::may_have_slot`). The store refuses any other core event that has one, so such a rule never counts in the first place. The relay can't see types, so this is checked on devices.

**Tests.** `mast-store`: `a_rule_cannot_be_taken_back_through_a_slot`. `mast-model`: `only_replaced_types_may_have_a_slot`.

### 3. A backdated revocation deleted a device's blocks (high, fixed)

A revocation took effect from `min(revoked_at, registered_at)`, where `revoked_at` is whatever the issuer wrote. The node then purged every event the revoked client had sent after that time.

**What the person gained.** Add blocks from the laptop. From the phone, revoke the laptop with `revoked_at` set to before those blocks (the node's `revoke_device` takes the time as a parameter). Every device deletes the laptop's blocks at once. Pair the laptop again.

**Fix.** A revocation takes effect when the relay registers it and never earlier, in `GrantSet` and in the relay. `revoked_at` stays in the payload, because the node still writes it, and decides nothing. The node's `purge` now only removes events stamped after the revocation was registered, which the relay should not have accepted anyway.

**Tests.** `mast-crypto`: `a_backdated_revocation_does_not_reach_into_the_past`, `a_revocation_takes_effect_when_it_is_registered`, and the shared vector `testdata/vectors/grants.json`. Relay: "takes effect when registered, however far back revoked_at is dated". `mast-interop` revokes with a time an hour back and checks the device is still valid just before the registration. The node's end-to-end scenario, which relied on the old behaviour, now revokes with the registration time.

**Left over.** `revoked_at` should be removed from the payload and from `RevokeDevice` (a node and API change). A relay could still lie about `registered_at`; see finding 5 and decision C.

### 4. Re-issuing a client's grant rewrites what its past events may do (high, fixed)

The node tells the engine what each client may do from that client's newest grant (`crates/mast-node/src/account.rs`, `clients` and `facts`). The engine then applies that to every event the client ever sent.

**What the person gains.** Any device with `issue` can register a new grant for any client of its person, including itself.
- Register a grant for the laptop with no `rules`. Every block the laptop ever added stops counting on every device, at once. Register a full grant again later if wanted.
- The other way round: an agent that could not add allows sends one anyway (it is ignored). Much later its grant is widened. The old allow now counts with its old `received`, so it has already waited out any delay.

**Fix.** An event is judged by the grant its sender held at the event's `received`, as `GrantSet::verify_event` already judges stream rights. `ClientFacts.rules` is a list of `RulesFrom { from, rules }` built from the client's grants, their expiries and its revocation (`Account::rules_history`), and both engines look up the entry in force at each event's `received` (`ClientFacts::rules_at`). An event of this device not yet stamped uses the current grant, and a client's first grant reaches back to the start of time: the relay accepts nothing from a client before then, and a standalone install migrated into an account keeps its old stamps. The node refuses a grant that changes a client's kind or person (`Account::add_grants`). Pruning keeps what this needs: the engine prunes only by the time of events, never by grant, and a grant registered after a prune changes nothing pruned.

**Tests.** `mast-node` `account`: the review's `a_narrower_grant_does_not_reach_back` (now asking for the rules at the block's time), `a_grant_cannot_recast_a_client` and `the_first_grant_covers_earlier_events`. `mast-engine` `security`: `a_narrower_grant_does_not_take_back_earlier_blocks`, `a_wider_grant_does_not_make_an_old_allow_count`. `mast-engine` `pruning`: `a_grant_registered_after_a_prune_answers_as_without_it`. The property tests compare both engines with a client regranted part way through.

**Left over.** Kind and person are fixed only by the node; `mast-crypto` and the relay still accept a grant that changes them, which the node then refuses to apply.

### 5. The relay's time stamps were taken on trust (high, fixed)

Every delay is measured on `received`, which the relay sets, and clients checked nothing about it.

**What a relay gained** (or a person running their own relay, which the spec allows):
- Stamp an allow or a retirement in the past, and it has already waited out the block's delay.
- Stamp a block far in the future. The engine treats a rule as started only when `received <= now` (`eval.rs`, `live`), so the block is off, on the device that sent it too once the append is acknowledged.
- Reorder events, so a loosening change appears to be older than the block it is judged against.

**Fix.**
- The sync client refuses an append answer, a read or a subscription message whose `received` is more than 5 minutes ahead of the local clock, whose `seq` doesn't rise strictly, or whose `received` falls from one event to the next (`mast-sync`, `check_stamps`).
- The store remembers the newest `received` it has processed along with the sync cursor, and refuses a later event stamped earlier than that. The floor survives restarts.

**Tests.** `mast-sync`: `a_relay_that_stamps_an_event_in_the_future_is_refused`, `a_relay_that_stamps_events_out_of_order_is_refused`. `mast-store`: `a_relay_stamp_cannot_go_back_in_time`.

**In the engine.** A block applies from the moment a device holds it, whatever its stamp; `received` only orders it against loosening changes. Both engines drop `received <= now` for blocks and keep it for allows. Tests: `mast-engine` `security` `a_block_stamped_in_the_future_still_applies`, and `timing` `a_block_applies_as_soon_as_it_is_held`, which replaces a test that encoded the old rule.

**Left over.** A relay can still stamp within 5 minutes of the truth either way, hold an event back and stamp it late (which only delays loosening), and lie consistently to a device that has never synced. These don't shorten a delay by more than minutes. The larger gap is the relay's clock itself: see finding 1 and decision C.

### 6. A grant could hand out more than its issuer held, and a device could make a client for another person (medium, fixed)

A grant's issuer only needed a valid device grant with `issue: true`. Nothing compared the new grant with the issuer's own, and nothing tied `person` to the issuer.

**What an attacker gained.**
- A device given a narrow grant with `issue` (one stream, or capped rule rights) could issue itself or another client a grant for every stream with every rule right.
- Any issuing device could issue a grant whose `person` was someone else. A rule whose retirement needs the partner's approval could be approved by a client the bound person made for the purpose. In a family account, a child's device could make a client that speaks as the parent.

**Fix.**
- Only a `device` grant with `append` and `read` on `"*"` and uncapped `rules` may have `issue`; anything else with `issue: true` is malformed (`GrantPayload::check`, relay `parseGrant`). An issuer therefore always holds every right, and nothing it issues can exceed it.
- A grant's `person` must equal its issuer's, unless the issuer's grant is a root grant (`GrantSet::valid_at`, relay `grantChainValid` and a 403 at registration). Grant version 2 tightens the exception: a root needs the person's signature too (decision B).

**Tests.** `mast-crypto`: `only_a_device_grant_with_every_right_may_issue`, `only_devices_with_issue_may_issue`, and for the person part the tests of decision B. Relay: "lets only a device grant with every right carry issue", and the person tests of decision B. `mast-interop` checks both against a running relay.

**Left over.** Closed by decision B: a root can no longer make a client for another person. In accounts made before grant version 2, clients a root already made for another person stay valid; see decision B.

### 7. Anyone's client could give an approval (medium, fixed)

The engine counts a `core/attestation` of kind `approval` from any client of the approver's person, of any kind, in any stream (`index.rs`).

**What an attacker gains.** A focus app or an agent that belongs to the partner, holding only an append grant on its own `ext` stream, can approve the retirement of a rule the partner was meant to guard. Whoever controls that app (its vendor, or the bound person if they set it up on the partner's behalf) holds the approval.

**Fix.** Both engines count an approval only from a `device` client of the approver in the shared `state` stream, as heartbeats and contributions already are. The node's retirement state, which looks for approvals in the store, asks the same.

**Test.** `mast-engine` `security`: `only_a_device_of_the_approver_can_approve`.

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

## Decisions

The review left ten questions open. They are decided as follows. "Done" means implemented; the rest is work to do, in the order given at the end.

**A. Time on a standalone device after a reboot.** *Decided first:* after a reboot the device resumes from its persisted time and counts only time it is running. Delays take longer on a device that is often off, and can't be skipped by setting the clock. A device with a relay does the same while it can't reach the relay. Trusting the wall clock was rejected because a person can set it, and a public time source because it adds a dependency for no gain over this. *Done, with finding 1.* A device with a relay makes up the time it was off once the relay answers, bounded by how far the wall clock moved forward while it was off; see finding 1.

*Revised (2026-12-07).* Schedules and the day's reset run on the same estimate as delays, so on a device with no account every reboot, every night switched off and every restart of the process added to a lag that never went away: bedtime started later and later, and the daily reset drifted from 04:00. It was seen on a phone, a minute behind after a few reinstalls, which was more than the decision meant to accept. Three changes:

- *A restart loses only what the running clock can't vouch for.* The saved time carries the running clock's reading and the boot id. In the same boot the process was only stopped and the running clock kept counting, so all of that time counts; after a reboot the time since the boot counts. This uses only the running clock, which nobody can set, and never counts more than really passed, so it gives nothing to someone who sets the wall clock. It helps devices with an account too. Where there is no boot id (Windows and macOS, whose running clock starts with the process), a restart still loses the time stopped.
- *A device with no account may keep time with a relay*, if the person turns it on. It asks `GET /v1/time` without authentication and sends nothing else, and the answer is bounded exactly as an account's measurement is (decision C): back freely, forward by the drift allowance plus the time the device couldn't count by the wall clock at the restart. So it gains no more than an account's device whose bound person runs the relay, which is what this is, since the person chooses the address. A device with no block in force takes the answer whole, as a new account's first measurement is: nothing is protected yet. It is off by default, because "no account" has meant "nothing leaves this device"; the default is one constant, `DEFAULT_TIME_RELAY` in `crates/mast-node/src/node.rs`.
- *The device says how far behind it is.* `status.clock.ahead_ms` is how far the wall clock is ahead of the estimate, with whether a relay corrects it, shown by `mast status` and the dashboard with what the person can do about it. It is only shown, never used.

Still true: with no account and keeping time off, time the device couldn't count stays lost, and delays, schedules and the daily reset run late by it.

**B. Who is a person.** Each person gets their own key, made on their first device, and a grant naming a person is valid only if that person's key signed for it. Until that exists, a root key holder can make a client for any person, so approval by a partner and rules owned by someone else bind only people who don't hold a root key. Partner approval and parent and child accounts are not to be offered as features before the person keys are built. Finding 6 already closes this for every device that isn't a root. *Done, as grant version 2 (`docs/protocol.md`, "Grants", "Persons", "Adding a person").*

- *What was built.* A person's id is derived from their person key, an Ed25519 key made on their first device. It signs that device's grant (`"mast/person/v2\n" + payload_b64`, over the bytes the issuer signs) and is then erased, never stored or copied. A grant is valid only if its issuer's grant names the same person and person key, or it carries the person's signature and its issuer is a root. A root grant needs the person signature too. A root adds a person by invitation through two pairing mailboxes under one code: the new device answers with a grant its new person key signed, and the root countersigns it. The relay, `mast-crypto`'s `GrantSet` and the SDK each check this, and the person signature is verified when a grant is parsed. Schemes: Ed25519 (strict verification) for the person signature, as for every other signature; ChaCha20-Poly1305 boxes under HKDF-SHA256 keys for the invitation mailboxes, as for pairing; SHA-256 for the person id, as for client ids. Nothing new: these are what `mast-crypto` already used.
- *Why erase the key.* A kept person key is a standing right to make clients for the person that revoking a device doesn't remove. Delegation through same-person grants ends when the device is revoked. The cost: when every device is lost, nobody can make a new client for the person; they join again as a new person.
- *Accounts made before.* Version 1 grants stay valid if registered before the account's first version 2 grant, so no block is lost; the relay registers only version 2 from now on. Persons from version 1 get no key, because their random ids can't be bound to one soundly; only their own devices can issue for them, and no root can.
- *Tests.* `mast-crypto` `grants`: `a_root_grant_needs_its_persons_signature`, `a_root_cannot_make_a_client_for_another_person`, `only_a_root_adds_a_person_even_with_their_signature`, `a_persons_devices_issue_for_that_person_and_nobody_else` (a second device admits an agent after the first is revoked), `version_1_grants_count_only_before_the_first_version_2_grant`. `mast-crypto` `signed`: `a_person_signature_binds_the_whole_payload` (a signature for one client, account, issue time or set of rights doesn't verify for another), `a_person_key_must_match_the_person`, `a_root_countersigns_what_the_person_signed`. `mast-crypto` `pairing`: `a_relay_that_swaps_the_person_key_in_an_answer_is_detected`, `invitation_mailboxes_are_separate_from_pairing`. Shared vectors in `testdata/vectors/grants.json`, checked by Rust, the relay and the SDK: a version 2 account with a forged and an unsigned partner, a partner's agent admitted by their second device, nine malformed grants, and an upgraded version 1 account. Relay: "account creation needs a person-signed version 2 root grant", "lets a root register a grant for another person only with that person's signature", "doesn't let a device issue for another person, even with the signature", "lets a person's second device admit an agent, after the first is gone", "refuses version 1 grants and names in version 2", and `upgrade.test.ts` "keeps its version 1 grants valid, and takes only version 2 from then on". The SDK's `grants.test.ts` mirrors the Rust tests. `mast-web` `an_account_made_with_version_1_grants_upgrades_without_losing_a_block`. `mast-node-e2e` runs the invitation against a local relay: a non-root can't invite, the root invites and admits, and the new person's first device admits their second.
- *Not done or not tested.* Clients a root made for another person under version 1 stay valid (the person can see and revoke them). A relay run by a root can backdate a version 1 grant to before the first version 2 grant, in accounts made before. Devices on older versions can't read version 2 grants. Android has no screens for inviting or joining as a new person yet; the node API does both. `admit_person`'s refusals (an answer asking for less than a full device, or for the root's own person) are in code but have no test of their own. Key recovery is not built; "Persons" in `docs/protocol.md` says what person keys would make possible.
- *What decision G needs from this.* A rule's subject is now a person nobody else can speak as. G can count a rule about someone else once an attestation naming it comes from a client whose grant, valid at the attestation's `received`, is a `device` grant naming the subject as `person`. Nothing more is needed from grants. G still has to decide who may bind a child without the child's consent: a root can't make a client for the child, so that consent can't be manufactured, and the account has to say who stands in for whom.

**C. Trust in the relay's clock.** The device bounds it: relay time never advances faster than the device's own boot-time clock since the last measurement, and a stamp far ahead of that is refused. A relay that lies, including one the bound person runs, then gains at most what the device's own clock allows. *Done, with finding 1,* with two allowances a strict bound lacks, since without them a device that restarted could never catch up with an honest relay: 2% of the running time since the previous measurement, for clocks that run at different rates, and the time the device couldn't count (off across a restart by the wall clock, or asleep where the running clock doesn't count suspend). The stamp limit is 5 minutes ahead of the estimate plus that uncounted time.

**D. A relay that drops a block and passes everything else.** Each device's heartbeat will carry the count and a running hash of the events it has sent to the `rules` stream. A device that holds fewer than the heartbeat says treats that sender's rules as unreadable, which fails closed, until it catches up. An event in the `rules` stream that a device can't decrypt counts the same way instead of being dropped silently. *Done* (`docs/protocol.md`, "Rules log"):
- `core/heartbeat` has an optional `rules` field with `count` and `hash`. The log counts the sender's `core/rule`, `core/retire`, `core/cancel` and `core/mapping` events in the `rules` stream that the relay has stamped, in `seq` order, and hashes each one's id and `received`, so a backdated copy doesn't match. An event read and refused counts as held; one that can't be decrypted doesn't.
- A device that doesn't hold another device's latest log puts it in `Facts::rules_missing`. Rather than marking that sender's rules unreadable one by one (it can't know which are missing), both engines add a block on everything, owned by the sender's person and covering this device's person, unretirable and older than any allow. Holding none of the sender's rules, this is what "unreadable" comes to.
- After each account refresh, while any device is missing, the node reads the `rules` stream from the start and stores what it lacks.
- The relay sees only ciphertext and needed no change.
Tests: `mast-crypto` `rules_log` (including a fixed hash), `mast-engine` `security` `missing_rules_from_a_device_block_everything_until_caught_up` and a property-test variant, and `mast-node` `a_heartbeat_counting_rules_events_this_device_lacks_blocks_everything`. Not tested: the node's catch-up read against a relay that withholds and then delivers.

**E. Who may revoke whom.** Only a root may revoke a root, and a root holds its root grant and no other. *Done.* Before this, any device that may issue could revoke the root, or register a narrower grant for it that applied as the newest, so a stolen phone could take the account from its owner. Tests: `mast-crypto` `only_a_root_may_revoke_or_regrant_a_root`; relay "lets only a root revoke a root or register a grant for it". Revocation of other devices stays immediate and needs no second device: a lost phone has to be removable at once, and what it sent before stands (finding 3), so removing it takes no block away. An account with one root that loses it can't be recovered; that is the spec's open question on key recovery, and the person keys of decision B are the place to answer it.

**F. Mappings from a capped client.** A mapping from a client with a capped `add_block` counts only against blocks whose retirement terms are within its cap, so a cap means what it says: an agent limited to blocks retirable within a day can't put the dialer under a week-long block. *Done:* the engine keeps a mapping's `add_block` cap and counts the stricter side of it only against blocks within it. Test: `mast-engine` `mappings` `a_capped_mapping_counts_only_against_blocks_within_its_cap`. The existing test `adding_a_member_is_instant` uses the capped agent against a one-day block and still holds.
- *On devices and in the browser* (done since): a device keeps a mapping from an app or agent when the sender's grant allows its direction (an add needs `add_block`, capped or not; a removal needs `add_allow`), and the engine is the only thing that turns it into enforcement. Where an add loosens rather than tightens, it is judged as an allow: an exception of a block on everything already was, and now so is the `allow` list of a `lock_out` action, which the node used to fill with mapped domains at once and hand to the guard; it now asks `Engine::lock_out_lets_through`, so a mapping that widens a lock-out waits out the block's terms (this was open to devices' own mappings too, not only capped ones). The guard's domains for a block on a label are each put to the engine for that block, so a capped add reaches only blocks within the cap. What people see (`Labeler::labels`) shows a capped add at once even where a longer block doesn't count it; that is display only, and a rule's explanation shows what counted. `docs/node.md`, "Mappings from apps and agents", has the table. Tests: `mast-view` `a_capped_client_may_add_to_a_label_and_needs_add_allow_to_remove`; `mast-engine` `adding_to_what_a_lock_out_lets_through_waits_like_an_allow`; `mast-node` `a_capped_agents_mapping_counts_against_blocks_within_its_cap` (decide, the guard's domains and the labels people see) and `a_mapping_widens_what_a_lock_out_lets_through_only_after_its_delay`; `mast-web` `the_web_apps_mapping_counts_only_against_blocks_within_its_cap`; `sdk/ts` against a real `mastd`; `mast-node-e2e` across two devices and a relay.
- *Devices on older builds* drop a capped client's mapping and record it as read and refused, which counts as held in the rules log (decision D), so nothing blocks; such a device just doesn't count the mapping, as before. A newer device counts it within the cap.
- *What an agent does instead of mapping beyond its cap:* propose the mapping (`core/proposal` with a `mapping`). A device's acceptance makes the mapping the device's own.

**G. Rules about someone else.** A rule whose subject is not its owner counts only once a device of the subject has accepted it, with an attestation naming the rule. Two people who choose this lose nothing, and one member of a larger account can't bind another unasked. Who may bind a child without the child's consent is not decided here. *Done*, as `docs/protocol.md` ("Accepting a rule about you") describes:
- The acceptance is a `core/attestation` `{kind: "accept", subject: <the rule's core/rule event id>}` in the `rules` stream. It counts only from a `device` client of the subject whose grant, at the acceptance's `received`, would let it add the rule itself. An unsent acceptance counts at once for a block (stricter) but for an allow only once the relay has stamped it. The acceptance is in the rules log (decision D), since withholding it loosens a block.
- An accepted rule counts from the later of its own `received` and the earliest acceptance's; its windows don't move. Until then it claims nothing, and `Engine::rules` lists it with `awaiting_acceptance`. Acceptance can't be withdrawn; only the owner retires, and an owner retiring a rule nobody accepted withdraws the request.
- Rules the relay received before the account's first version 2 grant need no acceptance (`Facts::consent_from`, from `GrantSet::first_v2`), so accounts made with version 1 keep the rules they had. Neither do the blocks that stand for a device's missing rules (decision D).
- The node accepts with `POST /rules/{id}/accept` (`mast rule accept`), refusing when this device's grant couldn't add the rule. `mast rules`, the dashboard's Rules and Proposals screens, the web app (which can't accept, being an app client) and `mast-ffi` (`RuleView.awaiting_acceptance`, `Device::accept_rule`) show who a waiting rule waits for.

Tests: `mast-engine` `consent` (a rule about someone else doesn't count before acceptance and does after, from the acceptance's `received`, for blocks and allows; acceptances from the owner's device, from an app or agent of the subject, from a device revoked before the relay received them, or naming another rule event count for nothing; a device accepts only what its grant would let it add; a daily limit accepted in the afternoon counts the morning's use; rules received before the first version 2 grant need none; only the owner retires; a waiting rule the owner retires shows as retired), the property tests (acceptances in generated histories, with the consent cut-off varied, holding both engines, `holds_until`, `next_change` and pruning equal), `spec_examples` (the partner example now accepts), `mast-node` `a_rule_about_this_person_counts_once_accepted_here`, `mast-cli`, `mast-ffi` `a_rule_of_your_own_needs_no_acceptance`, the dashboard e2e "a rule someone else made about you waits until you accept it", the web-app e2e `acceptance.spec.ts`, and `mast-node-e2e` (D makes a rule about A's person; A and B don't enforce it, D can't accept it, B accepts it and both enforce it).

*Left over:*
- A relay that withholds the account's first version 2 grant from a device pushes `consent_from` later, so rules about someone else received before the withheld grant's time would count unasked on that device. A device that never sees any version 2 grant needs no acceptance at all. Both need a relay that hides grants, which decision D's rules log doesn't catch.
- Rules about someone else that were made in an account made with version 2 before this change now wait for acceptance.
- Devices running an older version don't count the acceptance in the rules log, so they see the sender's log as missing events and block everything (decision D) until they are updated. That is the stricter side.
- Who may bind a child without the child's consent.

**H. What the relay learns from grants.** `name` moves out of the grant into the encrypted `core/directory` entry. The relay needs none of it, and device names don't belong beside "the relay can't read events". Kind, person id, stream ids and rule rights stay, because the relay checks grants with them. *Done, with B:* a version 2 grant with a `name` is malformed, and names are in each device's `core/directory` (`docs/protocol.md`, "Names"), from which `mast-view`'s roster takes the newest accepted name. The relay now also sees each person's public key, which identifies nothing outside the account. Tests: `mast-crypto` `a_version_2_grant_has_no_name`, relay "refuses version 1 grants and names in version 2" and "stores and lists grants without names", `mast-web` `usage_is_derived_from_each_devices_detail_stream` (names from a directory), `mast-node-e2e` (devices listed by the names their directories give). *Left over:* names in version 1 grants stay in the signed bytes the relay already holds for accounts made before.

**I. Rate limits and quotas.** *Done.* See [`docs/relay.md`](relay.md) for defaults, mechanism accuracy, retention design and rollout notes:
- **Done:** per-address edge rate limits via Cloudflare's Workers Rate Limiting binding (`ratelimits` in `relay/wrangler.jsonc`, since `workers.dev` has no zone) on `/v1/pairings/*` (120/60s), `POST /v1/accounts` (10/60s), and failed authentication (20/60s, counted only on missing credentials or `401` so authenticated traffic behind a shared IP is never counted or blocked); per-client append rate limit (1,000 events/60s) and exact per-client (64 MiB) and per-account (256 MiB) stored event byte quotas inside the `Account` Durable Object, refusing over-quota batches atomically with `507 quota_exceeded` while still permitting idempotent retries and non-growing slot replacements; `429` responses carry `Retry-After` (exposed via CORS), honoured by `mast-sync`, `mast-node` and `sdk/ts` without ever triggering revocation or dropping outbox events.
- **Done since:** relay-side deletion, as a device-signed prune watermark (`docs/protocol.md`, "Pruning"; `docs/relay.md`). The relay still deletes nothing on its own. A device that may issue asks for its own events in one stream below a signed `seq`; the relay deletes only those it stamped at least 90 days earlier, and that client's `replaced` rows as old, and lowers the quota counters. The node asks only for its own `detail` stream, below the oldest event it still stores. The relay can't tell `detail` from `rules`, so devices check the records the relay lists: one naming any other stream counts its client as missing rules for good (decision D), which blocks everything. Tests: relay `prune.test.ts` and the shared vector `prune.json`, `mast-crypto` `prune_records_need_a_device_that_may_issue_when_registered`, `mast-node` `retention` tests, and the pruning step of `mast-node-e2e`.

**J. Replay of request signatures within 5 minutes.** Accepted. Replaying an append or a registration changes nothing, and a replayed read or subscription returns ciphertext its holder can't open. The relay must not log URLs, because the WebSocket signature is in the query (`relay/wrangler.jsonc` enables `observability.redact_query_string` and disables `invocation_logs`, and unhandled error logging in `relay/src/http.ts` strips query strings).

**Order of the work left.** Findings 1, 4, 5 and 7 and decisions A, B, C, D, F, G and H are done, and so are I's rate limits and byte quotas (deletion by the relay remains).

## The web app

The web app ([web-app.md](web-app.md)) is a page served from any static host that joins the account as an `app` client and decrypts in the browser. It adds two parties to the threat model above.

| Party | What they have | What they can do |
|---|---|---|
| **Whoever holds the browser's key** (stolen from the browser, a copy of its profile, or by a script on its page) | The client's identity, the account's root public keys, the account secret, and the sealed cache of events already read on previous visits, until a device revokes the client or its grant expires (the cache is dropped once the browser hears of revocation, or on "Forget this browser") | Exactly the grant. Read every event it allows, from the oldest the relay keeps until revocation (plus the cached copy in a profile copied before revocation cleared it); after revocation, devices rotate the stream keys and it reads nothing new. Under the recommended grant, add blocks retirable within a day and start retirements, each of which waits out its rule's full delay in view of every device, where the person can cancel it. File proposals, which change nothing until the person accepts them on a device. It can't add allows, remove from categories, admit or remove clients, or loosen anything early. |
| **The host that serves the page** | The page's files | Serve a page that does anything the page can do: take the key and the account secret and use them as above. Subresource integrity doesn't stop this, because the host serves `index.html`. It gains nothing over accounts whose browsers never load its page, and nothing beyond each browser's grant. |

What limits them:

- **The grant.** The join screen suggests reading `summary,rules,state,detail`, adding blocks capped at a day, retiring, and a 30-day expiry. Allows and category changes stay on devices. A browser admitted with no flags can read nothing of the account and only file proposals; the app says so on every screen.
- **The key at rest.** The identity and account secret are stored in IndexedDB encrypted with AES-GCM under a non-extractable WebCrypto key (`SealedIndexedDbStorage`). Stored values alone are ciphertext, and no script can read the wrapping key's bytes. This does not protect against a script on the page, which can decrypt through the key, nor against a copy of the whole browser profile, which carries the key's bytes. Holding the identity in non-extractable WebCrypto Ed25519 and X25519 keys, or an optional passphrase, would do better. Neither is built.
- **The page's own origin.** A strict CSP with no inline script, `connect-src` limited to the relays the build names, Trusted Types required and `frame-ancestors 'none'`. Subresource integrity on the script, stylesheet and WebAssembly. No third-party requests, no analytics, no service worker. Keys, the pairing code and decrypted events are never logged or sent anywhere but as the protocol requires.
- **Checking the host.** The build is reproducible (`scripts/web-build-app.sh` writes the hash of every file to `build.txt`), and the page shows its build hash. Self-hosting is a static copy.
- **Revocation.** `mast device revoke <client>` on a device, with the client id shown on the browser's "This browser" screen. The relay refuses the browser at once and its open subscription is closed; the page then says it was removed. "Forget this browser" deletes the key locally and tells the person to revoke it too.

A retirement started in the browser takes the rule's full delay, counted from the relay's stamp, like one from a device (`web/e2e-app/app.spec.ts`, "a retirement started in the browser waits out the rule's delay", against a real `mastd`; `mast-web` `a_retirement_from_the_web_waits_out_the_rules_delay`). A block beyond the browser's cap is refused by the SDK before sending and dropped by devices if sent anyway (`mast-web` `a_block_beyond_the_web_apps_cap_is_dropped`).

## Examined and found sound

- **Event encryption.** HPKE base mode with X25519, HKDF-SHA256 and ChaCha20-Poly1305, a fresh ephemeral key per event, and associated data that binds id, stream, sender, epoch and slot. The relay stores only ciphertext, and no code path sends or logs a body, the account secret or a private key.
- **Signatures.** Ed25519 with strict verification. Every signed thing has its own context string, so a grant can't be passed off as a revocation, a stream key record, a request or an event. Client ids are derived from the signing key and checked wherever a key is introduced.
- **Encodings.** Base64url and base32 are decoded strictly, so one value has one form. Signed payloads are verified over the bytes that were sent, never over re-serialized JSON.
- **Keys and randomness.** Secrets come from the operating system's generator and are zeroized on drop. The store file is created with mode 0600.
- **Stream keys.** A device seals only to a key whose signed record verifies against a device grant with `issue` valid when it was registered. A wrapped key is not authenticated, so the node keeps an unwrapped key only if its public half is the `enc_key` of the verified record for that stream epoch (`mast-node`: `a_wrapped_key_must_be_the_one_its_record_announces`). Before that check a wrong key could not make a device seal to an attacker's key, but kept, it stopped the device from ever reading that epoch (it didn't ask again) and was wrapped on to every client the device admitted; a device that couldn't read `state` would undercount shared limits.
- **Pairing.** The code is 80 bits and is never sent; the mailbox id is a hash of it. A box reveals nothing without the code. The response carries the account secret, which only derives stream ids and decrypts nothing.
- **Request authentication.** Method, path with query, time and body hash are all signed, the time window is 5 minutes both ways, and the grant is looked up afresh on every request. Bodies are bounded before they are read. A client of one account can't act on another.
- **Revoked and expired clients.** Refused over HTTP at once. Open sockets are closed when the revocation is registered and checked again on every broadcast and ping.
- **The relay otherwise.** SQL is parameterized throughout. CORS allows any origin but no cookie or ambient credential exists to ride on. The signup token is compared in constant time. Slot replacement is scoped to one stream and sender, and a replaced id can't be brought back.
- **Leaving standalone mode.** A device refuses to join an account while it has blocks that are not retired, so joining can't be used to drop them.
- **Rules with an `events` source.** A rule's `events` source that names no sender used to count matching events from any client of the account, so one person's app could open another person's exit. Both engines now count it only from clients of the rule's owner or subject (`mast-engine` `security` `another_persons_app_cannot_open_an_unnamed_exit`). The person's own apps can still satisfy it, which is what the source is for.
- **Event signatures and accounts.** An event's signature doesn't name the account, only the stream id. Stream ids are derived from the account secret or random, so an event can't be moved between accounts.

# Second review (2026-12-07)

A review of what landed after the first one, made on 2026-12-07 at commit `b82fdf1`, against the same threat model. It covers grant version 2 and person keys, rules about someone else (decision G), the ways through a block in `mast-ffi`, mappings from capped clients and in proposals, relay pruning, rate limits and quotas, time on a standalone device, shared limits, cancelling a pairing, the web app, the local API's new endpoints, and sound as a reason idle time counts. The first review's nine findings were checked again.

None of the findings below has a small fix that leaves the protocol, a grant rule or a recorded decision alone, so none is fixed here. Each has a test that fails today, committed `#[ignore]`d (or `it.skip` in the relay) with its reason, so whoever makes the fix removes the marker and has the check.

## Findings

### 1. An earned way through opens without anything being earned (medium, shown, open)

A rule made in the Android app can have a way through earned by time in other apps (`ExitHow::Earn` in `crates/mast-ffi/src/draft.rs`). The rule model can only count use of a rule's own target, so the earning is checked by `Device::ask_exit`, which looks at this device's use and then records a `core/attestation` of kind `earned` naming the rule. The rule itself only counts that attestation: one received in the last minute opens the block for the rule's time, at most once a day.

**What the person does.** On any device of theirs with the local API (Linux or Windows, or a dashboard), read the rule's id and its claim (`mast rules --json`; the claim's `detail` is the rule's own `matching.detail`), then `mast attest earned --subject r_… --detail '…'`, or `POST /attestations` with the same body. The node records it in `state` with no check.

**What they gain.** The block opens on every device for its full time, once a day, with nothing earned. A person whose only device is an Android phone can't do this without root: the app exposes no attestation call.

**Shown by** `mast-node` `an_earned_way_through_cannot_be_claimed_without_earning_it` (ignored).

**Fix: needs a decision.** Three ways, from strongest:
- Make earning something the rule states and the engine counts: a condition over the claiming device's own use of another target in the window. Every device can check it against that device's `detail` stream, or the claimer's contribution. This is a model change (`docs/protocol.md`, `mast-model`, both engines).
- Keep the claim, but stop the general endpoint writing the kinds `pass`, `scan` and `earned`, so only the paths that check them do. This closes the API and the CLI but not someone who signs an event with the device's key from `node.db`, which a Linux user can read.
- Say plainly that earned time is on the honour of whoever holds a device, as a tag is (design question C).

### 2. Any app or agent of the person can use a way through (medium, shown, open)

Every way through the app builds (a pass, a pass after a wait, earned time) counts `core/attestation` events through an `events` source that names no sender, and an unnamed `events` source counts events from any client of the rule's owner or subject, in any stream (`crates/mast-engine/src/eval.rs`, `events_value`). Only a tag's scans name the device.

**What an app or agent does.** Any client of the person, including one with no rule rights at all, appends `core/attestation {kind: "pass", subject: r_…}` (or an `earned` claim with the rule's `detail`) to its own `ext` stream.

**What it gains.** It opens the block, within the rule's cap, with no wait and nothing earned. That is a limited client loosening a rule, which the threat model rules out ("Loosen anything"), and which `docs/web-app.md` says the web app can't do. Under the recommended browser grant, a stolen browser key or a page from a dishonest host can do it. The other way round, it can also spend the person's passes for the day or keep a waiting ask from ever opening, by asking again during the wait; that only makes things stricter.

**Shown by** `mast-engine` `security` `an_app_cannot_open_a_way_through` (ignored): an app with no rule rights opens an earned way through from its own stream.

**Fix: needs a decision.** Count `core/attestation` events in an `events` source only from `device` clients in the `state` stream, as approvals are counted since finding 7 of the first review. That changes the engine's rule for `events` sources ("any client counts, including an app writing in its own `ext` stream"), in both engines and `docs/engine.md`, and needs no change to `mast-ffi`'s rules. Sources over `app.*` events keep counting apps, which is what they are for.

### 3. A few limited clients can fill an account's storage for good (medium, shown, open)

The relay counts every client's stored events against the account's 256 MiB, and an app or agent against its own 64 MiB. Only a device that may issue can prune, only its own events, and only those 90 days old (`relay/src/account.ts`, `registerPrune`). Revoking a client deletes nothing.

**What an attacker does.** With four app or agent grants (the bound person can admit as many as they like; a compromised integration or a stolen browser key is one each), append junk to their `ext` streams until the account is full. On an account whose devices already hold their 90 days, two may be enough.

**What they gain.** From then on the relay refuses, with `507` and atomically per batch, every append that adds bytes. The node sends its outbox in batches of up to 256 events in order, so a batch with any new event fails whole, heartbeats and contributions included. Nothing new reaches the other devices: not a new block, not a retirement's cancellation, not an acceptance or a mapping. Each device keeps enforcing what it holds, so this is mostly a denial of service, but it is one no device can end: revoking the clients frees nothing, and only the relay's operator can. In particular, a cancellation made on one device doesn't reach the others, which then let the retirement take effect.

**Shown by** relay `prune.test.ts` "frees the account once the app that filled it is revoked" (`it.skip`).

**Fix: needs a decision.** Let a device that may issue prune a revoked app or agent's events, or have the relay drop them when it registers the revocation, and give apps and agents a much smaller quota than devices (say 4 MiB). Both are protocol changes; an app's events can matter to rules with an `events` source, so dropping them needs the same care as pruning.

### 4. A relay can make an upgraded account's version 1 grants invalid (medium-low, shown, open)

A version 1 grant is valid only if it was registered before the account's first version 2 grant (`GrantSet::first_v2`, the earliest `registered_at` of any version 2 grant that parses). The relay sets `registered_at`.

**What a relay does** (including one the bound person runs). When an account made before grant version 2 registers its first version 2 grant, list it with a `registered_at` earlier than the version 1 grants of the devices it wants to drop.

**What it gains.** Every device takes the earlier time as the cut-off, finds those version 1 grants invalid, and drops what their clients sent: blocks, retirements' cancellations and all. That is a relay loosening rules a device already held, which the first review's finding 5 was meant to stop. Accounts made with version 2 are not affected.

**Shown by** `mast-crypto` `grants` `a_relay_cannot_cut_off_version_1_grants_by_backdating_a_version_2_grant` (ignored).

**Fix: needs a decision,** since it changes the grant rules. An honest relay registers every version 1 grant before any version 2 grant, so a version 2 grant listed as registered before a version 1 grant can only come from a relay that lies. Proposed: such a grant doesn't move the cut-off (or isn't taken in at all), in `GrantSet`, the relay's `grantChainValid` and the SDK, with a vector in `testdata/vectors/grants.json`.

## Design questions for the owner

**A. One device can block every person in the account for good.** A device that sends a heartbeat counting more `rules` events than it sent, or a prune record naming any stream but its own `detail` stream, puts its client in `Facts::rules_missing` on every device. Each then enforces a block on everything, owned by that device's person and covering whoever holds the device, that no allow lifts and nobody can retire (`mast-engine` `security` `missing_rules_from_a_device_block_everything_until_caught_up` shows the partner's phone binding this device). Revoking the device doesn't lift it: its last heartbeat stays the latest, and a misused prune is kept "for good". So any person's device, or its thief before revocation, can bind every other person in the account with no acceptance and no way out. Decision D chose this as the price of catching a relay that withholds rules, and pruning's design calls the prune case "the same as" the heartbeat one; neither says it binds other people forever. Options: let a root, or every person, accept the loss for a revoked device; or cover only the sender's own person when the missing events can only have been the sender's own rules (they can't be today, since a mapping from any person applies to every rule).

**B. Muted video while idle isn't counted.** Idle time counts only while what is in front plays sound (`docs/engine.md`, "Usage from observation"). A video muted in the page, or a muted autoplay player, makes no sound: the browser reports the tab as not audible and opens no stream, so neither the extension nor the platform sees it. Watching muted with captions, without touching anything, stops counting once the platform reports idle. The extension could report a playing `<video>` or an active media session as audible; that is a choice about what counts as use, so it is left here.

**C. A tag is only as good as its secrecy.** A tag's way through counts a `scan` attestation naming the tag's id from the device that made the rule. The id is the NFC tag's identifier, which the rule itself carries (`mast rules --json` shows it), and writable "magic" tags can be given any identifier. A tag is a speed bump, not a lock; the app could say so when one is chosen.

**D. Earned time** (finding 1): whether the earning should be checked by the rule, or is an honour system.

**E. Who binds a child**, still open from decision G.

## Checked and found sound

- **The first review's nine findings** are still fixed after the merges: every test the first review names exists, none is ignored, and all pass in `rcargo test --workspace` at this commit (finding 1's clock tests, the store's slot refusal, revocation from registration, rules judged by the grant at `received`, the stamp checks in `mast-sync` and the store, the issue and person rules, approvals only from a device in `state`, the relay's backlog cap, and envelope field checks). The browser refuses slotted rules too, in the SDK (`mayHaveSlot`).
- **Grant version 2.** A root can't make a client for another person without that person's signature, which binds the whole payload; the person key is used once and erased. A root can't re-issue an existing person's device with other rights, since that needs a new person signature. `admit_person` refuses anything but a full device grant with `issue`, no expiry and a person key, and the root's own person. A person key kept by its own person (a modified client) gives them nothing they couldn't already do for themselves. Grants are only ever added to a device's roster, sorted by `registered_at`, so a relay that stops listing a grant takes nothing back.
- **Acceptance (decision G).** It counts only from a `device` of the subject, in the `rules` stream, judged by its grant at `received`, and names the `core/rule` event, so a later event reusing the rule id needs its own. It is in the rules log. The leftovers G lists (a relay withholding the first version 2 grant) still stand; finding 4 is the opposite direction.
- **Ways through, apart from findings 1 and 2.** Uses are placed by the relay's `received`, so changing the device's clock neither backdates a use nor moves it out of the cap's day, and every device sees the same uses, so a cap holds across devices. An unsent use counts as now on the device that made it but doesn't lift anything until its receipt is received. A use can't be replayed: an event id is used once, and an exit re-arms only after the device sees its condition false. A pass recorded while the rule isn't in force is spent without opening anything (stricter). `draft_from_rule` reads back only exits that rebuild exactly, so a rule from another build isn't shown as something looser; the engine evaluates the rule, not the draft.
- **Mappings.** Capped clients' adds count only against blocks within the cap, loosening mappings and a lock-out's `allow` list go through `Engine::lock_out_lets_through`, and an accepted proposed mapping is the accepting device's own, waiting out each block's terms as an allow would (decision F's tests).
- **Pruning.** Only a device that may issue, only its own events, only those the relay stamped 90 days before registration, with `issued_at` within 5 minutes; replaying a record deletes nothing. A record naming another stream is caught by every device, and the relay keeping only the newest record per client and stream doesn't hide it, since every record naming that stream is misuse. Deleting the client's own old `replaced` rows lets only that client send an old replaced event again, which it could sign anew anyway.
- **Rate limits.** Per client and per address, never per account, so one client can't stop another sending by rate alone; `429` never revokes or drops the outbox.
- **Time.** The first measurement on a device with no account is taken whole only when it has no unretired block (`State::has_unretired_blocks`), which includes blocks on a schedule that isn't in force and blocks being retired, so a person can't jump past a retirement by pointing it at a relay of their own between bedtimes. Same-boot crediting uses only the boot clock and the kernel's boot id. On Linux an unprivileged user can offset `CLOCK_BOOTTIME` for a process in a time namespace (`unshare -Ur --time --boottime …`) and so make a restart within the same boot count time that didn't pass; that gives nothing beyond what editing the user's own `node.db` already gives on Linux, which the threat model leaves to the guard, but it would matter if the store were ever protected from the user. A time relay the person chooses gains them only the uncounted time, as decision A says.
- **Shared limits.** Contributions count only from devices of the subject in `state`, for the current window; a replaced unsent contribution is only this device's own report, and the engine counts this device from its own usage, not its contributions.
- **Cancelling a pairing.** A device answering reads the side first and revokes the grant it registered if the side was written meanwhile, with a key rotation as for any revocation; the waiting device joins only under the setup lock.
- **The web app.** Keys and the event cache are sealed under a non-extractable key; the CSP allows scripts only from the page's origin, connections only to its relays, no framing and Trusted Types; nothing is logged. What a dishonest host can do is what the grant allows, as documented, plus finding 2.
- **The local API.** Loopback checks `Host`, `Origin`, `Sec-Fetch-Site` and a bearer token compared in constant time, never takes a token in the query, and sends no CORS headers; the token file is mode 600 in a mode 700 directory and replaced if readable by others. Every endpoint that loosens (`/rules/{id}/retire`, allows through `/rules`, removal mappings) goes through the engine's terms; `/rules/{id}/accept` only tightens; `/clock/relay` gains only what a relay of the person's own already can; `/pairing/cancel` changes nothing about the device. The exception is `/attestations`, finding 1.
- **Sound.** A paused stream doesn't count, a muted running one does, a stream that isn't the window in front's is ignored, and the hold counts at most 30 seconds after sound stops, so sound can't be used to make time count less than presence would, apart from question B.
- **Secrets in the repository.** None found: the only token-like strings are test values (`justfile`'s local e2e token, the dashboard e2e's demo token).
