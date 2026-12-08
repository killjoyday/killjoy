# Killjoy Browser Extension

Manifest V3 browser extension for Firefox and Chromium-family browsers (Chrome, Chromium, Brave, Edge). It reports the active website and catalogue section to the local Killjoy service via native messaging (`killjoy native-host`) and enforces returned rules in the browser.

## Security and privacy guarantees

- **No network requests.** The extension makes zero HTTP, WebSocket, or DNS requests. All communication goes exclusively through the browser's `nativeMessaging` pipe to the local `killjoy native-host` process.
- **No remote code.** All TypeScript, CSS, Public Suffix List data (`tldts`), and catalogue section rules (`crates/killjoy-catalog/data/catalog.json`) are bundled at build time. Extension pages use strict `script-src 'self'; object-src 'self'` CSP.
- **Domain and section only.** URLs are reduced to their registrable domain (or a catalogued service subdomain such as `mail.google.com`) and optional catalogue section (`shorts`, `reels`, `feed`, etc.) before being sent to the local service. Raw page content is never read or transmitted. The video watcher reads only the state of `<video>` elements (playing, looping, visible size, fullscreen, picture-in-picture), and only a yes or no leaves the browser.

## Permissions requested (minimum set)

| Permission | Why it is needed |
|---|---|
| `nativeMessaging` | Connect to `day.killjoy.native_host` (`killjoy native-host`) to send observations/heartbeats and receive enforcement decisions and rule change notifications. |
| `tabs` | Read the active tab's URL, title, and private-window flag; navigate blocked tabs to `blocked.html` and back to the saved original URL once a block lifts; close tabs when a rule specifies `block` with `close: true`. |
| `webNavigation` | Observe single-page app history transitions (`onHistoryStateUpdated`) and navigation commits (`onCommitted`) so section changes (such as navigating into YouTube Shorts without a full page reload) are caught immediately. |
| `idle` | Detect when the screen is locked, so nothing is reported while it is. While the person is merely idle the active tab is still reported, with whether it plays sound or a video in view; the node decides whether that time counts. |
| `alarms` | Send the periodic 1-minute heartbeat and re-check open block pages reliably across MV3 service worker sleep cycles. |
| `storage` | Persist the last-known active restrictions cache (`storage.local`) so already-active blocks stay enforced across brief `killjoyd` restarts. |
| Content script on `http://*/*`, `https://*/*` | Inject CSS to hide section entry points (`hide_section`), render `wait` / `intent` / `inform` overlays in an isolated shadow DOM, and report SPA URL transitions. |
| Content script `watch.js` on the same sites, in all frames | Report which videos play in each frame and how much of the viewport they cover, so a video the person is plainly watching counts while they're idle, muted or not (`docs/browser.md`, "Muted video"). In all frames so embedded players (cross-origin iframes) are seen; the same match patterns, so no new permission or install warning. Listens for media, fullscreen, picture-in-picture and visibility events; no polling. |

No `scripting`, `webRequest`, `cookies`, `history`, `bookmarks`, or external host API permissions are requested.

## Development

```sh
cd extension
pnpm install
pnpm run typecheck
pnpm test
pnpm run build         # writes dist/chromium and dist/firefox
pnpm run lint:firefox  # runs web-ext lint on dist/firefox
```

Catalogue data (`src/generated/catalog.ts`) is generated automatically from `../crates/killjoy-catalog/data/catalog.json` during `generate:catalog`, `typecheck`, `test`, and `build`.

## Installing native messaging manifests

```sh
killjoy browser install --firefox --chromium --chrome --brave
killjoy browser status
killjoy browser uninstall --all
```

Then load `extension/dist/chromium` as an unpacked extension in Chromium-family browsers (its manifest includes a pinned public key giving extension ID `fcogpoomfjeebnebnmddbbhcmgcnokhi`, matching the Chrome Web Store release), or load `extension/dist/firefox/manifest.json` as a temporary/signed add-on in Firefox (ID `killjoy-extension@killjoy.day`).
