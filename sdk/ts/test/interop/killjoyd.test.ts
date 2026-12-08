// A real device node admits the SDK. This starts `killjoyd` (with its scripted
// test platform, so no desktop is observed or enforced on) on a socket and
// data directory of its own, creates an account on the test relay with the
// `killjoy` command, and admits an SDK agent and an SDK app with
// `killjoy pair accept`. Each check is made from both sides: what the SDK can
// do, and what the node made of it.
//
// Build the binaries with
// `rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli` at the
// repository root; these tests fail with that instruction if they are
// missing.

import { createServer } from "node:http";
import { type ChildProcess, execFile, spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import {
  type AccountBundle,
  EncKeyPair,
  type EventSubscription,
  KilljoyClient,
  type KilljoyError,
  MemoryStorage,
  NotAllowedError,
  RelayClient,
  RelayError,
  Rule,
  STREAM_KEY,
  admitWithBundle,
  extStreamFor,
  fromB64,
  linkIdBytes,
  newEventId,
  newRuleId,
  openLinkBundle,
  parseEncKey,
  parseSigned,
  sealEvent,
  sealLinkAnswer,
} from "../../src/index.ts";
import { repoRoot } from "../../vitest.shared.ts";
import { RELAY, SIGNUP_TOKEN, until } from "../support/env.ts";

const KILLJOYD = join(repoRoot, "target/debug/killjoyd");
const KILLJOY = join(repoRoot, "target/debug/killjoy");
const HOUR = 3_600_000;
const GAME = "org.example.game";
const CHESS = "org.example.chess";
const PUZZLE = "org.example.puzzle";
const CROSSWORD = "org.example.crossword";

let dir = "";
let socketDir = "";
let socket = "";
let killjoyd: ChildProcess | undefined;
let log = "";

/** Runs `killjoy --json <args>` against the test's node and returns what it printed. */
async function killjoy<T = any>(...args: string[]): Promise<T> {
  try {
    const { stdout } = await promisify(execFile)(KILLJOY, ["--socket", socket, "--json", ...args], { timeout: 60_000 });
    return JSON.parse(stdout) as T;
  } catch (error) {
    const stderr = (error as { stderr?: string }).stderr ?? "";
    throw new Error(`killjoy ${args.join(" ")} failed: ${stderr.trim() || error}\nkilljoyd log:\n${log.slice(-4_000)}`);
  }
}

beforeAll(async () => {
  for (const binary of [KILLJOYD, KILLJOY]) {
    if (!existsSync(binary)) {
      throw new Error(
        `${binary} is missing: run \`rcargo --pull killjoyd --pull killjoy build -p killjoyd -p killjoy-cli\` at the repository root`,
      );
    }
  }
  dir = await mkdtemp(join(import.meta.dirname, "../../.scratch-killjoyd-"));
  // A Unix socket path is limited to about 100 bytes, so the socket goes in
  // the runtime directory when there is one.
  socketDir = process.env.XDG_RUNTIME_DIR ? await mkdtemp(join(process.env.XDG_RUNTIME_DIR, "killjoy-sdk-")) : dir;
  socket = join(socketDir, "killjoy.sock");
  // Never the person's own configuration or service.
  const env: NodeJS.ProcessEnv = { ...process.env, XDG_CONFIG_HOME: join(dir, "config") };
  for (const name of ["KILLJOY_CONFIG", "KILLJOY_LOG", "KILLJOY_SOCKET", "KILLJOY_DATA_DIR", "KILLJOY_DRY_RUN"]) delete env[name];
  killjoyd = spawn(
    KILLJOYD,
    [
      "--data-dir", join(dir, "data"),
      "--socket", socket,
      "--test-platform", join(dir, "platform"),
      "--device-name", "laptop",
      "--zone", "Etc/UTC",
      "-v",
    ],
    { env, stdio: ["ignore", "pipe", "pipe"] },
  );
  killjoyd.stdout?.on("data", (chunk) => (log += chunk));
  killjoyd.stderr?.on("data", (chunk) => (log += chunk));
  await until(
    async () => {
      if (killjoyd?.exitCode !== null) throw new Error(`killjoyd exited:\n${log}`);
      return existsSync(socket) && (await killjoy("status").then(() => true, () => false));
    },
    "killjoyd to answer",
    30_000,
  );
  await killjoy("account", "create", "--relay", RELAY, "--signup-token", SIGNUP_TOKEN, "--device-name", "laptop");
});

afterAll(async () => {
  if (killjoyd && killjoyd.exitCode === null) {
    const exited = new Promise((resolve) => killjoyd!.once("exit", resolve));
    killjoyd.kill("SIGTERM");
    await Promise.race([exited, new Promise((resolve) => setTimeout(resolve, 10_000))]);
    if (killjoyd.exitCode === null) killjoyd.kill("SIGKILL");
  }
  await rm(dir, { recursive: true, force: true });
  if (socketDir !== dir) await rm(socketDir, { recursive: true, force: true });
});

/** Pairs a new SDK client and has the node admit it with `killjoy pair accept <code> <flags>`. */
async function admit(kind: "app" | "agent", name: string, ...flags: string[]) {
  const client = await KilljoyClient.open({ storage: new MemoryStorage() });
  const { code } = await client.startPairing({ relay: RELAY, name, kind });
  const accepted = await killjoy("pair", "accept", code, "--kind", kind, ...flags, "-y");
  await client.waitForAdmission({ pollMs: 50 });
  return { client, accepted };
}

async function collect<T>(events: AsyncIterable<T>): Promise<T[]> {
  const all: T[] = [];
  for await (const event of events) all.push(event);
  return all;
}

const block = (name: string, app: string, delayMs: number) => ({
  name,
  target: { any: [{ app }] },
  action: [{ do: "block" as const }],
  retire: { delay_ms: delayMs },
});

/** The ids of the blocks the node applies to `app` right now. */
const restrictedBy = async (app: string) =>
  (await killjoy<{ restrictions: { rule: string }[] }>("decide", "--app", app)).restrictions.map((r) => r.rule).sort();

/** Adds a rule on the node itself, as the person would with `killjoy rule add`. */
async function deviceRule(rule: object): Promise<string> {
  const file = join(dir, `rule-${Math.random().toString(36).slice(2)}.json`);
  await writeFile(file, JSON.stringify(rule));
  return (await killjoy<{ rule: { id: string } }>("rule", "add", file)).rule.id;
}

/** Whether the node blocks `app` right now. */
const blocked = async (app: string) => !(await killjoy<{ allowed: boolean }>("decide", "--app", app)).allowed;

describe("a real device node admits the SDK", () => {
  let agent: KilljoyClient;
  let app: KilljoyClient;
  let account = "";
  let person = "";

  test("an agent and an app are admitted with the grants the node gave them", async () => {
    const status = await killjoy("status");
    account = status.account.account;
    person = status.person;

    const admitted = await admit(
      "agent",
      "Usage agent",
      "--read", "summary,rules",
      "--write", "rules",
      "--rule-cap", "add-block:24h",
    );
    agent = admitted.client;
    expect(admitted.accepted).toMatchObject({ device: agent.clientId, kind: "agent", name: "Usage agent" });
    const access = agent.access();
    expect(access).toMatchObject({ account, kind: "agent", person, rules: { addBlock: { maxRetireMs: 24 * HOUR }, addAllow: false, retire: false } });
    // The node named the agent's own stream in its answer.
    expect(access.ownStream).toMatch(/^s_/);
    expect(access.streams.find((s) => s.own)).toMatchObject({ class: "ext", append: true });
    expect(access.problems).toEqual([]);

    ({ client: app } = await admit("app", "Workout log"));
    expect(app.access()).toMatchObject({ kind: "app", rules: { addBlock: null, addAllow: false, retire: false } });
    expect(app.access().ownStream).toMatch(/^s_/);
    expect(app.access().ownStream).not.toBe(access.ownStream);
    // An app reads its own stream and nothing else.
    expect(app.access().streams.filter((s) => s.read).map((s) => s.own)).toEqual([true]);

    // The node lists both, with what it granted.
    const { devices } = await killjoy<{ devices: { id: string; kind: string; valid: boolean; grant: unknown }[] }>("devices");
    expect(devices.find((d) => d.id === agent.clientId)).toMatchObject({
      kind: "agent",
      valid: true,
      grant: { read: ["summary", "rules"], rules: { add_block: { max_retire_ms: 24 * HOUR } } },
    });
    expect(devices.find((d) => d.id === app.clientId)).toMatchObject({ kind: "app", valid: true, grant: { write: ["ext"] } });
  });

  test("the agent reads only the streams it was granted", async () => {
    const readable = agent.access().streams.filter((s) => s.read);
    // What it was granted, and its own stream.
    expect(readable.map((s) => s.class).sort()).toEqual(["ext", "rules", "summary"]);
    expect(readable.filter((s) => s.class === "ext").map((s) => s.own)).toEqual([true]);
    // Each has a key wrapped to it.
    for (const stream of readable) expect(stream.readableEpochs.length).toBeGreaterThan(0);

    // The SDK refuses to ask for anything else...
    for (const streams of [["state"], ["detail"]]) {
      expect(await collect(agent.events({ streams })).catch((e: unknown) => e)).toBeInstanceOf(NotAllowedError);
    }
    // ...the relay refuses it when asked anyway...
    const relay = new RelayClient({ baseUrl: RELAY, identity: agent.identity });
    const state = agent.streamId("state");
    const refused = await relay.fetchEvents(account, { streams: [state] }).catch((e: unknown) => e);
    expect(refused).toBeInstanceOf(RelayError);
    expect((refused as RelayError).relayCode).toBe("forbidden");
    // ...and no key of the node's state or detail streams was wrapped to it.
    const device = (await killjoy("status")).device as string;
    for (const stream of [state, agent.streamId("detail", device)]) {
      const wrapped = await relay.getWrappedKey(account, stream, 1).catch((e: unknown) => e);
      expect(wrapped, stream).toBeInstanceOf(RelayError);
    }
    // Reading everything yields only events from the streams it may read,
    // although the node has written heartbeats and its directory to `state`.
    const events = await collect(agent.events());
    expect(new Set(events.map((e) => e.streamClass)).size).toBeLessThanOrEqual(2);
    for (const event of events) expect(["summary", "rules"]).toContain(event.streamClass);
  });

  test("the node enforces the agent's block within its cap, and drops one over it", async () => {
    expect(await blocked(GAME)).toBe(false);
    const { rule } = await agent.addBlock(block("No games", GAME, 12 * HOUR));
    await until(() => blocked(GAME), "the node to block the game", 30_000);
    const { rules } = await killjoy<{ rules: { rule: { id: string }; in_force: boolean }[] }>("rules");
    expect(rules.find((r) => r.rule.id === rule.id)).toMatchObject({ in_force: true });
    // The agent reads its own rule back from the rules stream.
    const read = await collect(agent.events({ streams: ["rules"], types: ["core/rule"] }));
    expect(read.map((e) => e.data)).toContainEqual(rule);

    // The SDK won't send a block over the cap...
    const error = await agent.addBlock(block("All week", CHESS, 7 * 24 * HOUR)).catch((e: unknown) => e);
    expect(error).toBeInstanceOf(NotAllowedError);
    // ...so send one by hand, as a client that ignored its grant would. The
    // relay takes it (it can't read rules); the node drops it and counts it.
    const dropped = (await killjoy("status")).dropped as number;
    const relay = new RelayClient({ baseUrl: RELAY, identity: agent.identity });
    const rulesStream = agent.streamId("rules");
    const record = (await relay.listStreams(account)).filter((r) => r.stream === rulesStream).at(-1)!;
    const key = parseSigned(STREAM_KEY, record.record, account).payload;
    const over = Rule.parse({ ...block("All week", CHESS, 7 * 24 * HOUR), kind: "block", id: newRuleId(), owner: person, subject: person });
    const now = Date.now();
    const envelope = sealEvent({
      sender: agent.identity,
      stream: rulesStream,
      epoch: key.epoch,
      streamKey: parseEncKey(key.enc_key),
      id: newEventId(now),
      body: { type: "core/rule", time: now, data: over },
    });
    expect((await relay.appendEvents(account, [envelope])).accepted).toHaveLength(1);
    await until(async () => (await killjoy("status")).dropped > dropped, "the node to drop the block over the cap", 30_000);
    expect((await killjoy("status")).dropped).toBe(dropped + 1);
    expect((await killjoy<{ rules: { rule: { id: string } }[] }>("rules")).rules.map((r) => r.rule.id)).not.toContain(over.id);
    expect(await blocked(CHESS)).toBe(false);
  });

  test("the app's own event reaches the node, untrusted", async () => {
    const published = await app.publish("app.workout/finished", { minutes: 35, kind: "run" });
    expect(published.stream).toBe(app.access().ownStream);
    const found = await until(async () => {
      const { events } = await killjoy<{ events: any[] }>("events", "--class", "ext", "--sender", app.clientId);
      return events.find((e) => e.id === published.id);
    }, "the app's event on the node", 30_000);
    expect(found).toMatchObject({
      stream: published.stream,
      stream_class: "ext",
      type: "app.workout/finished",
      data: { minutes: 35, kind: "run" },
      trusted: false,
    });
  });

  test("the agent's proposal shows on the node, and accepting it has the effect proposed", async () => {
    const proposed = await agent.propose({ add: { kind: "block", ...block("Chess in the week", CHESS, 7 * 24 * HOUR) }, reason: "You asked me to." });
    expect(proposed.stream).toBe(agent.access().ownStream);
    // A proposal changes nothing by itself.
    const proposal = await until(async () => {
      const { proposals } = await killjoy<{ proposals: any[] }>("proposals");
      return proposals.find((p) => p.event === proposed.id);
    }, "the proposal on the node", 30_000);
    expect(proposal).toMatchObject({ sender: agent.clientId, sender_kind: "agent", reason: "You asked me to.", add: { name: "Chess in the week" } });
    expect(await blocked(CHESS)).toBe(false);

    await killjoy("proposal", "accept", proposed.id);
    await until(() => blocked(CHESS), "the accepted proposal to block chess", 30_000);
    const { rules } = await killjoy<{ rules: { rule: { name?: string; retire: { delay_ms: number } }; in_force: boolean }[] }>("rules");
    expect(rules.find((r) => r.rule.name === "Chess in the week")).toMatchObject({ in_force: true, rule: { retire: { delay_ms: 7 * 24 * HOUR } } });
    expect((await killjoy<{ proposals: any[] }>("proposals")).proposals.map((p) => p.event)).not.toContain(proposed.id);
  });

  let puzzlesWeek = "";
  let puzzlesHalfDay = "";

  test("the agent's own mapping counts only against blocks within its cap", async () => {
    const puzzles = { any: [{ category: "puzzles" }] };
    puzzlesWeek = await deviceRule({ kind: "block", name: "Puzzles, a week to retire", target: puzzles, action: [{ do: "block" }], retire: { delay_ms: 7 * 24 * HOUR } });
    puzzlesHalfDay = (await agent.addBlock({ name: "Puzzles, half a day to retire", target: puzzles, action: [{ do: "block" }], retire: { delay_ms: 12 * HOUR } })).rule.id;
    await until(async () => (await killjoy<{ rules: { rule: { id: string } }[] }>("rules")).rules.some((r) => r.rule.id === puzzlesHalfDay), "the agent's block on the node", 30_000);
    expect(await blocked(PUZZLE)).toBe(false);

    const dropped = (await killjoy("status")).dropped as number;
    await agent.changeMapping({ op: "add", member: { app: PUZZLE }, label: { category: "puzzles" } });
    // The node keeps it, and counts it against the block the agent could
    // have added itself, not the week-long one (decision F).
    await until(async () => (await restrictedBy(PUZZLE)).length > 0, "the agent's mapping to count", 30_000);
    expect(await restrictedBy(PUZZLE)).toEqual([puzzlesHalfDay]);
    expect((await killjoy("status")).dropped).toBe(dropped);

    // Taking something out needs add_allow, which the agent lacks.
    const refused = await agent.changeMapping({ op: "remove", member: { app: PUZZLE }, label: { category: "puzzles" } }).catch((e: unknown) => e);
    expect(refused).toBeInstanceOf(NotAllowedError);
  });

  test("the agent proposes a mapping; the inbox says what it would do, and accepting it counts against every block", async () => {
    const mapping = { op: "add" as const, member: { app: CROSSWORD }, label: { category: "puzzles" } };
    const proposed = await agent.propose({ mapping, reason: "This new app is a puzzle game." });
    const proposal = await until(async () => {
      const { proposals } = await killjoy<{ proposals: any[] }>("proposals");
      return proposals.find((p) => p.event === proposed.id);
    }, "the mapping proposal on the node", 30_000);
    expect(proposal).toMatchObject({ sender: agent.clientId, sender_kind: "agent", mapping, reason: "This new app is a puzzle game." });
    expect(proposal.mapping_effect.brings_under.map((r: { id: string }) => r.id).sort()).toEqual([puzzlesHalfDay, puzzlesWeek].sort());
    expect(proposal.mapping_effect.takes_out_of).toEqual([]);
    expect(await blocked(CROSSWORD)).toBe(false);

    const accepted = await killjoy<{ mapped?: { event: string } }>("proposal", "accept", proposed.id);
    expect(accepted.mapped?.event).toBeTruthy();
    await until(async () => (await restrictedBy(CROSSWORD)).length === 2, "the accepted mapping to count", 30_000);
    expect(await restrictedBy(CROSSWORD)).toEqual([puzzlesHalfDay, puzzlesWeek].sort());
    expect((await killjoy<{ proposals: any[] }>("proposals")).proposals.map((p) => p.event)).not.toContain(proposed.id);
  });

  test("revoking the agent on the node ends it, as a typed error", async () => {
    const ended: Promise<KilljoyError | undefined> = new Promise((resolve) => {
      const subscription: EventSubscription = agent.subscribe({ onEvent: () => {}, onEnd: resolve });
      void subscription;
    });
    // Let the subscription connect before the revocation.
    await new Promise((resolve) => setTimeout(resolve, 1_000));
    await killjoy("device", "revoke", agent.clientId);

    expect((await ended)?.code).toBe("revoked");
    expect(((await agent.refresh().catch((e: unknown) => e)) as KilljoyError).code).toBe("revoked");
    expect(((await agent.publish("app.agent/ping").catch((e: unknown) => e)) as KilljoyError).code).toBe("revoked");
    const { devices } = await killjoy<{ devices: { id: string; valid: boolean }[] }>("devices");
    expect(devices.find((d) => d.id === agent.clientId)).toMatchObject({ valid: false });
    // The app is untouched.
    await app.refresh();
    expect((await app.publish("app.workout/finished", { minutes: 5 })).stream).toBe(app.access().ownStream);
  });

  test("an agent admitted via a keeper bundle shows by name on killjoyd and works as a block approver", async () => {
    // 1. Run a tiny in-process accounts link server so `killjoy account attach`
    //    hands us a real keeper bundle created by `killjoyd`.
    const pageKeys = EncKeyPair.generate();
    let capturedBundle: AccountBundle | undefined;
    const answers = new Map<string, string>();
    const server = createServer((req, res) => {
      let body = "";
      req.on("data", (chunk) => (body += chunk));
      req.on("end", () => {
        const url = new URL(req.url ?? "/", "http://127.0.0.1");
        const parts = url.pathname.split("/").filter(Boolean);
        if (req.method === "POST" && url.pathname === "/v1/links") {
          const parsed = JSON.parse(body) as { id: string; key: string };
          const idBytes = linkIdBytes(parsed.id);
          const ansBox = sealLinkAnswer(fromB64(parsed.key), idBytes, {
            attach: { key: pageKeys.publicKeyB64 },
          });
          answers.set(parsed.id, ansBox);
          res.writeHead(201, { "content-type": "application/json" });
          res.end(JSON.stringify({ id: parsed.id, url: `${url.origin}/link/${parsed.id}`, expires_at: Date.now() + 600_000 }));
          return;
        }
        if (req.method === "GET" && parts[0] === "v1" && parts[1] === "links" && parts[3] === "answer") {
          const box = answers.get(parts[2]!);
          if (!box) {
            res.writeHead(404, { "content-type": "application/json" });
            res.end(JSON.stringify({ error: { code: "not_found", message: "none" } }));
            return;
          }
          res.writeHead(200, { "content-type": "application/json" });
          res.end(JSON.stringify({ box }));
          return;
        }
        if (req.method === "PUT" && parts[0] === "v1" && parts[1] === "links" && parts[3] === "bundle") {
          const parsed = JSON.parse(body) as { box: string };
          capturedBundle = openLinkBundle(pageKeys.toBytes(), linkIdBytes(parts[2]!), parsed.box);
          res.writeHead(201, { "content-type": "application/json" });
          res.end(JSON.stringify({}));
          return;
        }
        res.writeHead(404);
        res.end();
      });
    });

    await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", () => resolve()));
    const addr = server.address();
    if (!addr || typeof addr === "string") throw new Error("server failed to listen");
    const accountsUrl = `http://127.0.0.1:${addr.port}`;

    try {
      await promisify(execFile)(KILLJOY, ["--socket", socket, "account", "attach", "--accounts", accountsUrl, "--no-open"], {
        timeout: 60_000,
      });
      expect(capturedBundle).toBeDefined();
      const bundle = capturedBundle!;

      // 2. Admit a fresh agent client ("Claude") using `admitWithBundle`.
      const claude = await KilljoyClient.open({ storage: new MemoryStorage() });
      const admitted = await admitWithBundle(bundle, {
        target: {
          client: claude.identity.client,
          sign_key: claude.identity.signKeyB64,
          enc_key: claude.identity.encKeyB64,
          kind: "agent",
          name: "Claude",
        },
        access: {
          read: ["summary", "rules", "state", "detail", "ext"],
          rules: { add_block: { max_retire_ms: 30 * 24 * HOUR }, add_allow: false, retire: false },
          expiresInMs: null,
        },
      });
      expect(admitted.ext_stream).toBe(extStreamFor(bundle.account, claude.identity.client));
      await claude.joinFromAdmission(admitted, { name: "Claude" });

      // 3. `killjoy devices` on the running `killjoyd` immediately lists Claude by name
      //    (and still hides the keeper).
      const listedClaude = await until(async () => {
        const { devices } = await killjoy<{ devices: { id: string; name: string; kind: string; valid: boolean }[] }>(
          "devices",
        );
        expect(devices.some((d) => d.id === bundle.keeper.client)).toBe(false);
        return devices.find((d) => d.id === claude.clientId && d.name === "Claude" && d.valid);
      }, "Claude to appear by name in killjoy devices", 30_000);
      expect(listedClaude).toMatchObject({ id: claude.clientId, name: "Claude", kind: "agent", valid: true });

      // 4. Add a block naming Claude as approver, ask on killjoyd, grant from Claude,
      //    and see killjoyd lift the block.
      const APPROVAL_APP = "org.example.approved";
      const ruleId = newRuleId();
      const approvalRuleId = await deviceRule({
        id: ruleId,
        kind: "block",
        min_version: 3,
        name: "Approved app",
        target: { any: [{ app: APPROVAL_APP }] },
        action: [{ do: "block" }],
        unless: {
          when: {
            aggregate: {
              source: {
                events: {
                  type: "core/unlock_answer",
                  from: claude.clientId,
                  matching: { rule: ruleId, decision: "grant" },
                },
              },
              window: { rolling_ms: 30 * 60 * 1000 },
              scope: "local",
              cmp: "at_least",
              value: 1,
            },
          },
          label: "Finish 500 words first",
        },
        retire: { delay_ms: 24 * HOUR },
      });
      expect(approvalRuleId).toBe(ruleId);
      expect(await blocked(APPROVAL_APP)).toBe(true);

      // Verify `killjoy rules` shows Claude's name and valid approver state on the rule.
      const { rules } = await killjoy<{ rules: any[] }>("rules");
      const added = rules.find((r) => r.rule.id === ruleId);
      expect(added?.way_through?.approver_valid).toBe(true);

      // Ask Claude for an unlock on killjoyd.
      const asked = await killjoy<{ event: string }>("unlock", "request", ruleId, "--note", "Done 500 words");
      expect(asked.event).toBeTruthy();

      // Claude reads the unlock request via sdk/ts and grants it.
      const req = await until(async () => {
        const list = await claude.listUnlockRequests({ status: "open", forMe: true });
        return list.find((r) => r.event === asked.event);
      }, "Claude to see the unlock request", 30_000);
      expect(req.condition).toBe("Finish 500 words first");
      expect(req.note).toBe("Done 500 words");

      await claude.answerUnlockRequest(req.event, { decision: "grant", note: "Verified!" });

      // killjoyd receives Claude's unlock answer and lifts the block.
      await until(async () => !(await blocked(APPROVAL_APP)), "killjoyd to lift the block after Claude granted unlock", 30_000);
    } finally {
      server.close();
    }
  });
});
