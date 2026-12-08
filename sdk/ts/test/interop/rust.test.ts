// The TypeScript SDK and the Rust core on one account, in both directions.
// The Rust side is `killjoy-interop handoff` (crates/killjoy-interop/src/handoff.rs),
// which uses killjoy-crypto, killjoy-model, killjoy-sync and the rule engine. Build it
// with `rcargo --pull killjoy-interop build -p killjoy-interop` at the repository
// root; these tests fail with that instruction if it is missing.

import { execFile } from "node:child_process";
import { existsSync } from "node:fs";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { join } from "node:path";
import { promisify } from "node:util";
import { afterAll, beforeAll, describe, expect, test } from "vitest";
import {
  KilljoyClient,
  MemoryStorage,
  RelayClient,
  Rule,
  STREAM_KEY,
  type SkippedEvent,
  newEventId,
  newRuleId,
  parseEncKey,
  parseSigned,
  sealEvent,
} from "../../src/index.ts";
import { TestDevice } from "../../src/testing.ts";
import { repoRoot } from "../../vitest.shared.ts";
import { RELAY, SIGNUP_TOKEN } from "../support/env.ts";

const BINARY = join(repoRoot, "target/debug/killjoy-interop");
const HOUR = 3_600_000;

interface RustEvent {
  id: string;
  stream: string;
  sender: string;
  seq: number;
  received: number;
  type: string;
  time: number;
  data: unknown;
}

interface Written {
  id: string;
  stream: string;
  type: string;
  data: unknown;
}

let dir = "";
beforeAll(async () => {
  if (!existsSync(BINARY)) {
    throw new Error(`${BINARY} is missing: run \`rcargo --pull killjoy-interop build -p killjoy-interop\` at the repository root`);
  }
  dir = await mkdtemp(join(import.meta.dirname, "../../.scratch-interop-"));
});
afterAll(() => rm(dir, { recursive: true, force: true }));

/** Runs one hand-off command and returns the last line it printed. */
async function rust(...args: string[]): Promise<string> {
  const { stdout } = await promisify(execFile)(BINARY, ["handoff", ...args], { timeout: 120_000 });
  return stdout.trim().split("\n").at(-1) ?? "";
}

const json = async <T>(path: string): Promise<T> => JSON.parse(await readFile(path, "utf8")) as T;

async function collect<T>(events: AsyncIterable<T>): Promise<T[]> {
  const all: T[] = [];
  for await (const event of events) all.push(event);
  return all;
}

