# Rule engine

`crates/mast-engine` evaluates rules. It is pure: decoded events and the current time go in; decisions come out. It has no I/O, clock, randomness or threads, and builds for native targets and `wasm32-unknown-unknown`. Every device runs the same code over the same events and reaches the same answer.

This file records how the engine reads the parts of `docs/spec.md` (sections 3 and 4) that leave room for choice. Where the spec is silent, the engine takes the stricter reading.

## Using it

The node owns one `Engine` and:

1. calls `Engine::apply` with every verified, decrypted event, in any order and as often as it likes. That includes events this device made and hasn't sent (`received: None`); when the relay accepts one, the node applies the stamped copy, which replaces the unsent one;
2. calls `Engine::evaluate(&facts, &now)` after new events arrive and at `next_change`. It returns the blocks in force, this device's contributions to publish, the rules whose exit this device must record, and the next time an answer could change without a new event;
3. calls `Engine::decide(&facts, &now, &activity)` when the platform asks about one app, site or section.
4. calls `Engine::rules(&facts, &now)` to list every rule with its state (in force, lifted, retiring, retired, and which blocks an allow wins against), for the local API. It changes nothing.

`Facts` is what the engine can't learn from events: each client's kind, person and rule capabilities (from its verified grant), each stream's class and owner, and which client is this device. `Now` is the relay-clock time, the device's IANA zone, and when this device last heard from the relay.

`Engine::snapshot` returns the whole state as JSON (every event plus the exit memory described below). `Engine::restore` rebuilds an engine that gives identical answers. Facts aren't part of the snapshot.

`day_start` and `week_start` give the start of a rule's current day or week. `templates` builds the end-user templates (daily limit, bedtime, focus session, break the loop, earn it, lock now) as ordinary rules.

## Design

- **Everything is derived from the set of events at evaluation time.** The engine keeps events in a map keyed by event id and rebuilds an index of the ones that count on each evaluation. Order of arrival and duplicates can't matter. There is no cache yet.
- **The one piece of memory** is, per rule, when this device last saw its granted exit condition false (see "Exits"). It is in the snapshot.
- **`next_change`** comes from recording, at every comparison against the clock, the instant at which that comparison would flip. The earliest such instant after now is returned. It can be earlier than a real change (waking early is harmless) and, for a rolling window of usage seconds, slightly later than the exact threshold crossing (the engine wakes at the next interval boundary).

## Which events count

- **Senders.** An event whose sender isn't in `Facts` is ignored. An event without a `received` time is ignored unless this device sent it.
- **Rules** count only from the `rules` stream, if `Rule::validate` passes, `owner` is the sender's person, and the sender's grant allows it: `add_block` for a block, with `retire.delay_ms <= max_retire_ms` and no `not_before` or `approver` when the cap is set; `add_allow` for an allow.
- **Duplicate rule ids.** If two events carry the same rule id, the first by `received` (then event id) wins and the other is ignored.
- **Retirements, cancellations and mappings** count only from the `rules` stream. Nothing in an `ext` stream can change a rule.
- **Usage, sessions, context and receipts** count only from a `detail` stream whose owner is the sending device.
- **Heartbeats and contributions** count only from the `state` stream and from devices.
- **Approvals** are `core/attestation` events of kind `approval` from any stream, attributed to the sender's person.

## Timing

- **A rule starts at its `received` time.** A block this device made and hasn't sent applies at once: it is treated as received now, at every evaluation, until the stamped copy arrives. An allow this device made counts only once it has a `received` time.
- **Tightening events this device hasn't sent** (blocks, cancellations, mapping changes that make things stricter) are treated as received now. **Loosening ones** (allows, retirements, mapping changes that make things looser, exit receipts) count only once received.
- **Retirement.** A `core/retire` counts if its sender's person owns the rule and its grant has `retire`. A block stops applying at the later of `retire.received + delay_ms`, `not_before`, and, if the rule names an approver, the earliest `approval` naming the retire event's id from a client of that person. Of several retirements, the earliest effective one wins. Retiring an allow is instant.
- **Cancellation.** A `core/cancel` from a client of the rule's owner removes a retirement if it was received before the retirement took effect. An unsent cancel counts while now is before that time; if it is still unsent when the time comes, the retirement takes effect (it would arrive too late).
- **Allow against block.** For an activity both match, an allow in force wins against a block if the allow's `received` is no later than the block's, or now is at or past the later of `allow.received + block.retire.delay_ms` and `block.retire.not_before`, and, if the block names an approver, an approval naming the allow's rule id exists (the allow wins no earlier than that approval's `received`). Each block is judged separately.
- **An unreadable retirement term** (see "Failing closed") means the block can't be retired, and no allow or mapping removal ever wins against it, except an allow older than the block.

## Mappings

- A `core/mapping` adds or removes an app, domain or service under a category or service label.
- **Which operation is stricter depends on where the matcher sits.** In a block's `any` target, adding a member is stricter and removing one is looser. In an allow's target, and inside any `all_except` list, it is the other way round: growing an exception or an allow frees things. This stops an agent with only `add_block` from freeing an app by adding it to the exception of an "everything except phone" lock.
- **A stricter change** needs `add_block` and counts at once. **A looser change** needs `add_allow` and counts against each block like an allow: at once if received no later than the block, otherwise after that block's retirement terms.
- **Resolution.** For each member that identifies the activity (its app, its domain, or a service it is in), the latest counting mapping for the label decides, ordered by `received`. The activity is under the label if any of those latest mappings is an add, or if the activity's own label names it and none of those latest mappings is a removal. Services are resolved first (from the app and domain), then categories (from the app, the domain and the resolved services). There is one level of indirection: a service's category comes from a mapping or from the activity's own label, not from labels other devices reported.
- **Aggregates** resolve mappings as a block's target does, against the rule's own retirement terms.

