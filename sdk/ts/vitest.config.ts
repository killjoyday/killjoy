// Tests that need nothing but the SDK, in Node and in a real browser.
// Relay-backed tests are in vitest.live.config.ts and the workerd run in
// vitest.workerd.config.ts.

import { defineConfig } from "vitest/config";
import { chromium, shared } from "./vitest.shared.ts";

export default defineConfig({
  test: {
    projects: [
      {
        ...shared,
        test: { name: "node", environment: "node", include: ["test/unit/**/*.test.ts", "test/node/**/*.test.ts"] },
      },
      {
        ...shared,
        test: {
          name: "browser",
          include: ["test/unit/**/*.test.ts", "test/browser/**/*.test.ts"],
          browser: chromium,
        },
      },
    ],
  },
});