describe("an account created by the Rust core", () => {
  test("Rust admits a TypeScript agent; each side reads and verifies what the other wrote", async () => {
    const state = join(dir, "rust-account.json");
    const out = join(dir, "rust-read.json");
    await rust("create", RELAY, state, SIGNUP_TOKEN);
    const account = await json<{ account: string; person: string; client: string; written: Written[] }>(state);

    // Paired from TypeScript, admitted from Rust.
    const agent = await KilljoyClient.open({ storage: new MemoryStorage() });
    const { code } = await agent.startPairing({ relay: RELAY, name: "ts agent", kind: "agent" });
    const spec = {
      read: ["summary", "rules", "state", "detail"],
      append: ["rules"],
      rules: { add_block: { max_retire_ms: 24 * HOUR }, add_allow: false, retire: false },
    };
    await rust("admit", RELAY, state, code, JSON.stringify(spec));
    const access = await agent.waitForAdmission({ pollMs: 50 });
    expect(access).toMatchObject({ account: account.account, person: account.person, kind: "agent", name: "ts agent", problems: [] });
    expect(access.rules).toEqual({ addBlock: { maxRetireMs: 24 * HOUR }, addAllow: false, retire: false });
    expect(access.ownStream).not.toBeNull();
    expect(new Set(access.streams.filter((stream) => stream.read).map((stream) => stream.class))).toEqual(
      new Set(["summary", "rules", "state", "detail", "ext"]),
    );
    expect(agent.clients().find((client) => client.client === account.client)).toMatchObject({ kind: "device", valid: true });

    // Rust wrote, TypeScript reads: every event, verified, with the same content.
    const skipped: SkippedEvent[] = [];
    const read = await collect(agent.events({ onSkip: (skip) => skipped.push(skip) }));
    expect(skipped).toEqual([]);
    const { written } = await json<{ written: Written[] }>(state);
    expect(written.map((event) => event.type).sort()).toEqual(
      ["core/directory", "core/heartbeat", "core/rule", "core/total", "core/total", "core/usage"].sort(),
    );
    for (const expected of written) {
      const found = read.find((event) => event.id === expected.id);
      expect(found, `${expected.type} ${expected.id}`).toBeDefined();
      expect(found).toMatchObject({ stream: expected.stream, type: expected.type, sender: account.client, senderKind: "device" });
      // The SDK fills in the model's defaults; everything Rust wrote is there.
      expect(found!.data).toMatchObject(expected.data as object);
    }
    expect(read).toHaveLength(written.length);
    const totals = await collect(agent.events({ streams: ["summary"], types: ["core/total"] }));
    expect(totals.map((event) => [event.data.category, event.data.seconds]).sort()).toEqual([
      ["social", 300],
      ["video", 5400],
    ]);

    // TypeScript writes: an app event, a proposal, a block within the cap,
    // and (going around the SDK's own check) a block over the cap.
    const app = await agent.publish("app.agent/note", { text: "héllo ✓", n: 1.5, nested: { ok: true } }, { slot: "note" });
    const proposal = await agent.propose({
      add: { kind: "block", target: { any: [{ category: "video" }] }, action: [{ do: "block" }], retire: { delay_ms: 7 * 24 * HOUR } },
      reason: "Video was over an hour.",
    });
    const allowed = await agent.addBlock({
      name: "Agent's block",
      target: { any: [{ category: "video" }] },
      when: { schedule: { start: 22 * 60, end: 6 * 60, days: [1, 2, 3, 4, 5] } },
      action: [{ do: "wait", seconds: 10 }, { do: "block" }],
      retire: { delay_ms: 12 * HOUR },
    });
    const rulesStream = agent.streamId("rules");
    const relay = new RelayClient({ baseUrl: RELAY, identity: agent.identity });
    const record = (await relay.listStreams(account.account)).find((entry) => entry.stream === rulesStream)!;
    const overCap = Rule.parse({
      id: newRuleId(),
      kind: "block",
      owner: account.person,
      subject: account.person,
      target: { any: [{ category: "games" }] },
      action: [{ do: "block" }],
      retire: { delay_ms: 30 * 24 * HOUR },
    });
    const forced = sealEvent({
      sender: agent.identity,
      stream: rulesStream,
      epoch: record.epoch,
      streamKey: parseEncKey(parseSigned(STREAM_KEY, record.record, account.account).payload.enc_key),
      id: newEventId(Date.now()),
      body: { type: "core/rule", time: Date.now(), data: overCap },
    });
    // The relay doesn't know about rule caps: it accepts the event.
    expect((await relay.appendEvents(account.account, [forced])).accepted).toHaveLength(1);

    // TypeScript wrote, Rust reads: verified by GrantSet, parsed by the
    // model, and judged by the engine.
    await rust("read", RELAY, state, out);
    const result = await json<{ events: RustEvent[]; skipped: unknown[]; rules: { id: string; event: string; retire_delay_ms: number }[] }>(out);
    expect(result.skipped).toEqual([]);
    const byId = new Map(result.events.map((event) => [event.id, event]));
    expect(byId.get(app.id)).toMatchObject({
      sender: agent.clientId,
      stream: access.ownStream,
      type: "app.agent/note",
      data: { text: "héllo ✓", n: 1.5, nested: { ok: true } },
      seq: app.seq,
      received: app.received,
    });
    expect(byId.get(proposal.id)).toMatchObject({ type: "core/proposal", data: { reason: "Video was over an hour.", add: { kind: "block" } } });
    expect(byId.get(allowed.event.id)).toMatchObject({ type: "core/rule", stream: rulesStream, data: allowed.rule });
    expect(byId.get(forced.id)).toMatchObject({ type: "core/rule", data: { id: overCap.id } });

    // The engine counts the device's rule and the agent's in-cap block. The
    // over-cap block reached the stream but changes nothing.
    const deviceRule = written.find((event) => event.type === "core/rule")!;
    expect(result.rules.map((rule) => rule.id).sort()).toEqual([(deviceRule.data as { id: string }).id, allowed.rule.id].sort());
    expect(result.rules.find((rule) => rule.id === allowed.rule.id)).toMatchObject({ event: allowed.event.id, retire_delay_ms: 12 * HOUR });
  });
});

