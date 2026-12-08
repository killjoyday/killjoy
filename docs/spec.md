
# Killjoy: core model

Killjoy is a screen time system built around commitments you make ahead of time. A service on each device logs usage, evaluates your rules and enforces them. A relay on Cloudflare syncs the devices but can't read what it carries. Apps and AI agents connect through an open API.

This is a draft from a design conversation on 2026-12-06. Nothing is built, and nothing here has been tested on a device. The name is a working title (see the open questions).

## The model in brief

- **Devices do the thinking.** Each device observes, evaluates rules and enforces them. The relay stores and forwards encrypted events.
- **Rules are immutable.** Adding a block is instant. Removing one happens on that block's own terms, such as a delay. Allows work the other way round.
- **Nothing compares two rules.** Whether a change takes effect now or later depends only on the operation (add or retire) and on timestamps, so rule conditions can be as expressive as needed.
- **Anything missing fails closed.** A silent device, an unreadable rule or a wrong clock makes things stricter, never looser.
- **Every client is a key holder with a grant.** That includes your devices, third-party apps and agents.

## 1. Parts

| Part | Runs on | Job |
|---|---|---|
| Core library | Every device | Event format, keys, rule evaluation, local storage, sync |
| Device service | Android, Windows, macOS, Linux, iOS, browsers | Observing usage and enforcing actions through platform APIs |
| Relay | Cloudflare (a Worker, plus one Durable Object per account) | Storing and forwarding encrypted events, checking grants, keeping time |
| Clients | Anywhere | Apps and agents that add events, read granted streams or add rules |

Each device exposes a local API with readable data. The relay's API carries only encrypted bodies.

## 2. Events

Every event has an envelope the relay can read and a body it can't.

```jsonc
{
  "id": "01JEF3K8Q2…",        // ULID, set by the sender
  "stream": "s_8f3a…",         // opaque stream id
  "sender": "c_41d0…",         // client id: a device, app or agent
  "epoch": 3,                  // which version of the stream key encrypted the body
  "slot": "b64…",              // optional: a newer event with the same sender and slot replaces the older one
  "received": "2026-12-06T21:14:07Z",  // set by the relay
  "body": "b64…",              // encrypted
  "sig": "b64…"                // sender's signature over everything except `received`
}
```

The decrypted body:

```json
{
  "type": "core/foreground",
  "time": "2026-12-06T21:10:00Z",
  "data": { "duration_ms": 300000, "app": "com.google.android.youtube", "service": "youtube", "category": "video", "section": "shorts", "audible": true }
}
```

- **Each stream has a key pair.** Anyone holding the public key can encrypt an event to it (HPKE). Only holders of the private key can read. This is what makes add-only access work.
- **The signature proves who wrote an event.** Encryption alone says nothing about the author.
- **`slot` keeps storage bounded.** The relay keeps only the latest event per sender and slot. Devices derive the slot with a keyed hash so the relay can't guess its meaning.
- **`received` is the clock for every delay.** Changing a device's clock doesn't shorten a wait.
- **Types are namespaced.** `core/*` is defined here, and `app.<name>/*` by anyone. A type only ever gains optional fields. A breaking change gets a new name.

### What is logged

| Type | Meaning | Behaviour |
|---|---|---|
| `core/foreground` | What was in front for an interval: app or domain, service, category, the section inside the app where it can be seen, whether it was playing sound or a video in view, and items scrolled past | Appended |
| `core/floating` | What was in a floating mini viewer (picture-in-picture) for an interval, and what was in front meanwhile | Appended |
| `core/presence` | Whether the person was active or idle for an interval | Appended |
| `core/usage` | A stretch of use, as devices recorded it before they recorded the two above. Still read as history | Appended |
| `core/session` | An unlock or app open and what caused it: a notification, a link or nothing | Appended |
| `core/notification` | A notification received, by app | Appended |
| `core/context` | A change of context: location label, network, calendar state, focus mode | Appended |
| `core/receipt` | What enforcement did: a block shown, an attempt against it, an action a device couldn't carry out, tampering | Appended |
| `core/report` | Something you said: a stated intent, a "worth it?" rating | Appended |
| `core/total` | One device's daily total per category and service, for reviews and dashboards | Replaced |

