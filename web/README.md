# Killjoy dashboard

The web page each device's service serves on `http://127.0.0.1:47310`, opened with `killjoy open`. It is a Preact app built with Vite, with no other runtime dependencies, no CSS framework and no network requests beyond the local API. `docs/local-api.md` ("Loopback and the dashboard") describes how it is served and signed in.

## Working on it

```sh
pnpm install
pnpm dev            # Vite on :5173, proxying /v1 to the demo server below
pnpm typecheck      # also checks the API types against Rust (see below)
pnpm test           # unit tests (vitest)
pnpm build          # writes build/, which the Rust build embeds
```

The demo server is the real loopback transport with a `FakeBackend` holding two weeks of usage, two devices, an app, an agent with a narrow grant, open proposals (an allow and a retirement), waiting pairing requests (`WXYZ-2345` for a device, `APPP-3456` for an app, `AGNT-5678` for an agent) and rules in every state. Pass `--now <ms|rfc3339>` to pin its clock (and pause the 15-second live ticker), `--revoked` to preview the removed-device state, or `--relay-error "<msg>"` for a relay error:

```sh
pnpm build
rcargo --pull debug/examples/dashboard-demo build -p killjoy-api --example dashboard-demo --features server,testing   # from the repository root
pnpm demo           # prints the signed-in URL; defaults to port 47311
```

With `pnpm dev` running as well, open `http://localhost:5173/?token=demo-token-not-secret-demo-token-not-secret-0000` to work against it with hot reload.

## The web app

The same screens also build as the web app: static files that join the account as an app client and read it through the relay (see `docs/web-app.md` for what it is and why). It needs the Rust core in WebAssembly first:

```sh
pnpm build:core                                   # scripts/web-build-core.sh: wasm32 target and wasm-bindgen-cli 0.2.130
KILLJOY_RELAYS=http://127.0.0.1:8789 pnpm build:app  # writes build-app/; KILLJOY_RELAYS defaults to the deployed relay
pnpm preview:app                                  # serves build-app/ on :5175
pnpm dev:app                                      # Vite on :5174, with hot reload (no CSP in development)
pnpm typecheck:app                                # the web app's own code; needs the core and pnpm install in ../sdk/ts
```

`pnpm typecheck` leaves out `src/account/` and `src/web-app/`, so it works without the core or the SDK's dependencies; `pnpm typecheck:app` checks them.

`scripts/web-build-app.sh` at the repository root does both builds and writes `build-app/build.txt` with the toolchain versions and every file's hash. `pnpm build` and the device's dashboard are unaffected by any of this: the web app's code is in `src/account/`, `src/web-app/` and `app/`, and the screens reach it only through `state/store.ts` (`useBackend`) and `state/rights.ts`, which is empty on a device.

Its end-to-end tests run the built page against a local relay and a real `killjoyd` on its scripted test platform:

```sh
# once: pnpm install in ../relay
rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli   # from the repository root
KILLJOY_RELAYS=http://127.0.0.1:8789 pnpm build:app
pnpm e2e:app                                     # starts wrangler dev on :8789 if nothing answers there (another
                                                 # worktree's relay there gets reused: set KILLJOY_E2E_RELAY=http://127.0.0.1:<port>
                                                 # and build with the same KILLJOY_RELAYS to use one of your own), and
                                                 # serves build-app/ with its _headers through wrangler dev on :5175
pnpm e2e:app --browser=firefox                   # the same suite in Playwright Firefox
pnpm e2e:app --browser=webkit                    # and in WebKit, where it starts on this host
pnpm e2e:app:webkit                              # WebKit from Playwright's container (needs Docker), for hosts
                                                 # where it doesn't, such as Arch (it needs ICU 74)
SCREENSHOTS=1 pnpm e2e:app screenshots           # into test-results/app-screens/
```

To run it against the published page and the deployed relay instead (nothing is served locally; only `killjoyd` runs here, joined to that relay):

