# Rule engine

`crates/killjoy-engine` evaluates rules. It is pure: decoded events and the current time go in; decisions come out. It has no I/O, clock, randomness or threads, and builds for native targets and `wasm32-unknown-unknown`. Every device runs the same code over the same events and reaches the same answer.

This file records how the engine reads the parts of `docs/spec.md` (sections 3 and 4) that leave room for choice. Where the spec is silent, the engine takes the stricter reading.

## Using it

The node owns one `Engine` and:

1. calls `Engine::apply` with every verified, decrypted event, in any order and as often as it likes. That includes events this device made and hasn't sent (`received: None`); when the relay accepts one, the node applies the stamped copy, which replaces the unsent one. An unsent event replaced through its slot before it went out never gets a stamped copy, so the node takes it out with `Engine::remove`;
2. calls `Engine::evaluate(&facts, &now)` after new events arrive and at `next_change`. It returns the blocks in force, this device's contributions to publish, the rules whose exit this device must record, and the next time an answer could change without a new event;
3. calls `Engine::decide(&facts, &now, &activity)` when the platform asks about one app, site or section.
4. calls `Engine::rules(&facts, &now)` to list every rule with its state (in force, lifted, retiring, retired, and which blocks an allow wins against), and the rules waiting for their subject's acceptance, for the local API. It changes nothing.
5. calls `Engine::prune(&facts, &now, &Retention::default())` now and then (once a day is plenty) to drop the events that can no longer change an answer. See "Retention".

`Facts` is what the engine can't learn from events: each client's kind and person, the rule capabilities of each grant it has held with the time each took effect (`ClientFacts::rules`, a list of `RulesFrom`), each stream's class and owner, which client is this device, and from when a rule about someone else needs its subject's acceptance (`Facts::consent_from`). `Now` is the relay-clock time, the device's IANA zone, and when this device last heard from the relay.

`Engine::snapshot` returns the whole state as JSON (every event held plus the exit memory described below). `Engine::restore` rebuilds an engine that gives identical answers. Facts aren't part of the snapshot, and neither is anything the engine caches. The format is unchanged since the first engine, so older snapshots restore.

`day_start` and `week_start` give the start of a rule's current day or week. `templates` builds the end-user templates (daily limit, bedtime, focus session, break the loop, earn it, lock now) as ordinary rules.

## Design