## Aggregates

- `target_seconds` adds the part of each matching `core/usage` interval that falls inside the window. An interval is placed by its body `time` (the sending device's clock) and runs for `seconds`.
- `target_opens` counts matching `core/session` events of kind `open`; `target_items` sums `items` of matching usage. Both are placed by body `time`.
- **`scope: shared`** with a `day`, `week` or `hour` window: this device's own value plus, for each other device of the rule's subject, its latest `core/contribution` for the rule and aggregate index, counted only if its `window_start` equals the current window's start. Non-finite contributions are ignored and negative ones count as zero.
- **`scope: local`**, `session` and `rolling_ms` windows use only this device's events and publish no contribution.
- **`events` sources** count or sum matching events from any stream and any known sender, restricted to `from` when set. They are placed by the relay's `received` time (now for this device's unsent events), not the sender's clock, so an app can't backdate them. Every device sees the same events, so they are never summed through contributions, whatever their scope. A `field` that isn't a finite number counts as zero.
- **Contributions to publish**: one per shared target aggregate of each live rule that covers this device's person, numbered depth-first through `when` and then `unless`, with this device's own value only.
- **Windows.** `day` runs from the reset (`day_resets`) on one local date to the reset on the next. `week` starts at the reset on Monday. `hour` is the local clock hour (so it follows half-hour zones). `session` starts at this device's latest `core/session` of kind `unlock`; with none known it reaches back to the start of all known events. `rolling_ms` is `[now - ms, now]`.

## Silence

- A device of the rule's subject (other than this one) is silent when its latest heartbeat was received more than `on_silence.after_ms` ago, or it has never sent one. Its silence began at that heartbeat (or, if it never sent one, at the start of the window).
- **Nobody is silent unless this device itself heard from the relay within `after_ms`.** A relay outage therefore never makes things stricter.
- `count_as_usage` adds each silent device's silent time inside the window to shared `target_seconds` aggregates. `next_change` includes when that growing value will cross the threshold.
- `enforce` makes the rule's `when` true while any device is silent.
- A device that has never sent a heartbeat is silent from the start of the window. A newly paired device therefore counts until its first heartbeat arrives; this is the stricter reading.

## Exits

- **Without `grants_ms`**, a rule is lifted exactly while its `unless` condition holds.
- **With `grants_ms`**, the lift is an event. When `evaluate` finds the condition true while the rule is otherwise in force and not lifted, and the exit is armed, it lists the rule in `exits_used`. The node publishes a `core/receipt` of kind `exit_used` in this device's `detail` stream and applies it at once. The rule is lifted from the receipt's `received` time for `grants_ms`. Receipts from any device of the rule's subject count.
- **Armed** means no receipt for the rule is waiting to be sent, and either no receipt exists or this device has seen the condition false at an evaluation after the latest receipt's `received` time. A condition that simply stays true (focus time earned today) therefore lifts the rule once, not repeatedly. The first lift needs no prior false: earning focus in the morning still opens the exit when the limit is hit in the evening.
- An unsent receipt doesn't lift the rule. An offline device can't use a granted exit until it reconnects.
- An exit lifts only its own rule.

## Context

A `context` condition holds while the latest `core/context` for the key from this device (by body `time`) has the given value.

## Failing closed

- **A rule whose `min_version` is above `MODEL_VERSION`** is read leniently: its id, owner and subject must parse. It becomes a block of its target, always in force, with the single action `block` and no exit. A target that can't be read is everything. Retirement terms that can't be read make it unretirable on this device; a capped client can't add such a rule. Grant and owner checks still apply.
- **An unreadable allow** (newer `min_version`) is ignored, since applying it could only loosen things.
- **A rule whose zone can't be resolved** (a fixed zone this build doesn't know, or `device` while the device's zone is unknown) is treated like an unreadable block. An allow with an unresolvable zone is ignored.
- **A rule that fails `Rule::validate` or doesn't parse** at a supported version is ignored. It was never a valid rule.
- If this device is missing from `Facts`, every rule is treated as covering it.

## Time

Days, weeks and schedules use the rule's zone, or the device's when the rule says `device`, from the IANA database bundled into `chrono-tz`. A local time skipped by a daylight-saving change resolves to the moment the clocks jump past it; a repeated one resolves to its first occurrence. A schedule window whose end isn't after its start crosses midnight and belongs to the day it starts on, so `days` filters on the start date. A day can be 23 or 25 hours long.

## Decisions

- `Evaluation::blocks` lists blocks in force regardless of allows, because allows work per activity. A platform applying a device-wide action (lock out, slow network, held notifications, grayscale) should still ask `decide` about each activity it is about to restrict; a lock-out's own allowlist travels with the action for the platform to honour.
- `Decision` lists every restricting block, ordered by rule id. The engine doesn't choose an action: the platform uses the first action of each restriction it can enforce.

## Not yet done

- **No pruning.** The engine keeps every event it is given, and snapshots grow with history. Superseded heartbeats and contributions, and usage older than every rule's longest window, could be dropped. Until then the node should feed it a bounded history.
- **No caching.** Each `evaluate` and `decide` rebuilds the index from every event.
- **Sessions carry less identity than usage.** A `core/session` has no domain or section, so an `opens` aggregate on a domain or section target never counts anything.
