# Google Play listing

The source for what is typed into Play Console for `day.killjoy`. Change it here first, then in the console.

## App details

- App name (19 / 30): `Killjoy Screen Time`
- Default language: English (United Kingdom), en-GB
- App, not game. Free.
- Category: Productivity
- Contact email: `support@killjoy.day`
- Website: `https://killjoy.day`
- Privacy policy: `https://killjoy.day/privacy`

## Short description (75 / 80)

Holds you to the app and site limits you set, however you feel at the time.

## Full description

Killjoy stops you using the apps and sites you asked it to stop, on the limits and schedules you set, however you feel about that at the time.

A rule takes effect as soon as you add it. Removing one means asking to retire it and waiting out the delay you chose when you were being sensible, or asking someone you gave the key to. A rule can block an app, a site, a category, or one part of an app such as YouTube Shorts or Instagram Reels. It can also make you wait before something opens, ask why you are opening it, or leave a narrow way out with passes, a timed wait, earned time or someone else's approval.

What the app does:

• Counts your time in each app and site, and shows today's total, an hourly day line, a seven-day comparison and every active rule with its progress.
• Puts a block page over whatever a rule names, saying which rule it is and when it ends.
• Works on its own on this phone, or shares rules and counts with your other devices (a computer, a browser) so that a limit covers all of them.

Accessibility service:

Killjoy uses Android's Accessibility API to see which app is in front, which part of some apps you are in, and the address in a browser's address bar. It uses these only to count time and enforce your rules. It does not read what you type, the text on screen, or your messages.

Privacy:

• What Killjoy records stays on this phone. If you sign in or pair with another device, it is encrypted on the phone before it goes to the relay, which cannot read it.
• If you sign in at accounts.killjoy.day, a copy of your account's keys is kept there so that new devices can join. Pairing with another device, or locking the account with a passkey, avoids that copy.
• No ads, no analytics and no tracking.

Killjoy is free. The privacy page is at https://killjoy.day/privacy.

## App content declarations

- **Ads:** no ads.
- **App access:** all functionality is available without special access. Signing in is optional: first run offers "Use on this phone only".
- **Content rating:** category "All other app types", contact `support@killjoy.day`. Users can interact: yes, by short text notes (an unlock request and the approver's reply, up to 500 characters), only between people invited into the same account. No blocking, reporting or moderation of those notes. No to everything else: downloaded or user-made content as the main source, nudity or violence, age-restricted products, purchases, cash rewards, a browser or search engine, news or education.
  - **Precise location shared with other users:** not yet answered in the console. The first Play build has no location permission, so it never sends a position and the answer for that build is no. Revisit before a build with place rules goes to Play: a device's latest position goes into the account's shared `state` stream (`docs/protocol.md`, rule model version 4), which another person's device on the same account holds the keys to, although no screen shows it.
- **Target audience:** 13–15, 16–17 and 18+. The listing does not set out to appeal to children.
- **News app:** no. **Government app:** no. **Financial features:** none. **Health features:** none. **Advertising ID:** not used.
- **Trader status:** applies to this app, no terms of service link (the account is declared as a trader; same answer as mdbase Reader).
- **Console:** app id `4974189247776084122` on developer account `5428280279036215374`, created 2026-12-08. Play App Signing and the automatic installer check are at their defaults.
- **Data safety, permission declarations (accessibility, foreground service), graphics and screenshots:** filled in once the Play build is settled; see `docs/android-play.md` when it exists.