```sh
pnpm e2e:app:deployed                            # or `just web-e2e-deployed`; add --browser=firefox
KILLJOY_E2E_DEPLOYED=1 pnpm e2e:app:webkit          # the same in WebKit
```

It reads `KILLJOY_RELAY_URL` and `KILLJOY_SIGNUP_TOKEN` from `~/.config/killjoy/relay.env` (or `$KILLJOY_RELAY_ENV`), and the page's address from `$KILLJOY_WEB_APP_URL` (default the published one). Underneath, the suite takes `KILLJOY_E2E_APP_URL`, `KILLJOY_E2E_RELAY` and `KILLJOY_E2E_SIGNUP_TOKEN`; with a page address set it starts no servers. Each run makes two accounts on the deployed relay that can't be deleted, and prints their ids (`made account …`). Tests of features newer than the commit in the page's `build.txt` skip themselves.

`docs/web-app-*.png` are a few of those screenshots.

## How the Rust build gets these files

`crates/killjoy-api/build.rs` embeds every file in `web/build` (or `$KILLJOY_WEB_BUILD`) when `killjoy-api` is built with its `server` feature, so run `pnpm build` before building `killjoyd` or the demo. The output directory is `build`, not `dist`, because the remote build machine's sync skips `dist`. A clean clone without a web build still compiles; the dashboard's paths then answer with a page saying how to build it.

## Types

`src/api/types.ts` is written by hand to match `crates/killjoy-api` and `crates/killjoy-model`. `src/api/fixtures.gen.ts` is generated by `crates/killjoy-api/tests/web_types.rs` from real Rust values of every type, each assigned to its TypeScript type, so `pnpm typecheck` fails when the two drift. The Rust test fails when the committed file is stale; regenerate it from the repository root with:

```sh
rcargo --pull tmp/api-fixtures.gen.ts test -p killjoy-api --test web_types -- --ignored write_fixtures
command cp target/tmp/api-fixtures.gen.ts web/src/api/fixtures.gen.ts
```

The same fixtures carry Rust's output for each template (`src/lib/templates.test.ts`) and for plain-word client access readings (`src/lib/grants.test.ts`), so TypeScript stays aligned with the service.

## End-to-end tests and screenshots

```sh
pnpm e2e                       # starts the demo binary on :47312 (pinned clock; override with KILLJOY_DEMO_NOW) and runs e2e/dashboard.spec.ts,
                                # and e2e/device.spec.ts against a real standalone killjoyd serving its dashboard on :47396 (KILLJOY_E2E_DEVICE_PORT)
SCREENSHOTS=1 pnpm e2e screenshots   # every screen, light and dark, 380px and 1440px, into test-results/screens/
```

Both need the demo binary built as above (and `e2e/device.spec.ts` needs `target/debug/killjoyd` and `target/debug/killjoy`, built after `pnpm build` so `killjoyd` embeds this dashboard: `rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli`) and a Playwright Chromium (`npx playwright install chromium`). `docs/` holds a few of the screenshots.

## Layout

- `src/api/`: types, the client (`client.ts`) and the `/watch` stream (`watch.ts`, fetch-based so it can send the token).
- `src/state/`: signals for connection, status, rules, devices and open proposals, refreshed by `/watch` messages rather than polling.
- `src/lib/`: formatting, time zones, the catalogue, rules in plain words (`describe.ts`), client access readings and admit presets (`grants.ts`), proposal outcomes (`proposals.ts`), the builder's draft model (`builder.ts`) and template previews.
- `src/ui/`: shared controls and the inline-SVG charts.
- `src/screens/`: one file per screen.
- `src/account/`, `src/web-app/`, `app/`: the web app only (the session, `AccountApi`, the join and "This browser" screens, the HTML entry, manifest and icons).
- `e2e/`, `e2e-app/`: end-to-end tests of the dashboard and of the web app.