Devices record what they observe; usage is derived from it. Time something was in front counts as use unless presence says the person was idle and nothing was playing, or the device was locked; when in doubt it counts (`docs/engine.md`, "Usage from observation"). One function in the core does this for rules, summaries and dashboards alike, so every count can be explained from the intervals and worked out again.

Every usage record resolves to four levels (device, app or domain, service, category), so a rule can target any of them. Categories are paths: `social/messaging` is under `social`, and a rule on `social` covers it. On devices with no Killjoy service, DNS lookups stand in at service level.

Killjoy never logs content: no keystrokes, screenshots, message text or contacts. URLs reduce to domain plus section by default.

### What coordinates devices

| Type | Meaning | Behaviour |
|---|---|---|
| `core/rule` | A block or an allow (section 3) | Appended, immutable |
| `core/retire` | A request to retire a rule | Appended |
| `core/cancel` | Cancels a pending retirement or release | Appended |
| `core/release` | Gives up a revoked device's rules that devices are missing, a week after the relay receives it (`docs/protocol.md`, "Giving up a revoked device's missing rules") | Appended |
| `core/mapping` | Adds an app, domain, service or section of a service to a category or service, or removes it | Appended |
| `core/contribution` | One device's contribution to one shared rule's aggregate for the current window | Replaced |
| `core/heartbeat` | "This device's service is running", with client version, clock reading and a count and hash of its `rules` events | Replaced |
| `core/capabilities` | What this device can observe and enforce | Replaced |
| `core/attestation` | A signed statement that something happened: a tag was scanned, a task was done, a person approved something | Appended |
| `core/unlock_request` | A bound person's request for a temporary unlock of a block whose exit names an approver | Appended |
| `core/unlock_answer` | A named approver's signed grant or decline of a temporary unlock | Appended |
| `core/proposal` | A change an agent suggests, waiting for you to confirm | Appended |
| `core/snapshot` | The current rule set and windows, so a new device needn't replay history | Replaced |

### Default streams

- `summary`: daily totals. This is all most clients need.
- `detail.<device>`: usage, sessions, notifications, context, receipts and reports, one stream per device.
- `rules`: rules, retirements, cancellations, mappings, and unlock requests.
- `state`: contributions, heartbeats, capabilities, device attestations and snapshots.
- `ext.<client>`: one per connected device, app or agent, for its own events, proposals and unlock answers.

Stream names live in an encrypted directory, so the relay sees only ids.

## 3. Rules

A rule has a target, a condition, an exit condition, an action and retirement terms. The syntax below is illustrative.

```jsonc
{
  "type": "core/rule",
  "data": {
    "id": "r_01JEF…",
    "kind": "block",                       // or "allow"
    "owner": "p_self",                     // who may retire it
    "subject": "p_self",                   // whose usage it covers
    "target": { "any": [{ "category": "video" }] },
    "when":   { "aggregate": { "source": "target_seconds", "window": "day", "scope": "shared", "cmp": "over", "value": 2700 } },
    "unless": {
      "when": { "aggregate": { "source": { "events": { "type": "app.focus/session", "from": "c_focusapp", "field": "minutes" } }, "window": "day", "cmp": "at_least", "value": 30 } },
      "grants_ms": 1800000,
      "label": "Log 30m of focus",
      "url": "https://focus.example/"
    },
    "action": [{ "do": "slow_network", "kbps": 150 }, { "do": "block" }],
    "time":   { "zone": "Etc/UTC", "day_resets": 240 },
    "on_silence": { "policy": "count_as_usage" },
    "min_version": 1,
    "retire": {
      "delay_ms": 86400000,
      "or_event": { "type": "app.pay/buyout", "from": "c_payapp", "matching": { "rule": "r_01JEF…" } }
    }
  }
}
```

