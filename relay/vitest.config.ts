import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

export default defineConfig({
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.jsonc", environment: "test" },
      miniflare: {
        bindings: {
          PACKED_ACCOUNTS: "a_aaaaaaaaaaaaaaaaaaaaaaaaaa,a_dddddddddddddddddddddddddd,a_eeeeeeeeeeeeeeeeeeeeeeeeee",
          SOCKET_ACCOUNTS: "a_aaaaaaaaaaaaaaaaaaaaaaaaaa,a_dddddddddddddddddddddddddd,a_eeeeeeeeeeeeeeeeeeeeeeeeee,a_bbbbbbbbbbbbbbbbbbbbbbbbbb,a_cccccccccccccccccccccccccc",
          SIGNUP_TOKEN: "test-signup-token",
          SIGNUP_TICKET_KEYS:
            "0EqyMnQrtKs6E2i9RhXk5tAiSrcaAWuvhSCjMsl3hzc,oJql9HpnWYAv-VX43C0qFKXJnSO-l_hkEn_5ODRVpPA",
        },
      },
    }),
  ],
});
