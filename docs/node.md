# The device node

`mast-node` is the part of a device that isn't platform code. It owns the store, the engine, the keys and the relay connection, and it talks to the platform through the `mast-platform` traits. `mastd` is a thin binary around it; the Android app reaches it through `mast-ffi`.

## Shape

One `Node` value, opened with a data directory, a device name, a time zone and a platform. `Node::run` drives these loops on a tokio runtime until `Node::shutdown`:

1. **Observe.** Platform observations go to the tracker, which turns them into `core/foreground` and `core/presence` intervals (see [Observation](#observation)) and `core/session` and `core/notification` events, labelled from the catalogue and the account's mappings (the latest mapping for a label wins over the catalogue). When a browser extension reports an active tab via `browser_observation`, the node matches its canonical browser identity against the compositor's focused app and enriches the tracker's foreground with `domain` and `section` (stripping titles on incognito tabs).
2. **Record.** Every event the node makes goes through one function: seal it to its stream, store it with its outbox entry in one transaction, and apply it to the engine.
3. **Decide and enforce.** On each observation, every 15 seconds, and whenever the engine's `next_change` passes, evaluate the rules. For each block in force, pick the first action the platform can enforce. Actions on an app (`inform`, `wait`, `block`, …) go to the app in front, and only when `decide` says that block restricts it, so allows are honoured; each is sent once per spell of that app in front. When a healthy browser extension is active for the focused browser and a block's target is domain/section/web-service specific (or uses `hide_section`), enforcement is delegated to the extension in-page so the whole browser window is not closed. If a browser is in front while extension-silent (missing/stale heartbeat, disabled extension, or unmonitored private window), each browser-reachable block (one on a site or a section, on everything but the browser, or on a service or category the catalogue or a mapping gives a website or the catalogue doesn't know) applies its `on_silence` policy (`ignore`, `count_as_usage` attributing synthetic usage toward the rule's target, or `enforce` falling back to the desktop platform block on the browser window with a silence receipt). Device-wide actions (`lock_out`, `grayscale`, `hold_notifications`, `slow_network`) are held while any block needs them and lifted when none does: a block on everything except some things needs them throughout, a block on particular things only while one of them is in front. Several blocks wanting one device-wide state are merged into the stricter. A lock-out's allowlist gets the block's exceptions and, if an allow frees the app in front, that app. Alongside `apply`, `enforce::standing` builds the unmerged list of standing restrictions (`BlockDomains`, `LockOut`, `SlowNetwork`) with each block's `holds_until` (expanding service/category labels via the catalogue and account mappings and excluding domains freed by winning allows) and passes it to `Enforcer::hold` on every evaluation. Outcomes from `hold` are recorded once per spell (suppressing a duplicate `Unsupported` `slow_network` receipt from `apply` when `hold` answered for that rule), any platform tamper records are stored as `core/receipt` events of kind `tamper`, and the highest non-zero tamper id is acknowledged via `Enforcer::tamper_recorded`. Every directive that holds or acts is recorded as a `core/receipt` per rule, made from the platform's outcome (`Directive::to_receipt`); lifts record nothing. A block with no action the platform supports gets one `unenforced` receipt per spell. When evaluation reports an exit opening, the node records an `exit_used` receipt and applies it at once.
4. **Send.** Drain the outbox to the relay in batches of 256. Mark each event delivered with the `seq` and `received` the relay assigned and apply those to the engine; events the relay refuses are marked rejected and counted in `status`. A failed request is retried with backoff from 1 to 60 seconds. If the relay rejects this device as unauthenticated (no valid grant) and an unauthenticated `/v1/time` check rules out clock skew, the node marks itself revoked (persisted across restarts), stops both the send and receive loops, keeps enforcing existing rules, and reports `account.revoked: true` and `relay_error: "this device was removed from the account"` until rejoined.
5. **Receive.** Hold a resuming subscription from the stored cursor. For each envelope: find the sender's valid grant at the event's `received` time, check the signature, decrypt with the stream key, store, apply to the engine, and advance the cursor. An envelope from an unknown sender, stream or key epoch makes the node fetch grants, revocations, stream key records and wrapped keys once and try it again; what still fails is dropped and counted. The node also refreshes all of these on every (re)connect and every 15 minutes. If the subscription ends with an authentication failure confirmed as revocation, the loop parks cleanly instead of reconnecting.
6. **Publish state.** A heartbeat every five minutes, this device's daily totals by category and service at the same cadence, contributions to shared aggregates when they matter (see [Shared limits](#shared-limits)), and capabilities and the stream directory at start and after account setup. Each goes in its own slot, so only the latest of each is kept.

The engine is rebuilt from the store on open, and pruned (`Engine::prune`) once shortly after start (30 seconds) and once a day thereafter. See [Pruning and retention](#pruning-and-retention).

## Observation

The tracker (`crates/mast-node/src/tracker.rs`) keeps two streams of heartbeats with ActivityWatch's merge rule (`mast_model::observe`): what is in front (app, domain, section, and whether it is playing sound or a video in view), and whether the person is `active` or `idle`. Every observation and every 15-second tick reports the current state of both. A report with the same data as the newest interval, at or after its start and no more than the merge window (`PULSE_MS`, 60 seconds) after its end, extends it; anything else finishes it and starts a new one. A change is reported twice at the same instant, as the old state and then the new, so the old interval reaches the moment of the change. A report earlier than the newest interval's end (a clock that stepped back) is taken as arriving at that end, so recorded intervals never overlap.

- **What ends an interval:** a change of app, domain, section or sound for the foreground (sound that stops ends it only after a hold, see [Sound](#sound), and so does a browser that stops naming a site, see [Pages](#pages)); a change between active and idle for presence; locking, which ends both (nothing is recorded while locked, since locking also ends what is in front); a gap of more than the merge window with no report (the device slept); and reaching an hour (`LONGEST_INTERVAL_MS`), which bounds how far back a reader looks and how much an unclean stop can lose. A title change alone ends nothing; the interval keeps the title it started with. Intervals of no length are never recorded.
- **Idle keeps the foreground interval going**, with presence `idle` beside it. Whether that time counts is decided when usage is derived (`docs/engine.md`, "Usage from observation"): idle with nothing playing doesn't count, idle and audible does, and so does idle with a video in view (`video`, reported by the browser extension).
- **Opens.** A change of app, site or section records a `core/session` open naming what came to the front (app, domain, section, and the catalogue's service and category) and, in `from`, what was in front before it, if anything was; a change of sound alone records none. Limits on opens count the moments the front moves into their target (`docs/engine.md`, "Opens"). Locking doesn't clear what was in front: unlocking to the same app, site or section records no open, and the first change after unlocking is an open from what was in front before the lock.
- **Time.** The tracker is fed the node's guarded clock (`State::now`), not the times platforms report, so intervals are measured on the same time as everything else.
- **Open intervals.** The intervals still growing are shown to the engine as unsent events under ids the node keeps (`State::open`), revised every tick, and recorded under the same ids when they finish. They are saved to the key `node/open_intervals` every tick; after an unclean stop, `Node::open` records them as they were at the last tick. A clean stop finishes them.
- **Import.** `import_observations` feeds past observations, which are changes with nothing in between, with ticks every 30 seconds between them, so the state between two changes becomes one interval.
- **Silent browsers.** Time in a browser with no site, for a block whose `on_silence` policy is `count_as_usage`, is attributed as synthetic usage in steps of a minute while the interval grows, and the rest when it finishes.

**Cost.** Steady use for an hour is one foreground and one presence event; each switch of app or site adds one foreground event and an open, and each idle spell two presence events. Moving between pages of one site adds nothing (see [Pages](#pages)). Sound starting and stopping adds a foreground event each way, but only for stops longer than the hold: a playlist or a film with short gaps adds none, and however the sound flickers it can add at most 120 an hour. Before, the tracker wrote one `core/usage` event a minute, about 60 an hour. Totals go out every five minutes, and contributions as [Shared limits](#shared-limits) says.

### Pages

Between two pages, while a tab is switched and while a page starts loading, a browser's extension briefly reports no site. Taken as it comes, each of those moments would end the site's interval, start one for the browser with no site, start the site's again, and record two opens. So the tracker holds a site for `SITE_HOLD_MS` (3 seconds) when the browser in front reports no site: a site reported within that time carries on as if nothing happened (the same site extends its interval; another site comes to the front from the first, with one interval and one open). If no site is reported in time, the browser with no site takes the front where the hold runs out, with an open from the site. A second report with no site doesn't put the hold off. Locking during the hold puts the browser with no site in front at once, with no open. The node wakes when the hold runs out, as it does for a sound hold, so a limit on the site stops counting there.

What it costs: a real switch to a blank tab, a new tab page or the browser's own pages is counted as the site for up to 3 seconds. What it saves, measured on the fake clock (`fast_page_changes_cost_events_only_for_changes_of_site` in `tracker.rs`): an hour of clicking a page every ten seconds, each with half a second of no site, was 719 foreground intervals and 719 opens; it is now one of each within one site, and 360 of each when every click changes site. Only reports of no site are held: a page of another site is in front at once, so a two-second glance at another site is an open of it.

### Sound

Idle time counts only while what is in front plays sound, or, in a browser, a video the person can plainly see (`docs/browser.md`, "Muted video"; only the extension reports `video`, which `enrich_foreground` and `browser_observation` copy onto the foreground with `audible`). Two sources say whether something plays sound:

- **The platform** (`mast_platform::sound`), for any app. Linux reads the playback streams of PipeWire or PulseAudio (`docs/linux.md`, "Sound"), Windows the WASAPI audio sessions (`docs/windows.md`, "Sound"), and each sets `audible` on the foreground it reports and reports the foreground again when its sound starts or stops. A stream belongs to the window in front if it comes from the window's process or a descendant (players and browsers play from helper processes; a program in a terminal is the terminal's descendant). When the window or the stream has no process the platform can vouch for (wlroots doesn't name a window's process; a Flatpak stream reports the sandbox's process ids), the app ids must be equal instead. A stream that matches no window in front is ignored, so music behind an editor doesn't make idle time in the editor count. A paused stream (corked; an inactive session) isn't playing. A muted or silent stream that is running is: the question is whether something plays, not how loud. With no sound server, or while it is away, nothing is known to be playing and the platform keeps trying to reach it.
- **The browser extension**, for the tab in front. While a browser's extension is reporting (`State::enrich_foreground`, `browser_observation`), its `audible` replaces the platform's for that browser, whatever the browser's process is playing. A browser playing music in a background tab is one process with a stream, and that must not make every site in front count. When the extension isn't reporting, the browser is an app like any other and the platform's word stands; the time goes to the browser, not to a site.

**The hold.** When what is in front stops playing sound and stays in front, the tracker keeps it audible for `SOUND_HOLD_MS` (30 seconds) more. A visible video that stops is held the same way, as `video`; the hold starts when nothing plays any more, so going from sound to a muted video (or back) holds nothing and only changes the interval. A gap between tracks, a seek or buffering is shorter than that and changes nothing; a longer pause ends the audible interval where the hold runs out, so it counts at most 30 seconds of idle time after the sound stops. Another app or site coming to the front, or locking, ends the hold at once: the next thing has its own sound. The hold is in the tracker, so the browser's sound gets it too. If the device sleeps without locking during a hold, the hold's remainder is counted, at most 30 seconds. The node wakes when a hold runs out, so counting stops there and a shared limit's count goes out as it does when counting stops, not at the next tick.

Android reports no sound yet; see [Sound on Android](#sound-on-android) for what it could do.

**Usage for people** (`GET /usage/*`, totals, rule progress) is derived with the engine's function from stored foreground and presence intervals plus the open ones (`crates/mast-node/src/usage.rs`), and `core/usage` events from before are read as they are. Progress toward a rule's aggregate over its target is the engine's own count, from `Engine::explain`.

## Sound on Android

Not built. This is what Android allows an ordinary app (no system or privileged permissions) to know, and what would follow from it.

- **`AudioManager.isMusicActive()`** says whether any app is playing on the music stream. It needs no permission and names nobody.
- **`AudioManager.getActivePlaybackConfigurations()`** and `registerAudioPlaybackCallback` (API 26) list the players and say when the list changes. For an app without `MODIFY_AUDIO_ROUTING` the entries are anonymised: the client's uid and pid are hidden and the player's state isn't public, so what remains is that a player with given audio attributes (usage such as media or game, content type such as movie or music) exists. It says something with media usage is playing; it doesn't say which app.
- **`MediaSessionManager.getActiveSessions(listener)`** with `addOnActiveSessionsChangedListener` names apps: each `MediaController` has a `packageName` and a `PlaybackState` (`STATE_PLAYING`, paused, buffering), and `MediaController.Callback` reports changes without polling. It needs the notification listener access that the Mast app already asks for (`MastNotificationListener`). Most video and music apps publish a media session; games and some web views don't.

What to build: the Android platform reports `audible` for the foreground package when one of its media sessions is `STATE_PLAYING` (or buffering), from the session callbacks. When notification access isn't granted, or the foreground app has no media session, it falls back to the anonymous playback callback and treats any active player with media or game usage as the foreground app's. On a phone the app playing while the screen is on and untouched is nearly always the one in front, and the fallback can only count more, never less. The node's tracker and its hold apply unchanged, so a track change in a music app costs nothing.

This only starts to matter when Android reports idle. Today it reports foreground, lock and unlock (`mast-ffi`'s `ObservationKind`), so an unlocked phone is always active and every second in front counts; a screen that goes off ends the interval. Idle on Android would come from the accessibility service's input events (no touch for the idle timeout while the screen stays on, as a video app keeps it), and that is when sound decides whether the time counts.

## Shared limits

A limit with `scope: shared` adds up the counts of all the subject's devices: each device adds its own count to the latest `core/contribution` it holds from each of the others. How far the total can pass the limit therefore depends on when devices send their contributions. `crates/mast-node/src/contribute.rs` decides; it runs on every evaluation, for each shared aggregate this device contributes to.

Call `u` the part of this device's count it hasn't sent, `H` the headroom it sees (the limit less its own count and the others' contributions), and `n` the subject's devices holding a grant. A changed count goes out:

- **at once** in a new window, and when it takes the total across the limit (the aggregate's comparison comes out differently with `u` than without it), so the others learn they are over;
- **on reaching its share**, when `u >= max(5 s, H / n)`, with more than one device. A device far from the limit sends rarely and one near it often, and a contribution from another device that brings the total within reach makes this device send sooner, or at once;
- **five seconds after the previous send** at the soonest when counting stops: the interval that counted ends (the app or site leaves the front), the person goes idle without sound (counting stops at that moment, though the foreground interval goes on), a sound hold runs out while idle, or the device locks;
- **otherwise once a minute** at most.

The node works out when the next of these is due, and also when its own count alone would reach the limit, and wakes the run loop then. The loop ticks on waking, so the count is measured up to that moment: a device blocks when it reaches the limit, not at the next 15-second tick, and a held-back count goes out on time. Evaluations also happen outside the loop: when another device's contribution arrives, when a driver calls `Node::observe` directly, on a request. Each can bring the wake-up forward (another device's count leaves less headroom), so the loop watches the plan while it sleeps and sleeps to the new one; before it did, a device could sleep out the 15-second tick it had planned and pass a shared limit by that much. A device alone (`n = 1`) skips the shares, since nobody needs its count before it crosses. Opens and items can't be foreseen, so for those only the comparison, the shares (in whole counts) and the minute apply.

**The bound.** Seconds grow at most a second a second on each device. Every device keeps `u <= max(5 s, H / n)` of its own view. At the moment the true total reaches the limit, each device's view falls short by exactly the others' unsent parts, so `H_i = U - u_i` where `U` is the sum of all unsent parts. If some `u_i` were above 5 s it would be at most `(U - u_i) / n`, so at most `U / (n + 1)`; summing over all devices then gives `U < U`, which can't be. So every device is at most 5 s behind each other device when the limit is reached, plus `D`, the time an event takes from one device to another through the relay (under a second on a local relay, a second or two on the deployed one). Each device then blocks after at most `(n - 1) × (5 s + D)` more of its own use, since its view grows with its own count; and a device that crosses sends at once, so the others block within `D` of that.

- **Two devices:** a shared limit is passed by at most 5 s + `D` on each. `mast-node-e2e` checks it within 7 s; with 3 s left and B using it, both devices blocked 0.03 to 0.35 s past the limit against a local relay in 20 runs out of 20, where before they took 57 s. (Until the run loop followed a plan made while it slept, about a third of runs blocked 2 to 7 s late or timed out.)
- **Three devices:** at most 10 s + 2`D` on each. `mast-node-e2e` has three devices of one person use the target at once against a 30-second limit, which they reach together after 10 s: in five runs against a local relay (2026-12-07) every device blocked 2.3 to 2.8 s past that moment, about 7.5 s of use past the limit in all. That is the 5-second floor of the share rule, not delivery: each sends its count at 7.5 s (when `u` reaches `H / n`), and then holds back up to 5 s more, so all three send again, and block, at about 12.5 s. A smaller floor would bring them closer at the cost of more contributions.

A device that is offline or whose relay is slow sends nothing, so the bound holds only for devices that can reach the relay; a device that can't hear the others fails toward its own count (decision D covers missing rules, not counts).

**Cost.** Steady use of something under a shared limit, far from it: one contribution a minute, as before. Approaching the limit with the others standing still, each send shrinks the headroom by a factor `n / (n + 1)` until the 5 s floor, then by 5 s: from a minute's share (`H = 60 s × n`) to the crossing that is 8 sends and the crossing for two devices, 11 and the crossing for three, in place of the one or two a minute would have cost. Once per limit per window. Each time counting stops adds one, at most one per 5 s. Worst case, someone who flicks in and out of a limited app every five seconds for an hour: 720 contributions per shared aggregate, alongside the 1,440 foreground intervals and opens the flicking costs anyway. Once a device is over the limit it sends at most once a minute.

**Slots.** A contribution replaces the previous one through its slot. If the previous one hasn't gone yet, it leaves the outbox and the engine: the relay would replace it anyway, and the engine would otherwise hold it as an unsent event forever, since its stamped copy never comes. This holds for every slotted event this device makes (heartbeats, totals, capabilities, the directory).

## Labels

`crates/mast-node/src/labels.rs` gives an activity a service and a category from the catalogue and the account's mappings. Every source that names the activity is a candidate: the catalogue's domain, app and service entries, and the latest mapping for each member and label whose member identifies the activity. The most specific candidate wins (`Matcher::specificity`: a section, then a domain, then an app, then a service; within a kind the longer name, so a subdomain beats its parent). At equal specificity a person's mapping beats the catalogue, and of two mappings the later by `received` time, then event id, wins. A removal rules its label, and the categories under it, out for every less specific candidate.

- **Own labels** (`Labeler::own`) are the catalogue's alone. They go on recorded events and on the activities the engine decides about, so a mapping reaches rules only through the engine, on each rule's terms. Before, recorded and decided labels had mappings applied, so a removal mapping loosened a block at once through the activity's own label.
- **Labels people see** (`Labeler::labels`) apply the mappings when usage is read: summaries, detail, totals and explanations. A mapping changes them at once, for past usage too.
- **Which mappings are shown.** An add if its sender may add blocks (capped or not), a removal if it may add allows, and anything a device sent. The engine applies its own checks, including decision F for capped clients.

### Mappings from apps and agents

A device keeps a `core/mapping` from an app or agent if the sender's grant at `received` allows it: an add needs `add_block`, capped or not, and a removal needs `add_allow` (`mast_view::ingest::check_rules_stream_capability`, which the browser runs too). Anything else is dropped and counted, as are a mapping that doesn't parse and, from a device, one whose member isn't an app, domain, service or section (`Mapping::validate`). What a kept mapping does then depends on where it is read:

| Where | Reads mappings | A capped client's add |
|---|---|---|
| Rules: `decide`, `evaluate`, `rules`, aggregates (`mast-engine`) | each against each rule, on that rule's terms | counts against a block's target only if the block is within the sender's cap (retirable, delay within it, no `not_before` or approver: decision F). Where an add loosens (an exception of a block on everything, or an allow's target) it counts as an allow would, which needs `add_allow` and the block's delay |
| What a lock-out lets through, its action's `allow` (`Engine::lock_out_lets_through`) | as the block's exceptions | loosens, so it is an allow: never from a client without `add_allow`, and from one with it only after the block's terms (at once if received no later than the block) |
| The guard's domains for a block on a service or category (`enforce::candidate_domains_for_label`, then `Engine::decide` per block) | every kept add is a candidate; the engine keeps a domain only if it restricts it under that block | only blocks within the cap get the domain |
| Labels people see (`Labeler::labels`, by specificity) | every kept mapping, at once | shown, though a block beyond the cap doesn't count it. A rule's "What counted" (`GET /rules/{id}/explain`) is the engine's, so it shows what really counted |
| Recorded events and the activities the engine decides about (`Labeler::own`) | none: the catalogue only | none |

The rule is that nothing but the engine turns a mapping into enforcement, and the engine reads each mapping against the block it would change, in the direction it would change it. A stricter change counts at once within the sender's cap; a looser one waits like an allow. Display is the only place a capped client's add reaches beyond its cap, and display never feeds back into rule matching. Before this, the node dropped every mapping from a client whose `add_block` was capped, or which couldn't add allows; and a lock-out's own `allow` list took mapped domains at once, so a device's mapping could widen a lock-out at the network level without waiting.

The node, `mast-view` (and so `mast-web` in the browser) share the ingest check, the labeler and the engine, so the three agree. Android runs the same node through `mast-ffi`.

### Proposed mappings

A `core/proposal` may carry a `mapping` (`docs/protocol.md`). `GET /proposals` gives each such item a `mapping_effect`: the member's labels as people see them now (for an app or a domain), the blocks it would bring the member under, and those it would take it out of, each with its retirement delay. `mast_view::Reader::mapping_effect` works this out on a copy of the engine with the mapping added as if a device of the account had made it now, comparing which blocks match the member with and without it at a time past every block's delay, so changes already waiting don't show as this one's. Blocks that need an approver's say or can't be retired never let the member out, so they aren't listed under `takes_out_of`. Accepting the proposal makes this device's own `core/mapping` (`Node::change_mapping`), which counts from when the relay receives it, against every block, whatever the proposer's grant.

## Pruning and retention

The node runs `Engine::prune(&facts, &now, &Retention::default())` (9-day default retention window, plus any longer active rule windows) 30 seconds after start and once every 24 hours, persisting the prune timestamp (`node/pruned_at`) and exit memory. After a prune at time `T`, `State::engine_now()` clamps the time passed to the engine to at least `T` (across restarts too), upholding `Engine::prune`'s monotonicity assumption.

Where the line sits between what the engine keeps and what SQLite keeps for local history views:

- **Replayed into the engine on start-up (`engine_pruned = 0`):** everything `Engine::prune` keeps (rules, retirements, cancellations, mappings, approval attestations, unsent events, latest per-sender coordination state, the last 9 days of history, and any longer window an active rule reads), plus `core/directory` (which `rebuild_engine` reads to restore `ext` stream ownership).
- **Kept in SQLite for local history views, skipped on engine replay (`engine_pruned = 1`):** detailed history (`core/foreground`, `core/presence`, `core/usage`, `core/session`, `core/notification`, `core/receipt`, `core/report`, answered `core/proposal`, `app.*`, etc.) for **90 days** (`HISTORY_RETENTION_MS`), matching the dashboard's 90-day History screen and `GET /usage/*` / `GET /events` queries.
- **Never pruned:** attestations in the account's `rules` stream (acceptances and the uses of a way through). The rules log counts every event there, so deleting one would make this device look as if it were missing rules.
- **Kept permanently in SQLite (skipped on engine replay):** `core/capabilities` (slotted, one per device, for `GET /devices`), `core/total` (slotted daily category/service totals for long-term summaries), open (unanswered) `core/proposal` events, and the `proposal_accepted`/`proposal_declined` attestations for any proposal still in the store.
- **Deleted from SQLite:** ephemeral coordination events (`core/heartbeat`, `core/contribution`, `core/snapshot`, `core/context`) as soon as `Engine::prune` drops them, and detailed history events once they are older than 90 days. This keeps both start-up replay time and database size bounded.

**On the relay** (`docs/protocol.md`, "Pruning"; `crates/mast-node/src/retention.rs`). After each daily prune the node signs a prune record for its own `detail` stream, with `before` at the lowest `seq` among its own events there that it still stores, and sends it with `Node::send_prune_watermark`. The record's `issued_at` is the relay's own `GET /time`, not the node's clock, so a device whose clock is far off can still prune. Everything it keeps, 90 days of history and whatever a long-window rule pins, is at or above that, and the relay also keeps anything it stamped in the last 90 days, so the relay deletes only what this device has already deleted. If it stores none of its own `detail` events with a `seq`, `before` is one past the newest `seq` it knows. When the relay refuses a send for quota, the send loop sends the watermark at once, at most once an hour (`node/prune_sent_at`), rather than waiting for the next day. A relay from before pruning answers `not_found`, which the node takes as nothing to do.

The node also checks the prune records the relay lists with the grants, on each account refresh. A record that verifies under an issuing device grant its client held at registration, and names any stream other than that client's own `detail` stream, is kept under `node/misused_prunes`, and from then on that client counts as missing rules (`Facts::rules_missing`), which blocks everything no allow lifts. It is never forgotten: what the relay deleted can't be brought back.

**Clearing a revoked app's or agent's stream** (`docs/protocol.md`, "Clearing a revoked client's stream"; `Node::clear_revoked_streams`). Right after `revoke_device`, and after each daily prune for any it couldn't do then, the node signs a prune record with itself as `issuer` for every revoked app and agent whose own `ext` stream (the one derived from its client id, which its grant lets it append to) nobody has cleared, with `before` at 2^53 − 1, and sends it. The relay deletes that client's events there, whatever their age, which frees the share of apps and agents. The node remembers the clients cleared (`node/cleared_clients`), including those it learns of from another device's listed record, so it asks once. Apps and agents admitted before `ext` ids were derived have a random stream and are skipped. Only a device that may issue does this. A listed clearing record is checked like a prune record: if its client wasn't an app or agent revoked by `registered_at`, or the stream isn't that client's derived `ext` stream, its issuer goes under `node/misused_prunes` and counts as missing rules.

What the person sees: nothing more than revoking shows today. `mast device revoke` and `POST /devices/{id}/revoke` answer as before, once the revocation is registered; clearing happens after that and its failure doesn't fail the revocation. Where a web app or another SDK client had been refused for the share of apps and agents, it can send again once the stream of the revoked one is cleared.

## Ways through

A block made on Android can have a way through: passes, an ask that opens after a wait, an NFC tag, or time earned in other apps. The rule carries it as an `unless` over `core/attestation` events with an exit grant (`docs/engine.md`, "Exits"); `mast_view::ways` reads it back into a `WayThrough` (`way_of`, which accepts only exits that rebuild byte for byte) and works out its state for a screen (`Reader::way_state`): uses counted in the cap's day or week, when an ask opens, how much has been earned today, and whether a use waits for the relay. `rules` fills `RuleState::way_through` with that state for every live rule that has one.

`use_way` (a pass, an ask, or a claim of earned time) and `scan_tag` are the only ways to record a use (`crates/mast-node/src/ways.rs`). Under one lock on the node's state, so two uses can't both pass the cap, the node:

- finds the rule among those that apply, and refuses one whose subject isn't this device's person;
- refuses a use of the wrong kind, a tag other than the rule's, or a scan on a device other than the one that made the rule;
- refuses an ask while one is waiting, a use while the last one waits for the relay, and a use past the cap;
- refuses a claim of earned time until this device's own use of the earning apps or categories today reaches the rule's minutes;
- then records the attestation in the account's `rules` stream, evaluates, and sends at once.

The dashboard's "Use a pass…" is tested against a real standalone `mastd` (`web/e2e/device.spec.ts`): the pass opens the block on the device, the count on the page goes down, and `mast rules` agrees. "Ask to open it" and "Use it now" are tested against the demo's fake backend only.

The engine counts such an attestation only from a device of the subject in `rules` (or `state`, where Android recorded them before), so nothing else can open a way through. What the node can't stop is a person forging their own device's events with its key or by editing `node.db` (`docs/security.md`, "What Mast does not try to stop"). A tag is a speed bump, not a lock: its id is in the rule, and a writable tag can copy it.

## Standalone mode

A node with no account works the same way with a loopback in place of the relay: "sending" stamps `seq` from a local counter and `received` from the node's clock. Nothing else in the node knows the difference. A standalone node still has a full set of account material (identity, account id, person, secret and stream keys, made exactly as for a new account but never registered), so its events are sealed and stored like any other.

A standalone device sends nothing anywhere unless the person turns on keeping time with a relay (`POST /clock/relay`, `mast time-relay`, `NodeConfig::with_time_relay`, off by default through `DEFAULT_TIME_RELAY`). Then it asks that relay `GET /v1/time`, unauthenticated, and nothing else; see "Time".

A standalone device can later create or join an account. It keeps its identity; everything else comes from the new account. Events made standalone stay in the store but belong to streams the new account doesn't have, so they no longer count. Because of that, setup is refused while the device has any block that hasn't retired: moving onto an account would silently drop it, which would loosen things.

## Time

Rules are evaluated at the node's estimate of the relay's clock (`crates/mast-node/src/clock.rs`). It is an anchor plus the time elapsed since on the boot-time clock (`CLOCK_BOOTTIME` on Linux and Android, which counts suspend and can't be set). The wall clock never moves it, so setting the device's clock ahead doesn't shorten a wait (`docs/security.md`, finding 1).

- **Restarts.** The estimate is saved every tick and after each measurement, with the boot clock's reading and the boot it was taken in (`/proc/sys/kernel/random/boot_id` on Linux and Android). After a restart the node resumes from the saved time plus what the boot clock can vouch for since (decision A, as revised):
  - In the same boot (the process stopped and started, the app was killed or updated, `mastd` restarted) the boot clock kept counting, so nothing is lost.
  - After a reboot the boot clock counts from the boot, which came after the save, so the time since the boot counts and the time from the save to the boot doesn't.
  - With no boot id (Windows and macOS, where the running clock is `Instant` and starts with the process, or Android if the file can't be read), a boot clock behind the saved reading must have started after the save, so its reading counts; one at or ahead of it gives the difference, which is everything in the same boot and less than really passed otherwise. On Windows and macOS this means a restart of the service loses the time it was stopped, as a reboot does.
  - State saved before this resumes as it did then, counting nothing since.
  The wall clock plays no part, so setting it gains nothing. What the boot clock can't vouch for (by the wall clock, the time from the save to now less what was counted) is the time this device couldn't count, which only a measurement can make up. With no account and keeping time with a relay off, nothing makes it up: a device that is often off waits longer for a delay, and schedules and the day's reset come late by the time lost. `status.clock.ahead_ms` shows how far behind the device's own clock the estimate is. The loopback stamps from this estimate and never earlier than its previous stamp.
- **Measurements.** With an account, the node measures the relay's clock from `GET /v1/time` at start, on every reconnect and when the wall clock jumps (decision C). With no account and keeping time with a relay on, it measures that relay the same way: at start, every hour, with backoff from 5 seconds to 10 minutes while it fails, and when the wall clock jumps. The request is unauthenticated, made with a key generated for it and thrown away, so it carries nothing about the device. The estimate follows a relay that is behind it, which is stricter. It follows one that is ahead only by 2% of the running time since the previous measurement, for clocks that run at slightly different rates, plus the time the device couldn't count: how long it was off by the wall clock across a restart (never counting time the wall clock was set back), and, on platforms whose monotonic clock doesn't count suspend, the wall clock running ahead while it slept. The first measurement after creating or joining an account is taken whole, and so is any measurement on a device with no account that holds no block in force: neither has anything to protect yet. A device with no account always keeps count of the time it couldn't count, even with keeping time off, so turning it on later can make up what was lost before; state saved before that count existed starts it at how far the estimate is behind the wall clock. A relay further ahead than that, or more than two minutes behind, is recorded as a `tamper` receipt.
- **What a measurement does to rules.** A measurement after hours off moves the estimate forward by hours at once, and the node evaluates at the new time straight away. Rules are evaluated at a moment, not stepped through, so a schedule entered while off is in force and one entered and left while off never was; a day boundary crossed starts the day's count over; a wait that ended while off has ended. Usage isn't counted for the jump: the tracker's interval ended at the last report before it, and a report more than the merge window later starts a new one. What was counted before keeps its times, so it isn't counted again in the new day. A measurement that moves the estimate back is followed, and intervals never overlap (a report earlier than the newest interval's end is taken at that end). `a_measurement_after_time_off_skips_nothing_and_counts_nothing_twice` in `node_tests.rs` walks through this.
- **Stamps.** An event stamped more than five minutes ahead of what the device can account for (the estimate plus the uncounted time) is dropped.
- A wall clock that moves back more than two minutes while standalone is recorded as a `tamper` receipt.

## Trust

- An incoming event counts only if its sender has a valid grant at the event's `received` time and the signature verifies. Anything else is dropped and counted.
- When the node learns of a revocation, it deletes stored events whose sender wasn't valid at their `received` time under the new revocation, and rebuilds the engine. A revocation that takes effect in the past therefore also removes what the client sent since.
- Rule capabilities come from the sender's grant and are passed to the engine; additionally, incoming `rules` stream events (`core/rule`, `core/retire`, `core/cancel`, `core/mapping`) from non-device or capped clients that exceed the sender's grant (e.g. a block over `max_retire_ms` or with `not_before`/`approver`, an unauthorized allow, retirement or cancellation, an add to a label without `add_block`, or a removal without `add_allow`) are dropped and counted in `dropped`. A capped client's add to a label is kept; the engine counts it only within the cap (see "Mappings from apps and agents").
- **Rules logs** (`docs/protocol.md`, "Rules log"). Each heartbeat carries the log of the stamped `rules` events this device has sent. On each heartbeat or counted `rules` event from another device, the node checks whether it holds that device's latest log: the events stored, together with those read and refused (kept under `node/rules-refused`). A store error counts as not holding it. Devices it doesn't hold go in `Facts::rules_missing`, which the engine turns into a block on everything. After each account refresh with any device missing, and every 30 seconds while any is (`CATCH_UP_EVERY`), the node reads the `rules` stream from the start and stores what it lacks, so the block lifts by itself within about 30 seconds of the relay handing the events over. Before, it waited for the next account refresh, up to 15 minutes. `mast-node-e2e` checks this against a proxy that withholds one device's `rules` events from another and then stops: the other blocks everything, including apps no rule names, and lifts it about 20 seconds after. Counted events must stay in the store; pruning never removes them.
- Events in `ext` streams are served with `"trusted": false` and never change a rule. `core/proposal` events in `ext` streams surface in the proposals inbox and only take effect when accepted on a device.
- **The cut-off for version 1 grants** (`docs/protocol.md`, "Grant version 1"). The node saves `GrantSet::first_v2` once it knows it (`node/first_v2`, written on save, on load and after each account refresh) and pins it before adding stored grants on every load, so a relay can't move it by listing the grants differently, earlier or later. A listing that contradicts it (`mast_crypto::CutOffDispute`: a version 2 grant listed before the cut-off, or a version 1 grant listed at or after it) is recorded as a `tamper` receipt on each account refresh and not followed. A device that has never seen a version 2 grant has nothing pinned and takes the relay's order, as does one that joins now.
- The node never sends plaintext, the account secret or a private key anywhere but the local store.

## Key storage

Device private keys (signing and encryption), the account secret and stream private keys go through `mast_store::SecretStore`. Hosts can inject a platform-backed store with `NodeConfig::with_secrets`; if a database already has plaintext rows in SQLite's `secrets` table, `Node::open` migrates them into the injected store and deletes the SQLite rows before continuing.

- **Android** (`android/` via `mast-ffi`'s `SecretStoreCallback`): secrets are wrapped with an AES-256-GCM key held in the Android Keystore (`KeystoreSecretStore`), with each key name bound as AAD, and stored as ciphertext in app-private preferences.
- **Linux** (`mastd`): leaves the default `SqliteSecretStore`, keeping secrets in the `secrets` table of `$XDG_DATA_HOME/mast/node.db`. Today those keys are protected by Unix filesystem permissions (`node.db` is created mode `0600`, `mastd.service` sets `UMask=0077`), OS user isolation, and full-disk encryption where configured. Any process running as the same user can read `node.db`, just as it can already talk to the mode-`0600` local API socket. OS keyring or TPM backing can be plugged in later via `NodeConfig::with_secrets`.

## Account setup

- **Create:** make an account id, a person key and account secret (keeping the device identity); derive the person id from the key; self-issue the root grant, sign it with the person key as well, and erase the key; create the account on the relay; derive the core stream ids; make, announce and self-wrap a key for `summary`, `rules`, `state` and this device's `detail` and `ext` streams.
- **Join:** put a pairing request (`kind: device`) in the mailbox; poll every two seconds for up to ten minutes for the response; check that the grant it carries is registered and valid; fetch grants, stream key records and the keys wrapped to this device; make this device's `detail` and `ext` streams and wrap their keys to every client that may read them. A revoked device may rejoin via `start_pairing`: it generates a fresh client identity (since the relay permanently rejects its revoked id), preserves the unretired-blocks invariant against switching to a different account, clears revoked state on completion, and reconnects.
- **Inspect and admit:** `inspect_pairing` reads the waiting request for a code and returns its client id, claimed kind and name without admitting it. `accept_pairing` verifies the requested kind matches, issues and registers the grant (full `issue: true` grant for a `device`, or a limited `issue: false` grant from `GrantSpec` for an `app` or `agent`), creates and announces the client's `ext` stream (for `app`/`agent`, with the id derived from the client, `mast_crypto::ext_stream_for`) and names it in the answer's `ext_stream`, wraps only the stream keys the grant permits the client to read, and answers the mailbox.
- **Names:** grants carry none. Each device names itself, and the apps and agents it admitted, in its `core/directory`, published with its capabilities and after admitting a client; the roster keeps the newest accepted name per client (`docs/protocol.md`, "Names").
- **Cancel:** `cancel_pairing` stops a pairing or invitation this device is waiting on. It takes the setup lock, so a pairing that has started joining finishes first; it writes a withdrawal in the mailbox side the other device would answer in (`docs/protocol.md`, "Withdrawing"), tells the waiting task to stop, and forgets the pairing. The waiting task checks again under the setup lock before it joins, so a cancelled pairing never joins, and nothing about the device changes: a rejoining device's fresh identity is only kept once a pairing succeeds. If the relay can't be reached the device stops anyway and says the mailbox wasn't closed; if the other device has already answered, cancelling is refused and the device joins. `accept_pairing` and `admit_person` refuse a pairing whose answer side is already written, and revoke the grant they registered if it is written by the time they answer.
- **Add a person:** on a root, `invite_person` puts an invitation in the mailbox and returns its code. On the new person's first device, `join_as_person` reads it, makes a person key, signs its own `device` grant with it (every right, `issue`, no expiry), erases the key and answers; it then polls the grant mailbox as a joining device does. Back on the root, `admit_person` reads the answer, checks that it asks for exactly that and that the person signature verifies, countersigns, registers the grant, wraps the stream keys and answers. The new device checks the grant is the payload it signed and joins. A device of the new person then admits further devices, apps and agents for that person as any device does (`docs/protocol.md`, "Adding a person").
- **Revoke:** register a revocation (for a device, app or agent), apply it locally (see Trust), then rotate every stream key this device announced to a new epoch wrapped to the remaining readers, and publish a heartbeat in the new epoch. Other devices see the unknown epoch, refresh, and learn of the revocation. For an app or agent, the node then clears its own stream on the relay (see "Pruning and retention").

Setup is serialised, and a node keeps its identity, account, keys, cursor and rules across restarts: the engine is rebuilt by replaying the store, and which exits this device has seen open (the engine's memory of them, which would otherwise be lost and make things stricter) is saved at shutdown and restored.

## API

`Node` is a cheap-to-clone `Send + Sync` handle. Every operation of [the local API](local-api.md) is one async method taking and returning the `mast-api` types (re-exported as `mast_node::api`), and `Node` implements `mast_api::Backend` with them (`crates/mast-node/src/backend.rs`), which is how `mastd` serves it. Errors are `NodeError`; `code()` gives the local API error code (`bad_request`, `forbidden`, `not_found`, `conflict`, `unavailable`, `internal`), and `NodeError` converts to `mast_api::ApiError` with that code. A relay error maps to the nearest code: a refused credential is `forbidden`, a network failure `unavailable`.

```rust
// Lifecycle
NodeConfig::new(data_dir, device_name, zone, platform: Arc<dyn Platform>) -> NodeConfig
NodeConfig::with_clock(self, clock: Arc<dyn Clock>) -> NodeConfig
NodeConfig::with_secrets(self, secrets: Arc<dyn SecretStore>) -> NodeConfig
NodeConfig::with_time_relay(self, relay: Option<String>) -> NodeConfig  // default until the person chooses; DEFAULT_TIME_RELAY (None)
Node::open(config: NodeConfig) -> Result<Node>
Node::run(&self) -> Result<()>            // until shutdown; flushes the tracker and the outbox; reusable after shutdown
Node::shutdown(&self)
Node::set_zone(&self, zone) -> Result<()>
Node::refresh_capabilities(&self) -> Result<bool>

// Status and setup
Node::status(&self) -> Result<Status>                                     // GET /status
Node::create_account(&self, CreateAccount) -> Result<AccountCreated>      // POST /account
Node::start_pairing(&self, StartPairing) -> Result<PairingStarted>        // POST /pairing/start
Node::pairing_state(&self) -> Result<PairingState>                        // GET /pairing
Node::inspect_pairing(&self, InspectPairing) -> Result<PairingPreview>    // POST /pairing/inspect
Node::accept_pairing(&self, AcceptPairing) -> Result<PairingAccepted>     // POST /pairing/accept
Node::invite_person(&self) -> Result<PairingStarted>                      // POST /persons/invite
Node::join_as_person(&self, JoinAsPerson) -> Result<PairingStarted>       // POST /pairing/join
Node::admit_person(&self, AdmitPerson) -> Result<PairingAccepted>         // POST /persons/admit
Node::cancel_pairing(&self) -> Result<PairingCancelled>                   // POST /pairing/cancel
Node::set_time_relay(&self, Option<String>) -> Result<ClockStatus>       // POST /clock/relay
Node::devices(&self) -> Result<Devices>                                   // GET /devices
Node::revoke_device(&self, ClientId, Option<TimeMs>) -> Result<DeviceRevoked>  // POST /devices/{id}/revoke (None: now)

// Usage and events
Node::usage_summary(&self, UsageSummaryQuery) -> Result<UsageSummary>     // GET /usage/summary
Node::usage_detail(&self, UsageDetailQuery) -> Result<UsageDetail>        // GET /usage/detail
Node::query_events(&self, EventsQuery) -> Result<Events>                  // GET /events
Node::add_event(&self, NewEvent) -> Result<Recorded>                      // POST /events
Node::watch(&self) -> broadcast::Receiver<WatchMessage>                   // GET /watch

// Rules
Node::rules(&self) -> Result<Rules>                                       // GET /rules
Node::add_rule(&self, NewRule) -> Result<RuleAdded>                       // POST /rules
Node::add_rule_from_template(&self, Template) -> Result<RuleAdded>        // POST /rules/from-template
Node::retire_rule(&self, RuleId) -> Result<RetireStarted>                 // POST /rules/{id}/retire
Node::accept_rule(&self, RuleId) -> Result<RuleAccepted>                  // POST /rules/{id}/accept
Node::explain_rule(&self, RuleId) -> Result<RuleExplanation>              // GET /rules/{id}/explain
Node::cancel_retirement(&self, EventId) -> Result<Recorded>               // POST /retirements/{event}/cancel
Node::change_mapping(&self, Mapping) -> Result<Recorded>                  // POST /mappings
Node::decide(&self, DecideQuery) -> Result<Decision>                      // GET /decide
Node::add_attestation(&self, Attestation) -> Result<Recorded>             // POST /attestations
Node::use_way(&self, RuleId, WayUse) -> Result<WayUsed>                   // POST /rules/{id}/way
Node::scan_tag(&self, RuleId, &str) -> Result<WayUsed>                    // Android's tag reader only

// Proposals
Node::proposals(&self) -> Result<Proposals>                               // GET /proposals
Node::accept_proposal(&self, EventId) -> Result<ProposalAccepted>         // POST /proposals/{event}/accept
Node::decline_proposal(&self, EventId, DeclineProposal) -> Result<Recorded> // POST /proposals/{event}/decline

// Browser extension
Node::browser_observation(&self, BrowserObservation) -> Result<BrowserDecision> // POST /browser/observation
Node::browser_heartbeat(&self, BrowserHeartbeat) -> Result<BrowserHeartbeatAck> // POST /browser/heartbeat

// For drivers, tests and diagnostics
Node::observe(&self, Observation) -> Result<()>   // what run does with each observation
Node::record_receipt(&self, Receipt, Option<TimeMs>) -> Result<Recorded>
Node::record_report(&self, Report, Option<TimeMs>) -> Result<Recorded>
Node::import_observations(&self, Vec<Observation>, TimeMs) -> Result<usize>
Node::tick(&self) -> Result<()>                   // what run does every 15 s
Node::evaluate(&self) -> Result<()>
Node::flush_outbox(&self) -> Result<usize>
Node::refresh_account(&self) -> Result<()>
Node::prune(&self) -> Result<PruneReport>
Node::send_prune_watermark(&self) -> Result<Option<PruneResponse>>
Node::clear_revoked_streams(&self) -> Result<Vec<(ClientId, PruneResponse)>>
Node::device(&self) -> Result<ClientId>
Node::facts(&self) -> Result<Facts>
```

Details the local API leaves open:

- **Rules.** `add_rule` fills a missing `id`, `owner` or `subject` (this device's person) and refuses an owner other than this device's person, since nothing would honour it. Rules, retirements, cancellations and mappings are sent at once rather than at the next flush, so an allow's delay starts counting and other devices hear promptly. `rules` lists a rule this device made that the relay hasn't received yet without `received`; an allow isn't in force until it has been received.
- **Retirement state.** The engine knows only whether a rule is retired, so the node works out each pending retirement from the store: a `core/retire` from the rule's owner that hasn't been cancelled takes effect at its `received` time plus the rule's delay, no earlier than `not_before`, and, with an approver, no earlier than the approver's approval (an approval attestation whose subject is the retire event). `retire_rule` reports that time estimated from now, or none while an approval is missing.
- **Usage.** Totals and intervals come from each device's own `detail` stream and are clipped to `[from, to)`.
- **App events** go to this device's `ext` stream, which is listed in its `core/directory`. `core/proposal` events go there too, after `NewEvent::check`.
- **Attestations** go to the `state` stream. `add_attestation` refuses the kinds `pass`, `scan` and `earned`, which only `use_way` and `scan_tag` record (see "Ways through").
- **Proposals.** `proposals` lists `core/proposal` events from `ext` streams that have no `proposal_accepted` or `proposal_declined` attestation in `state` from a device, with what a proposed mapping would do (see "Proposed mappings"). `accept_proposal` applies the proposed add, retirement and mapping with this device's rights and normal retirement delays and records `proposal_accepted`; `decline_proposal` records `proposal_declined`.
- **Watch** sends `WatchMessage`s: each stored event, a `decision` when what is enforced on the app in front changes, and `rules` when rules or the blocks/allows in force change (including timer and lift transitions, so the browser native host pushes an immediate re-check). A slow subscriber that falls behind skips what it missed.
- **When a block ends.** Each app directive carries `until`, the time the block is expected to stop restricting if nothing else changes, so the platform can tell the person ("until 04:00"). The node finds it by stepping a copy of the engine through its `next_change` times, up to a week ahead; none means until further notice, such as a block that lasts until it is retired.

## Testing

`mast_node::testing::FakePlatform` records directives instead of carrying them out, and `FakeClock` lets tests move time by hand. Unit tests in `crates/mast-node/src/node_tests.rs` drive a standalone node through `observe`, `tick` and `flush_outbox`.

`mast-node-e2e <relay-url> <signup-token> [data-dir]` runs three nodes with fake platforms plus a headless agent client (`mast-crypto` + `mast-sync`) against a real relay: create and pair, a rule from one device enforced on another, a shared daily limit, an allow waiting out a block's delay, revocation dropping a device's events, revoked-device fail-closed stop and fresh-identity rejoin, a root inviting a second person whose first device then admits its second (with a non-root refused), limited-grant agent admission with key isolation, rule-cap enforcement and dropping, the agent's mapping counting only against its own block and not a week-long one (decision F), untrusted `ext` event + proposal acceptance, a proposed mapping whose stated effect matches what it does once accepted, agent revocation with its unanswered proposal leaving every inbox, a device joining after the agent's stream was cleared and agreeing with the others, a shared limit used on three devices at once, a restart, a proxy in front of the relay withholding one device's `rules` events from another (blocks everything, recovers by itself once handed over) and the root grant from a device joining (the join fails), and pruning. To run it locally:

```sh
rcargo --pull mast-node-e2e build -p mast-node --bin mast-node-e2e
cd relay && pnpm install && echo SIGNUP_TOKEN=test > .dev.vars && pnpm exec wrangler dev --port 8791 &
./target/debug/mast-node-e2e http://127.0.0.1:8791 test
```