- **Answers depend only on the set of events held, the facts and the time.** Order of arrival and duplicates can't matter. Everything else the engine keeps is a cache of something those three determine, and is rebuilt when it is missing.
- **The one piece of memory** is, per rule, when this device last saw its granted exit condition false (see "Exits"). It is in the snapshot.
- **`next_change`** comes from recording, at every comparison against the clock, the instant at which that comparison would flip. The earliest such instant after now is returned. The promise is that, with no new event, no change of facts and no change in `last_heard`, every answer of `evaluate` and `decide` stays the same until then. It can be earlier than a real change (waking early is harmless) but never later. For a rolling window of usage seconds it is the exact instant the sum crosses the threshold.
- **`holds_until`** on each `ActiveBlock` is the earliest relay-clock time that block could stop being in force with no new events, or `None` if it could end at any moment. Platforms with a standing enforcer (such as `killjoy-guard` on Linux) turn `holds_until - now` into a non-shortenable lease duration, so erring early is safe while erring late would lock the person out past their own terms. It takes the earliest of: when `when` can turn false (end of the current `between` range, schedule window, or `hour`/`day`/`week` aggregate window already over its threshold without silence help), when the block can retire (earliest counted retirement effective time, or `max(now + retire.delay_ms, not_before)` when none is pending; approvers do not push it later), and when a pending allow, loosening mapping, or duplicate rule id can take effect. Rules with `unless`, rolling/session/context/under conditions, `on_silence`-driven enforcement, catch-up blocks (`rules_missing`), or unreadable/unretirable blocks with no finite `when` end return `None`.
- **Two engines.** `killjoy_engine::reference` (behind the `reference` feature, which the crate's own tests and benchmark turn on) is the first engine: it rebuilds everything from the events on every call. It is slow and obviously derived from the rules in this file. The engine proper must agree with it exactly; `tests/properties.rs` checks that over generated histories, along with the `next_change` promise, the `holds_until` invariant (never later than the time the block actually leaves `evaluate().blocks` or stops restricting in `decide()` with no new events), independence from arrival order, and that pruning changes nothing. A behaviour change is made in both, and `tests/regressions.rs` names every disagreement and bug those tests have found. Set `KILLJOY_PROPTEST_CASES` for a longer run (the default is 96 histories per property).

## What is indexed and cached

A call costs what the rules and the events inside their windows cost, not the whole history.

- **The index** is built once and updated by each `apply`: the rule, retirement, cancellation, approval and mapping events that pass the checks in "Which events count"; the latest heartbeat per device; contributions by rule, aggregate and device; this device's usage ordered by start, its opens (what each opened and from what) and unlocks ordered by time; the latest context per key; exit receipts per rule; and, for event types some rule's `events` source names, those events ordered by `received`. Mappings have lookup tables by label and by member, so resolving an activity touches only the mappings that could name it. Replacing an unsent event with its stamped copy removes the old entry and adds the new one. A change of facts rebuilds the index.
- **Each rule keeps its state** (in force, lifted, retired, what it contributes, and its time-invariant `when_bound` for `holds_until`) together with the time until which that state holds. Dynamic parts of `holds_until` (such as `now + retire.delay_ms`, pending retirements, allows and loosening mappings) are combined at evaluation time so cached frames never carry a stale hold deadline. The state is worked out again only when that time comes, when an event the rule depends on arrives (usage, opens and unlocks for a rule with a target aggregate or a session window; context; heartbeats for a rule with a silence policy; its own contributions and exit receipts; the event types it names), when any rule, retirement, cancellation, approval or mapping arrives, or when `last_heard` moves across the rule's silence threshold. A state that depends on an unsent event is good only for the instant it was computed at.
- **Aggregates are kept as running sums** per rule and window. A new usage event or open is added to the sums it falls in; a sum is started again only when its window moves on. Rolling windows find their events by time range.
- **Whether an activity matches a rule's target** is remembered per rule and activity, with the time until which the answer holds (a loosening mapping can mature).
- **Schedule and calendar windows** are remembered until their next boundary.
- `decide` and `rules` take `&self` and still fill these caches, behind a lock. Cloning an engine or restoring a snapshot starts with empty caches; the first call afterwards builds the index from the events held.

## Which events count

- **Senders.** An event whose sender isn't in `Facts` is ignored. An event without a `received` time is ignored unless this device sent it.
- **Rule rights are those of the grant in force when the relay received the event** (`ClientFacts::rules_at`), and those of the latest grant for this device's unsent events. A grant registered later can't take back what a client added, nor make something count that it had no right to send (`docs/security.md`, finding 4). Kind and person are the same in every grant of one client; the node refuses a grant that changes them.
- **Rules** count only from the `rules` stream, if `Rule::validate` passes, `owner` is the sender's person, and the sender's grant allows it: `add_block` for a block, with `retire.delay_ms <= max_retire_ms` and no `not_before` or `approver` when the cap is set; `add_allow` for an allow.
- **Duplicate rule ids.** If two events carry the same rule id, the first by `received` (then event id) wins and the other is ignored.
- **Retirements, cancellations and mappings** count only from the `rules` stream. Nothing in an `ext` stream can change a rule.
- **Usage, foreground and presence intervals, sessions, context and receipts** count only from a `detail` stream whose owner is the sending device. Foreground and presence intervals are read only from this device: other devices count through contributions.
- **Heartbeats and contributions** count only from the `state` stream and from devices.
- **A rule whose subject isn't its owner** counts only once a device of the subject has accepted it (`docs/protocol.md`, "Accepting a rule about you"; `docs/security.md`, decision G), unless the relay received it before `Facts::consent_from`. An acceptance is a `core/attestation` of kind `accept` in the `rules` stream naming the `core/rule` event's id, from a `device` of the subject whose rule rights at the acceptance's `received` (`rules_at`) would let it add that rule: `add_block` within its cap for a block, `add_allow` for an allow. An allow's acceptance counts only once stamped; a block's counts unsent, as tightening changes do. Until then the rule doesn't count anywhere: it claims no rule id, applies nowhere and is listed by `rules` as waiting (`RuleState::awaiting_acceptance`). Rules standing for what a device is missing (decision D) need no acceptance.
- **Approvals** are `core/attestation` events of kind `approval`, counted only from devices and only in the `state` stream, and attributed to the sender's person. An app or agent can't give an approval, even one belonging to the approver (`docs/security.md`, finding 7).
- **Attestations in an `events` source** (the uses of a way through: kinds `pass`, `scan`, `earned`) count only from a `device` of the rule's subject, in the `rules` or `state` stream (`Facts::is_own_act`; `docs/security.md`, second review, finding 2). See "Aggregates".

## Timing

- **An accepted rule** counts as received at the later of its own `received` and its earliest counting acceptance's (now, for an acceptance this device hasn't sent). Everything below that reads a rule's `received` reads this time, including which event wins a contested rule id, and `RuleState::received` reports it. Windows don't depend on it, so a daily limit accepted in the afternoon counts the morning's usage.
- **A block applies from the moment this device holds it**, whatever its `received` time. The stamp only orders it against loosening changes, so a relay that stamps a block ahead can't put it off (`docs/security.md`, finding 5). A block this device made and hasn't sent is treated as received now, at every evaluation, until the stamped copy arrives. **An allow starts at its `received` time**, and one this device made counts only once it has one.
- **Tightening events this device hasn't sent** (blocks, cancellations, mapping changes that make things stricter) are treated as received now. **Loosening ones** (allows, retirements, mapping changes that make things looser, exit receipts) count only once received.
- **Retirement.** A `core/retire` counts if its sender's person owns the rule and its grant has `retire`. A block stops applying at the later of `retire.received + delay_ms`, `not_before`, and, if the rule names an approver, the earliest `approval` naming the retire event's id from a client of that person. Of several retirements, the earliest effective one wins. As an alternative, when `retire.or_event` is set, the earliest stamped `app.*` event matching `type`, `from` and `matching` received at or after the block's own `received` retires the block at that event's `received` time, bypassing `delay_ms`, `not_before` and `approver` (and `holds_until` returns `None` for any retirable block with `or_event`). Retiring an allow is instant.
- **Cancellation.** A `core/cancel` from a client of the rule's owner removes a retirement if it was received before the retirement took effect. An unsent cancel counts while now is before that time; if it is still unsent when the time comes, the retirement takes effect (it would arrive too late).
- **Allow against block.** For an activity both match, an allow in force wins against a block if the allow's `received` is no later than the block's, or now is at or past the later of `allow.received + block.retire.delay_ms` and `block.retire.not_before`, and, if the block names an approver, an approval naming the allow's rule id exists (the allow wins no earlier than that approval's `received`). Each block is judged separately.
- **An unreadable retirement term** (see "Failing closed") means the block can't be retired, and no allow or mapping removal ever wins against it, except an allow older than the block.

