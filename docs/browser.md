# Browser extension and node integration

Desktop window trackers can see that a browser window is in front, but not which website or section inside that site is open. Killjoy bridges that gap with a Manifest V3 browser extension (`extension/`) talking over native messaging to `killjoy native-host` (`crates/killjoy-cli`), which in turn speaks HTTP over the local Unix socket to the device node (`killjoyd` / `killjoy-node`).

This document specifies:

1. How browser identity is determined and matched.
2. Exactly what `killjoy-node` must do when wiring `POST /v1/browser/observation`, `POST /v1/browser/heartbeat`, and `GET /v1/watch`.
3. What fail-closed means when the service or extension is absent, and what the extension can and cannot honestly enforce on its own.

## Architecture

```
Browser extension (extension/)
   │  Native Messaging (4-byte LE length + JSON on stdin/stdout)
   ▼
killjoy native-host (crates/killjoy-cli)
   │  HTTP/1.1 over Unix socket ($KILLJOY_SOCKET or $XDG_RUNTIME_DIR/killjoy/killjoy.sock)
   ▼
killjoy-api server ──► killjoy-node (Tracker + Engine + Enforcer + Watch)
```

- In service mode, the extension talks to the local service through `runtime.connectNative("day.killjoy.native_host")`. It loads no remote code.
- `killjoy native-host` bridges:
  - Extension observations → `POST /v1/browser/observation` → returns `BrowserDecision`.
  - Read-only tab checks → `POST /v1/browser/decide` → returns `BrowserDecision`.
  - Extension heartbeats → `POST /v1/browser/heartbeat` → returns `BrowserHeartbeatAck`.
  - Extension popup queries → `GET /v1/status`, `GET /v1/usage/summary`, `GET /v1/usage/detail`, `GET /v1/rules`.
  - Extension `intent` responses → `POST /v1/events` with type `app.browser/intent`.
  - Server push: subscribes to `GET /v1/watch` and forwards `decision` and `rules` notices to the extension as `{ "type": "recheck", "reason": "decision" | "rules" }`.

## Browser identity

`BrowserObservation.browser` and `BrowserHeartbeat.browser` carry the browser's app identity as the platform reports it (matching entries in `crates/killjoy-catalog/data/catalog.json`'s `browsers` list).

Because the extension cannot reliably discover its own OS process name, `killjoy native-host` inspects its parent process on Linux (`/proc/<ppid>/exe` and `/proc/<ppid>/comm`, walking up past trivial shell/wrapper parents if launched through a wrapper script) and normalizes well-known executables to canonical app identities:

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

A caller or test may override this with `killjoy native-host --browser <id>` (or `KILLJOY_BROWSER`).

### Matching against the desktop window manager in `killjoy-node`

Linux compositors report browser window classes with minor case/spelling differences (e.g. X11 `WM_CLASS` `Firefox`, `Google-chrome`, `Brave-browser`, Hyprland `firefox`, `chromium`, `org.mozilla.firefox.desktop`). When `killjoy-node` compares the platform foreground `app` against stored browser observations and heartbeats, it should canonicalize both sides to the same browser family (e.g. case-insensitive match, stripping `.desktop` / `-bin` / `-stable` suffixes, mapping `org.mozilla.firefox` → `firefox`, `google-chrome` / `chrome` → `google-chrome`, `brave-browser` / `brave` → `brave-browser`).

## What `killjoy-node` does

`killjoy-node` implements `Backend::browser_observation` and `Backend::browser_heartbeat` (`crates/killjoy-node/src/browser.rs`, `state.rs`, `enforce.rs`, `node.rs`). Backends that do not wire browser support keep the default `unavailable` implementations in `killjoy-api`.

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

The desktop platform observer (`killjoy-linux`) remains the source of truth for **which window is focused** (and idle/lock state). The browser extension enriches a focused browser window with **which site and section** is active inside it:

- **When `POST /v1/browser/observation` arrives:**
  1. Record `last_observation` and `last_observation_at` for `canonical(obs.browser)`.
  2. Check whether the desktop platform's current foreground `app` is the same canonical browser.
     - If **yes**: feed `Signal::Foreground(Some(Foreground { app: Some(desktop_app), domain: obs.domain.clone(), section: obs.section.clone(), title: obs.title.clone(), audible: obs.audible, video: obs.video }))` into `Tracker`. (If `obs.incognito` is true, avoid persisting raw titles if privacy policy requires, while still counting `domain` and `section` so private windows cannot bypass rules.) Flush/record any events `Tracker::on` emits, then run `evaluate()`.
     - If **no** (another window is in front on the desktop, e.g. a background browser tab changed or navigated): do **not** replace the desktop's foreground in `Tracker`, so usage is not double-counted or misattributed. Still evaluate and return the `BrowserDecision` so background tabs enforce immediately when switched to.
