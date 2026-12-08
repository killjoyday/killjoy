# The web app

The web app is the dashboard as a web page that isn't served by a device. It is a set of static files that can be hosted anywhere. It joins the account as an `app` client: it shows a pairing code, a device admits it with `killjoy pair accept <code> --kind app …`, and from then on it reads the account through the relay, decrypting what its grant allows in the browser. It writes only what the grant allows.

Its grant, like every grant, carries no name: the admitting device names the browser in its `core/directory`, and the Devices screen shows names from the directories the core has read (`docs/protocol.md`, "Names"). The browser holds no person key; it acts for its person only through the grant a device of that person issued.

It has the same screens as the dashboard a device serves (Today, History, Rules and the builder, Proposals, Activity, Categories, Devices), plus "This browser", which shows what its grant allows and lets the person forget the browser.

Code: `web/` builds both pages (`pnpm build` for a device's dashboard, `pnpm build:app` for this one). The web app's own parts are `web/src/account/`, `web/src/web-app/` and `web/app/`. Its core is `crates/killjoy-web`, and it uses `crates/killjoy-view` and the TypeScript SDK (`sdk/ts`).

## How it is built: the decision

The rule is that there is one implementation of the model. Rule evaluation, rule state, retirement timing and usage are never written a second time in TypeScript. There were two ways to honour that:

- **A: the node in WebAssembly.** Compile `killjoy-node` for the browser and have it hold the account.
- **B: something smaller.** Compile only the parts that answer the dashboard's questions, and let the SDK, which already exists for third-party clients, handle pairing, transport, verification and decryption.

**We chose B.** `killjoy-node` is built around a device: tokio, SQLite through `killjoy-store`, the platform traits, the sync client (tokio-tungstenite), the outbox, the clock that bounds the relay's time, and publishing contributions and heartbeats. Compiling it for the browser would have meant rewriting most of it behind new traits, and the browser needs none of what a device does. It observes nothing, enforces nothing and publishes no contributions.

The dashboard's read side was already separate in spirit, so it moved, without being rewritten, into a crate both sides use:

- **`killjoy-view`** (new, pure, builds for wasm32) holds the views a device's local API answers with: the roster of grants and revocations (`Roster`), event history behind a `History` trait (the device's SQLite store, or memory in the browser), the rule, usage, event, device and proposal views and rule explanations (`Reader`), usage derived from devices' `core/foreground` and `core/presence` intervals with old `core/usage` events read as they are (`usage.rs`), the ingest checks a device applies to a `rules` event, and the labeler that resolves apps and domains to services and categories. These were moved from `killjoy-node` (`account.rs`, `node.rs`, `state.rs`, `labels.rs`, `usage.rs`) as they were. `killjoy-node` now calls them through `StoreHistory`, and its tests pass unchanged.
- **`killjoy-web`** (new) is the web app's core: a thin layer over `killjoy-view` and `killjoy-engine`, compiled to WebAssembly with wasm-bindgen. It takes events the SDK has already verified and decrypted, does with each what a device does after decrypting it (checks a `rules` event against its sender's grant at `received`, keeps the newest event in a slot, applies it to the engine, notes mappings and stream directories, and tracks the rules log of decision D), and answers the local API's questions in the local API's JSON shapes. It also builds new rules and template rules as a device does, so the browser never builds a rule itself.

The SDK does what it does for every client: it pairs, keeps the identity, fetches and follows events, checks each event's signature against its sender's grant chain back to the account's roots, decrypts, and sends writes after checking them against the grant. The decrypted events go straight into the core and nowhere else.

In the page, `AccountApi` (`web/src/account/account-api.ts`) answers the same calls as the device's local API client, so the screens don't know which one they are talking to. The store gained `useBackend`, and a few screens gained notes about what the grant leaves out. Otherwise the screens are the device dashboard's, unchanged.

### What the web app sees, and what it can't

