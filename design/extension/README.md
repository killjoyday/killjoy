# Killjoy Extension & Shared Web Design Specification

Source of truth: the Android app (`android/app/src/main/java/day/killjoy/app/ui/`). Reference screenshots captured from the `killjoy_test` Android 16 emulator in light and dark mode live under [`android-reference/`](./android-reference/).

The same tokens and shared styles (`web/src/styles.css`, `web/src/ui/`) drive Killjoy's device dashboard, the standalone web app, and the browser extension (`app.html`, `popup.html`, `blocked.html`).

---

## 1. Design Tokens

### Colours ("Sea colours")

The page is sailcloth, usage is the tide, a rule that is holding is brass, and something stopped or broken is a flare.

| Token (CSS) | Android (`KilljoyColors`) | Light | Dark | Role |
|---|---|---|---|---|
| `--bg` / `--page` | `page` | `#EEF2F0` | `#0E2128` | Page background, text on solid `ink` fills |
| `--text` / `--ink` | `ink` | `#10262D` | `#E3ECEA` | Primary text, primary button fill, selected chip fill, `now` line |
| `--text-2` / `--fog` | `fog` | `#586C72` | `#8DA2A6` | Secondary copy, quiet notes, axis labels, unselected tab text |
| `--text-3` | `fog` (muted) | `#586C72` | `#8DA2A6` | Faint labels, timestamps, metadata (same sea-fog family; never low-contrast grey) |
| `--rule` / `--line` | `line` | `#D0D9D6` | `#24393F` | 1 px dividers, meter track, chip/input borders, 30 min guide line |
| `--rule-2` | `line` / `fog` | `#BAC6C2` | `#324A52` | Stronger input borders & table headers |
| `--tide` / `--accent` | `tide` | `#0C6B76` | `#5CC3CB` | Usage bars, active progress meter, links, text actions, focus ring, toggles |
| `--accent-text` | `tide` | `#0C6B76` | `#5CC3CB` | Interactive link & text-action colour |
| `--tide-soft` / `--accent-soft` | `tideSoft` | `#BFDCDD` | `#1D4A52` | Unselected week bars, past-hour baseline ticks, subtle highlights |
| `--brass` / `--warn` | `brass` | `#94680F` | `#E3B556` | Holding/active block status, active tab underline, rule schedule bands, HoldButton fill, countdown figure |
| `--brass-soft` | `brassSoft` | `#E9DDBD` | `#4A3D1C` | Soft brass pill/tag surface |
| `--flare` / `--danger` | `flare` | `#B03A2A` | `#F18E7B` | Errors, destructive actions (`Remove rule`, `Detach`), urgent notices (`Everything is blocked`, `Removed`) |
| `--danger-soft` | derived | `#F5E2DF` | `#3A211E` | Subtle flat alert surface when a banner needs separation |
| `--surface-low` / `--raised` | `surfaceContainerLow` | `#E9EEEC` | `#11262D` | Subtle inset backgrounds (inputs, dialogs, `<pre>`) |
| `--fill` / `--surface` | `surfaceContainer` | `#E4EAE8` | `#142B33` | Hover fill, flat statement/notice bands |
| `--fill-2` / `--surface-high` | `surfaceContainerHigh` | `#DEE5E3` | `#183139` | Pressed / active secondary surface |

**Night-only rule for the Block page:** Like `BlockActivity.kt`, `blocked.html` always renders in the Dark palette (`#0E2128` background) regardless of system colour scheme, so a blocked tab immediately feels like a different place.

### Typography

One local variable typeface throughout: **Bricolage Grotesque** (`bricolage-grotesque.woff2`, compressed from `android/app/src/main/res/font/bricolage_grotesque.ttf`, served from `'self'` with zero external requests). Fallbacks: `system-ui, -apple-system, 'Segoe UI', Roboto, sans-serif`. Monospace for codes/JSON: `ui-monospace, 'SF Mono', Menlo, Consolas, monospace`.

