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
  - **Precise location shared with other users:** **No** for the `play` build. The `play` build declares no location permissions (`ACCESS_COARSE_LOCATION`, `ACCESS_FINE_LOCATION`, `ACCESS_BACKGROUND_LOCATION`, `FOREGROUND_SERVICE_LOCATION`, and `ACCESS_WIFI_STATE` are all removed) and never reads or transmits this phone's position or Wi-Fi network name. Revisit before a build with place rules goes to Play: a device's latest position goes into the account's shared `state` stream (`docs/protocol.md`, rule model version 4), which another person's device on the same account holds the keys to, although no screen shows it.
- **Target audience:** 13–15, 16–17 and 18+. The listing does not set out to appeal to children.
- **News app:** no. **Government app:** no. **Financial features:** none. **Health features:** none. **Advertising ID:** not used.
- **Trader status:** applies to this app, no terms of service link (the account is declared as a trader; same answer as mdbase Reader).
- **Console:** app id `4974189247776084122` on developer account `5428280279036215374`, created 2026-12-08. Play App Signing and the automatic installer check are at their defaults.

## Data safety (`play` build)

Consistent with `https://killjoy.day/privacy`. In standalone mode ("Use on this phone only"), nothing leaves the phone unless the person turns on the optional time relay in Settings (which only fetches the current time). When the person signs in at `accounts.killjoy.day` (optional), records are encrypted on the phone before going to `relay.killjoy.day`; under the ordinary sign-in option, a copy of the account's keys is encrypted with a key `accounts.killjoy.day` holds (so the service *could* read those records unless the person locks the account with a passkey or pairs devices directly). Therefore all synced data types below are declared as **collected** and **optional**.

- **Does your app collect or share any of the required user data types?** **Yes** (collected optionally; nothing shared with third parties).
- **Is all of the user data collected by your app encrypted in transit?** **Yes** (HTTPS/TLS, plus client-side encryption before records leave the phone).
- **Do you provide a way for users to request that their data is deleted?**
  - **Account creation:** Yes — users can create an account via email, Google, GitHub, or passkey (`accounts.killjoy.day`), and signing in is optional.
  - **Delete account URL:** `https://killjoy.day/delete-account` (readable signed out; it names the app, gives the steps for deleting the sign-in at `accounts.killjoy.day/account` and for having the relay's encrypted records deleted by writing to `privacy@killjoy.day`, and says what stays in Cloudflare's restore points for up to 30 days).
  - **In-app deletion path:** `Settings → Account → Delete account`.
- **Data shared with third parties:** **None.** (Cloudflare hosts infrastructure as a service provider; Google or GitHub are involved only if the user chooses to sign in with them.)

### Data types collected (all Optional, Collected = Yes, Shared = No)

| Category | Data type | Purpose | Why (matches `site/public/privacy.html`) |
| --- | --- | --- | --- |
| **Personal info** | **Email address** | Account management, App functionality | Held by `accounts.killjoy.day` if the person signs in by email or via Google/GitHub with a verified email. |
| **Personal info** | **User IDs** | Account management, App functionality | Random account ID and device/client IDs on the relay; Google/GitHub account ID and passkey public keys on `accounts.killjoy.day` if signed in. |
| **App activity** | **Installed apps** | App functionality | Package names of apps opened, receiving notifications, or named in rules, synced when linked to an account. |
| **App activity** | **App interactions** | App functionality | Foreground app usage intervals, app opens, screen unlocks, notification counts per app (never notification text), and rule enforcement receipts. |
| **App activity** | **Other user-generated content** | App functionality | Rules, device names, short reasons typed when a rule asks why an app is opened, and short unlock-request notes (up to 500 characters) between people invited into the same account. |
| **Web browsing** | **Web browsing history** | App functionality | Registrable domain and catalogue service section (not full URLs) of sites visited in supported browsers, synced when linked to an account. |

### Data types NOT collected in the `play` build

- **Location (Approximate / Precise):** **No.** The `play` build declares no location permissions and never reads or sends the phone's position or Wi-Fi network name. (Note: a person can still manually drop a pin on a map to define a saved place for another device on their account; that is user-entered rule data rather than device location. If a reviewer treats saved place pins as user location, mark Precise location as optional.)
- **Financial info, Health and fitness, Messages, Photos and videos, Audio files, Files and docs, Calendar, Contacts, App info and performance (Crash logs / Diagnostics), Device or other IDs:** **No.** Killjoy has no ads, no analytics, no crash-reporting SDK, and never reads message/notification text or contacts.