## Mappings

- A `core/mapping` adds or removes an app, domain, service or section of a service under a category or service label. A section member identifies an activity in that section of a service the activity is in.
- **Categories are paths.** `video/short-form` is under `video` (`killjoy_model::category_covers`). A matcher on a category covers the categories under it: by the activity's own label, or by an add to the category or to any label under it. A removal from a label takes the activity out of that label and everything under it: a removal from `video` takes an activity labelled `video/short-form` out of rules on `video` and on `video/short-form`, while a removal from `video/short-form` leaves it under `video`.
- **Which operation is stricter depends on where the matcher sits.** In a block's `any` target, adding a member is stricter and removing one is looser. In an allow's target, and inside any `all_except` list, it is the other way round: growing an exception or an allow frees things. The same holds for what was in front before an open (`from`, under `target_opens` below): an open counts only if `from` doesn't match, so adding the place opens came from to the target makes them stop counting, and is judged as for an allow. This stops an agent with only `add_block` from freeing an app by adding it to the exception of an "everything except phone" lock.
- **A stricter change** needs `add_block` and counts at once. If the sender's `add_block` is capped, it counts only against rules the sender could have added itself: retirement terms readable, delay within the cap, no `not_before` and no approver (`docs/security.md`, decision F). An agent limited to blocks retirable within a day can't put the dialer under a week-long block. **A looser change** needs `add_allow` and counts against each block like an allow: at once if received no later than the block, otherwise after that block's retirement terms.
- **Resolution.** For each member that identifies the activity (its app, its domain, a service it is in, or a section of one), the latest counting mapping for the label decides, ordered by `received`. The activity is under the label if any of those latest mappings is an add, or if the activity's own label names it and none of those latest mappings is a removal. Services are resolved first (from the app and domain), then categories (from the app, the domain and the resolved services). There is one level of indirection: a service's category comes from a mapping or from the activity's own label, not from labels other devices reported.
- **Aggregates** resolve mappings as a block's target does in `when`, and as an allow's target does in `unless` (so adding a member to a cross-target earned-time aggregate waits out the block's retirement terms, while removing one counts at once).
- **Per-aggregate targets.** A `target_seconds`, `target_opens` or `target_items` aggregate may carry its own optional `target` to measure something other than the rule's own `target` (such as reading time inside an `unless` exit on a video block), requiring `min_version >= 2` so older builds fail closed. Shared contributions work as for any other aggregate, numbered by aggregate index. Inside `unless`, `on_silence: count_as_usage` never adds silent time (silence may only tighten `when`, never satisfy an exit).
- **What a lock-out lets through.** A `lock_out` action's `allow` list is an exception of the block, so a mapping that adds to a label it names loosens the block, and `Engine::lock_out_lets_through` counts it as above: like an allow, against that block's terms. The node asks it before handing a mapped domain to the guard as allowed (`docs/node.md`, "Mappings from apps and agents").
- **Union, not specificity.** For rules an activity is under every label a counting add puts it under. The node's labels for people pick one service and one category by specificity instead (`docs/node.md`, "Labels"); that choice never reaches the engine, which is given the catalogue's labels only. Picking one label here would let a specific mapping take an activity out of a broader one at once, which is a loosening.

## Usage from observation

Devices record what they observe, not usage: `core/foreground` intervals (what was in front) and `core/presence` intervals (whether the person was active or idle), each one interval of merged heartbeats (`docs/node.md`, "Observation"). Usage is derived from them by one pure function, `killjoy_model::observe::usage_pieces`, which this engine, its reference, the node's summaries and the dashboard's numbers all use.

**The rule.** A foreground interval is split at the edges of the presence intervals that overlap it, and each stretch is judged on its own:

| What covers the stretch | Counts? | Basis |
| --- | --- | --- |
| an `active` presence, whatever else does | yes | `active` |
| otherwise a `locked` presence | no | |
| otherwise an `idle` presence, and the foreground was `audible` | yes | `audible` |
| otherwise an `idle` presence, and the foreground had a `video` playing in view | yes | `video` |
| otherwise an `idle` presence | no | |
| no presence at all | yes | `unobserved` |

Items scrolled past all count, on a piece at the interval's start (a zero-length one if that moment didn't count): scrolling is itself use.