- **Only what devices have synced.** A device records what was in front as intervals and sends one when it ends: when what is in front changes, or after an hour at most. A device counts the interval it is still growing up to now; the browser can't see it until it is sent. Time spent on a device that is offline shows up once it has synced. The usage screens say this in a note.
- **Only what the grant lets it read.** Usage comes from each device's `detail` stream, and a grant names those streams device by device. `--read detail` grants the detail streams of the devices on the account *when the browser is admitted*. A device added later isn't readable until a device admits the browser again. The Today, History and Activity screens say which devices' usage is missing, and when no detail is readable they say so instead of showing empty charts. Without `rules`, the Rules screen says that it can't read rules.
- **Its own view of shared rules.** Shared rules, such as a daily limit across devices, are evaluated from devices' contributions in the `state` stream, exactly as one device sees another's. The browser contributes no usage of its own. So a rule's state in the browser matches what a device shows once both have synced. "Right now" and the decision for an app are judged as on a device of the person that has no usage of its own.
- **Rules counted on each device.** A rule whose limit is counted on each device on its own (a `local` scope, or a session or rolling window) is counted by each device from its own usage, and the browser has none. So the core asks the engine to count the rule as each of the subject's devices whose `detail` stream the grant lets it read, from the intervals that device has sent: the same count that device shows, less the interval it is still recording. The rule's progress lists each of those devices and its value is the highest, the device nearest the limit ("15m of 1h used on laptop"); "What counted" lists each device's pieces, and its last line is the highest on one device rather than a total. A device whose usage the browser may not read isn't counted, and the rule says so; when it may read none of the devices the rule applies to, the rule shows no progress and says why in place of it. Limits over events (`events` sources) are not counted this way.
- **Nothing a device knows only locally.** The browser can't show what is in front of the person, a device's outbox, or a device's dropped events.
- **A rule's state changes with the clock.** A device tells its dashboard when a rule's state changes, for example when a retirement comes due. The web app works out the next such moment from the rules it was given and refreshes then.

### Writing

What the browser may write is decided by its grant, which the SDK checks before sending. Devices check it again on receipt and drop what exceeds it.

| Action | Needs | Where |
|---|---|---|
| Add a block | `rules.add_block`, within its cap, and append on `rules` | Builder, templates |
| Add an allow | `rules.add_allow` | Builder, templates |
| Start or cancel a retirement | `rules.retire` | Rules |
| Add to a category or service | `rules.add_block` (a capped client's addition is shown, and counts only for rules within its cap) | Categories |
| Take something out of one | `rules.add_allow` (taking out can loosen any block on the category) | Categories |
| Ask for any of these | a stream of its own (every app has one) | Builder and templates ("Ask a device to add it"), Rules ("Ask a device"), Categories ("Ask a device") |
| Accept or decline a proposal | a device: only a device's answer counts | Proposals lists them, read-only |
| Accept a rule someone else made about the person | a device of that person: only a device's acceptance counts | Proposals lists it under "Rules waiting for you" and says to accept it on a device |
| Admit or remove devices, apps or agents | a device: only a device grant may issue grants, and the browser's is an app's | Devices lists every client with what it may do, without the controls |

Each screen shows the limit before the person tries. The builder disables "Review and add" and says why, for example "This browser may only add blocks that can be retired within 1 day; this one takes 2 days." Where the grant falls short, it offers to send a `core/proposal` instead. A device lists it under `killjoy proposals`, and the person accepts or declines it there.

**A retirement started in the browser still waits out the rule's own delay.** The browser files a `core/retire`, and every device counts the delay from when the relay received it, as for a retirement from a device. The end-to-end test checks this against a real device. The browser can't cancel a retirement it lacks the right to start.

A proposal can add a rule, retire one or change a category. Where the browser's grant doesn't allow a category change (taking something out needs `add_allow`), Categories offers "Ask a device" instead. The Proposals screen says in words what a proposed mapping would do: what the thing counts as now, and which blocks it would come under at once or leave after their delays. A browser whose `add_block` is capped may add to a category, and Categories says that such an addition counts only for blocks that can be retired within the cap.

### Live

The SDK follows the account over the relay's WebSocket. New events go into the core as they arrive, and the screens are told what changed in the same messages the device dashboard gets from `/watch`. A rule made on a device appears in the browser without a reload, usually within a second or two of the device syncing it. Grants are reloaded every 30 seconds, so a newly admitted client or a revocation shows up within that time.

### Size and cost

The core is about 2.7 MB of WebAssembly (about 620 KB gzipped), most of it time zone data and the app and domain catalogue. The script is about 290 KB (95 KB gzipped). Verified events are cached in the browser's sealed IndexedDB store (`SealedIndexedDbStorage`) in chunks alongside the relay cursor, so later visits load cached events locally and fetch only what arrived since. Any corrupt, old-format or out-of-scope cache (for instance after a grant's readable streams change) is discarded and rebuilt with a full fetch.

