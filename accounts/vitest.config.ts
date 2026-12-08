import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

// Deterministic 32-byte test keys (base64url, no padding). Never used outside tests.
// BUNDLE_KEY = 32 x 0x42
// TICKET_SIGNING_KEY = 32 x 0x11 (matches relay's test SIGNUP_TICKET_KEYS first key)
const TEST_BUNDLE_KEY = "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI";
const TEST_TICKET_KEY = "ERERERERERERERERERERERERERERERERERERERERERE";

export default defineConfig({
  test: {
    exclude: ["test/browser/**", "node_modules/**"],
  },
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc", environment: "test" },
      miniflare: {
        bindings: {
          BUNDLE_KEY: TEST_BUNDLE_KEY,
          TICKET_SIGNING_KEY: TEST_TICKET_KEY,
          DEV_EMAIL_OUTBOX: "1",
          RELAY_URL: "https://relay.killjoy.day",
        },
      },
    }),
  ],
});