**Target.** Any level of identity, a section, a set with exceptions ("everything except phone and maps"), or a selection made on one device that the rest of the system can't read (needed for iOS).

**`when`.** Three kinds of condition, combined with and/or:

- **Aggregate:** a sum or count of matching events over a window, compared with a threshold. This covers daily limits, per-session caps, launch limits, "15 reels in a row", "3 opens in 10 minutes" and focus minutes earned.
- **Schedule:** times and days. "Lock me for two hours now" is a schedule that starts now.
- **Context:** location label, calendar state, focus mode, device, or how the session started.

**`unless`.** The exit. It uses the same condition language over signed events from named senders: a scanned tag, a payment receipt, a partner's or agent's unlock grant, focus time earned. An exit lifts only its own rule, for the time the rule fixed when it was made. Exits are events, so they sync across devices and can themselves be counted ("three emergency unlocks a week").

**Unlock grants.** One standard mechanism handles exits where someone other than the bound person decides — an AI agent the person connects over MCP/SDK (Killjoy itself contains no AI) or a partner on the account. When making a block, the person names an approver (a specific `app`/`agent` client or a `person`), writes the plain-text condition the approver should check (stored in `unless.label`, never interpreted by Killjoy), and fixes the unlock duration and optional daily/weekly cap. Asking from a block screen writes a `core/unlock_request` to `rules`; the approver reads only the rule and the request (no usage data unless separately granted) and replies with a signed `core/unlock_answer` (`grant` or `decline`) in its own `ext` stream. An unanswered or declined request leaves the block in place. Future paid exits fit the same shape: a payment service client emits `core/unlock_answer` (`grant`) once paid. See `docs/protocol.md`, "Unlock grants".

**Action.** A list in order of preference. Each device uses the first one it can enforce and records a receipt if it can enforce none.

| Group | Actions |
|---|---|
| Inform | A notice or running timer |
| Friction | A wait, a stated intent, a task |
| Degrade | Grayscale, a slowed network, a hidden section, held notifications |
| Block | An app, site, section or whole service |
| Lock out | The whole device except an allowlist, with the screen off and the app closed |

**Time.** Each rule states its time zone (fixed, or following the device) and when its day resets.

**Retirement terms.** A delay, a fixed end date, or approval by a named person (all primary terms that are set must be met), plus an optional `or_event` buyout matching a signed `app.*` event from a named client (such as a payment receipt) that retires the block immediately as an alternative. Only the rule's owner can start a retirement. Because owner and subject are separate, a partner-held commitment and a parent's rule for a child need no extra machinery.

### How rules combine

- **Rules never change.** An edit is a new rule plus a retirement of the old one, and both apply until the old one retires.
- **Something is blocked if any block in force matches it**, unless an allow wins against that block.

| | Add | Remove |
|---|---|---|
| **Block** | Instant | On its own retirement terms |
| **Allow** | Wins against a block only after standing for that block's delay, or after its end date or approval | Instant |

- **An allow that is older than a block wins at once.** A standing "phone and maps are always allowed" survives any new block, which also guards against locking yourself out.
- **An allow takes effect against each block separately.** It can beat a block with a 1-hour delay while still waiting on one with 7 days.
- **Cancelling a pending retirement is instant.**
- **Category and section mappings follow the same rule.** Adding a member is instant. A removal counts against each block after that block's delay, like an allow. For rules, an activity is under every label a counting mapping adds it to; for what people see, the most specific mapping wins (a section beats a domain, a domain an app, an app a service).

### What end users see

A handful of templates, each of which compiles to a raw rule: daily limit, bedtime, focus session, break the loop, earn it, lock now. Agents and power users write raw rules.

## 4. Evaluating across devices

