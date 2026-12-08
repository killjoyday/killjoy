// Starts a local Killjoy relay (relay/ via wrangler dev --env test) before tests
// run, if one isn't already listening at TEST_RELAY_URL, and stops it afterwards.

import { type ChildProcess, spawn } from "node:child_process";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
const repoRoot = resolve(here, "../../..");
export const TEST_RELAY_URL = process.env.KILLJOY_TEST_RELAY ?? "http://127.0.0.1:8791";

async function answers(): Promise<boolean> {
  try {
    return (await fetch(`${TEST_RELAY_URL}/v1/time`, { signal: AbortSignal.timeout(2_000) })).ok;
  } catch {
    return false;
  }
}

export default async function setup(): Promise<() => Promise<void>> {
  if (await answers()) return async () => {};
  const { port, hostname } = new URL(TEST_RELAY_URL);
  if (hostname !== "127.0.0.1" && hostname !== "localhost") {
    throw new Error(`no relay answers at ${TEST_RELAY_URL}, and only a local one can be started`);
  }
  let output = "";
  const child: ChildProcess = spawn(
    "pnpm",
    [
      "exec",
      "wrangler",
      "dev",
      "--env",
      "test",
      "--port",
      port,
      "--ip",
      "127.0.0.1",
      "--var",
      "SIGNUP_TOKEN:test",
    ],
    {
      cwd: `${repoRoot}/relay`,
      detached: true,
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, CI: "1", WRANGLER_SEND_METRICS: "false" },
    },
  );
  child.stdout?.on("data", (chunk) => (output += chunk));
  child.stderr?.on("data", (chunk) => (output += chunk));

  const stop = async () => {
    if (child.pid === undefined || child.exitCode !== null) return;
    const exited = new Promise((resolve) => child.once("exit", resolve));
    try {
      process.kill(-child.pid, "SIGTERM");
    } catch {
      // Already gone.
    }
    await Promise.race([exited, new Promise((resolve) => setTimeout(resolve, 5_000))]);
    if (child.exitCode === null) {
      try {
        process.kill(-child.pid, "SIGKILL");
      } catch {
        // Already gone.
      }
    }
  };

  for (let i = 0; i < 120; i++) {
    if (await answers()) return stop;
    if (child.exitCode !== null) break;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  await stop();
  throw new Error(`the local relay did not start at ${TEST_RELAY_URL}:\n${output}`);
}