**Why these choices.**

- **Fail closed means active wins and gaps count.** Time with no presence report, or with contradictory reports (active and idle at once), counts. A device that stops reporting presence, or reports it badly, can only make limits bite sooner. Only an explicit idle or locked report removes time.
- **Audible while idle counts.** Watching a video or listening to something without touching the device is use; the owner's intent is that passive video counts. A silent tab left open while the person is away doesn't.
- **A visible video while idle counts, muted or not.** Otherwise muting would be a free way round a limit. Only the browser extension reports `video`, for a video the person is plainly watching (`docs/browser.md`, "Muted video"); the basis is `video` so a count can say why. Sound wins when both are set. `killjoy_model::observe::Playing` carries which, and `Foreground::playing` reads it from an interval.
- **Derived in the engine, not stored.** The intervals are the record. Storing derived usage beside them would be a second copy that could disagree, and would cost relay events. Instead the index keeps, per foreground interval, the pieces it stands for, under the same `usage` map the aggregates already read, keyed by (piece start, foreground event id). Adding or removing a foreground or presence interval re-derives only the foreground intervals it overlaps, and the running sums see each change as an ordinary added or removed usage entry. So `decide` and `evaluate` still cost microseconds, and `next_change` works as before: a growing piece is an interval with an end, like a `core/usage` event.
- **Labels are the foreground interval's.** A piece carries its interval's activity (app, domain, service, category, section); presence only decides time.
- **`core/usage` still counts.** Events recorded before devices recorded intervals, and the node's synthetic silent-browser usage, are read as before.

### Mini viewers

A phone can keep one app playing in a floating viewer (picture-in-picture) while another is in front. The device records the viewer's app as `core/floating` intervals beside its `core/foreground` intervals (`docs/protocol.md`, "Observation intervals"), each naming in `over` what was in front for its whole length.

- **A floating interval is split by presence exactly as a foreground interval that plays nothing:** active and unobserved time counts, idle and locked time doesn't. No platform reports idle beside a viewer today; if one does, whether a playing viewer should count idle time (as a video in view does in a browser) is still to decide.
- **A piece of it counts toward a target that matches the viewer and doesn't match `over`.** Twenty minutes of YouTube floating over a browser is twenty minutes of YouTube and twenty of the browser. Toward a limit on both, or on everything, it is twenty minutes, not forty: what was in front already counts that time. Over a home screen there is no `over`, and the viewer's time counts toward everything it matches.
- **`over` is matched as an open's `from` is** (see [Opens](#opens)): matching it makes time count less, so a mapping that adds `over` to the target waits out the block's terms there, and one that removes it counts at once.
- **It is not what is in front.** A floating interval makes no open, doesn't set the `audible` context key, and no directive is sent for it. Whether to close a viewer is the platform's question: it asks `decide` about the viewer's app (`android/README.md`, "Mini viewers").

The pieces sit in the index's `usage` map like any others, each with the activity `over` names, and the sums check it where they check the piece's own activity (`Eval::used`). `tests/properties.rs` generates floating intervals over every activity and over nothing, so the engine and its reference agree on them.