**The grant order is pinned between visits.** The SDK saves the account's cut-off for version 1 grants (`docs/protocol.md`, "Grant version 1") with its stored account the first time it learns it, and the page passes it to the core (`first_v2` in the core's setup) before the core takes in any grant. So a relay that lists the grants in another order on a later visit, to cut off version 1 grants or to let one it made up count, or to move which rules about someone else need acceptance, is not followed, in the core or in the SDK. The core reports each such listing (`Account::disputes`), and every screen shows a notice that says in plain words that the relay's record doesn't match what this browser saw before and that the browser kept what it saw first; "This browser" lists the SDK's own reading of it under the relay. A browser that joins, or forgets itself and joins again, starts from the cut-off the admitting device put in the pairing answer, which the SDK saves with the account as it joins, and doesn't join on a listing that contradicts it (`docs/security.md`, question F). Admitted by a device on an older build, which hands over none, it takes the relay's order on that first visit.

## Recommended grant

The join screen suggests, and explains in plain words:

```
killjoy pair accept <code> --kind app --read summary,rules,state,detail --rule-cap add-block:24h,retire --expires 30d
```

| Part | Why |
|---|---|
| `--read summary,rules,state,detail` | Every screen works: rules and their state, usage on every device on the account now, devices' heartbeats and contributions. Not `ext`, which holds other apps' and agents' own events; the browser doesn't need them. |
| `--rule-cap add-block:24h` | The browser can make things stricter, but a block from it can be retired within a day. A stolen key can only add annoyance that lasts a day. A stricter block is asked for with a proposal and added on a device. |
| `retire` | Starting a retirement from the browser loosens nothing early: the rule's delay is counted from the relay's stamp, and the person can cancel it from a device. Leave it out if even starting one should need a device. |
| no `add-allow` | An allow loosens a block. That stays on devices. |
| `--expires 30d` | A forgotten browser stops working by itself. Joining again takes a minute. |

**The narrowest grant** is `--kind app` with no other flags. The browser can append only to its own stream and read nothing of the account. The app still works, but has nothing to show: every screen says what it can't read, the Rules screen says it can't read rules, and the builder offers only to send a proposal. The end-to-end test checks this.

## Security

