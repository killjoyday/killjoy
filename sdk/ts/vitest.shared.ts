// Pieces the three vitest configs share.

import { fileURLToPath } from "node:url";
import { playwright } from "@vitest/browser-playwright";

export const repoRoot = fileURLToPath(new URL("../..", import.meta.url));

/** Where the relay-backed tests find a relay. test/support/global-setup.ts starts one there if none answers. */
export const relayUrl = process.env.KILLJOY_TEST_RELAY ?? "http://127.0.0.1:8794";
export const signupToken = process.env.KILLJOY_TEST_SIGNUP_TOKEN ?? "test";

export const shared = {
  define: {
    __KILLJOY_TEST_ACCOUNT__: JSON.stringify(process.env.KILLJOY_TEST_ACCOUNT ?? ""),
    __KILLJOY_TEST_RELAY__: JSON.stringify(relayUrl),
    __KILLJOY_TEST_SIGNUP_TOKEN__: JSON.stringify(signupToken),
  },
  // The test vectors live outside this package.
  server: { fs: { allow: [repoRoot] } },
};

/** A real Chromium, driven by Playwright. */
export const chromium = {
  enabled: true,
  headless: true,
  provider: playwright(),
  instances: [{ browser: "chromium" as const }],
  screenshotFailures: false,
};
