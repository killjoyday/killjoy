// End-to-end test against a real local relay, a real `killjoy-connector` Worker
// (wrangler dev --env test), and a real `killjoyd` device on its scripted test
// platform, comparing connector answers with `killjoy` on the device.

import { type ChildProcess, execFile, spawn } from "node:child_process";
import { appendFileSync, existsSync, mkdirSync, mkdtempSync, rmSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { promisify } from "node:util";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { b64, randomBytes, sha256, utf8 } from "../../../sdk/ts/src/encoding.ts";

const here = dirname(fileURLToPath(import.meta.url));
const connectorRoot = resolve(here, "../..");
const repoRoot = resolve(connectorRoot, "..");
const KILLJOYD = join(repoRoot, "target/debug/killjoyd");
const KILLJOY = join(repoRoot, "target/debug/killjoy");
const RELAY_URL = process.env.KILLJOY_TEST_RELAY ?? "http://127.0.0.1:8791";
const CONNECTOR_PORT = "8793";
const CONNECTOR_URL = `http://127.0.0.1:${CONNECTOR_PORT}`;
const TEST_STORE_KEY = "VVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVVU";

async function until<T>(
  check: () => T | undefined | false | Promise<T | undefined | false>,
  what: string,
  ms = 25_000,
): Promise<T> {
  const deadline = Date.now() + ms;
  for (;;) {
    const value = await check();
    if (value !== undefined && value !== false) return value;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await new Promise((r) => setTimeout(r, 150));
  }
}

class RealDevice {
  private proc: ChildProcess | undefined;
  log = "";
  readonly name: string;
  readonly dir: string;
  readonly socketDir: string;
  readonly socket: string;

  constructor(name = "laptop") {
    this.name = name;
    const scratch = join(connectorRoot, ".e2e");
    mkdirSync(scratch, { recursive: true });
    this.dir = mkdtempSync(join(scratch, "device-"));
    this.socketDir = process.env.XDG_RUNTIME_DIR
      ? mkdtempSync(join(process.env.XDG_RUNTIME_DIR, "killjoy-conn-e2e-"))
      : this.dir;
    this.socket = join(this.socketDir, "killjoy.sock");
  }

  async start(): Promise<void> {
    for (const bin of [KILLJOYD, KILLJOY]) {
      if (!existsSync(bin)) {
        throw new Error(`${bin} is missing: run \`rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli\``);
      }
    }
    const env: NodeJS.ProcessEnv = { ...process.env, XDG_CONFIG_HOME: join(this.dir, "config") };
    for (const k of ["KILLJOY_CONFIG", "KILLJOY_LOG", "KILLJOY_SOCKET", "KILLJOY_DATA_DIR", "KILLJOY_DRY_RUN"]) delete env[k];
    this.proc = spawn(
      KILLJOYD,
      [
        "--data-dir",
        join(this.dir, "data"),
        "--socket",
        this.socket,
        "--test-platform",
        join(this.dir, "platform"),
        "--device-name",
        this.name,
        "--zone",
        "Etc/UTC",
        "--no-dashboard",
        "-v",
      ],
      { env, stdio: ["ignore", "pipe", "pipe"] },
    );
    this.proc.stdout?.on("data", (c) => (this.log += c));
    this.proc.stderr?.on("data", (c) => (this.log += c));
    await until(
      async () => {
        if (this.proc?.exitCode !== null) throw new Error(`killjoyd exited:\n${this.log}`);
        return existsSync(this.socket) && (await this.killjoy("status").then(() => true, () => false));
      },
      "killjoyd to answer",
      45_000,
    );
  }

  async stop(): Promise<void> {
    const p = this.proc;
    if (p && p.exitCode === null) {
      const exited = new Promise((r) => p.once("exit", r));
      p.kill("SIGTERM");
      await Promise.race([exited, new Promise((r) => setTimeout(r, 8_000))]);
      if (p.exitCode === null) p.kill("SIGKILL");
    }
    rmSync(this.dir, { recursive: true, force: true });
    if (this.socketDir !== this.dir) rmSync(this.socketDir, { recursive: true, force: true });
  }

  async killjoy<T = any>(...args: string[]): Promise<T> {
    const { stdout } = await promisify(execFile)(KILLJOY, ["--socket", this.socket, "--json", ...args], {
      timeout: 30_000,
      env: { ...process.env, TZ: "Etc/UTC" },
    });
    return (stdout.trim() ? JSON.parse(stdout) : {}) as T;
  }

  observe(kind: unknown): void {
    mkdirSync(join(this.dir, "platform"), { recursive: true });
    appendFileSync(join(this.dir, "platform/observations.jsonl"), `${JSON.stringify(kind)}\n`);
  }
}

async function startConnectorWorker(): Promise<() => Promise<void>> {
  let output = "";
  const child = spawn(
    "pnpm",
    [
      "exec",
      "wrangler",
      "dev",
      "--env",
      "test",
      "--port",
      CONNECTOR_PORT,
      "--ip",
      "127.0.0.1",
      "--var",
      `STORE_KEY:${TEST_STORE_KEY}`,
      "--var",
      `DEFAULT_RELAY_URL:${RELAY_URL}`,
    ],
    {
      cwd: connectorRoot,
      detached: true,
      stdio: ["ignore", "pipe", "pipe"],
      env: { ...process.env, CI: "1", WRANGLER_SEND_METRICS: "false" },
    },
  );
  child.stdout?.on("data", (c) => (output += c));
  child.stderr?.on("data", (c) => (output += c));

  const stop = async () => {
    if (child.pid === undefined || child.exitCode !== null) return;
    const exited = new Promise((r) => child.once("exit", r));
    try {
      process.kill(-child.pid, "SIGTERM");
    } catch {
      // gone
    }
    await Promise.race([exited, new Promise((r) => setTimeout(r, 5_000))]);
    if (child.exitCode === null) {
      try {
        process.kill(-child.pid, "SIGKILL");
      } catch {
        // gone
      }
    }
  };

  await until(
    async () => {
      if (child.exitCode !== null) throw new Error(`connector wrangler dev exited:\n${output}`);
      try {
        return (await fetch(`${CONNECTOR_URL}/`, { signal: AbortSignal.timeout(1_500) })).ok;
      } catch {
        return false;
      }
    },
    "connector wrangler dev to listen",
    45_000,
  ).catch(async (err) => {
    await stop();
    throw new Error(`${err}\n${output}`);
  });
  return stop;
}

async function connectHttpByPairing(
  device: RealDevice,
  acceptArgs: string[],
): Promise<{
  accessToken: string;
  callTool(name: string, args?: Record<string, unknown>): Promise<{ isError: boolean; data: any; text: string }>;
  mcpRaw(method: string, params?: Record<string, unknown>): Promise<{ status: number; body: any }>;
}> {
  const redirectUri = "http://127.0.0.1:49999/cb";
  const regRes = await fetch(`${CONNECTOR_URL}/register`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      client_name: "Claude",
      redirect_uris: [redirectUri],
      grant_types: ["authorization_code", "refresh_token"],
      response_types: ["code"],
      token_endpoint_auth_method: "none",
    }),
  });
  expect(regRes.status).toBe(201);
  const reg = (await regRes.json()) as { client_id: string };

  const verifier = b64(randomBytes(32));
  const challenge = b64(sha256(utf8(verifier)));
  const state = b64(randomBytes(12));
  const authUrl = new URL(`${CONNECTOR_URL}/authorize`);
  authUrl.searchParams.set("response_type", "code");
  authUrl.searchParams.set("client_id", reg.client_id);
  authUrl.searchParams.set("redirect_uri", redirectUri);
  authUrl.searchParams.set("state", state);
  authUrl.searchParams.set("code_challenge", challenge);
  authUrl.searchParams.set("code_challenge_method", "S256");
  authUrl.searchParams.set("resource", `${CONNECTOR_URL}/mcp`);

  const authRes = await fetch(authUrl);
  expect(authRes.status).toBe(200);
  const cookie = authRes.headers.get("set-cookie")!.split(";")[0]!;
  const authHtml = await authRes.text();
  const tx = authHtml.match(/<input[^>]+name="tx"[^>]+value="([^"]*)"/)![1]!;

  const pairRes = await fetch(`${CONNECTOR_URL}/authorize/pair`, {
    method: "POST",
    headers: {
      "content-type": "application/x-www-form-urlencoded",
      origin: CONNECTOR_URL,
      cookie,
    },
    body: new URLSearchParams({ tx, relay: RELAY_URL, zone: "Etc/UTC" }).toString(),
  });
  expect(pairRes.status).toBe(200);
  const pairHtml = await pairRes.text();
  const code = pairHtml.match(/killjoy pair accept ([a-z2-7]{16})\b/)![1]!;

  // Admit on the real killjoyd device!
  await device.killjoy("pair", "accept", code, "--kind", "agent", ...acceptArgs, "--yes");

  const checkRes = await fetch(`${CONNECTOR_URL}/authorize/pair/check`, {
    method: "POST",
    headers: {
      "content-type": "application/x-www-form-urlencoded",
      accept: "application/json",
      origin: CONNECTOR_URL,
      cookie,
    },
    body: new URLSearchParams({ tx }).toString(),
  });
  expect(checkRes.status).toBe(200);
  const check = (await checkRes.json()) as { status: string; redirectTo: string };
  expect(check.status).toBe("joined");
  const cbUrl = new URL(check.redirectTo);
  expect(cbUrl.searchParams.get("state")).toBe(state);
  const authCode = cbUrl.searchParams.get("code")!;

  const tokenRes = await fetch(`${CONNECTOR_URL}/token`, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: new URLSearchParams({
      grant_type: "authorization_code",
      code: authCode,
      redirect_uri: redirectUri,
      client_id: reg.client_id,
      code_verifier: verifier,
      resource: `${CONNECTOR_URL}/mcp`,
    }).toString(),
  });
  expect(tokenRes.status).toBe(200);
  const tokens = (await tokenRes.json()) as { access_token: string };
  let nextId = 1;

  const mcpRaw = async (method: string, params?: Record<string, unknown>) => {
    const res = await fetch(`${CONNECTOR_URL}/mcp`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${tokens.access_token}`,
      },
      body: JSON.stringify({ jsonrpc: "2.0", id: nextId++, method, ...(params ? { params } : {}) }),
    });
    const text = await res.text();
    return { status: res.status, body: text ? JSON.parse(text) : null };
  };

  return {
    accessToken: tokens.access_token,
    mcpRaw,
    async callTool(name: string, args: Record<string, unknown> = {}) {
      const { status, body } = await mcpRaw("tools/call", { name, arguments: args });
      if (status !== 200) throw new Error(`tools/call ${name} HTTP ${status}: ${JSON.stringify(body)}`);
      return {
        isError: Boolean(body.result.isError),
        data: body.result.isError ? undefined : JSON.parse(body.result.content[0].text),
        text: body.result.content?.[0]?.text ?? "",
      };
    },
  };
}

describe("connector end-to-end against real killjoyd and local relay", () => {
  let stopConnector: (() => Promise<void>) | undefined;
  let device: RealDevice | undefined;

  beforeAll(async () => {
    stopConnector = await startConnectorWorker();
    device = new RealDevice("laptop");
    await device.start();
    await device.killjoy(
      "account",
      "create",
      "--relay",
      RELAY_URL,
      "--signup-token",
      "test",
      "--device-name",
      "laptop",
    );
  });

  afterAll(async () => {
    await device?.stop();
    await stopConnector?.();
  });

  it("matches killjoyd on rules, usage, proposals, approval unlocks, direct unlocks and revocation", async () => {
    const dev = device!;

    // Connect an AI app with Coach rights (read all core streams, add_block up to 24h).
    const app = await connectHttpByPairing(dev, [
      "--read",
      "summary,rules,state,detail",
      "--write",
      "rules",
      "--rule-cap",
      "add-block:24h",
    ]);

    const status = await app.callTool("status");
    expect(status.isError).toBe(false);
    const devStatus = await dev.killjoy("status");
    expect(status.data.account).toBe(devStatus.account.account);
    expect(status.data.person).toBe(devStatus.person);
    const agentClientId = status.data.client as string;

    // 1. Connector adds a block within its 24h cap -> real killjoyd enforces it!
    const addedBlock = await app.callTool("add_block", {
      rule: {
        kind: "block",
        name: "No Example Video",
        target: { any: [{ domain: "youtube.com" }] },
        action: [{ do: "block", close: true }],
        retire: { delay_ms: 3_600_000 },
      },
    });
    expect(addedBlock.isError).toBe(false);
    const blockId = addedBlock.data.rule.id as string;

    await until(async () => {
      const dec = await dev.killjoy("decide", "--domain", "youtube.com");
      return dec.allowed === false;
    }, "killjoyd to enforce connector block");

    // Compare list_rules with `killjoy rules`.
    const connRules = await app.callTool("list_rules");
    const devRules = await dev.killjoy("rules");
    expect(connRules.data.rules.map((r: any) => r.rule.id)).toEqual(
      devRules.rules.map((r: any) => r.rule.id),
    );
    expect(connRules.data.rules.find((r: any) => r.rule.id === blockId).in_force).toBe(true);

    // 2. Connector adds an approval-gated block naming itself as approver.
    const gate = await app.callTool("add_block_from_template", {
      template: "ask_someone",
      params: {
        target: { any: [{ domain: "reddit.com" }] },
        approver: { kind: "client", client: agentClientId },
        condition: "Complete daily review",
        opens_minutes: 15,
        cap: { count: 2, per: "day" },
        name: "Reddit review gate",
        retire: { delay_ms: 3_600_000 },
      },
    });
    expect(gate.isError).toBe(false);
    const gateId = gate.data.rule.id as string;

    await until(async () => {
      const dec = await dev.killjoy("decide", "--domain", "reddit.com");
      return dec.allowed === false;
    }, "killjoyd to enforce reddit approval gate");

    // Person requests unlock on the real device -> connector lists and grants it -> real killjoyd opens!
    const unlockReq = await dev.killjoy("unlock", "request", gateId, "--note", "Finished review");
    const reqEvent = unlockReq.event as string;

    const listedReqs = await until(async () => {
      const r = await app.callTool("list_unlock_requests", {});
      return r.data.requests.length > 0 ? r.data.requests : false;
    }, "connector to see unlock request");
    expect(listedReqs[0].event).toBe(reqEvent);
    expect(listedReqs[0].condition).toBe("Complete daily review");

    const granted = await app.callTool("answer_unlock_request", {
      request: reqEvent,
      decision: "grant",
      note: "Checked review notes",
    });
    expect(granted.isError).toBe(false);

    await until(async () => {
      const dec = await dev.killjoy("decide", "--domain", "reddit.com");
      return dec.allowed === true;
    }, "killjoyd to lift reddit gate after connector unlock grant");

    // 3. Direct grant_unlock (no request) opens a second approval gate on real killjoyd!
    const directGate = await app.callTool("add_block_from_template", {
      template: "ask_someone",
      params: {
        target: { any: [{ domain: "twitch.tv" }] },
        approver: { kind: "client", client: agentClientId },
        condition: "Done with chores",
        opens_minutes: 15,
        name: "Twitch gate",
        retire: { delay_ms: 3_600_000 },
      },
    });
    expect(directGate.isError).toBe(false);
    const directGateId = directGate.data.rule.id as string;

    await until(async () => (await dev.killjoy("decide", "--domain", "twitch.tv")).allowed === false, "killjoyd to block twitch");

    const directGrant = await app.callTool("grant_unlock", {
      rule: directGateId,
      reason: "Confirmed chores done",
    });
    expect(directGrant.isError).toBe(false);

    await until(async () => (await dev.killjoy("decide", "--domain", "twitch.tv")).allowed === true, "killjoyd to lift twitch gate");

    // 4. Proposal filed by connector shows in `killjoy proposals` on the real device.
    const prop = await app.callTool("propose", {
      retire: blockId,
      reason: "Done with focus block",
    });
    expect(prop.isError).toBe(false);
    await until(async () => {
      const devProps = await dev.killjoy("proposals");
      return devProps.proposals.some((p: any) => p.event === prop.data.event);
    }, "killjoyd to see proposal");

    // 5. Real device records foreground usage -> connector's usage_summary agrees with `killjoy usage`!
    dev.observe({ presence: "active" });
    dev.observe({ foreground: { app: "org.mozilla.firefox", domain: "example.com" } });
    await new Promise((r) => setTimeout(r, 2_200));
    // Switch foreground so killjoyd closes and syncs the completed interval.
    dev.observe({ foreground: { app: "org.gnome.Terminal" } });

    const windowFrom = status.data.now - 600_000;
    const windowTo = Date.now() + 600_000;
    const syncedSummary = await until(async () => {
      const s = await app.callTool("usage_summary", {
        from: windowFrom,
        to: windowTo,
        group_by: "app",
      });
      return s.data.groups.some((g: any) => g.key === "org.mozilla.firefox") ? s.data : false;
    }, "connector to see synced foreground usage");

    const devSummary = await dev.killjoy(
      "usage",
      "--from",
      String(windowFrom),
      "--to",
      String(windowTo),
      "--by",
      "app",
    );
    const connFirefox = syncedSummary.groups.find((g: any) => g.key === "org.mozilla.firefox");
    const devFirefox = devSummary.groups.find((g: any) => g.key === "org.mozilla.firefox");
    expect(connFirefox.seconds).toBe(devFirefox.seconds);

    // 6. Revoking on the real device causes the connector to delete itself and reject calls.
    await dev.killjoy("device", "revoke", agentClientId);
    const afterRevoke = await app.mcpRaw("tools/call", { name: "status", arguments: {} });
    expect(afterRevoke.status).toBe(401);
  });
});