This section is also in [security.md](security.md#the-web-app).

**What is stored, and where.** The browser keeps its identity (two private keys), the account's root public keys, the account secret (which derives stream ids and decrypts nothing), the relay URL, the account id, and a cached copy of the verified, decrypted events its grant already allowed it to read (along with the relay sequence cursor and readable stream list so later visits fetch only what is new). All of them are stored in IndexedDB through the SDK's `SealedIndexedDbStorage`. Each value is encrypted with AES-GCM under the same non-extractable WebCrypto wrapping key, with the value's name as associated data. Stream keys are not stored: they are fetched and unwrapped on each visit. The cached event copy is dropped as soon as the browser learns it was revoked, destroyed along with the wrapping key on "Forget this browser", and discarded in favour of a full fetch if it is corrupt, in an older format, or no longer matches the grant's readable streams.

**What the non-extractable key does and doesn't protect against.**

- It **does** keep the stored values unreadable on their own: a copy of the IndexedDB values without the key, a database dump or a value read through a storage bug is ciphertext. It also stops any script from reading the wrapping key's bytes, because WebCrypto won't export it.
- It **does not** protect against code running on the page. A script on the page's origin (an XSS bug, a malicious host) can ask WebCrypto to decrypt with the key, so it can read everything. This is a limit of every browser key store.
- It **does not** protect against a copy of the browser profile. Browsers keep the bytes of a non-extractable key in the profile on disk, so whoever copies the whole profile (malware running as the user, a backup of the profile) carries the key along with the ciphertext — including the cached events read on previous visits, even if the browser's grant was revoked meanwhile before the page next opened to clear its cache.
- What would do better: WebCrypto Ed25519 and X25519 keys made non-extractable from the start, so the identity's bytes never exist in JavaScript at all. This needs the SDK to sign and unwrap through WebCrypto. An optional passphrase that wraps the stored values would protect against a copied profile, at the cost of typing it on each visit. Neither is built.

**A stolen key** (the identity and account details, from the browser or a copy of its profile) is worth exactly the grant until a device revokes it or it expires:

- it can read everything the grant allows, from the oldest event the relay keeps to the moment it is revoked. After revocation, devices rotate the keys of every stream it could read, so it can read nothing written afterwards;
- under the recommended grant it can add blocks retirable within a day, and start retirements. Each retirement waits out its rule's full delay and shows as "retiring" on every device, where the person can cancel it. Starting it again restarts the full wait;
- it can add apps and sites to categories. That changes the labels the screens show, and rules count such an addition only if they are within its cap (`docs/security.md`, decision F), so it can make things stricter for a day at most;
- it can file proposals, which change nothing unless the person accepts them on a device;
- it can't add allows, take anything out of a category, answer proposals, admit or remove devices, or exceed its grant in any way: devices drop what exceeds it.

Revoke it from a device: `killjoy device revoke <client id>`, or Remove on a device's Devices screen. The browser's client id is on its "This browser" screen. "Forget this browser" removes the key from the browser but doesn't revoke it, and the screen says so.

**A malicious host** (whoever serves the page's files) can serve a page that does anything the page can do. It could send the identity and the account secret somewhere, and read and write everything the grant allows, now and until revocation. Subresource integrity doesn't help here, because the host serves `index.html`, which names the hashes. It can't do more than the grant allows, and it can't read anything from accounts whose browsers never loaded its page. What limits this:

- host the page yourself (below), or use a host you trust as much as you trust the grant you give it;
- the build is reproducible. Build the same commit yourself and compare `build.txt`, or the build hash the page shows on "This browser" with yours;
- keep the grant small and give it an expiry.

**What the page does to keep its own origin clean.**

- **Content Security Policy.** It is set both as a `<meta>` tag and in `_headers`:

  ```
  default-src 'none'; script-src 'self' 'wasm-unsafe-eval'; style-src 'self'; img-src 'self'; manifest-src 'self'; connect-src 'self' <relays>; base-uri 'none'; form-action 'none'; require-trusted-types-for 'script'; trusted-types 'none'
  ```

  The `_headers` version also has `frame-ancestors 'none'`, and `_headers` sends `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp`, so the page is cross-origin isolated (with COOP alone WebKit warns about it on every load). There is no inline script or style and nothing from another origin. `connect-src` names only the relays the build was configured for (`KILLJOY_RELAYS`), so even an injected script can't send anything elsewhere with `fetch` or a WebSocket. `'wasm-unsafe-eval'` allows compiling WebAssembly and nothing else.
- **No third-party requests.** The page uses system fonts, an icon of its own and no analytics. The end-to-end test fails on any request to another origin.
- **Subresource integrity.** The script and stylesheet carry `integrity` hashes, and the script fetches the WebAssembly with its own `integrity` hash. A copy of the files changed anywhere but `index.html` won't run.
- **Nothing secret is logged or sent.** Keys, the account secret, the pairing code and decrypted events go to the relay only as the protocol says (the pairing code never does; decrypted bodies never do) and are never logged.
- **No rewriting on the way.** `_headers` sends `Cache-Control: … no-transform`, so a host or proxy that would edit the page leaves it alone. This matters on Cloudflare: a zone with Web Analytics switched on adds a beacon script to every HTML page it proxies. The CSP refuses that script, but the HTML a browser receives then differs from the one `build.txt` lists. A request from `curl` is not rewritten, so compare what a browser gets (`curl` with a browser's `Accept` and `User-Agent`) when checking a hosted copy.
- **Relays.** Which relays the page may use is fixed when it is built, because the CSP must name them. The join screen offers those in `KILLJOY_RELAYS`, the first by default. `KILLJOY_RELAYS_KEPT` lists relays the page no longer offers but may still reach, so a browser that joined through an address a relay used to have keeps working; the published copy is built with `KILLJOY_RELAYS_KEPT=https://killjoy-relay.callumalpass.workers.dev` for that reason. A self-hosted copy for another relay is built with `KILLJOY_RELAYS=https://your.relay`.

**No service worker.** The page needs the relay to show anything, so working offline would gain little. A service worker would also make updates sticky: a bad or malicious version could keep serving itself after the host was fixed. Installation works without one: the page has a manifest and icons.

## Building and hosting it

```sh
KILLJOY_RELAYS=https://your.relay scripts/web-build-app.sh
```

This builds the core (`scripts/web-build-core.sh`: needs the `wasm32-unknown-unknown` target and `wasm-bindgen-cli` 0.2.130, matching `Cargo.lock`) and the page into `web/build-app/`, and writes `web/build-app/build.txt`. That file records the commit, relays, rustc, wasm-bindgen, node and pnpm versions and the SHA-256 of every file. Two builds of the same commit, with the same relays and versions, give the same files. Paths are remapped out of the WebAssembly, and the page's own hash (the build hash) is the `integrity` of its script, which pins the WebAssembly's hash in turn. `rust-toolchain.toml` names `stable`, not a version, so record the rustc version alongside a build you mean to compare.

Hosting is copying `web/build-app/` to any static host. Hosts that read `_headers` (Cloudflare Workers static assets, Cloudflare Pages, Netlify) apply the CSP header and the rest. Elsewhere, set them from `_headers` by hand; the `<meta>` CSP applies regardless. On Cloudflare Workers, from `relay/`:

```sh
pnpm exec wrangler deploy --config ../web/wrangler.app.jsonc
```

To try it locally: `pnpm preview:app` in `web/` serves `build-app/` on port 5175 (without the headers file; the `<meta>` CSP applies). The end-to-end suite serves it with `wrangler dev` and `web/wrangler.app.jsonc` instead, so the headers apply as on Cloudflare.

## Tests

- `crates/killjoy-web/src/tests.rs`: the core against hand-made events, including usage derived from foreground and presence intervals next to an old `core/usage` event, a retirement from the web waiting out its delay, a block beyond the web app's cap dropped, slots, revocation and duplicates.
- `crates/killjoy-web/src/tests.rs` also has `a_saved_cut_off_holds_against_a_backdated_version_2_grant` and `a_saved_cut_off_holds_against_a_version_2_grant_moved_later`: an account upgraded from version 1 read on a later visit with the cut-off pinned, against listings that move the first version 2 grant earlier and later; each keeps the blocks it kept before and reports the dispute, and an unpinned core takes the relay's order. `a_cut_off_from_the_pairing_answer_holds_when_the_first_version_2_grant_is_withheld` is a first visit with the first version 2 grant withheld: with the cut-off from the pairing answer a rule someone else made about this person waits for acceptance; with none handed over it counts unasked, for good.
- `sdk/ts/test/browser/storage-sealed.test.ts`: the sealed storage in Chromium.
- `web/e2e-app/app.spec.ts`: the built page in Chromium, Firefox and WebKit against a local relay and a real `killjoyd` on its scripted test platform. It covers joining, incremental reload from the sealed event cache and fallback on a corrupt cache, a relay that lists every grant a day earlier on a later visit (the test rewrites the relay's answer in the browser) being noticed on every screen and on "This browser" and not followed, and the notice going once the relay lists them as before, every screen agreeing with the device (including "What counted" on a rule, nested categories and section mappings with rights checks, Devices with each client's access and no controls, Proposals read-only), a rule made on the device appearing live, the grant's cap shown before trying, a rule made in the browser enforced by the device, a retirement from the browser honouring its delay, usage in the browser matching `killjoy usage` app by app for time the device recorded as `core/foreground` intervals, a narrow grant degrading and offering a proposal that neither browser can answer, and revocation dropping the cached events and ending access. `web/e2e-app/acceptance.spec.ts` adds a second person whose phone makes a rule about the first: the browser shows it waiting with no way to accept it, and the laptop blocks only once it accepts. It also fails on console errors and on any request to another origin. See `web/README.md` to run it.

The same suite runs against a published page and the deployed relay (`just web-e2e-deployed`, or `scripts/web-e2e-deployed.sh`): only `killjoyd` runs locally, joined to that relay, and the browser loads the page from its real `https` origin, so the page's CSP, the relay's CORS answers and the WebSocket are tested together. The script reads the relay's address and signup token from `~/.config/killjoy/relay.env`. Each run makes two accounts on the relay, which can't be deleted, so run it when a published page or a deployed relay changes, not routinely. It reads the commit from the page's `build.txt`, and tests of anything the page was built before skip themselves. WebKit runs in CI on Ubuntu; on a host where it can't start (Arch lacks the ICU 74 it is built against), `scripts/web-e2e-webkit.sh` runs it from Playwright's container image. See `web/README.md`.