**Open intervals.** The node shows the engine the interval it is still growing as an unsent event, and `Engine::revise` replaces it with each longer copy under the same id (an unsent event whose body differs; a received copy is applied as usual). When the interval finishes, the recorded event has the same id, so it replaces the last revision. Rules see use up to the node's last tick (15 seconds), not up to when the interval ends.

**Explaining a count.** `Engine::explain(facts, now, rule)` gives, for each aggregate over a rule's target, its window, the pieces it counts with the events they come from, this device's value summed exactly as evaluation sums it, and the other devices' contributions. `tests/properties.rs` checks that this value equals the engine's own contribution for every generated history. The node serves it as `GET /rules/{id}/explain`.

## Summaries

What people read (the node's `GET /usage/summary` and `GET /usage/detail`, the dashboard's History) is shaped by four of ActivityWatch's query transforms, implemented once in `killjoy_model::summary`:

| Transform | What it does | Where Killjoy uses it |
| --- | --- | --- |
| `flood` | Closes gaps of at most a given length between consecutive intervals of one timeline: equal neighbours join, others are stretched to meet | `usage/detail?flood=true` and History's interval list, with no gap: an interval split at the hour, or pieces either side of a restart that left no gap, show as one row |
| `intersect` | The parts of intervals inside a set of periods (`filter_period_intersect`) | `active=true` on both endpoints and History's "Active only": usage intersected with each device's `active` presence periods |
| `merge_by_key` | One total per key | Every summary group |
| `sort_by_duration` | Longest first, ties by key | Every summary |

**Splitting a URL into site and section** happens where the URL is, in the browser extension (`extension/src/url.ts`), against the catalogue's domains and section paths; only the domain and section reach the node, so the node never stores a URL. Summaries group by either (`group_by=domain`, `group_by=section`, keyed `service/section`).

**Why flood with no gap.** ActivityWatch floods because its watchers leave small gaps between heartbeats. Killjoy floods when observing instead: the heartbeat merge joins reports less than a merge window apart, so the gaps left between derived pieces are real (idle, locked, asleep, the service stopped). Filling them would show time the rules never counted, and a total could no longer be explained interval by interval. `flood` takes a gap for other callers; nothing in Killjoy passes one.

**Why active-only is a view, not a rule.** Limits count use as "Usage from observation" defines it, including passive watching and unobserved time. Active-only answers a different question (how long was the person actually at it) and never reaches the engine. `summary.rs` checks by property test that the time `usage_pieces` marks `active` is exactly the foreground intersected with the active periods, so the two views can't drift apart.

## Aggregates

