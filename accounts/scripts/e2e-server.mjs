// Starts a clean local wrangler dev instance for Playwright browser tests,
// keeping all state inside accounts/.wrangler-e2e (never /tmp).

import { execFileSync, spawn } from "node:child_process";
import { rmSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const persistDir = resolve(root, ".wrangler-e2e");
const port = process.env.ACCOUNTS_E2E_PORT || "18790";

// Deterministic test-only keys (32 bytes base64url).
const TEST_BUNDLE_KEY = "QkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkJCQkI";
const TEST_TICKET_KEY = "ERERERERERERERERERERERERERERERERERERERERERE";

rmSync(persistDir, { recursive: true, force: true });

execFileSync(
  "pnpm",
  [
    "exec",
    "wrangler",
    "d1",
    "migrations",
    "apply",
    "mast-accounts",
    "--local",
    "--env",
    "test",
    "--persist-to",
    persistDir,
  ],
  { cwd: root, stdio: "inherit" },
);

const child = spawn(
  "pnpm",
  [
    "exec",
    "wrangler",
    "dev",
    "--env",
    "test",
    "--ip",
    "127.0.0.1",
    "--port",
    port,
    "--persist-to",
    persistDir,
    "--var",
    `BUNDLE_KEY:${TEST_BUNDLE_KEY}`,
    "--var",
    `TICKET_SIGNING_KEY:${TEST_TICKET_KEY}`,
    "--var",
    "DEV_EMAIL_OUTBOX:1",
    "--show-interactive-dev-session=false",
  ],
  { cwd: root, stdio: "inherit" },
);

const shutdown = (signal) => {
  child.kill(signal);
};
process.on("SIGINT", () => shutdown("SIGINT"));
process.on("SIGTERM", () => shutdown("SIGTERM"));
child.on("exit", (code) => {
  rmSync(persistDir, { recursive: true, force: true });
  process.exit(code ?? 0);
});