- **Shared aggregates use contributions.** For each shared rule, every device publishes its own contribution for the current window, and each device sums what it receives. Sync lags by minutes, so very short windows are evaluated on one device only.
- **Enforcement state is derived.** Every device works it out from the same data. Nothing publishes "this rule is in force".
- **Silence has a cost.** Devices publish heartbeats. A rule's `on_silence` says what a silent device costs, such as counting its silent time as usage. A device must tell "that device is silent" apart from "I'm offline myself", or a relay outage would lock everything.
- **Unreadable rules fail closed.** A device whose client is older than a rule's `min_version` applies the coarsest block for that rule's target.
- **Clocks are checked.** Devices compare their clock with the relay's at each sync, and log and distrust a large difference.
- **Offline devices carry on.** A device with no connection enforces on its own contributions plus the last ones it saw.
- **New devices start from a snapshot.**

## 5. Permissions

| Capability | Lets a client | Enforced by |
|---|---|---|
| `append` | Add events to a stream | The relay, by token |
| `read` | Fetch and decrypt a stream | The relay, by token, plus holding the stream's private key |
| `add-block` | Add blocks, up to a stated maximum retirement term | Every device, by checking the signature and grant |
| `add-allow` | Add allows | Every device, the same way |
| `retire` | Start retiring rules it owns | Every device, the same way |

A **grant** is a certificate signed by one of your devices. It holds the client's public key, its capabilities per stream id and an expiry. The relay reads it to allow appends and fetches. Devices read it before honouring a rule event. The relay can't forge a grant, so the worst a compromised relay can do is delay or drop events.

**Persons.** Each person in an account has a key, made on their first device and used once to sign that device's grant, and their person id is derived from it. A grant names the person a client acts for, and it counts only if a device of that person issued it, or a root device did with the person's own signature. So nobody, a root included, can make a client that speaks as someone else, and a partner's approval or a rule someone else owns means what it says. A root adds a person by invitation: it shows a code, the new person's device answers with a grant its new person key signed, and the root admits it. Grants carry no names; device names travel encrypted in each device's directory, so the relay doesn't learn them.

| Client | `summary` | `detail.*` | `rules` | `ext.*` |
|---|---|---|---|---|
| Your device | read, append | read, append | read, add-block, add-allow, retire | read |
| App (add-only) | none | none | none | append to its own |
| Agent | read | none unless granted | read, add-block with a cap | append to its own, read those granted |

- **An agent's grant caps the commitment it can impose**, for example "may add blocks you can retire within 24 hours".
- **Agents never add allows or start retirements.** They file a `core/proposal`, and you confirm it on a device. The normal wait then applies.
- **`ext` streams are untrusted.** Nothing in them can change a rule. A rule can name one in its `unless` condition.
- **Revoking a client:** the relay stops accepting its token at once, and your devices rotate the keys of any stream it could read. Whatever it has already read stays read.

## 6. Enforcement by platform

This table comes from general knowledge of the platforms, not from testing.

| Action | Android | Desktop | Browser extension | iOS | Router or DNS |
|---|---|---|---|---|---|
| Friction screen | Yes | Yes | Yes | Limited | No |
| Block app or site | Yes | Yes | Sites | Yes, through Apple's Screen Time API | Whole service only |
| Block a section | Yes, but fragile | No | Yes | No | No |
| Slow network | Unproven | Yes | No | No | Yes |
| Hold notifications | Yes | Partly | n/a | No | No |
| Device lockout | Yes | Yes | n/a | Partly | Internet only |
| Screen off, close app | Yes | Yes | Closes the tab | No | No |
| Resist tampering | Strong | Weak if you have admin rights | Weak | Screen Time passcode | Router password |

- **iOS can enforce but not report.** Apple hands apps an opaque token for each app you pick and keeps usage data on the device.
- **Section blocking needs upkeep.** Detecting "Shorts" depends on each app's interface, which changes. It needs shared, versioned definitions.
- **The Play Store restricts the permissions strict blocking needs.** Curbox's Play build drops anti-uninstall for that reason, so the full Android build would ship through F-Droid or direct download.