- `target_seconds` adds the part of each matching usage piece that falls inside the window: a piece of a `core/foreground` interval (see above), a piece of a `core/floating` interval whose `over` the target doesn't match ("Mini viewers"), or a `core/usage` event. A piece is placed by the sending device's clock (body `time`, plus the interval's length).
- `target_opens` counts the `core/session` events of kind `open` that move the front into the target: what the open names matches the target, and what it says was in front before (`from`) doesn't. Mappings are applied to `from` as to an allow's target: one that adds to the target waits out the block's terms there, one that removes from it counts at once (third review, finding 1). An open without `from` (nothing was in front, or a device recorded it before `from` existed) counts if it matches. `target_items` sums `items` of matching usage. Both are placed by body `time`.
- **`scope: shared`** with a `day`, `week` or `hour` window: this device's own value plus, for each other device of the rule's subject, its latest `core/contribution` for the rule and aggregate index, counted only if its `window_start` equals the current window's start. Non-finite contributions are ignored and negative ones count as zero.
- **`scope: local`**, `session` and `rolling_ms` windows use only this device's events and publish no contribution.
- **`events` sources** count or sum matching events from any stream: from the client `from` names, or, with no `from`, from any client of the rule's owner or subject. Another person's app or agent can't satisfy or count towards a rule that isn't about them or theirs. Within those people, any client counts, including an app writing in its own `ext` stream: that is what the source is for, and the bound person could equally send such events from their own device. A rule that should trust one integration only names it in `from`. **Attestations are the exception:** a `core/attestation` counts only as the person's own act, from a `device` client of the rule's subject, in the account's `rules` stream (or `state`, where the Android app recorded uses of a way through until December 2026), as acceptances are counted. A way through a block (a pass, an ask, a tag, earned time) is an `unless` over these, so no app, agent or browser can open one, and the node checks a use before recording it (`docs/node.md`, "Ways through"). A tag is a speed bump, not a lock: its id is in the rule, and a writable tag can be given any id. They are placed by the relay's `received` time (now for this device's unsent events), not the sender's clock, so an app can't backdate them. Every device sees the same events, so they are never summed through contributions, whatever their scope. A `field` that isn't a finite number counts as zero. **An attestation that names its day** (`day` in its data, as claims of earned time do) counts only while the time it is placed at falls within the rule's day that contains `day` (`time::stated_day`): a claim the relay took after its day counts nowhere, and an unsent one stops counting when its day ends, which the engine wakes for. A `day` that isn't a whole number counts nowhere; an attestation without one counts as before (`docs/protocol.md`, "Using a way through").
- **Contributions to publish**: one per shared target aggregate of each live rule that covers this device's person, numbered depth-first through `when` and then `unless` (`killjoy_engine::aggregates` lists them in that order), with this device's own value only. The engine says what each is worth; when to send it is the node's business (`docs/node.md`, "Shared limits").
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

The key `audible` comes from foreground intervals instead: it is `"true"` or `"false"`, from the latest of this device's `core/foreground` intervals by body `time`, open or finished. It is about sound only: an interval with a muted video in view is `"false"`. Locking finishes the foreground interval, so while the device is locked `audible` keeps the value it had before. Presence is not context: it changes what counts as use, not which rules apply.

## Failing closed

- **A rule whose `min_version` is above `MODEL_VERSION`** is read leniently: its id, owner and subject must parse. It becomes a block of its target, always in force, with the single action `block` and no exit. A target that can't be read is everything. Retirement terms that can't be read make it unretirable on this device; a capped client can't add such a rule. Grant and owner checks still apply.
- **An unreadable allow** (newer `min_version`) is ignored, since applying it could only loosen things.
- **A rule whose zone can't be resolved** (a fixed zone this build doesn't know, or `device` while the device's zone is unknown) is treated like an unreadable block. An allow with an unresolvable zone is ignored.
- **A rule that fails `Rule::validate` or doesn't parse** at a supported version is ignored. It was never a valid rule.
- If this device is missing from `Facts`, every rule is treated as covering it.
- **A device in `Facts::rules_missing`** has sent `rules` events this device doesn't hold (`docs/protocol.md`, "Rules log"). Each one stands for a block on everything, with the id `missing_rule_id(device)` (`m_` and the device's base32; see "Rules the engine makes"), owned by that device's person and covering this device's person, always in force, received at the earliest possible time, unreadable and unretirable. No allow beats it, since an allow is never older than it. It lifts when the node finds the events and removes the device from the set, or when a `core/release` of the device's missing rules takes effect (`docs/protocol.md`, "Giving up a revoked device's missing rules"): the engine reads it as that block's retirement, `Facts::release_delay_ms` after the relay received it, judged with `Facts::release_signer` and `Facts::cancels_release`. Whether this device holds the prefix the release names takes the rules log's hash, so the node works that out and lists the releases it holds in `Facts::releases_held`. Every event of the released device the engine holds keeps applying.

## Rules the engine makes

A rule the engine makes itself must never share an id with a rule an event carries: the engines keep rules, retirements, exits, contributions and releases by rule id, and so do the node, the views, the enforcers and the apps. Rule events may carry only ids of the form `r_` and 26 base32 characters (`Rule::validate`, which both engines' readers call; the lenient reader of a newer rule parses the id the same way). A rule event with any other id is not a valid rule and is ignored, like any rule that fails `Rule::validate`. Ids of other forms are left for the engine.

Every place a block or rule is made without an event of its own, and why it can't collide:

- **The block standing for a device's missing rules** ([`Facts::missing_rules`]) takes `m_` and the device's base32 (`missing_rule_id`), outside the rule-id form. The node puts a device in `Facts::rules_missing` for every reason this device fails closed on it, so this covers them all: `rules` events it is missing by the rules log, a `rules` event it refused to store, and a clearing record the device misused (`docs/node.md`, "Pruning and retention"). A release names the device, not a rule id, and the engines find the block by `missing_rule_id` of that device. Until third review finding 6 this id was `r_` and the device's base32, which a real rule could carry: the block won the id, and a release retired both.
- **A rule this build reads leniently** (a newer `min_version`) or **can't place in time** (an unknown zone) is that event's own rule read as a plain block, under the event's own id. It competes for its id as the event would: it is the event's rule, not a stand-in.
- **An earned way through written by an earlier Android build** (`killjoy_model::earlier_earned_exit`) changes only the rule's exit, under the rule's own id.
- **Templates** (`templates.rs`) build a rule under the id their caller gives, which the node, the CLI and the apps draw at random in the rule-id form; it counts only once sent as an event.
- Nothing else does. A device that isn't in its own facts applies every rule rather than adding one; silence (`on_silence: enforce`) and a lock-out are a rule's own actions, under its id; a revoked device keeps what it holds and adds nothing; a standalone device's rules are events in its own log. The platform layers (Linux guard leases, the Windows plan, the Android enforcer) key what they do by the ids the engine gives them and make no ids of their own.

## Time

Days, weeks and schedules use the rule's zone, or the device's when the rule says `device`, from the IANA database bundled into `chrono-tz`. A local time skipped by a daylight-saving change resolves to the moment the clocks jump past it; a repeated one resolves to its first occurrence. A schedule window whose end isn't after its start crosses midnight and belongs to the day it starts on, so `days` filters on the start date. A day can be 23 or 25 hours long.

## Decisions

- `Evaluation::blocks` lists blocks in force regardless of allows, because allows work per activity. A platform applying a device-wide action (lock out, slow network, held notifications, grayscale) should still ask `decide` about each activity it is about to restrict; a lock-out's own allowlist travels with the action for the platform to honour.
- `Decision` lists every restricting block, ordered by rule id. The engine doesn't choose an action: the platform uses the first action of each restriction it can enforce.

## Retention

`Engine::prune(&facts, &now, &retention)` drops the events that can no longer change an answer and returns their ids (`Pruned::dropped`) and how many are left (`Pruned::kept`). A snapshot taken afterwards holds only what was kept. `Retention::keep_ms` (nine days by default, which covers every hour, day and week window) is how much recent history is kept whatever the rules say.

What is kept:

- **Forever:** every rule, retirement, cancellation, mapping, approval and acceptance event, readable or not, plus any stamped event matching a held rule's `retire.or_event` buyout clause. They are few, and old ones still decide who holds a rule id, when an allow matured and whether a retirement stands.
- **Until sent:** every event without a `received` time.
- **The latest of each:** the latest heartbeat per sender; the latest contribution per sender, rule and aggregate; the latest context value per sender and key; per device, the latest unlock that is not ahead of the clock, and any dated after it; per rule, the latest exit receipt already received, and any after it. "Latest" is judged per sender and stream.
- **This device's foreground intervals** that end after the cut for usage (below), and the latest one; **its presence intervals** that end after the earliest kept foreground interval starts, and the latest one. A presence interval matters only through the foreground intervals it overlaps.
- **This device's usage and opens** back to the longest window any rule reads them over, and never less than `keep_ms`: two hours for an hour window, 50 hours for a day, eight days and two hours for a week (the slack covers daylight-saving changes and zones that skipped a day), the length of a rolling window, and back to the current session's unlock for a session window (everything, if no unlock is known).
- **Events of a type some rule's `events` source names,** back to that source's window in the same way.
- **Everything received within `keep_ms`,** apart from heartbeats, contributions and the other types of which only the latest matters.

Everything else goes. In particular other devices' usage, sessions and context are dropped once older than `keep_ms`: the engine never reads them (other devices count through contributions), and they are kept that long only so a change of facts doesn't surprise anyone.

A rule stops pinning history once its retirement took effect at least `keep_ms` ago. A rule that lost its id to an earlier event, or that the sender had no right to add, still pins its windows: which rule counts can depend on facts.

**The promise.** After a prune at time T, every `evaluate`, `decide` and `rules` call with a time at or after T answers exactly as it would have without the prune, including `next_change`, for the rules held at T. A rule that arrives later is evaluated exactly if its windows reach no further back than `keep_ms` before T; a rule with a longer window (a 30-day rolling limit added today) sees only the kept part of the past, so it undercounts until its window has passed. The promise assumes the facts don't change in a way that makes old events count differently (a newly registered grant doesn't: it applies from its registration on, and every event a grant can matter to is kept), the clock isn't taken back before T, and no cancellation turns up later stamped before T for a retirement that had long taken effect.

**For the node.** The ids in `Pruned::dropped` are events the engine will never need again. The node can delete them from the store it replays into the engine at start-up, or keep them for its own purposes (history for the local API, say) and just not replay them; replaying a dropped event is harmless, it only brings the memory back until the next prune. A node that restores the engine from a snapshot instead of replaying gets the pruned state for free.

## Cost

`rcargo bench -p killjoy-engine` (`benches/device.rs`) times each call on a phone with 90 days of history from three devices under 25 rules, for the reference and for the engine before and after a prune, and reports memory. It checks that all three agree before timing anything.

On the shared build machine on 7 December 2026, with 96,945 events, every open saying what it was opened from (medians; the machine is shared, so compare columns, not runs):

| Call | Reference | Engine | Engine, pruned |
| --- | --- | --- | --- |
| `evaluate`, nothing new | 73 ms | 6.3 µs | 6.2 µs |
| `evaluate` after a new usage event | 66 ms | 75 µs | 72 µs |
| `decide` | 60 ms | 4.2 µs | 4.1 µs |
| `decide` straight after a new usage event | 62 ms | 72 µs | 70 µs |
| `rules` | 60 ms | 14 µs | 14 µs |
| `apply`, a new usage event | 11 µs | 2.3 µs | 2.0 µs |
| `revise`, the open foreground interval one tick longer | 10.5 µs | 3.3 µs | 3.0 µs |
| `evaluate` after that revise | 69 ms | 72 µs | 70 µs |
| `decide` after that evaluate | 62 ms | 5.6 µs | 5.6 µs |
| `snapshot` | 508 ms | 244 ms | 36 ms |
| `restore` | 714 ms | 329 ms | 48 ms |
| first `evaluate` after a restore | 73 ms | 53 ms | 7.1 ms |
| memory, events and index | 268 MB | 178 MB | 31 MB |

Growing the open foreground interval every tick costs what a new usage event did once a minute. The first prune took 179 ms and kept 15,276 events (a 4.8 MB snapshot instead of 29 MB); the next day's took 4 ms. Almost all the memory is the events themselves, about 2 KB each, most of it their JSON bodies: the `from` on each open adds about 1 KB to it (178 MB against 164 MB for the same history with opens that don't say). Counting opens by where they came from changed no timing beyond the machine's noise.

