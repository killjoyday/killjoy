import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

// Deterministic 32-byte test key (32 x 0x55, base64url no padding). Never used outside tests.
const TEST_STORE_KEY = "VVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVU";

export default defineConfig({
  test: {
    exclude: ["test/e2e/**", "node_modules/**"],
    globalSetup: ["./test/support/global-setup.ts"],
    testTimeout: 30_000,
  },
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc", environment: "test" },
      miniflare: {
        bindings: {
          STORE_KEY: TEST_STORE_KEY,
          OPENAI_APPS_CHALLENGE: "test-challenge-token",
        },
        workers: [
          {
            name: "killjoy-accounts-stub",
            modules: true,
            scriptPath: "./test/support/accounts-stub.mjs",
            compatibilityDate: "2026-12-01",
          },
        ],
      },
    }),
  ],
});
