import { defineConfig } from "@playwright/test";

const port = process.env.ACCOUNTS_E2E_PORT || "18790";

export default defineConfig({
  testDir: "./test/browser",
  timeout: 45_000,
  fullyParallel: false,
  workers: 1,
  use: {
    baseURL: `http://localhost:${port}`,
    browserName: "chromium",
    headless: true,
  },
  webServer: {
    command: "node scripts/e2e-server.mjs",
    url: `http://localhost:${port}/`,
    reuseExistingServer: false,
    timeout: 30_000,
  },
});