## Opens

An open of a target is a moment the front moves into it from outside it. A device records a `core/session` open whenever the app, site or section in front changes, naming what came to the front and what was in front before (`docs/protocol.md`, "Opens and unlocks"); the engine counts the opens whose new front matches the target and whose old one doesn't. So:

| What happened | Opens of the browser | of `reddit.com` | of YouTube | of YouTube Shorts |
| --- | --- | --- | --- | --- |
| The browser comes up on Reddit | 1 | 1 | | |
| Another Reddit page; a moment with no site between pages (held, `docs/node.md`) | | | | |
| Reddit to YouTube's feed | | | 1 | |
| YouTube's feed to Shorts | | | | 1 |
| Back to a Reddit tab | | 1 | | |
| A blank tab, left there | | | | |
| From the blank tab to Reddit | | 1 | | |

**Why this reading.** A limit on opens is about checking: how often the person goes to the thing. Counting every page load would make a limit of ten opens of a site run out in one visit; counting only app changes would never count a site. The engine could guess opens from foreground intervals, but where one visit ends depends on how the tracker splits intervals, and a reader would need the interval before each one; `from` makes each open stand on its own, so every reader (both engines, `killjoy-view`, the summaries) counts it with one match more and nothing else.

**A glance counts.** Two seconds on a site is an open of it, and coming back is an open of what you came back to. A glance is exactly the checking an opens limit is for, and counting it is the stricter reading. The only moments not counted are the ones the tracker never reports as a change: a browser naming no site for less than three seconds between pages.