## 7. API and agents

- **Local API.** Each device serves readable data on localhost to apps and agents holding a local token.
- **Relay API.** Append to a stream, fetch from a stream, subscribe over a WebSocket, and manage wrapped keys and grants.
- **MCP server.** It runs where the keys are: on one of your devices, or in an agent's own environment with the agent's key. Cloudflare can't host it.

| Tool | Does | Needs |
|---|---|---|
| `usage_summary(from, to, group_by)` | Totals by category, service or device | `read` on `summary` |
| `usage_detail(from, to, device?, match?)` | Individual intervals | `read` on that `detail` stream |
| `list_events(stream, from, to, type?)` | Events apps have added, marked as untrusted | `read` on that `ext` stream |
| `add_event(type, time, data)` | Adds an event to the agent's own stream | `append` |
| `list_rules()` | Rules, what is in force, pending retirements | `read` on `rules` |
| `add_block(rule)` | Adds a block, within the grant's cap | `add-block` |
| `propose(change, reason)` | Files an allow or a retirement for you to confirm | `append` |
| `list_unlock_requests(status?, for_me?, rule?)` | Open unlock requests the caller is named to approve, with each rule's written condition | `read` on `rules` |
| `answer_unlock_request(request, decision, note?)` | Grants or declines an open unlock request on a rule naming the caller | `append` on own `ext` |

Live events go through the MCP Events extension (SEP-3415, in protocol revision 2026-07-28), which lets clients subscribe and has a webhook mode: https://modelcontextprotocol.io/seps/3415-events-extension

## 8. Implementation

| Layer | Language | Notes |
|---|---|---|
| Core library | Rust | One implementation of events, keys, rules, storage and sync, compiled natively and to WebAssembly |
| Desktop service | Rust | Window tracking, blocking, local API, MCP server |
| Android | Kotlin | Accessibility service, device admin, local VPN; calls the core through generated bindings |
| iOS | Swift | Screen Time extensions |
| Browser extension | TypeScript | Page-level blocking; core as WebAssembly |
| Relay | TypeScript | Can load the core as WebAssembly to verify signatures |
| Dashboards | TypeScript | Web interface |

## 9. Product notes

- **The account is optional.** Killjoy works fully on one device without one. An account buys sync, which is the natural paid part.
- **The gap it fills** is strict locks combined with limits shared across devices. As far as I know, no current product does both.
- **The main risks** are that revenue in this market is on iOS, where Killjoy is weakest; that store policy limits Android reach; and that upkeep of platform code is a bigger commitment than the initial build.
- **First slice:** Android, Linux and a browser extension, with one shared budget and one scheduled lock, synced through the relay. Use it for a month before widening.

## Open questions

1. **Overlapping use.** Summing contributions counts time twice when two devices are active at once.
2. **Who maintains category and section definitions,** and how they are versioned and distributed.
3. **Removing a device.** It takes away a source of counts, so it probably needs a delay, but a lost phone has to be handled.
4. **Silence versus outage.** The exact test for "that device is silent" as opposed to "the relay is down".
5. **Key recovery** when every device is lost. Person keys would allow it if the person kept theirs offline instead of erasing it (`docs/protocol.md`, "Persons"); whether that is worth a long-lived secret is the open part.
6. **iOS reporting.** Whether anything, such as a threshold being crossed, can leave the device.
7. **Slowing the network on Android** through a local VPN is unproven.
8. **Rule syntax.** Structured JSON as above, or a small expression language. Either works now that nothing compares rules.
9. **Paid exits.** Who receives the money. A charity avoids the developer profiting from bypasses.
10. **The name.** "Killjoy" has not been checked for trademarks or domains. On 2026-12-06 the bare `killjoy` package names were taken on crates.io and npm, and `killjoyd` was free on crates.io. The word is also hard to search for.