describe("an account created by the TypeScript test device", () => {
  test("TypeScript admits a Rust app; each side reads and verifies what the other wrote", async () => {
    const device = await TestDevice.createAccount({ relay: RELAY, signupToken: SIGNUP_TOKEN, name: "ts device" });
    const summary = device.streamId("summary");
    const first = await device.publish(summary, "core/total", { day: "2026-12-06", category: "video", seconds: 1200 }, { slot: "t/video" });
    const second = await device.publish(summary, "core/total", { day: "2026-12-06", service: "example", seconds: 30 }, { slot: "t/example" });
    await device.publish(device.streamId("detail"), "core/usage", { seconds: 30, app: "private" });

    // Paired from Rust, admitted from TypeScript.
    const client = join(dir, "rust-app.json");
    const out = join(dir, "rust-app-out.json");
    const code = await rust("pair-begin", RELAY, client, "app", "rust app");
    const admitted = await device.admit(code, { read: ["summary"] });
    expect(admitted).toMatchObject({ kind: "app", name: "rust app" });
    await rust("pair-finish", RELAY, client, out);
    const result = await json<{ client: string; grant: { streams: object }; events: RustEvent[]; skipped: unknown[]; written: Written[] }>(out);
    expect(result.client).toBe(admitted.client);
    expect(result.grant).toEqual(admitted.grant);
    expect(result.skipped).toEqual([]);

    // TypeScript wrote, Rust read: the two totals, and nothing it may not see.
    expect(result.events.map((event) => [event.id, event.type, event.sender, event.data])).toEqual([
      [first.id, "core/total", device.client, { day: "2026-12-06", category: "video", seconds: 1200 }],
      [second.id, "core/total", device.client, { day: "2026-12-06", service: "example", seconds: 30 }],
    ]);

    // Rust wrote, TypeScript reads: the app's event in its own stream.
    expect(result.written).toHaveLength(1);
    const hello = (await device.events()).find((event) => event.id === result.written[0]!.id);
    expect(hello).toMatchObject({
      stream: admitted.stream,
      sender: admitted.client,
      body: { type: "app.rust/hello", data: { from: "rust app", n: 1 } },
    });
  });

  test("TypeScript admits a Rust device, which announces a stream of its own", async () => {
    const device = await TestDevice.createAccount({ relay: RELAY, signupToken: SIGNUP_TOKEN, name: "ts device" });
    const summary = device.streamId("summary");
    await device.publish(summary, "core/total", { day: "2026-12-06", category: "video", seconds: 1200 }, { slot: "t/video" });
    await device.publish(device.streamId("detail"), "core/usage", { seconds: 30, app: "org.example.ts" });

    const client = join(dir, "rust-device.json");
    const out = join(dir, "rust-device-out.json");
    const code = await rust("pair-begin", RELAY, client, "device", "rust laptop");
    const admitted = await device.admit(code);
    expect(admitted.grant).toMatchObject({ kind: "device", issue: true, streams: { "*": ["append", "read"] } });
    await rust("pair-finish", RELAY, client, out);
    const result = await json<{ events: RustEvent[]; skipped: unknown[]; written: Written[] }>(out);
    expect(result.skipped).toEqual([]);
    // As a device it read everything, the other device's detail included.
    expect(result.events.map((event) => event.type).sort()).toEqual(["core/total", "core/usage"]);

    // The key the Rust device announced and wrapped is one the TypeScript
    // device can verify, unwrap and read with.
    expect(result.written.map((event) => event.type)).toEqual(["core/usage", "core/total"]);
    const seen = await device.events();
    for (const expected of result.written) {
      expect(seen.find((event) => event.id === expected.id)).toMatchObject({
        sender: admitted.client,
        stream: expected.stream,
        body: { type: expected.type, data: expected.data },
      });
    }
    expect(result.written[0]!.stream).toBe(device.streamId("detail", admitted.client));

    // And an app admitted afterwards sees both devices' totals, each
    // attributed to the device that signed it.
    const app = await KilljoyClient.open({ storage: new MemoryStorage() });
    const pairing = await app.startPairing({ relay: RELAY, name: "ts app" });
    await device.admit(pairing.code, { read: ["summary"] });
    await app.waitForAdmission({ pollMs: 50 });
    const totals = await collect(app.events({ types: ["core/total"] }));
    const senders = new Map([
      [admitted.client, "rust laptop"],
      [device.client, "ts device"],
    ]);
    expect(
      totals.map((event) => [senders.get(event.sender), event.senderKind, event.data.category, event.data.seconds]).sort(),
    ).toEqual([
      ["rust laptop", "device", "work", 45],
      ["ts device", "device", "video", 1200],
    ]);
  });
});