| Style (`KilljoyType`) | Font variation (`wght`, `wdth`, `opsz`) | Size / Line-height | Tracking / Features | Usage |
|---|---|---|---|---|
| `figure` | `700`, `75` (condensed), `96` | `84px / 84px` (48–64px in popup / compact) | `-0.02em`, `tnum` | Hero day total (`2 h 14 min`), countdown, first-run `Killjoy` wordmark |
| `figureUnit` | `600`, `75`, `96` | `34px / 84px` (20–26px compact) | baseline-aligned, `fog` | Units beside `figure` (`h`, `min`, `s`) |
| `headline` (`h1`) | `600`, `88`, `36` | `32px / 38px` (26px narrow) | `-0.01em` | Page titles (`Today`, `Rules`, `Settings`, `YouTube is blocked`) |
| `title` (`h2`) | `600`, `88`, `36` | `22px / 28px` (20px narrow) | `0` | Section headings (`Active now`, `Most used today`, `Temporary access`) |
| `sentence` | `500`, `100`, `14` | `20px / 29px` | `0` | Rule read-outs and hero onboarding copy |
| `body` | `400`, `100`, `14` | `16px / 24px` (15px dense tables) | `0` | Running prose, row titles, fact labels |
| `strong` | `600`, `100`, `14` | `16px / 24px` | `0` | Row titles, active status lines, button labels |
| `small` / `Quiet` | `400`, `100`, `14` | `14px / 20px` | `0` | Supporting descriptions, rule details, captions |
| `label` | `600`, `100`, `14` | `14px / 20px` | `0` | Text actions, chips, badges, compact headings |
| `number` | `400`, `100`, `14` | `16px / 24px` | `tnum` | Durations, counts, aligned table values |
| `tick` | `500`, `100`, `14` | `11px / 14px` | `tnum` | Ruler hour ticks (`04 08 12…`), `30 min` guide, weekday abbreviations (`Mo Tu…`) |

### Spacing & Shapes

- **Page gutter:** `24px` on phone width (`<= 760px`), `40px` horizontal on desktop (`> 760px`), `16px` in the `360px` browser popup.
- **Section spacing:** `28px–36px` above section headings (`h2`), `10px–12px` below.
- **Dividers:** `1px solid var(--line)` full-width hairlines; never stacked cards or drop shadows.
- **Corner radii:**
  - Buttons, hold buttons, dialogs, inputs: `12px` (or `10px` for compact inputs/chips).
  - Chips, step buttons, segmented options: `10px`.
  - Bar tops & chart segments: `2px–3px`.
  - Progress meter (`Meter`) & `ShareBar`: full pill (`999px`).

---

## 2. Component Rules

- **No cards, no shadows, no decorative icons, no coloured edge stripes on rounded elements.** Hierarchy comes strictly from typography, whitespace, alignment, and 1 px hairline dividers.
- **Navigation (`TabBar` & Desktop Sidebar):**
  - Desktop (`> 760px`): Left sticky sidebar (`216px` wide, `1px solid var(--line)` right border) with the Killjoy mark + wordmark at top, vertical screen links, active item in bold `ink` with an `18px × 3px` `brass` bar underneath the label, and connection/sync footer at bottom.
  - Phone width (`<= 760px`) in the extension app page: Sticky bottom tab bar with top `1px solid var(--line)` divider, matching Android's `TabBar` (`Today`, `Rules`, `Inbox`, `Settings`), left-aligned strong text (`ink` when selected, `fog` when unselected), and an `18px × 3px` `brass` indicator bar below the active tab.