- **When the desktop platform reports a foreground change to a browser window (`catalog.is_browser(&app)`):**
  1. Look up `BrowserState` for `canonical(&app)`.
  2. If `last_observation` is present and fresh (no explicit `domain: None` clear since), merge its `domain` and `section` into the `Foreground` passed to `Tracker::on`.
  3. Otherwise pass `Foreground { app: Some(app), domain: None, section: None, title }`.
- **When the desktop platform switches away from the browser** (to another app, idle, or locked):
  - `Tracker` already closes the browser's usage interval normally. Keep `BrowserState.last_observation` so switching back to the browser resumes the right domain immediately if the active tab did not change.
- **Sound.** `obs.audible` says whether the active tab is playing sound (`tab.audible`, which is true for a muted tab that is playing too). The extension keeps reporting the active tab while the person is idle, and reports again when its sound starts or stops, so the foreground interval says whether idle time was passive watching. A change of sound alone ends the foreground interval but records no open. Only the active tab counts: music in a background tab doesn't make idle time use.
- **Video.** `obs.video` says whether a video the person can plainly see is playing in the active tab, with or without sound; idle time counts while it is set, as for sound. See [Muted video](#muted-video).
- **When `obs.domain` is `None`** (new tab page, `about:`/`chrome:` settings, or browser reported locked/unfocused):
  - Clear `domain` and `section` in `BrowserState`. If that browser is currently in front, feed `Foreground { app: Some(desktop_app), domain: None, section: None, title: obs.title }` to `Tracker`.

**A platform that names the site itself.** A phone has no extension: the
Android app reads the browser's address bar and reports the site with the
foreground (`killjoy_platform::Foreground::domain`). The node takes that site
as it is and looks for no extension while one is given: there is none to be
silent (section 4) and none to hand a block to, so a block on the site goes
to the platform as a directive for the browser. A report with no site, from
a browser whose address bar couldn't be read, is treated as on a desktop.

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

- On `POST /v1/browser/heartbeat`, update `BrowserState.last_heartbeat` and `last_heartbeat_at = Some(now)`, and return `BrowserHeartbeatAck { now, can_decide: true }`.
- Heartbeats arrive at extension startup and every **30 seconds**.
- A focused browser is considered **extension-silent** when the desktop platform reports `app` with `catalog.is_browser(&app)` in front AND any of the following holds:
  1. No heartbeat has been received for `canonical(&app)` within the silence window (default **150 seconds** or shorter if a rule specifies a shorter `on_silence.after_ms`).
  2. The latest heartbeat has `enabled == false`.
  3. The latest heartbeat has `incognito_allowed == false`, AND the desktop window manager reports the browser is focused, AND the extension has reported no focused window / cleared observation (meaning the user is likely using a private/incognito window that the extension cannot see).
- **Applying `on_silence` while a browser is in front and extension-silent:**
  For every live block rule whose target could be reached through a browser (any target containing `Domain`, `Section`, `Service` with web domains in the catalogue, `Category` containing web services, or `AllExcept` not exempting browsers):
  - `SilencePolicy::Ignore`: do nothing extra; count usage under the browser app only.
  - `SilencePolicy::CountAsUsage`: attribute the silent browser's foreground time to the rule's target aggregate (or emit a synthetic contribution / count) so disabling the extension or opening an unobserved private window drains the budget rather than pausing it.
  - `SilencePolicy::Enforce`: treat the rule as restricting the browser app itself while extension-silent, so the desktop enforcer (`killjoy-linux`) enforces the rule's fallback desktop action (e.g. closing or blocking the browser window) and logs a `core/receipt` noting browser extension silence.
- Surface `incognito_allowed == false` and missing heartbeats in diagnostics/receipts so the user can see when private windows are unmonitored.

### 5. Push re-checks on `GET /v1/watch`

`killjoy native-host` holds an open `GET /v1/watch` subscription while connected to the local socket. Whenever it receives:
- `WatchMessage::Rules` → sends `{ "type": "recheck", "reason": "rules" }` to the extension.
- `WatchMessage::Decision { .. }` → sends `{ "type": "recheck", "reason": "decision" }` to the extension.

To make browser enforcement react promptly without polling:
- `killjoy-node` must emit `WatchMessage::Rules` whenever a rule is added, retired, lifted, or crosses a scheduled/threshold transition (including when `Evaluation::next_change` triggers on `tick()`).
- On startup, reconnect, a rule or decision change, and every 30 seconds, check the active tab of each window and all saved block pages. Activation, navigation and history changes also trigger a check. Each tab can have one request in flight. A newer navigation invalidates its result and queues another check. Before acting, read the tab again and retry if a navigation is pending or the URL has changed.

### Tab decisions and usage

Only the active tab of the focused window supplies usage. Deduplicating unchanged observations never suppresses a tab check. The browser device checks sites against its local engine. In service mode, `heartbeat_ack.can_decide` advertises that both host and daemon support the read-only request below. The host supplies the browser identity and replies with a normal `decision`.

```json
{"type":"decide","id":42,"domain":"youtube.com","section":"shorts","at":1796500000000}
```

The background reopens a saved URL only after checking the full decision for that address. A pass for one rule may leave another block in force. Older installations without the capability can still enforce the focused site via an observation. They keep saved pages blocked until the user revisits the site or updates the host and daemon. Checks in other windows can use known restrictions until focus changes. Private browsing adds no entries to the persistent decision cache.

Local seconds limits schedule a node tick when a growing interval reaches the threshold, even on an unchanged page. This uses the same clock and interval tracking as shared limits and sends no contribution for a local limit.

## Muted video

Idle time in front of a tab counts while it plays sound. A video muted in the page, or a muted autoplay player, makes no sound, so watching with captions and without touching anything used to stop counting once the platform reported idle: muting was a free way round a limit (`docs/security.md`, question B). The owner's decision is that a video the person is plainly watching counts, muted or not. The extension reports it as `video` on each observation, and the node treats it as it treats sound.

**What "plainly watching" means** (`extension/src/video.ts`, `plainlyWatching`). The tab is the active tab of the focused window (the extension reports no other), and in one of its frames a `<video>`:

- is playing: not paused, not ended, with a frame to show (`readyState` at least `HAVE_CURRENT_DATA`);
- doesn't have the `loop` attribute;
- is in a frame whose document is visible;
- and covers at least a quarter of the viewport (`MIN_VIEWPORT_SHARE`), measured as its visible area inside the top-level viewport, or is fullscreen (it is, or is inside, the fullscreen element).

A video in picture-in-picture counts whatever its size and its frame's visibility, since its window floats over everything. A watch page's player covers 40 to 100% of the viewport (more in theatre mode and fullscreen); a corner advert covers 2 to 8%, an inline article video 10 to 20%. A quarter sits between them.

What it gets wrong:

- **It counts too much** when a large video plays with nobody watching: a person who walks away from a watch page with autoplay on counts as watching until the playlist ends, as they already did with sound. A news page whose player is a quarter of the screen counts while its muted autoplay runs. A video under an overlay or a cookie banner still counts, since the extension doesn't look at what covers it. These are bounded by the video ending (and the hold), by locking, and by the window losing focus.
- **It counts too little** for a small player someone does watch (a quarter of the viewport is about a 960×540 player on a 1920×1080 screen; a phone-sized player in a corner doesn't count), for looping clips (short-video players that loop one clip while idle), for videos drawn in a `<canvas>` or inside a shadow root (media events from a shadow root don't reach the document), and for a muted video in picture-in-picture over another app (the extension reports only while its browser is focused). Looping clips are left out because a landing page's full-screen background video loops, and counting it would make a page left open count for ever; scrolling short videos is active use anyway.

**Picture-in-picture and fullscreen.** Chromium exposes `document.pictureInPictureElement` and fires `enterpictureinpicture` and `leavepictureinpicture`; the watcher uses them. Firefox's picture-in-picture is a browser feature the page can't see: the video stays in the page with its size, so it counts by area while its tab is visible. Fullscreen is read from `document.fullscreenElement` on `fullscreenchange`.

**Iframes.** A YouTube embed is a cross-origin iframe, and the extension's content script ran only in the top frame. The watcher (`extension/src/watch.ts`) is a second content script with `all_frames: true` and the same `http://*/*` and `https://*/*` matches, so it needs no new permission and changes no install warning: the extension already had its content script on every site. It measures each playing video with an `IntersectionObserver` with the implicit root, which for an iframe, cross-origin or not, is the top-level viewport, clipped by the iframe. The top frame reports the viewport's size; the background combines the frames of the tab (`TabVideos`), keyed by `sender.frameId`. `chrome.webNavigation.getAllFrames` (the extension already has `webNavigation`) drops reports from frames that no longer exist, `webNavigation.onCommitted` from frames that navigated, and `pagehide` sends a last empty report. Videos in `about:blank` or `srcdoc` frames aren't seen.

**Pages that swap the `<video>` element.** The watcher listens for media events (`play`, `playing`, `pause`, `ended`, `emptied`, `loadeddata`) in the capture phase on the document, so any video that starts playing is seen, whenever the page added it. A tracked video that is removed is dropped at the next report; while anything plays, a check every 30 seconds catches one removed without being paused.

**How it travels.** The extension sends `video` beside `audible` in its observation; `killjoy native-host` and `POST /browser/observation` carry it, absent meaning false. The node puts it on the foreground it gives the tracker (`State::enrich_foreground`, `browser_observation`), and the tracker records it on the `core/foreground` interval as `video` (omitted when false). Usage derivation counts idle time while `audible` or `video` is set and calls the basis `video` when only `video` was, so "What counted" and `killjoy usage detail` say why the idle time counted. The tracker holds a video that stops for `SOUND_HOLD_MS` (30 seconds), as it holds sound, so the countdown between two videos changes nothing and at most 30 seconds of idle time count after the last one stops. Unmuting moves an interval from `video` to `audible` without an open.

**Compatibility.** An extension that predates `video` never sends it, so a newer node sees what it always saw. A newer extension's `video` is an unknown field to an older native host or node, which serde ignores: idle time with a muted video doesn't count there, as before. A newer device's `core/foreground` interval with `video` reads, on an older device, as an interval with nothing playing, so that device's own summaries and explanations of the other device's history would leave out its muted-video idle time; limits aren't affected, because a shared limit adds each device's own count (its `core/contribution`), not a re-derivation of its intervals. The context key `audible` (`docs/engine.md`, "Context") stays sound only.

**Cost.** Nothing polls. The watcher listens for media events, fullscreen, picture-in-picture, visibility and (top frame only) resizes, and observes only videos that have started playing with one `IntersectionObserver` (thresholds at tenths of the video's area). It debounces by half a second and sends a report only when it changes; an iframe where nothing has played never reports, and the top frame reports once when it loads (with the viewport size) and then only on change. The background re-observes the tab only when the tab's answer changes, so a page scrolled while a video plays costs messages inside the browser and at most one observation each time the answer flips. While a video plays, each frame with one re-checks every 30 seconds.

**What remains.** Native apps playing muted video (a media player with its sound off) don't count while idle: the platform sees sound streams, not pictures. Neither does a browser without the extension, and nor do video in a `<canvas>` or a shadow root, a small player, or a looping clip, as above.

## Fail-closed semantics when the service is not running

When the local Unix socket is missing or refuses connections (for example `killjoyd` is stopped, restarting, or not yet started):

1. **`killjoy native-host` stays alive** (it only exits when the browser closes stdin). On any observation or heartbeat while disconnected, it replies with `{ "type": "service_unavailable", "message": "..." }` instead of crashing. A background task retries connecting to `GET /v1/watch` with exponential backoff (1s → 15s) and sends `{ "type": "service_connected" }` plus `{ "type": "recheck", "reason": "reconnected" }` as soon as the socket answers.
2. **What the extension CAN honestly enforce on its own:**
   - **Hold already-known active restrictions across daemon restarts.** The extension caches active `BrowserDecision` restrictions (keyed by domain and `(domain, section)`) and `hidden_sections` in `storage.local`. While `service_unavailable`, if a site matches a cached restriction whose `ends_at` is absent or still in the future, the extension continues enforcing it (`block`, section block, `hide_section`). Once `killjoyd` reconnects, a forced `recheck` replaces the cache with authoritative state.
   - **Keep retrying and show clear status.** The extension badge displays `!` and the popup explicitly reports `"Killjoy service not running (retrying)"` so silent failure is visible.
3. **What the extension CANNOT honestly enforce on its own:**
   - **Fresh rule evaluation and cross-device budgets.** The extension does not store the account's SQLite event log, relay clock offset, or other devices' contributions; it cannot compute whether a new daily limit has been crossed while `killjoyd` is down.
   - **Anti-tamper against disabling the extension.** A user with browser access can disable an unpacked/user-installed extension or open an unpermitted private window. Enforcing against a missing or disabled extension is the desktop service's responsibility via missing heartbeats and `on_silence` (and, where desired, OS-managed browser policies).
   - **Blanket blocking before first contact.** On a clean install before the extension has ever connected to `killjoyd`, blocking every website would make the browser unusable; the extension therefore reports `service_unavailable` without inventing blocks it was never told about, while enforcing every known active block it has received.

## The extension as a device

Installed on a machine without `killjoyd`, the extension is a Killjoy **device** of its own: it joins an account (or runs standalone on this browser only), observes tabs and browser idle/lock state, evaluates rules, enforces them in the browser, and participates in the account's sync, heartbeats, shared limits, key rotation, proposals, and client admission on equal footing with a phone or desktop service.

When `killjoyd` (via `killjoy native-host`) is present on the same machine, the extension stays strictly a sensor for `killjoyd` and never runs a second device alongside it, so browser time is never double-counted.

### Architecture decision: real `killjoy-node` in WebAssembly

Killjoy's core rule is one implementation of the model and of what a device does. Rather than writing a second device in TypeScript, the extension compiles and runs the real Rust `killjoy-node` (along with `killjoy-store`, `killjoy-sync`, `killjoy-engine`, `killjoy-view`, `killjoy-crypto`, and the `killjoy-api` router) to `wasm32-unknown-unknown` in a thin wrapper crate (`crates/killjoy-extension`), packaged inside the extension bundle with no remotely hosted code.

The three platform boundaries that previously assumed a native OS are handled as follows:

- **Storage (`killjoy-store` + Sealed IndexedDB).** `rusqlite` 0.43 already compiles for `wasm32-unknown-unknown` through `sqlite-wasm-rs` using its in-memory VFS, and exposes `Connection::serialize` / `Connection::deserialize_read_exact` (`serialize` feature). An MV3 service worker has no OPFS `FileSystemSyncAccessHandle`, and Firefox MV3 has no `chrome.offscreen` API (nor does Chrome Web Store allow abusing offscreen documents solely to host SQLite). Instead, `killjoy-store` runs SQLite in memory inside the extension's background script, compresses serialized snapshots with `CompressionStream("deflate-raw")`, and persists them atomically into IndexedDB (`killjoy-extension-device`), encrypted with AES-256-GCM under a non-extractable WebCrypto `CryptoKey` stored in the same IndexedDB (the same sealing design as `sdk/ts`'s `SealedIndexedDbStorage`). Before any mutating HTTP request (pushing events, wrapping stream keys, or sending prunes) leaves the browser, `PersistingTransport` flushes any dirty SQLite changes to IndexedDB and aborts the network request if persistence fails, so the device's own stream can never fall behind what was pushed to the relay across an abrupt service worker kill. Routine usage ticks throttle snapshot saves to 30 seconds while event/rule writes debounce at 2 seconds and mutating API calls flush immediately; `State::prune` runs `VACUUM` when pruning deletes 100 or more events so snapshot size stays bounded. On restart, the background loads and decrypts the image into `Store::open_from_bytes`, replays the engine, and recovers any open intervals saved at the last tick (`State::recover_open`). A single owner (the background script) holds the database, guarded by an in-process singleton and the Web Locks API (`navigator.locks.request("killjoy-extension-device-db", ...)`) so two worker instances never write over one database concurrently.
- **Transport and time (`killjoy-sync` + `killjoy-node`).** `killjoy-sync` puts HTTP and WebSocket I/O behind a small `Transport` trait with two implementations: `NativeTransport` (`reqwest` + `tokio-tungstenite`) on native targets, and `BrowserTransport` (`fetch` + `AbortController` + `WebSocket`) on `wasm32-unknown-unknown`. Both `relay` and `accounts` already emit permissive CORS headers (`access-control-allow-origin: *` with `killjoy-client`, `killjoy-time`, `killjoy-signature` and `retry-after`), so no extra `host_permissions` are needed. Async timers (`sleep`, `timeout`, `interval`), task spawning, and monotonic time use thin target-selected helpers (`tokio::time` / `tokio::spawn` / `std::time::Instant` natively; `setTimeout` / `wasm_bindgen_futures::spawn_local` + `futures_util::future::abortable` / `performance.now()` on wasm32), bridged over `tokio::sync` channels so `Node`, `Backend`, and `axum::Router` keep their `Send` bounds with zero `unsafe` code. The browser clock implements `killjoy_node::Clock` with `Date.now()` as wall clock, `performance.now()` as monotonic clock, `counts_suspend() = false`, and no boot id — matching Windows and macOS (`docs/node.md`, "Time"): restarts within a synced account recover uncounted time from the relay's `GET /v1/time` under `TimeKeeper`'s tamper bounds.
- **Service worker lifetime.** Chromium MV3 stops an idle service worker after ~30 seconds (an active WebSocket receiving periodic pings keeps it alive while connected, and `chrome.alarms` wakes it every 30 seconds — well inside `Tracker`'s 60-second `PULSE_MS` merge window — plus tab, navigation, window focus, idle, and extension message events wake it immediately). Every closed interval, rule change, outbox delivery, and 15-second tick (which persists `node/open_intervals` and `node/clock`) flushes the serialized SQLite image to IndexedDB before returning or immediately after state changes, so killing the worker mid-session loses no closed interval and at most one 15-second tick of an in-progress interval.

### Modes and preventing double counting

On startup the background checks whether `nativeMessaging` is available and probes `day.killjoy.native_host`:

1. **`"service"`** — `killjoy native-host` answered (connected to `killjoyd`, or installed while `killjoyd` is temporarily stopped). The extension stays a sensor as before and offers no standalone device screens. If this browser previously ran as a device and later detects `killjoy native-host` (on start or during periodic 5-minute probes), it immediately stops its browser device node from observing, recording, or publishing so usage is never double-counted, switches to `"service"` mode, and reports a plain `replaced_device` notice telling the person to remove the old browser device from the account on the Devices screen.
2. **`"device"`** — No native host is present, and this browser has either joined/created a Killjoy account or activated browser-only standalone mode (`"Use on this browser only"`). The WASM `Node` runs continuously when awake, observes the browser, evaluates and enforces rules, and syncs with the relay (when joined to an account).
3. **`"none"`** — No native host is present and the browser has neither joined an account nor activated standalone mode. The WASM node is kept ready lazily so onboarding can sign in (`POST /account/link/start`), pair (`POST /pairing/start`, `POST /pairing/join`), create an account (`POST /account`), or activate browser-only standalone mode (`{ type: "killjoy/standalone" }`, or adding a rule). No usage is observed and no error badge is shown until activated.

**Note on `nativeMessaging` permission.** Chrome permits `nativeMessaging` in `optional_permissions`, but optional permissions are never granted on install and require an interactive user gesture (`chrome.permissions.request`) before `chrome.runtime.connectNative` can run. Keeping `nativeMessaging` in `permissions` lets the extension probe the desktop service automatically on start, detect a desktop service installed later without double counting, and keeps automated sensor-mode installs working without manual permission dialogs. The background still checks `chrome.permissions.contains({ permissions: ["nativeMessaging"] })` and listens to `chrome.permissions.onAdded`, so a store-only manifest variant moving `nativeMessaging` to `optional_permissions` (with an explicit "Connect to desktop service" prompt in the UI) works without code changes.

### What a browser device can and cannot honestly observe and enforce

A browser device reports `capabilities.platform = "browser"`, `observe = ["foreground", "section", "idle"]`, `enforce = ["block", "hide_section", "wait", "intent", "inform"]`, and defaults its device name to the browser's name (e.g. `Chrome`, `Chromium`, `Firefox`, `Edge`, `Brave`).

- **Can observe:** active tab domain, site section (`url.ts` / catalogue), page title (stripped in incognito windows), audible playback (`tab.audible`), plainly-watched muted video (`watch.ts`), window focus, and browser idle/lock (`chrome.idle`, feeding `Idle`, `Active`, `Locked`, `Unlocked` into `Tracker`). Recorded as the same `core/foreground`, `core/presence`, and `core/session` events as every other device, with `app` set to the browser's canonical id.
- **Cannot observe:** other desktop apps, other browsers or browser profiles, system notifications, Wi-Fi SSIDs, GPS/location, Do Not Disturb, or private/incognito windows when the user has not enabled "Allow in Incognito" / "Run in Private Windows".
- **Can enforce:** `block` (redirecting to `blocked.html` or closing the tab when `close: true`, returning automatically when the rule lifts or a way through opens), `hide_section` (CSS injection), `wait`, `intent`, and `inform`. Ways through a block (passes, delayed asks, claiming earned time, and requesting an unlock from an approver) work from the block page via the local API (`GET /rules`, `POST /rules/{id}/way`, `POST /rules/{id}/unlock-requests`) and restore the tab automatically via `killjoy/watch`.
- **Cannot enforce:** `lock_out` (beyond rules that include a `block` fallback), `screen_off`, `grayscale`, `hold_notifications`, `slow_network`, OS-level network blocking (`killjoy-guard`), NFC tag scanning, or preventing the user from disabling/removing the extension or switching to another browser.
- **When the browser is closed:** the extension cannot run, observe, or send heartbeats. Other devices in the account see it as silent — identically to a phone that is powered off — and `on_silence` policies (`ignore`, `count_as_usage`, `enforce`) apply to it exactly as to any other `device` client. Any intervals already closed before the browser shut down stay persisted in IndexedDB and flush on next start; blocks stored locally are enforced immediately when the browser reopens, before the relay is even reached.

### Storage safety

The browser device holds full device keys (Ed25519 signing key, X25519 encryption key, account secret, and stream private keys) — worth the whole account until revoked from another device.

- **Where they live:** inside the serialized SQLite image in the extension's private origin IndexedDB (`killjoy-extension-device`), encrypted with AES-256-GCM under a non-extractable WebCrypto key stored in the same IndexedDB. Keys are never placed in `chrome.storage.local`, never logged, and never exposed to web pages or content scripts.
- **What can and cannot read them:** web pages, content scripts, and other browser extensions cannot access this extension's IndexedDB origin or call `killjoy/api` / `killjoy/watch` (the background rejects any message or port whose sender is not an extension page of `chrome.runtime.id`). Like `docs/web-app.md` ("Security"), a non-extractable WebCrypto key protects against raw record exports without the key, but **does not** protect against a copy of the whole browser profile on disk (browsers store non-extractable key bytes inside the profile directory) or local malware running as the OS user.
- **CSP, framing, and packaging:** the WebAssembly binary (`killjoy_extension_bg.wasm`) is bundled directly inside the extension package. `content_security_policy.extension_pages` is `script-src 'self' 'wasm-unsafe-eval'; object-src 'self'` — no `'unsafe-eval'`, no remote scripts, and no extra permissions. No extension pages are listed in `web_accessible_resources` (background redirects use `tabs.update`), and both `app.html` and `blocked.html` refuse to render when `window.top !== window.self`.

### Packaging and Chrome Web Store release

`pnpm --dir extension run package` produces deterministic archives `extension/dist/killjoy-chromium-<version>.zip` and `extension/dist/killjoy-firefox-<version>.zip`. The unpacked Chromium development build (`extension/dist/chromium`) keeps `key: CHROMIUM_PUBLIC_KEY` in `manifest.json` using the Chrome Web Store's public key so unpacked development builds share the store ID (`fcogpoomfjeebnebnmddbbhcmgcnokhi`, matching `STORE_CHROMIUM_EXTENSION_ID` and `DEV_CHROMIUM_EXTENSION_ID` in `crates/killjoy-cli/src/browser.rs`), whereas the store zip omits `key` because Chrome Web Store rejects uploads containing a manifest `key`.

- **Chrome Web Store item ID:** `fcogpoomfjeebnebnmddbbhcmgcnokhi`
- **Publisher ID:** `01a9bdcf-e8d0-46ba-956d-2ef4dde4dc43` (found in the Chrome Web Store Developer Dashboard under **Publisher → Settings**)
- **Store listing choices:** category `Workflow and planning`, language `English`, payments `Free of charge`, visibility `Public`, distribution `All regions`
- **Submission (`0.1.0`):** submitted as Killjoy Screen Time on `2026-12-08` with "publish automatically after it has passed review" on. It passed review and has been public since `2026-12-10`, at `https://chromewebstore.google.com/detail/killjoy-screen-time/fcogpoomfjeebnebnmddbbhcmgcnokhi`. The dashboard warned that broad host permissions lengthen the review. An earlier submission the same day, under the project's old name, was cancelled before review; the item, its package, listing text, images, privacy answers and test instructions were then all replaced. The package was built from commit `e1858d5`, `extension/dist/killjoy-chromium-0.1.0.zip` SHA-256 `4aa57dc2dcd2cf45228f5c71b0edd2742f94478a995e55c25af81da2591b24e2`. The listing's homepage and support addresses are `https://killjoy.day` and its privacy policy is `https://killjoy.day/privacy`; its official site is `killjoy.day`, which is verified in Google Search Console as a domain by a `google-site-verification` TXT record in the `killjoy.day` zone (removing that record removes the verification). Setting the official site meant cancelling the first Killjoy review and submitting again the same evening.

- **Update (`0.1.2`):** carries the same-device sign-in return, the blocked-tab restore fix (a late recheck could send a tab back to the page a rule had just stopped covering, over a newer navigation) and the earned-exit fix (an exit that already held no longer shows the block page first). Uploaded and submitted for review on `2026-12-10`, once `0.1.0` was public, with automatic publishing on; `0.1.0` stays public until it passes. The package is `killjoy-chromium-0.1.2.zip` from commit `c632c3b`, SHA-256 `2d50c4001463a39745111c8ec54ca799e9c78a44af8bc33725f7cfb6504a4d49`, the same file as on the GitHub pre-release. `0.1.0` still signs in against the current accounts service by the check-code path. `0.1.1` and `0.1.2` are on GitHub as pre-releases (`extension-v0.1.1`, `extension-v0.1.2`) with a keyed zip for loading unpacked.

- **Update (`0.1.3`)** adds the new account setup. Submitted to Chrome for review on 2026-12-14 with automatic publishing enabled. The store archive on the GitHub pre-release `extension-v0.1.3` has SHA-256 `0be50411dc9b7da412e10ca646888dfca08f2f0822cbe1094f89174546f9153a`.

Follow [the release workflow](releases.md#prepare-a-patch) to publish the GitHub packages and submit the same Chromium store archive for review. The main-only `chrome-web-store` environment supplies `WIF_PROVIDER`, `CWS_PUBLISHER_ID` and `SERVICE_ACCOUNT`. Run `gh workflow run release-extension.yml --ref main` with no inputs to check the store.

### Extension messaging API for screens

Extension pages (popup, dashboard tab, block page) talk to the background over Chrome/WebExtension messaging using the exact local API contract (`docs/local-api.md`), served directly by `killjoy_api::server::router` over `Node`:

- `chrome.runtime.sendMessage({ type: "killjoy/mode" })` → `{ mode: "service" | "device" | "none", service_dashboard?: string, replaced_device?: { device: string, device_name: string, message: string } }`
- `chrome.runtime.sendMessage({ type: "killjoy/standalone" })` → activates browser-only standalone mode from `"none"` and returns `{ ok: boolean, mode: "device" | "service", error?: string }`.
- `chrome.runtime.sendMessage({ type: "killjoy/api", method, path, body? })` → `{ status: number, body: unknown }`. Accepts paths with or without `/v1` prefix (e.g. `"/status"` or `"/v1/status"`). In `"device"` and `"none"` modes every local API route is served by `killjoy_api::server::router`. In `"service"` mode it answers only what the native host offers (`GET /status`, `POST /browser/observation`, `POST /browser/heartbeat`, `POST /events` for `app.browser/intent`) and returns `503` (`unavailable`) for other routes.
- `chrome.runtime.connect({ name: "killjoy/watch" })` → posts local API `WatchMessage` JSON objects (`event`, `decision`, `rules`) as they happen.

Messages and ports with these names are accepted only from extension pages (`sender.id === runtime.id` and extension origin URL), never from web pages or content scripts.

## Live desktop E2E verification

`extension/scripts/e2e-killjoyd.mjs` runs a repeatable end-to-end check on a Linux desktop with the real `killjoyd`, `killjoy`, and built Chromium extension against an isolated data directory, socket, and Chromium profile:

```sh
rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli
(cd extension && pnpm install && pnpm build)
node extension/scripts/e2e-killjoyd.mjs
```

It verifies that visiting YouTube attributes usage to `youtube` in `killjoy usage --by service`, a domain block shows the extension's block page without closing the browser window, a YouTube Shorts section rule blocks `/shorts` while allowing `/watch`, and retiring a zero-delay rule automatically restores the blocked page via `GET /v1/watch`.

`extension/scripts/e2e-chromium.mjs` runs the extension in Playwright's Chromium against `FakeBackend` (`rcargo --pull killjoy --pull debug/examples/fake_server build -p killjoy-cli --bin killjoy --example fake_server`, then `node scripts/e2e-chromium.mjs` in `extension/`). Among its checks: a small muted advert reports no `video`, a large muted video reports `video: true` with `audible` false, pausing it reports it stopped, and a large muted video in a cross-origin iframe reports `video: true`.

`extension/scripts/e2e-integrated.mjs` and `extension/scripts/e2e-parity.mjs` exercise the full browser-device UI and parity flows in real Chromium against the real background, local Cloudflare Workers (`relay` and `accounts`), real `killjoyd` instances, `relay-proxy` (`rcargo --pull debug/examples/relay-proxy build -p killjoy-node --example relay-proxy`), and the TypeScript SDK. Ordinary runs write nothing into the repository; set `SCREENSHOTS=1` to update `design/extension/integrated/`.
