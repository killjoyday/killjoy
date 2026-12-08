# Killjoy

Killjoy blocks apps and sites on your phone, computer and browser by rules you
set, and holds you to them. A rule can't be dropped the moment it gets
inconvenient: removing or loosening one waits out a delay you chose when you
made it, which is rather the point.

This plugin connects Claude to your Killjoy account. Claude can tell you where
your time went, across all your devices, and whether something is blocked
right now and why. When you ask, it can add a block or a daily limit, which
applies at once, or suggest a change for you to confirm on one of your
devices. It can't remove or loosen a rule on the spot, so it can't be talked
out of your rules any more than you can.

You can also make a rule that Claude may open for you on a condition you write
when you make it, such as "open Reddit for 20 minutes once I've done my
reading". Claude judges that condition as written, and being asked nicely is
not the condition being met.

## Use it

1. Set Killjoy up on at least one device first, from
   [killjoy.day](https://killjoy.day).
2. Install the plugin and connect its Killjoy connector. Sign in to your
   Killjoy account and choose what Claude is allowed to do:
   - **Everything** (the default): read your usage and rules, and add blocks
     that can be removed within 30 days.
   - **Coach**: the same, with blocks that can be removed within a day.
   - **Read and ask**: read, and suggest changes for you to confirm.

   A separate switch, off unless you turn it on, lets Claude loosen rules
   itself. Loosening still waits out each rule's delay.
3. Ask, for example "How much time did I spend on social media this week?" or
   "Give me a daily limit of 30 minutes for games."

You can see and remove the connection on any of your devices or on your
account page at [accounts.killjoy.day](https://accounts.killjoy.day). Removing
it stops Claude reading anything new.

## What is included

- A connector to Killjoy at `https://mcp.killjoy.day/mcp`.
- The `killjoy-rules` skill, which tells Claude how to read your usage and
  rules, how changes and their delays work, and how to judge a condition you
  wrote.

The plugin contains no code. It runs nothing on your computer and reads none
of your files.

## Data

Tool calls and their results pass between Claude and the Killjoy connector at
`mcp.killjoy.day`, which reads and writes your account's encrypted records on
your behalf, within what you allowed. The plugin sends data nowhere else.

To do that, the connector holds a set of keys for the connection, so the
people who run Killjoy could read what you allowed Claude to read, for as long
as it stays connected. It keeps those keys, the connection's name, your
browser's time zone and a cache of the records it has read, encrypted. It
keeps no record of what Claude asked or was told: its logs note only which
tool was called, whether the call worked and how long it took. What Claude
does with the answers is covered by Anthropic's terms with you.

See the [privacy policy](https://killjoy.day/privacy), the
[connector guide](https://killjoy.day/connector) and the
[terms](https://killjoy.day/terms). For help, see
[support](https://killjoy.day/support).