- **Primary Button (`.button.primary`):** Solid `ink` fill, `page` text, `12px` radius, `min-height: 48px` (or `54px` full-width in first-run/block/footer actions, compact inline height in desktop toolbars), `font-weight: 600`. Disabled: `line` background, `fog` text.
- **Hold Button (`HoldButton`):** Same geometry as Primary Button (`54px` height, `12px` radius, solid `ink` fill). Pressing and holding for `1100ms` sweeps a `brass` fill left-to-right across the button before firing. Keyboard users can hold `Space`/`Enter` or activate via screen reader semantics. Used for commitments and temporary-access uses (`Hold to use a pass`, `Hold to use earned time`).
- **Secondary / Outline Button (`.button`):** Transparent fill, `1px solid var(--line)`, `ink` text, `10px` radius. Hover uses `--fill`.
- **Text Action (`.button.quiet`, `.link-button`, `a`):** No border or fill, `600` weight, `tide` colour (`flare` for destructive actions like `Remove rule`, `fog` for secondary dismiss/cancel).
- **Chips & Segmented Controls:** Selected chip = solid `ink` fill + `page` text (`10px` radius). Unselected chip = transparent + `1px solid var(--line)` + `ink` text (`10px` radius).
- **Inputs (`input`, `select`, `textarea`):** Transparent/`--page` background, `1px solid var(--rule-2)` border, `10px` radius, calm `2px solid var(--tide)` focus border (no harsh browser glow).
- **Progress Meter (`Meter` / `.progress-track`):** `4px` tall rounded track in `line`, rounded fill in `tide` (switches to `brass` when the rule is in force or the limit is reached).
- **Share Bar (`ShareBar`):** `3px` tall rounded `tide` bar scaled relative to the top item in a ranked list.
- **Day Line (`DayLine`):** 24 hourly bar slots from day reset (default `04:00`) to next reset, `96px` bar plot with a `30 min` `1px` `line` guide, `tideSoft` 2 px baseline ticks for elapsed hours, `tide` bars (min 3 px height when non-zero), `fog` horizontal ruler with 1 h short ticks and 4 h long ticks labeled `04 08 12 16 20 00`, optional `brass` 5 px strip below the ruler for scheduled/timed blocks, and a `1.5px` vertical `ink` `now` line.
- **Week Bars (`WeekBars`):** 7 equal columns (`44px` max bar height, `3px` radius), `tide` for the selected day and `tideSoft` for the other six, with two-letter weekday labels (`Mo`, `Tu`…) in bold `ink` when selected and `fog` otherwise.
- **Fact Rows (`.fact` / `.kv`):** Label on the left in `ink`/`fog`, tabular-nums value right-aligned in `fog` (or `tide`/`brass`/`flare` for emphasis).
- **Empty & Error States:** Plain title + short honest prose in `fog`, followed by a single primary button or text action when something can be done. No illustrations, no boxed alerts unless an urgent top banner (`Removed`, `Missing rules`, `Offline`).

---

## 3. Android-to-Extension Feature Parity Table

Every screen and capability in `android/app/src/main/java/day/killjoy/app/ui/` compared against Killjoy's browser extension (`app.html`, `popup.html`, `blocked.html`). A row is marked **Works** only when an automated test exercises it against the real `background.ts` and WASM `killjoy-node` (not a stand-in). Screenshots captured via `SCREENSHOTS=1` from `extension/scripts/e2e-integrated.mjs` and `extension/scripts/e2e-parity.mjs` live under [`integrated/`](./integrated/); ordinary runs verify the same assertions without writing into the repository.

