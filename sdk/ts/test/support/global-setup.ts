// Makes sure a local relay answers before the relay-backed tests run. If
// nothing listens at the test relay's address, this starts `wrangler dev` in
// relay/ (which needs `pnpm install` there) with the signup token `test`,
// and stops it afterwards.

import { type ChildProcess, spawn } from "node:child_process";
import { relayUrl, repoRoot } from "../../vitest.shared.ts";

async function answers(): Promise<boolean> {
  try {
    return (await fetch(`${relayUrl}/v1/time`, { signal: AbortSignal.timeout(2_000) })).ok;
  } catch {
    return false;
  }
}

export default async function setup(): Promise<() => Promise<void>> {
  if (await answers()) return async () => {};
  const { port, hostname } = new URL(relayUrl);
  if (hostname !== "127.0.0.1" && hostname !== "localhost") {
    throw new Error(`no relay answers at ${relayUrl}, and only a local one can be started`);
  }
  let output = "";
  const child: ChildProcess = spawn(
    "pnpm",
    ["exec", "wrangler", "dev", "--env", "test", "--port", port, "--ip", "127.0.0.1", "--var", "SIGNUP_TOKEN:test"],
    {
    cwd: `${repoRoot}/relay`,
    // Its own process group, so wrangler and the workerd it starts stop together.
    detached: true,
    stdio: ["ignore", "pipe", "pipe"],
    env: { ...process.env, CI: "1", WRANGLER_SEND_METRICS: "false" },
  });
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
  throw new Error(`the local relay did not start at ${relayUrl}:\n${output}`);
}
