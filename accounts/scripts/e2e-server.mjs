// Starts clean local wrangler dev instances of killjoy-relay and killjoy-accounts
// for Playwright browser tests, keeping all state inside accounts/.wrangler-e2e
// (never /tmp).

import { execFileSync, spawn } from "node:child_process";
import { rmSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const repoRoot = resolve(root, "..");
const relayDir = resolve(repoRoot, "relay");
const persistDir = resolve(root, ".wrangler-e2e");
const accountsPersistDir = resolve(persistDir, "accounts");
const relayPersistDir = resolve(persistDir, "relay");
const port = process.env.ACCOUNTS_E2E_PORT || "18790";
const relayPort = process.env.ACCOUNTS_E2E_RELAY_PORT || "18791";
const relayUrl = `http://127.0.0.1:${relayPort}`;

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
    "killjoy-accounts",
    "--local",
    "--env",
    "test",
    "--persist-to",
    accountsPersistDir,
  ],
  { cwd: root, stdio: "inherit" },
);

const relay = spawn(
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
    relayPort,
    "--persist-to",
    relayPersistDir,
    "--var",
    "SIGNUP_TOKEN:test",
    "--show-interactive-dev-session=false",
  ],
  { cwd: relayDir, stdio: "inherit" },
);

async function waitForRelay() {
  for (let i = 0; i < 120; i++) {
    if (relay.exitCode !== null) {
      throw new Error(`local relay exited early with code ${relay.exitCode}`);
    }
    try {
      const res = await fetch(`${relayUrl}/v1/time`, { signal: AbortSignal.timeout(1000) });
      if (res.ok) return;
    } catch {
      // Wait for relay to listen.
    }
    await new Promise((r) => setTimeout(r, 250));
  }
  throw new Error(`local relay did not start at ${relayUrl}`);
}

await waitForRelay();

const accounts = spawn(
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
    accountsPersistDir,
    "--var",
    `BUNDLE_KEY:${TEST_BUNDLE_KEY}`,
    "--var",
    `TICKET_SIGNING_KEY:${TEST_TICKET_KEY}`,
    "--var",
    `RELAY_URL:${relayUrl}`,
    "--var",
    "CONNECTOR_ORIGINS:https://mcp.killjoy.day,http://127.0.0.1:18792",
    "--var",
    "DEV_EMAIL_OUTBOX:1",
    "--show-interactive-dev-session=false",
  ],
  { cwd: root, stdio: "inherit" },
);

const cleanup = () => {
  rmSync(persistDir, { recursive: true, force: true });
};

const shutdown = (signal) => {
  accounts.kill(signal);
  relay.kill(signal);
};

process.on("SIGINT", () => shutdown("SIGINT"));
process.on("SIGTERM", () => shutdown("SIGTERM"));

accounts.on("exit", (code) => {
  if (relay.exitCode === null) relay.kill("SIGTERM");
  cleanup();
  process.exit(code ?? 0);
});
relay.on("exit", (code) => {
  if (accounts.exitCode === null) accounts.kill("SIGTERM");
  cleanup();
  process.exit(code ?? 0);
});