**What changes for opens recorded before.** They have no `from` and are counted as before: once for every target they match. They also have no domain or section, so a limit on opens of a site still doesn't see them; it counts from the first open a device records with this build. Opens recorded from now on aren't counted for a target the front was already in, so a limit on opens of a browser app, or of a service with sections, counts fewer than it would have: moving between sites no longer opens the browser again, and YouTube's feed to Shorts no longer opens YouTube again.

## Not counted: usage in a local selection

`Matcher::Local` names a selection made on one device that nothing else can read: on iOS, apps picked in Apple's picker come back as opaque tokens. Blocks, allows and exceptions on a local selection work (an `Activity` carries the token on its device). An aggregate over a target made only of local selections stays at zero on every device: usage, foreground and session events carry no token.

This is left so on purpose. No device makes local selections today; only an iOS app would, and iOS never hands an app usage of the apps behind a token, so a token field on `core/foreground` would never be filled. What iOS gives instead is a callback when the selection's usage crosses a threshold the app registered (`DeviceActivityMonitor`). A limit on a local selection would be built from that: the iOS node registers the rule's threshold for the selection when the rule arrives, and when the callback fires records an event the engine reads as the aggregate having crossed on that device. That is a design of its own, made when the iOS app is.

What a person sees until then: such a rule is listed and its "what counted" shows nothing counted and a value of zero, so it never fires from Killjoy's count. Treating it as crossed instead would block the selection at once and for good, which is not stricter in any useful sense; refusing the rule would only make it count nowhere, which is the same thing said louder.
