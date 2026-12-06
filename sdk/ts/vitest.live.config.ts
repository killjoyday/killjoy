// Tests against a running relay, in Node and in a real browser. The global
// setup starts a local relay if none answers. Cross-language tests
// (test/interop) run in Node only: they start the Rust binary.

import { defineConfig } from "vitest/config";
import { chromium, shared } from "./vitest.shared.ts";

export default defineConfig({
  test: {
    globalSetup: ["test/support/global-setup.ts"],
    testTimeout: 60_000,
    hookTimeout: 60_000,
    projects: [
      {
        ...shared,
        test: {
          name: "live-node",
          environment: "node",
          include: ["test/flow/**/*.test.ts", "test/interop/**/*.test.ts", "test/examples/**/*.test.ts"],
        },
      },
      {
        ...shared,
        test: { name: "live-browser", include: ["test/flow/**/*.test.ts"], browser: chromium },
      },
    ],
  },
});
