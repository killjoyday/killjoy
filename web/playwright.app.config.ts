import { defineConfig } from '@playwright/test';
import { APP, DEPLOYED, RELAY, SIGNUP_TOKEN } from './e2e-app/target';

// The web app against a relay and a real device. By default everything is
// local. Before running:
//
//   1. the relay: `pnpm install` in relay/; this starts `wrangler dev`
//      with the signup token the tests use if nothing answers;
//   2. the device: `rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli`;
//   3. the page: `pnpm build:core`, then
//      `KILLJOY_RELAYS=http://127.0.0.1:8789 pnpm build:app`; it is served
//      by `wrangler dev` as Cloudflare serves it, headers and all.
//
// Then `pnpm e2e:app` (add `--browser=firefox` or `--browser=webkit`). Each
// test file starts its own `killjoyd`.
//
// Against a published page and a deployed relay, set KILLJOY_E2E_APP_URL,
// KILLJOY_E2E_RELAY and KILLJOY_E2E_SIGNUP_TOKEN (`just web-e2e-deployed` does,
// from ~/.config/killjoy/relay.env). Then no web server or relay is started
// here; only `killjoyd` runs locally, joined to the deployed relay, and every
// run makes new accounts there. See `e2e-app/target.ts`.
//
// KILLJOY_E2E_BROWSER_SERVER=ws://… runs the browser in a Playwright browser
// server instead of launching it here, which is how WebKit runs on a host
// that lacks its libraries (`scripts/web-e2e-webkit.sh`).
const port = new URL(APP).port;
const relayPort = new URL(RELAY).port;
const server = process.env.KILLJOY_E2E_BROWSER_SERVER;

export default defineConfig({
  testDir: 'e2e-app',
  fullyParallel: false,
  workers: 1,
  timeout: DEPLOYED ? 240_000 : 120_000,
  expect: { timeout: DEPLOYED ? 45_000 : 20_000 },
  reporter: [['list']],
  use: {
    baseURL: APP,
    viewport: { width: 1280, height: 900 },
    // The device reckons days in UTC; so does the browser, so days agree.
    // 'UTC' (rather than 'Etc/UTC') is accepted by Chromium, Firefox and WebKit.
    timezoneId: 'UTC',
    locale: 'en-AU',
    ...(server ? { connectOptions: { wsEndpoint: server } } : {}),
  },
  webServer: DEPLOYED
    ? []
    : [
        {
          // The token is passed here, not left to relay/.dev.vars: the relay's
          // config names the accounts service's ticket key, so a relay with
          // no token set is not open to sign-up.
          command: `pnpm exec wrangler dev --port ${relayPort} --ip 127.0.0.1 --var SIGNUP_TOKEN:${SIGNUP_TOKEN}`,
          cwd: '../relay',
          url: `http://127.0.0.1:${relayPort}/v1/time`,
          reuseExistingServer: true,
          stdout: 'ignore',
          env: { CI: '1', WRANGLER_SEND_METRICS: 'false' },
          timeout: 60_000,
        },
        // build-app/ as Cloudflare serves it, with its _headers (the CSP,
        // COOP and COEP), which `vite preview` leaves out.
        {
          command: `pnpm exec wrangler dev --config ../web/wrangler.app.jsonc --port ${port} --ip 127.0.0.1`,
          cwd: '../relay',
          url: `http://127.0.0.1:${port}/`,
          reuseExistingServer: false,
          stdout: 'ignore',
          env: { CI: '1', WRANGLER_SEND_METRICS: 'false' },
          timeout: 60_000,
        },
      ],
});
