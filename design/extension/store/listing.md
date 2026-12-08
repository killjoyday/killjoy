# Chrome Web Store listing

## Name

Killjoy Screen Time

## Summary (130 / 132 characters)

Set screen time limits, schedules, and website rules you can't impulsively bypass, on this browser alone or synced across devices.

## Description

Killjoy tracks the time you spend on websites and enforces the screen time rules you set.

Rules take effect as soon as you add them. To remove a rule, you ask to retire it and wait out the delay you chose when you created it (or ask an approver you named). A rule can block a site, a category, or a specific section such as YouTube Shorts or Instagram Reels, pause before a site opens, ask why you are opening it, or allow a limited way through such as a pass, a short wait, earned time, or an approver's unlock.

What the extension does:

- Shows today's screen time, an hourly day line, a seven-day comparison, and active rules with their progress.
- Tracks active tabs, audible media, and visible playing video so limits count real use rather than background tabs.
- Enforces blocks, hidden page sections, wait pauses, and intent prompts. When a rule lifts, the block page returns you to the address you tried to open.
- Lets you start a focus session or lock websites immediately from the toolbar popup.
- Works on its own in this browser, synced with your other devices (such as Android or desktop) through end-to-end encrypted events, or beside the Killjoy desktop service when installed.

Privacy:

- Your browsing activity and rules stay on your device or, when you link an account, are encrypted on your device before reaching the relay. The relay cannot read what sites you visit or what rules you have.
- If you sign in through accounts.killjoy.day, a copy of your account's keys is kept there so new devices can join; pairing with another device or setting a passkey lock avoids that copy.
- No ads, no analytics, and no third-party tracking.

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
- `promo-small.png` (440×280): Small promotional tile using the Killjoy mark and sea-night palette.
- `promo-marquee.png` (1400×560): Marquee promotional tile using the Killjoy mark, day line, and progress meters.
