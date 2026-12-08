# Chrome Web Store listing

## Name

Killjoy Screen Time

## Summary (123 / 132 characters)

Blocks the sites you choose on the limits you set, here or across your devices, and waits out your delay before coming off.

## Description

Killjoy stops you using the websites you asked it to stop, on the limits and schedules you set, however you feel about that at the time.

A rule takes effect as soon as you add it, and removing one means asking to retire it and waiting out the delay you chose when you were being sensible (or asking someone you gave the key to). A rule can block a site, a category or a part of a site such as YouTube Shorts or Instagram Reels, make you wait before a page opens, ask why you are opening it, or leave a narrow way out with passes, a timed wait, earned time or someone else's approval.

What the extension does:

- Counts your time in active tabs, audible media and visible playing video, and shows today's total, an hourly day line, a seven-day comparison and every active rule with its progress.
- Enforces blocks, hidden page sections, wait pauses and intent prompts, and returns you to the address you tried to open once the rule lifts.
- Starts a focus session or locks the browser straight from the toolbar popup, neither of which can be ended early.
- Runs on its own in this browser, syncs with your other devices (Android or desktop) through end-to-end encrypted events, or hands off to the Killjoy desktop service when it is installed on the same computer.

Privacy:

- Your browsing history and rules stay on this browser or, when you link an account, are encrypted on your device before they reach the relay, so the relay cannot read what sites you visit or what rules you have.
- If you sign in through accounts.killjoy.day, a copy of your account's keys is kept there so new devices can join; pairing with another device or setting a passkey lock avoids that copy.
- No ads, no analytics and no third-party tracking.

## Permission justifications

- `nativeMessaging`: Talks to the local Killjoy desktop service when it is installed on this computer, so the browser reports active websites to it instead of running a separate device.
- `tabs`: Reads the active tab's URL and audible state to count website time, show what rules apply in the popup, redirect blocked pages, and return to the saved URL when a rule lifts.
- `webNavigation`: Detects navigations and single-page app route changes early so blocked sites and sections are stopped before they load.
- `idle`: Detects when the computer is idle or locked so Killjoy stops counting screen time while you are away.
- `alarms`: Schedules periodic heartbeats, rule rechecks, and sync retries while the Manifest V3 service worker sleeps.
- `storage`: Saves extension mode and setup state plus cached active restrictions (when the desktop service restarts) in `chrome.storage.local`. Local device rules, usage intervals, and cryptographic keys live encrypted inside the extension's private IndexedDB.
- Host access (`http://*/*`, `https://*/*` content scripts): Applies rule-defined section hiding (such as hiding Shorts or Reels feeds), shows wait and intent prompts on matched pages, and detects visible playing video in top pages and embedded frames.

## Store assets

Generated from the built Chromium extension with `node extension/scripts/store-shots.mjs`:

- `01-today.png` (1280×800): Today view with daily total, 24-hour day line, 7-day bars, usage breakdown, and active rules.
- `02-rule-progress.png` (1280×800): Rule detail showing plain-language summary, progress meter across devices, temporary access passes, and what counted.
- `03-builder.png` (1280×800): Rule builder with live plain-language preview and retirement terms.
- `04-block-page.png` (1280×800): Block page showing the rule, usage over limit, end time, hold-to-use pass, and saved return address.
- `05-first-run.png` (1280×800): First-run choice between signing in, pairing with a device, or using Killjoy on this browser only.
- `promo-small.png` (440×280): Small promotional tile using the Killjoy mark on the night ground.
- `promo-marquee.png` (1400×560): Marquee promotional tile using the Killjoy mark, day line, and progress meters.