| Android Screen / File | Capability | Extension Status | Details / Verification |
|---|---|---|---|
| `Onboarding.kt` | First-run landing with choices (`Sign in`, `Pair with a device`, `Use on this browser only`, `Create account on a custom relay`) + privacy disclosure | **Works** | Shown automatically in `app.html` when `killjoy/mode` is `"none"`, and reachable from Settings ("Run setup again"). Exercised in `e2e-integrated.mjs` (A2, B, C1) and `e2e-parity.mjs` (P1.1, P2.1). |
| `Onboarding.kt` | Android system permission walk-through (Accessibility, Usage Access, Notification Access, Notifications, Battery, Device Admin) | **Can't** | Browser extensions declare fixed permissions in `manifest.json` at install time and have no OS accessibility/device-admin APIs. Private-window access (`isAllowedIncognitoAccess`) is checked and surfaced as a quiet notice in popup & Settings instead. |
| `Onboarding.kt` | Pick always-allowed apps/sites before finishing setup | **Differently** | Offers picking always-allowed websites (domains/services) when choosing standalone mode, skipping phone-dialer/Android-app steps. Exercised in `e2e-integrated.mjs` (A2). |
| `AccountLinkScreens.kt` | Sign in / create account via `accounts.killjoy.day` with large check code, countdown, tab launch, polling, cancel, and done confirmation | **Works** | Calls `POST /account/link/start`, `GET /account/link`, `POST /account/link/cancel` over `killjoy/api`; opens link in a new browser tab. Exercised against the local accounts Worker in `e2e-integrated.mjs` (B) and `e2e-device.mjs` (Test 9). |
| `AccountLinkScreens.kt` | Account screen: show sign-in status, keeper ID, attach sign-in, detach sign-in with confirmation | **Works** | Shared `Account` screen (`web/src/screens/Account.tsx`). Viewing signed-in status and keeper ID is exercised in `e2e-integrated.mjs` (B); attaching a sign-in to an existing account and detaching it with confirmation (revoking the keeper and rotating stream keys) are exercised against the real background and local accounts Worker in `e2e-parity.mjs` (P1.2). |
| `AccountScreens.kt` | Create account on custom relay (`relay`, `signup_token`, `device_name`) | **Works** | Available directly from the first-run screens ("Create account on a custom relay" in `extension/src/first-run.tsx`) as well as `Devices`. Exercised against the real background and local relay in `e2e-parity.mjs` (P1.1). |
| `AccountScreens.kt` | Join existing account via pairing code (`POST /pairing/start`, display formatted code, poll `GET /pairing`, cancel via `POST /pairing/cancel`) | **Works** | Both in first-run flow and in `Devices`. Exercised against real `killjoyd` in `e2e-integrated.mjs` (C1) and `e2e-device.mjs` (Test 3). |
| `AccountScreens.kt` | Join as a new person with an invitation code (`POST /pairing/join`) | **Works** | Available in first-run pairing flow ("Join as a new person") and `Devices`. Exercised end-to-end with an invitation created on `killjoyd`, joined in the browser, and admitted on `killjoyd` in `e2e-parity.mjs` (P2.1). |
| `AccountScreens.kt` | Removed-from-account banner on every screen and rejoin notice | **Works** | Live status polling surfaces the removed-from-account banner automatically on open screens when another device revokes this browser, and `Devices` offers "Rejoin the account". Exercised end-to-end against `killjoyd` in `e2e-parity.mjs` (P2.3) and `e2e-device.mjs` (Test 8). |
| `TodayScreen.kt` + `DayLine.kt` | Day total in condensed figure (`2 h 14 min`), day sentence, device filter chips | **Works** | Shared `Today` screen (`web/src/screens/Today.tsx`) and `popup.html` total figure. Exercised in `e2e-integrated.mjs` (A2, A4, A6). |
| `TodayScreen.kt` + `DayLine.kt` | 24-hour `DayLine` chart with `30 min` guide, rule schedule brass bands, and `now` line | **Works** | Shared `DayLine` component in `web/src/ui/charts.tsx` rendered on `Today`. Exercised in `e2e-integrated.mjs` (A4). |
| `TodayScreen.kt` + `DayLine.kt` | 7-day `WeekBars` to compare days and inspect past days | **Works** | Shared `WeekBars` in `Today`. Exercised in `e2e-integrated.mjs` (A4). |
| `TodayScreen.kt` | Sync error, clock-behind, and missing-rules notices | **Works** | Shared notices render directly on `Today` (matching Android wording and layout), `Settings`, `Devices`, and `popup.html`. Clock-behind (standalone drift + clearing via time relay), missing-rules (via withholding `relay-proxy`), and live sync-error (relay shutdown) are exercised against real background in `e2e-parity.mjs` (P4.1–P4.3). |
| `TodayScreen.kt` | Active / inactive rules list with progress `Meter` and status words | **Works** | Shown on `Today` ("Right now") and nearest limits in `popup.html`. Exercised in `e2e-integrated.mjs` (A4, A6). |
| `TodayScreen.kt` | Ranked breakdown by category / service / app / site + per-device breakdown | **Works** | Shared `Today` screen (`Where the time went`, `By device`). Exercised in `e2e-integrated.mjs` (A4). |
| `TodayScreen.kt` | Phone pickup (unlock) count and Android app notification count from this device | **Can't** | Browsers do not expose OS screen-unlock events or native app notifications. Pickups and notifications recorded by linked phones still appear in cross-device totals and Today's "Opens and notifications" section. |
| `AppDetail.kt` + `Sites.kt` | Inspect one site/service: today's time, 7-day `WeekBars`, active/matching rules, quick rule shortcuts | **Differently** | `Today` and `History` allow selecting any category/service/app/domain to filter intervals and jump to creating a rule; the popup offers quick focus/lock/limit actions for the current site. Native Android app icons (`PackageManager`) are unavailable in a browser. |
| `RulesScreen.kt` | Grouped rule list (Awaiting acceptance, Active, Standing/Inactive, Retired), plain-language readings, progress meters | **Works** | Shared `Rules` screen (`web/src/screens/Rules.tsx`), updated live on foreground/usage events. Exercised in `e2e-integrated.mjs` (A4, C2, C6). |
| `RulesScreen.kt` | New rule templates (`Daily limit`, `Bedtime`, `Focus session`, `Break the loop`, `Earn it`, `Lock now`, `Ask someone first`) + full custom builder | **Works** | Shared `NewRule` and `Builder` screens (`web/src/screens/NewRule.tsx`, `Builder.tsx`). Builder, `focus_session`, `lock_now`, and `ask_someone` exercised in `e2e-integrated.mjs` (A3a, A5, A6, C3, C4). |
| `RulesScreen.kt` | JSON rule editor (`POST /rules` raw JSON) | **Works** | Shared `NewRule` (`rules/new/json`). Exercised in `e2e-integrated.mjs` (A4). |
| `RuleDetail.kt` | Full rule reading, state, progress + "What counted" explanation, duplicate/change rule, retire & cancel retirement, raw JSON toggle | **Works** | Shared `RuleDetail` in `web/src/screens/Rules.tsx`. Retirement delay and cancellation exercised in `e2e-integrated.mjs` (A5). |
| `RuleDetail.kt` | Missing-rules placeholder block and 7-day release flow (`MissingRules.kt`) | **Works** | `MissingRulesNotice` (`web/src/ui/missing.tsx`) and `blocked.html` (`extension/src/blocked.tsx`) handle `m_…` missing-rules blocks while keeping Killjoy's own `app.html` pages unblocked. Fail-closed block, initiating the 7-day release (revoking the missing device and recording a pending release verified on `killjoyd`), cancelling, re-initiating, and catching up when the withheld rule arrives are exercised via `relay-proxy` in `e2e-parity.mjs` (P4.2). |
| `RuleEditor.kt` + `ExitControls.kt` | Full conditions (usage limits, schedules, fixed duration, places, device/platform, context, nested all/any/not), actions, and retirement terms | **Works** | Shared `Builder` & `NewRule` screens. Exercised in `e2e-integrated.mjs` (A3a, A5, C3) and `web/e2e/dashboard.spec.ts`. |
| `ExitControls.kt` | Temporary access options: Passes, Ask then wait, Earn time, Ask someone first (approval) | **Works** | Builder supports Passes, Ask then wait, and custom exits; `NewRule` supports Earn it and Ask someone first. Passes and Approval exercised end-to-end in `e2e-integrated.mjs` (A3a, A3b, C4). |
| `ExitControls.kt` | Temporary access: NFC tag setup and scanning | **Can't** | Desktop/extension browsers do not expose raw NFC tag UID reading (`NfcAdapter`). Existing NFC-tag rules from a phone are displayed honestly ("can only be scanned on your phone"). |
| `RuleEditor.kt` | Installed Android app picker (`PackageManager`) | **Can't** | A browser cannot enumerate installed OS applications; the matcher picker instead offers Killjoy's built-in catalogue of categories, services, site sections, custom domains, and manual app IDs. |
| `RuleEditor.kt` | `Lock phone` screen-off / Device Admin lock | **Differently** | In a browser, `lock_out` blocks every website except the allowed list inside the browser; it cannot turn off the OS display or lock other desktop apps. Exercised in `e2e-integrated.mjs` (A6). |
| `BlockActivity.kt` | Night-theme block screen showing rule name, target, why, until when / countdown, and saved URL with automatic return when lifted | **Works** | `extension/src/ui/blocked.html` + `blocked.tsx`. Exercised in `e2e-integrated.mjs` (A3b, A4, C2, C4), `e2e-chromium.mjs`, and `e2e-killjoyd.mjs`. |
| `BlockActivity.kt` | Ways through on block page: Hold to use pass, Delayed ask & wait, Ask approver with optional note & live status, Hold to use earned time, Wait countdown, Intent prompt | **Works** | Hold-to-use pass and Ask-approver (granted by `killjoyd`) exercised end-to-end in `e2e-integrated.mjs` (A3b, C4) and `e2e-device.mjs` (Test 5); delayed-ask (request, wait out 1-minute delay, auto-open, verified on `killjoyd`) and earned time (earn on browser, claim on block page, auto-open, verified on `killjoyd`) exercised end-to-end in `e2e-parity.mjs` (P3.1, P3.2); `wait`/`intent`/`inform` overlays exercised in `e2e-chromium.mjs`. |
| `BlockActivity.kt` | NFC tag unlock on block screen, Android dialer / allowed native app launcher | **Can't** | No NFC hardware reader and no native app launcher from a browser tab. |
| `ProposalsScreen.kt` | Inbox: incoming unlock requests (approve/decline with note), rules awaiting your acceptance, and open proposals (add/retire/mapping/place) | **Works** | Shared `Proposals` screen (labeled `Inbox` in extension nav with live pending badge). Accepting and declining real SDK agent proposals (verified on `killjoyd`), approving an incoming unlock request from `killjoyd`, and accepting a rule made about this person are exercised end-to-end in `e2e-parity.mjs` (P1.5, P2.2). |
| `ClientScreens.kt` | Devices, apps, and agents list with capabilities, grant readings, last seen, inspect & admit pairing codes, revoke clients | **Works** | Shared `Devices` screen (`web/src/screens/Devices.tsx`). Admitting a `killjoyd` device and a TypeScript SDK agent by code, listing capabilities/grants, and revoking a client (immediately rejected by the relay and rotated out) are exercised end-to-end in `e2e-parity.mjs` (P1.3, P1.5, P1.6) and `e2e-integrated.mjs` (B). |
| `PeopleScreens.kt` | Invite a new person (`POST /persons/invite`) and admit their answering device (`POST /persons/admit`) | **Works** | Shared `Devices` screen for root devices. Creating an invitation code in the extension, joining with `killjoyd`, and admitting the new person in the extension are exercised end-to-end in `e2e-parity.mjs` (P1.4). |
| `PlacesScreen.kt` | List saved places, their zones (circles & Wi-Fi), live match state from linked devices, and add/remove circle or Wi-Fi zones | **Differently** | Shared `Places` screen (`web/src/screens/Places.tsx`) edits coordinates/radius and Wi-Fi SSIDs without an external map tile server (strict no-third-party-requests policy). Verified in `web/e2e/dashboard.spec.ts`, not yet exercised in `e2e-integrated.mjs`. |
| `PlacesScreen.kt` | Live GPS location sensor, background geofencing, Wi-Fi SSID reader, Android Do Not Disturb sensor | **Can't** | Browser extensions cannot read OS Wi-Fi SSIDs, system Do Not Disturb state, or run reliable background GPS geofencing. Context from linked phones/desktops is still displayed read-only. |
| `SettingsScreen.kt` | Settings hub: Account & devices summary, Places summary, This device/browser info, Clock status & standalone Time Relay, About & Run setup again | **Works** | Shared `Settings` screen (`web/src/screens/Settings.tsx`). Exercised in `e2e-integrated.mjs` (B). |
| `SettingsScreen.kt` | Android permissions list & OS tamper interference log | **Can't** | Replaced with browser-specific private-window access status (`isAllowedIncognitoAccess`). |
| *(Dashboard extras)* | `History` (7/14/30-day charts & interval table), `Categories` (manage category/service/section mappings & domain lookup), `Activity` (live event log) | **Works** | Wired in `app.html` against real `ExtensionApi`. Real browser usage & YouTube interval drill-down in `History`, domain lookup and adding/removing a mapping synced to `killjoyd` in `Categories`, and filtering real node events in `Activity` are exercised end-to-end in `e2e-parity.mjs` (P1.7a–P1.7c). |
| *(Extension-specific)* | Toolbar popup (`popup.html`) across `none`, `device` (standalone & signed in), and `service` modes, including quick Focus session & Lock now | **Works** | `extension/src/popup.tsx` + `popup.html`. Exercised in `e2e-integrated.mjs` (A1, A6, B, C7) and `e2e-chromium.mjs`. |
| *(Extension-specific)* | Desktop service takeover: `replaced_device` notice in popup & app page, live switch to `service` mode, desktop dashboard handoff | **Works** | `extension/src/app.tsx`, `popup.tsx`, `background.ts`. Exercised in `e2e-integrated.mjs` (C7) and `e2e-device.mjs` (Test 10). |
