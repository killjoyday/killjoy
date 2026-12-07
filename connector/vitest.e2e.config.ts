import { defineConfig } from "vitest/config";

export default defineConfig({
  test: {
    include: ["test/e2e/**/*.test.ts"],
    globalSetup: ["./test/support/global-setup.ts"],
    testTimeout: 120_000,
  },
});
