# Browser extension and node integration

Desktop window trackers can see that a browser window is in front, but not which website or section inside that site is open. Mast bridges that gap with a Manifest V3 browser extension (`extension/`) talking over native messaging to `mast native-host` (`crates/mast-cli`), which in turn speaks HTTP over the local Unix socket to the device node (`mastd` / `mast-node`).

This document specifies:

1. How browser identity is determined and matched.
2. Exactly what `mast-node` must do when wiring `POST /v1/browser/observation`, `POST /v1/browser/heartbeat`, and `GET /v1/watch`.
3. What fail-closed means when the service or extension is absent, and what the extension can and cannot honestly enforce on its own.

## Architecture

```
Browser extension (extension/)
   │  Native Messaging (4-byte LE length + JSON on stdin/stdout)
   ▼
mast native-host (crates/mast-cli)
   │  HTTP/1.1 over Unix socket ($MAST_SOCKET or $XDG_RUNTIME_DIR/mast/mast.sock)
   ▼
mast-api server ──► mast-node (Tracker + Engine + Enforcer + Watch)
```

- The extension makes **no network requests** of its own and loads no remote code. All communication goes through `runtime.connectNative("dev.mdbase.mast")` (or `mast` host name `net.mast.host` — concretely `dev.mast.native_host`).
- `mast native-host` bridges:
  - Extension observations → `POST /v1/browser/observation` → returns `BrowserDecision`.
  - Extension heartbeats → `POST /v1/browser/heartbeat` → returns `BrowserHeartbeatAck`.
  - Extension popup queries → `GET /v1/status`, `GET /v1/usage/summary`, `GET /v1/usage/detail`, `GET /v1/rules`.
  - Extension `intent` responses → `POST /v1/events` with type `app.browser/intent`.
  - Server push: subscribes to `GET /v1/watch` and forwards `decision` and `rules` notices to the extension as `{ "type": "recheck", "reason": "decision" | "rules" }`.

## Browser identity

`BrowserObservation.browser` and `BrowserHeartbeat.browser` carry the browser's app identity as the platform reports it (matching entries in `crates/mast-catalog/data/catalog.json`'s `browsers` list).

Because the extension cannot reliably discover its own OS process name, `mast native-host` inspects its parent process on Linux (`/proc/<ppid>/exe` and `/proc/<ppid>/comm`, walking up past trivial shell/wrapper parents if launched through a wrapper script) and normalizes well-known executables to canonical app identities:

