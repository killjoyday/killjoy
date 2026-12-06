import { defineConfig, devices } from '@playwright/test';

// The web app against a local relay and a real device. Before running:
//
//   1. the relay: `pnpm install` in relay/ and `SIGNUP_TOKEN=test` in
//      relay/.dev.vars; this starts `wrangler dev` if nothing answers;
//   2. the device: `rcargo --pull mastd --pull mast build -p mastd -p mast-cli`;
//   3. the page: `pnpm build:core`, then
//      `MAST_RELAYS=http://127.0.0.1:8789 pnpm build:app`.
//
// Then `pnpm e2e:app`. Each test file starts its own `mastd`.
const port = Number(process.env.MAST_E2E_APP_PORT ?? 5175);
const relayPort = new URL(process.env.MAST_E2E_RELAY ?? 'http://127.0.0.1:8789').port;

export default defineConfig({
  testDir: 'e2e-app',
  fullyParallel: false,
  workers: 1,
  timeout: 120_000,
  expect: { timeout: 20_000 },
  reporter: [['list']],
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    ...devices['Desktop Chrome'],
    viewport: { width: 1280, height: 900 },
    // The device reckons days in UTC; so does the browser, so days agree.
    // 'UTC' (rather than 'Etc/UTC') is accepted by both Chromium and Firefox.
    timezoneId: 'UTC',
    locale: 'en-AU',
  },
  webServer: [
    {
      command: `pnpm exec wrangler dev --port ${relayPort} --ip 127.0.0.1`,
      cwd: '../relay',
      url: `http://127.0.0.1:${relayPort}/v1/time`,
      reuseExistingServer: true,
      stdout: 'ignore',
      env: { CI: '1', WRANGLER_SEND_METRICS: 'false' },
      timeout: 60_000,
    },
    {
      command: `pnpm exec vite preview --mode app --port ${port} --strictPort --host 127.0.0.1`,
      url: `http://127.0.0.1:${port}/`,
      reuseExistingServer: false,
      stdout: 'ignore',
    },
  ],
});