## Accessibility API declaration

Ready to paste into Play Console (**App content → Accessibility API**):

- **Is your app an accessibility tool (`isAccessibilityTool`)?** **No.**
- **Core functionality requiring the AccessibilityService API:**

> Killjoy is a self-imposed screen-time blocker that enforces limits and schedules the user sets for themselves across apps and websites. It uses the AccessibilityService API (`KilljoyAccessibilityService`) for four core functions that no narrower Android API supports:
> 1. Detecting in real time which app comes to the foreground (`TYPE_WINDOW_STATE_CHANGED`), so blocked apps are intercepted immediately rather than minutes later.
> 2. Reading the browser address bar view (`flagReportViewIds`) only while a supported browser is in front, extracting only the registrable domain (e.g. `reddit.com`) to count website time and enforce site-level rules.
> 3. Detecting and dismissing floating picture-in-picture mini viewers (`TYPE_WINDOWS_CHANGED`, `flagRetrieveInteractiveWindows`, `ACTION_DISMISS`) of blocked apps so a blocked video app cannot continue playing in the corner after being sent home.
> 4. Sending a blocked app to the home screen (`GLOBAL_ACTION_HOME`), locking the screen when a user's lock-out rule requires it (`GLOBAL_ACTION_LOCK_SCREEN`), and displaying Killjoy's block screen stating which rule is active and when it ends.
>
> Killjoy does not read typed text, passwords, messages, notifications, or general screen content, and never prevents the user from disabling the service or uninstalling the app.

- **In-app prominent disclosure and consent:** Shown in full before opening Android Accessibility Settings during first-run setup (Step 1) and via a confirmation dialog whenever "Turn on" is tapped from Today or Settings. Requires tapping **Agree and open settings**; **Decline** or pressing Back never opens settings.
- **Demo video:** `https://killjoy.day/media/play-demo.mp4` (39 seconds: the disclosure, Agree, turning the service on in Android's settings, making a rule, and the block screen over YouTube).

## Foreground service (`specialUse`) declaration

Ready to paste into Play Console (**App content → Foreground service permissions**):

- **Foreground service type:** `specialUse` (`KilljoyService` — the only foreground service type declared in the `play` build).
- **Description of functionality:**

> Killjoy runs a persistent local rule engine (`KilljoyService`) that continuously tracks screen time across unlocks and app switches, evaluates active user-configured time limits and schedules on exact deadlines (for example, stopping an app the moment a daily 30-minute limit expires or a scheduled block starts), synchronises encrypted rules and shared limits with the user's other devices when linked to an account, and shows an ongoing low-priority notification ("Killjoy is active") so enforcement is always transparent to the user.

- **User impact if deferred or interrupted:**

> If the system defers or terminates the service, active screen-time timers stop updating, scheduled blocks fail to start on time, apps whose limits expire mid-session are not blocked, and shared limits across devices fall out of sync—defeating the app's core purpose of reliably holding the user to their own limits.

- **Why no standard foreground service type fits:**

> Screen-time tracking and real-time self-imposed rule enforcement do not match any standard category (`mediaPlayback`, `location`, `health`, `connectedDevice`, `dataSync`, etc.). `WorkManager` cannot maintain sub-second limit enforcement or listen continuously to screen lock/unlock broadcasts.

- **Demo video:** the same recording, `https://killjoy.day/media/play-demo.mp4`. It shows turning Killjoy on, making a rule, and a blocked app meeting the block screen; it doesn't show the ongoing notification.

## Store graphics and screenshots

Generated and stored in `design/android/store/`:

- `icon-512.png` (512×512 PNG, opaque full-bleed sun tile with the Stamp mark, generated by `scripts/android-store-art.mjs`)
- `feature-graphic.png` (1024×500 PNG, night ground with mark, wordmark, day line and rule meters, generated by `scripts/android-store-art.mjs`)
- Phone screenshots (portrait, emulator native size):
  - `01-today.png` — Today's total, hourly day line, week comparison, and active rules
  - `02-rule-progress.png` — A rule's detail page with progress and timing
  - `03-rule-editor.png` — The rule editor with live plain-language rule sentence
  - `04-block-screen.png` — The block screen over a blocked app
  - `05-first-run.png` — First-run welcome screen
  - `06-disclosure.png` — Prominent Accessibility service disclosure and consent step
