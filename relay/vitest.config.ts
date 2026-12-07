import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc", environment: "test" },
      miniflare: {
        bindings: {
          SIGNUP_TOKEN: "test-signup-token",
          SIGNUP_TICKET_KEYS:
            "0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzc,oJql9HpnWYAv-VX43C0qFKXJnSO-l_hkEn_5ODRVpPA",
        },
      },
    }),
  ],
});