| Parent executable / comm | Reported `browser` |
|---|---|
| `firefox`, `firefox-bin`, `firefox-esr`, `firefox-nightly` | `firefox` |
| `chrome`, `google-chrome`, `google-chrome-stable` | `google-chrome` (or `chromium` if the executable path is under a `chromium*` directory, such as Playwright's Chromium) |
| `chromium`, `chromium-browser`, `headless_shell` | `chromium` |
| `brave`, `brave-browser` | `brave-browser` |
| `zen`, `zen-bin` | `zen` |
| `librewolf` | `librewolf` |
| `msedge`, `microsoft-edge` | `microsoft-edge` |
| anything else | basename of executable (or `comm`) |

A caller or test may override this with `mast native-host --browser <id>` (or `MAST_BROWSER`).

### Matching against the desktop window manager in `mast-node`

Linux compositors report browser window classes with minor case/spelling differences (e.g. X11 `WM_CLASS` `Firefox`, `Google-chrome`, `Brave-browser`, Hyprland `firefox`, `chromium`, `org.mozilla.firefox.desktop`). When `mast-node` compares the platform foreground `app` against stored browser observations and heartbeats, it should canonicalize both sides to the same browser family (e.g. case-insensitive match, stripping `.desktop` / `-bin` / `-stable` suffixes, mapping `org.mozilla.firefox` → `firefox`, `google-chrome` / `chrome` → `google-chrome`, `brave-browser` / `brave` → `brave-browser`).

## What `mast-node` does

`mast-node` implements `Backend::browser_observation` and `Backend::browser_heartbeat` (`crates/mast-node/src/browser.rs`, `state.rs`, `enforce.rs`, `node.rs`). Backends that do not wire browser support keep the default `unavailable` implementations in `mast-api`.

### 1. Store per-browser state

Keep a small in-memory table keyed by canonical browser id:

```rust
struct BrowserState {
    last_heartbeat: Option<BrowserHeartbeat>,
    last_heartbeat_at: Option<TimeMs>,        // node clock when received
    last_observation: Option<BrowserObservation>,
    last_observation_at: Option<TimeMs>,      // node clock when received
}
```

### 2. Feed `domain` and `section` into the tracker while that browser is in front

The desktop platform observer (`mast-linux`) remains the source of truth for **which window is focused** (and idle/lock state). The browser extension enriches a focused browser window with **which site and section** is active inside it:

- **When `POST /v1/browser/observation` arrives:**
  1. Record `last_observation` and `last_observation_at` for `canonical(obs.browser)`.
  2. Check whether the desktop platform's current foreground `app` is the same canonical browser.
     - If **yes**: feed `Signal::Foreground(Some(Foreground { app: Some(desktop_app), domain: obs.domain.clone(), section: obs.section.clone(), title: obs.title.clone(), audible: obs.audible }))` into `Tracker`. (If `obs.incognito` is true, avoid persisting raw titles if privacy policy requires, while still counting `domain` and `section` so private windows cannot bypass rules.) Flush/record any events `Tracker::on` emits, then run `evaluate()`.
     - If **no** (another window is in front on the desktop, e.g. a background browser tab changed or navigated): do **not** replace the desktop's foreground in `Tracker`, so usage is not double-counted or misattributed. Still evaluate and return the `BrowserDecision` so background tabs enforce immediately when switched to.
- **When the desktop platform reports a foreground change to a browser window (`catalog.is_browser(&app)`):**
  1. Look up `BrowserState` for `canonical(&app)`.
  2. If `last_observation` is present and fresh (no explicit `domain: None` clear since), merge its `domain` and `section` into the `Foreground` passed to `Tracker::on`.
  3. Otherwise pass `Foreground { app: Some(app), domain: None, section: None, title }`.
- **When the desktop platform switches away from the browser** (to another app, idle, or locked):
  - `Tracker` already closes the browser's usage interval normally. Keep `BrowserState.last_observation` so switching back to the browser resumes the right domain immediately if the active tab did not change.
- **Sound.** `obs.audible` says whether the active tab is playing sound (`tab.audible`, which is true for a muted tab that is playing too). The extension keeps reporting the active tab while the person is idle, and reports again when its sound starts or stops, so the foreground interval says whether idle time was passive watching. A change of sound alone ends the foreground interval but records no open. Only the active tab counts: music in a background tab doesn't make idle time use.
- **When `obs.domain` is `None`** (new tab page, `about:`/`chrome:` settings, or browser reported locked/unfocused):
  - Clear `domain` and `section` in `BrowserState`. If that browser is currently in front, feed `Foreground { app: Some(desktop_app), domain: None, section: None, title: obs.title }` to `Tracker`.

### 3. Build the `BrowserDecision` response

For every `POST /v1/browser/observation`, return a `BrowserDecision` in the same HTTP response:

1. Resolve `Activity`:
   - Start from `app = Some(obs.browser)`, `domain = obs.domain`, `section = obs.section`.
   - Resolve `service` and `category` using the node's label resolver (catalogue + account `core/mapping` events, where `domain` wins over the browser `app`).
2. Evaluate restrictions:
   - Run `engine.decide(&facts, &now, &activity)`.
   - For each `Restriction { rule, action }`, look up the rule in `engine.rules(&facts, &now)` and produce a `BrowserRestriction`:
     - `rule`: `rule.id`
     - `name`: `rule.name`
     - `reason`: human-readable summary of why the rule is active (e.g. `"Daily limit reached"`, `"Focus session"`, `"Scheduled block"`, `"Blocked by rule"`).
     - `action`: `rule.action` (ordered list; the extension picks the first action it supports: `block`, `hide_section`, `wait`, `intent`, `inform`).
     - `ends_at`: when the block is expected to lift, if determinable:
       - `Condition::Between { to, .. }` → `Some(to)`
       - `Condition::Schedule(..)` → next end of the active schedule window in the rule's time zone
       - `Condition::Aggregate(Aggregate { window: Window::Day, .. })` → next day reset in the rule's time zone
       - Pending retirement with `at: Some(t)` → earliest of `t` and the condition end above
       - Otherwise `None`.
   - `allowed = restrictions.is_empty()`.
3. Compute `hidden_sections`:
   - If `activity.service` is `Some(svc)`, inspect all blocks currently in force (`evaluation.blocks`).
   - For each block whose first browser-enforceable action is `Action::HideSection` (or whose action list contains `Action::HideSection` ahead of `Block`), check every `Matcher::Section { service, section }` in its target where `service == svc`.
   - Verify no winning `allow` overrides that block for `Activity { service: Some(svc), section: Some(section), ..activity }`.
   - Collect the resulting unique `section` ids into `hidden_sections`.
   - Note: `hidden_sections` is populated **even when `obs.section` is not that section** (for instance, on `youtube.com/` the user is in `feed`, and `hidden_sections: ["shorts"]` tells the extension to inject CSS hiding Shorts entry points on the home page).

### 4. Handle `POST /v1/browser/heartbeat` and browser silence

- On `POST /v1/browser/heartbeat`, update `BrowserState.last_heartbeat` and `last_heartbeat_at = Some(now)`, and return `BrowserHeartbeatAck { now }`.
- Heartbeats arrive at extension startup and every **60 seconds**.
- A focused browser is considered **extension-silent** when the desktop platform reports `app` with `catalog.is_browser(&app)` in front AND any of the following holds:
  1. No heartbeat has been received for `canonical(&app)` within the silence window (default **150 seconds** — 2.5 missed heartbeats — or shorter if a rule specifies a shorter `on_silence.after_ms`).
  2. The latest heartbeat has `enabled == false`.
  3. The latest heartbeat has `incognito_allowed == false`, AND the desktop window manager reports the browser is focused, AND the extension has reported no focused window / cleared observation (meaning the user is likely using a private/incognito window that the extension cannot see).
- **Applying `on_silence` while a browser is in front and extension-silent:**
  For every live block rule whose target could be reached through a browser (any target containing `Domain`, `Section`, `Service` with web domains in the catalogue, `Category` containing web services, or `AllExcept` not exempting browsers):
  - `SilencePolicy::Ignore`: do nothing extra; count usage under the browser app only.
  - `SilencePolicy::CountAsUsage`: attribute the silent browser's foreground time to the rule's target aggregate (or emit a synthetic contribution / count) so disabling the extension or opening an unobserved private window drains the budget rather than pausing it.
  - `SilencePolicy::Enforce`: treat the rule as restricting the browser app itself while extension-silent, so the desktop enforcer (`mast-linux`) enforces the rule's fallback desktop action (e.g. closing or blocking the browser window) and logs a `core/receipt` noting browser extension silence.
- Surface `incognito_allowed == false` and missing heartbeats in diagnostics/receipts so the user can see when private windows are unmonitored.

### 5. Push re-checks on `GET /v1/watch`

`mast native-host` holds an open `GET /v1/watch` subscription while connected to the local socket. Whenever it receives:
- `WatchMessage::Rules` → sends `{ "type": "recheck", "reason": "rules" }` to the extension.
- `WatchMessage::Decision { .. }` → sends `{ "type": "recheck", "reason": "decision" }` to the extension.

To make browser enforcement react promptly without polling:
- `mast-node` must emit `WatchMessage::Rules` whenever a rule is added, retired, lifted, or crosses a scheduled/threshold transition (including when `Evaluation::next_change` triggers on `tick()`).
- On receiving `recheck`, the extension immediately re-observes the active tab (bypassing its normal debounce) and re-evaluates any open block pages: if the original URL is now allowed, the block page automatically navigates back to it.

## Fail-closed semantics when the service is not running

When the local Unix socket is missing or refuses connections (for example `mastd` is stopped, restarting, or not yet started):

1. **`mast native-host` stays alive** (it only exits when the browser closes stdin). On any observation or heartbeat while disconnected, it replies with `{ "type": "service_unavailable", "message": "..." }` instead of crashing. A background task retries connecting to `GET /v1/watch` with exponential backoff (1s → 15s) and sends `{ "type": "service_connected" }` plus `{ "type": "recheck", "reason": "reconnected" }` as soon as the socket answers.
2. **What the extension CAN honestly enforce on its own:**
   - **Hold already-known active restrictions across daemon restarts.** The extension caches active `BrowserDecision` restrictions (keyed by domain and `(domain, section)`) and `hidden_sections` in `storage.local`. While `service_unavailable`, if a site matches a cached restriction whose `ends_at` is absent or still in the future, the extension continues enforcing it (`block`, section block, `hide_section`). Once `mastd` reconnects, a forced `recheck` replaces the cache with authoritative state.
   - **Keep retrying and show clear status.** The extension badge displays `!` and the popup explicitly reports `"Mast service not running (retrying)"` so silent failure is visible.
3. **What the extension CANNOT honestly enforce on its own:**
   - **Fresh rule evaluation and cross-device budgets.** The extension does not store the account's SQLite event log, relay clock offset, or other devices' contributions; it cannot compute whether a new daily limit has been crossed while `mastd` is down.
   - **Anti-tamper against disabling the extension.** A user with browser access can disable an unpacked/user-installed extension or open an unpermitted private window. Enforcing against a missing or disabled extension is the desktop service's responsibility via missing heartbeats and `on_silence` (and, where desired, OS-managed browser policies).
   - **Blanket blocking before first contact.** On a clean install before the extension has ever connected to `mastd`, blocking every website would make the browser unusable; the extension therefore reports `service_unavailable` without inventing blocks it was never told about, while enforcing every known active block it has received.

## Live desktop E2E verification

`extension/scripts/e2e-mastd.mjs` runs a repeatable end-to-end check on a Linux desktop with the real `mastd`, `mast`, and built Chromium extension against an isolated data directory, socket, and Chromium profile:

```sh
rcargo --pull mastd --pull mast build -p mastd -p mast-cli
(cd extension && pnpm install && pnpm build)
node extension/scripts/e2e-mastd.mjs
```

It verifies that visiting YouTube attributes usage to `youtube` in `mast usage --by service`, a domain block shows the extension's block page without closing the browser window, a YouTube Shorts section rule blocks `/shorts` while allowing `/watch`, and retiring a zero-delay rule automatically restores the blocked page via `GET /v1/watch`.
