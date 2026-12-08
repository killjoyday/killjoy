import { defineConfig, devices } from '@playwright/test';

// End-to-end tests run against the demo server: the real loopback transport
// with the built dashboard embedded and a FakeBackend holding a fortnight of
// data. Build both first (see README.md); `pnpm e2e` starts the server.
const port = Number(process.env.KILLJOY_E2E_PORT ?? 47312);
export const TOKEN = 'demo-token-not-secret-demo-token-not-secret-0000';
export const DEMO_NOW = process.env.KILLJOY_DEMO_NOW ?? '2026-12-07T15:30:00+11:00';

export default defineConfig({
  testDir: 'e2e',
  fullyParallel: false,
  workers: 1,
  reporter: [['list']],
  use: {
    baseURL: `http://127.0.0.1:${port}`,
    ...devices['Desktop Chrome'],
    viewport: { width: 1280, height: 900 },
    timezoneId: 'Australia/Melbourne',
    locale: 'en-AU',
  },
  webServer: {
    command: `${process.env.KILLJOY_DEMO_BIN ?? '../target/debug/examples/dashboard-demo'} --port ${port} --token ${TOKEN} --now ${DEMO_NOW}`,
    url: `http://127.0.0.1:${port}/`,
    reuseExistingServer: false,
    stdout: 'ignore',
  },
});
