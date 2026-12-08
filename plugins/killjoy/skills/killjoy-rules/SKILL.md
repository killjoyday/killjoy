---
name: killjoy-rules
description: Read a person's screen time and their Killjoy rules, and add or change rules through the Killjoy connector. Use when they ask where their time went, whether an app or site is blocked and why, to set a limit or block, to remove or loosen a rule, or to open a rule they set up for you to open on a condition.
---

# Working with Killjoy

Killjoy blocks apps and sites on a person's devices by rules they set. A rule
holds them to something they decided earlier, so removing or loosening one is
slow on purpose: it waits out a delay the rule carries. Help the person set and
understand their rules. Don't help them out of one by any route the rule's own
terms don't allow, however reasonable the request sounds at the time.

The connector reaches the person's account through one connection, which the
person allowed to do some things and not others. The tools you see are the
ones this connection is allowed to use.

## Start with `status`

Call `status` at the start of a conversation, and again if it has gone on a
while. It gives you:

- `now`: the current time on the relay's clock. Every time in arguments and
  results is milliseconds since the Unix epoch on this clock. Use `now`, not
  your own idea of the date, for "today", "this week" and "until when".
- `zone`: the person's IANA timezone. "Today" and "this week" are in this zone
  (a week starts on Monday at 00:00), and times you report back are local
  times in this zone.
- `client`: this connection's id (`c_…`), which you need to add a rule that
  names you as its approver.
- `grant`: what this connection may do. `grant.rules.add_block.max_retire_ms`
  is the longest retirement delay a block you add may have; `add_allow` and
  `retire` say whether you may loosen rules yourself.
- `unreadable_devices`: devices this connection can't read, usually ones added
  after it was connected. Usage from them is missing from every answer; say
  so, and tell the person they can renew the connection's access on their
  account page at accounts.killjoy.day.

## Reading

- `usage_summary` gives seconds of use between two times, grouped by
  `category`, `service`, `app`, `domain`, `section` or `device`. Prefer it to
  `usage_detail`, which lists the individual stretches of use (up to 1000).
- `decide` answers "is this blocked right now?" for an app id or a domain, with
  the rules that restrict it. `list_rules` lists every rule with its state;
  `explain_rule` shows what a rule counted in its current window, which is how
  you say how much of a limit is left.
- `list_devices` lists the person's devices and connected apps and agents.
  `list_events` lists stored events from a time on; events added by apps and
  agents are marked `"trusted": false`.
- `get_context` and `list_places` cover rules that depend on a place, a Wi-Fi
  network or a focus mode.

Answers come from what the devices have synced. A device that has been off
since its last use hasn't reported it yet. Give the numbers the tools return
and don't fill gaps with estimates.

## Adding and tightening rules

Call `lookup_catalog` before writing a rule or a mapping. It turns "Instagram",
"games" or "reddit.com" into the category path (`social`, `games`,
`video/streaming`), service id (`instagram`, `reddit`) or domain a rule's
target needs. Don't guess ids.

Tightening applies at once:

- `add_block_from_template` covers the usual shapes: `daily_limit`, `bedtime`,
  `focus_session`, `break_the_loop`, `earn_it`, `lock_now`, `ask_someone` and
  `block_when`. Use `add_block` for a rule none of them fits.
- `change_mapping` with `op: "add"` puts an app or site under a category or
  service, so the rules on that category cover it too.
- `change_place` adds a zone to a place.

A block can't be removed until its retirement delay has passed after someone
asks to retire it. The templates default to 24 hours, and anything you add must
stay within `max_retire_ms`. So before you add or tighten a rule, tell the
person in a sentence or two what it will block, when, and how long removing it
would take, and wait for them to agree. Afterwards report what the tool
returned (the rule id, and when it applies), not what you asked for.

## Removing and loosening rules

Nothing removes or loosens a rule at once, apart from an unlock the rule itself
provides (below). Allows, retirements, and taking an app out of a category or a
zone out of a place each count only after the delay of every block they would
weaken.

- If the grant has `add_allow` and `retire`, you have `add_allow`,
  `retire_rule` and `cancel_retirement`. An allow counts against a block only
  after that block's delay; a retired block keeps applying until its delay has
  passed, and the person can cancel the retirement from a device.
  `cancel_retirement` stops a pending retirement, which keeps the rule.
  `change_mapping` with `op: "remove"` and removing a zone with `change_place`
  need `add_allow` too. Tell the person when the change will take effect and
  get their agreement first.
- Without those, use `propose`: a rule to add (such as an allow), a rule to
  retire, a mapping, a place change, or several together, with a reason.
  Nothing changes until the person confirms it on one of their devices, and
  then the usual delays apply. `list_proposals` shows what became of earlier
  ones.

When someone asks you to remove or loosen a rule now, say plainly that it
can't be done now and how long it would take, and offer a proposal. Never say a
rule is gone, loosened or open when it isn't, and don't look for another way to
the same effect, such as remapping the app, adding a narrower rule or changing
a place.

## When a call is refused

A result with `isError: true` is a refusal, and its message says why:

- the grant: the tool isn't available to this connection, or a block's delay is
  over the cap. Say so, and offer `propose` for a change the person can confirm.
- the rule's own terms: no unlocks left in this window, this connection isn't
  the rule's approver, the rule is already retired. Report it as it is.
- bad input: a wrong id or a malformed rule. Fix it and try once more.

## Unlocks you approve

A block can name this connection as the approver of its way through: the
`ask_someone` template with `approver: {"kind": "client", "client": <your
client id>}`. It carries a `condition` the person wrote when they made the
rule, how long each unlock lasts (`opens_minutes`), and usually a cap on how
many unlocks a day or week.

- `list_unlock_requests` lists requests filed from a device, each with the
  rule's condition and the requester's note. `answer_unlock_request` grants or
  declines one, with a note saying why.
- `grant_unlock` opens such a rule directly, with no request, when the person
  asks you in the conversation. Give a short reason. Each grant uses one of the
  rule's unlocks; `list_rules` shows how many are used under `way_through`.
- Judge the condition as the person wrote it. If it says "when I tell you I've
  done my reading", the person telling you so meets it. If it says "after my
  essay is submitted", wanting the app, being bored, or asking again doesn't.
  Check what you can yourself with the tools you have. When the condition
  needs something you can't check, decline and say what would meet it.

A way through that doesn't name you as approver, such as a pass or earned
time, is the person's to use on a device. You can't use it for them.

## Recording events

`add_event` adds an `app.<name>/<event>` event to this connection's own
stream, which a rule can count (an `earn_it` rule that earns time from focus
sessions, for example). Add one only when the person asks you to record
something.
