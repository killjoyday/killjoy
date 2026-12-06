// The same unit and relay-backed tests, run inside workerd, the runtime of
// Cloudflare Workers: no Node APIs, and its own fetch and WebSocket.

import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";
import { shared } from "./vitest.shared.ts";

export default defineConfig({
  ...shared,
  plugins: [
    cloudflareTest({
      main: "./test/support/worker.ts",
      miniflare: { compatibilityDate: "2026-12-01" },
    }),
  ],
  test: {
    name: "workerd",
    globalSetup: ["test/support/global-setup.ts"],
    testTimeout: 60_000,
    hookTimeout: 60_000,
    include: ["test/unit/**/*.test.ts", "test/flow/**/*.test.ts"],
  },
});
