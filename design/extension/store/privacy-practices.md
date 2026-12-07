# Chrome Web Store — Privacy Practices Form

Exact answers for the Chrome Web Store Developer Dashboard **Privacy practices** tab for **Mast Screen Time** (`extension/`). Every answer reflects what the built extension actually does today.

---

## Single Purpose

> **Single purpose description**

Mast Screen Time measures the time you spend on websites and enforces the screen time rules, limits, schedules, and focus sessions you set — either standalone in this browser, synced end-to-end encrypted with your other Mast devices, or reporting active websites to the Mast desktop service when it is installed on the same computer.

---

## Permission Justifications

Every permission declared in `manifest.json`:

- **`nativeMessaging`**: Probes for and communicates with the locally installed Mast desktop service (`dev.mast.native_host`) when present on the same computer. When the desktop service answers, the extension switches to sensor-only mode and hands website observations to the desktop service so browser time is never double-counted.
- **`tabs`**: Reads the active tab's URL, title (stripped in private/incognito windows), and audible playback state to count website screen time and evaluate active rules, displays matching rules in the toolbar popup, redirects blocked tabs to the extension's local block page (`blocked.html`), and restores the saved address automatically once a rule lifts or a temporary pass is used.
- **`webNavigation`**: Detects navigations and single-page app route changes (`onCommitted`, `onHistoryStateUpdated`) early so blocked websites and site sections (such as YouTube Shorts or Instagram Reels) are enforced immediately, and prunes stale frame video-watching state via `getAllFrames`.
- **`idle`**: Reads browser idle and screen-lock state (`active`, `idle`, `locked`) so Mast stops counting screen time while you are away unless audible or plainly visible video is playing.
- **`alarms`**: Schedules periodic Manifest V3 service-worker wake-ups for usage tracking ticks, rule re-evaluations when limits or schedules change, desktop-service heartbeats, and sync retries.
- **`storage`**: Stores the extension's operating mode state (`mast_device_mode_v1`), cached active restrictions while the desktop service is temporarily restarting, and local extension settings in `chrome.storage.local`. (When running as a standalone or synced device, the extension's local SQLite database and cryptographic keys are stored separately, encrypted with AES-256-GCM inside the extension's private IndexedDB.)
- **Host permissions (`http://*/*`, `https://*/*` content scripts `content.js` and `watch.js`)**: Runs `content.js` on matched websites to inject CSS hiding rule-defined distracting sections (such as Shorts or Reels feeds) and to show wait pauses, intent prompts, or informational banners; runs `watch.js` across frames (`all_frames: true`) solely to detect whether a non-looping `<video>` covering at least a quarter of the viewport (or fullscreen / picture-in-picture) is currently playing so muted video watching counts accurately toward time limits. Neither script reads form inputs, passwords, cookies, or page body text.

---

## Remote Code

- **Are you using remote code?** **No, I am not using Remote code.**
- **Justification (if prompted):** All JavaScript, CSS, the local Bricolage Grotesque font (`bricolage-grotesque.woff2`), and the compiled Rust WebAssembly core (`mast_extension_bg.wasm`) are bundled directly inside the extension package. `content_security_policy.extension_pages` is `script-src 'self' 'wasm-unsafe-eval'; object-src 'self'`. An automated bundle audit (`extension/scripts/build.mjs` and `extension/tests/bundle.test.ts`) fails the build if any HTML, CSS, or JS file references a remote script, stylesheet, font, or WebAssembly binary.

---

## Data Usage

> **What user data do you plan to collect from users now or in the future?**

In standalone ("Use on this browser only") mode, no data leaves the browser. In desktop-service mode, data is sent only to the local Mast service on the same computer over stdio. When the user explicitly joins or creates a synced Mast account (by signing in or pairing with another device), the extension transmits the encrypted event log to the user's configured Mast relay (by default `https://relay.mast.day`) so their own devices can share rules and limits. Because Chrome Web Store requires declaring data transmitted off the device even when end-to-end encrypted, select the following:

| Category | Collect? | Accurate reasoning |
|---|---|---|
| **Personally identifiable information** | **No** | The extension itself does not collect names, email addresses, physical addresses, or IDs. (If a user chooses email, Google, or GitHub sign-in, that happens on the `accounts.mast.day` website in a normal browser tab, not inside the extension.) |
| **Health information** | **No** | Never collected. |
| **Financial and payment information** | **No** | Mast takes no payments and collects no financial data. |
| **Authentication information** | **Yes** *(see note)* | When the user links a synced account, the extension generates and holds its own Ed25519/X25519 device keys and exchanges an encrypted account key bundle during pairing or `accounts.mast.day` sign-in links. (Under default sign-in on `accounts.mast.day`, a copy of the account's keys is encrypted with a service-held key so new devices can join; passkey lock or device pairing avoids a readable server copy. The extension never collects website passwords or third-party credentials.) |
| **Personal communications** | **No** | Never reads emails, chats, or message contents. |
| **Location** | **No** | Does not read GPS, IP geolocation, or Wi-Fi SSIDs. (Users may manually type place definitions on the Places screen for linked mobile/desktop devices, which are stored as encrypted rule events.) |
| **Web history** | **Yes** | Records domains, catalogue service sections (e.g., `youtube` / `shorts`), page titles (stripped in private/incognito windows), and time intervals spent on websites. Stays local in standalone mode; end-to-end encrypted before leaving the browser when synced through a Mast relay. |
| **User activity** | **Yes** | Records active/idle/locked state, audible tab state, whether a visible non-looping video is playing, rule enforcement receipts, and short intent reasons or unlock notes that the user explicitly types when a rule asks. Stays local in standalone mode; end-to-end encrypted when synced. |
| **Website content** | **No** | Does not collect, store, or transmit page text, images, DOM contents, form fields, or cookies. Content scripts only inject CSS to hide sections and inspect `<video>` playback geometry locally. |

> **Note on "Authentication information":** If reviewing the exact Chrome Web Store tooltip for *Authentication information* ("passwords, credentials, security questions, or personal identification numbers (PIN)"), check whether Mast's encrypted account-link key exchange counts under that tooltip: the extension never reads website passwords or PINs, but it does transmit sealed account key material to `accounts.mast.day` when the user initiates sign-in/attach. Checking **Yes** with a brief explanation is the conservative, transparent choice that avoids a rejection on review.

---

## Certifications

Check all three Chrome Web Store limited-use certifications:

- [x] **I do not sell or transfer user data to third parties, outside of the approved use cases.**
- [x] **I do not use or transfer user data for purposes that are unrelated to the item's single purpose.**
- [x] **I do not use or transfer user data to determine creditworthiness or for lending purposes.**

---

## Privacy Policy URL

- **Homepage URL:** `https://mast.day`
- **Privacy Policy URL:** `https://mast.day/privacy`

> **Important:** Before submitting to the Chrome Web Store, update the "Browser extension" bullet in `site/public/privacy.html` so it matches the standalone and synced browser-device modes (currently `site/public/privacy.html` line 43 still describes only the local-desktop-service sensor mode and says "It sends nothing to us or anyone else").
