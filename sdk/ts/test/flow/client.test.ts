// KilljoyClient against a running relay, with a TestDevice as the account's
// device: joining, reading, writing, the limits of a grant, and what happens
// when keys rotate or the grant is taken away.

import { describe, expect, test } from "vitest";
import {
  type KilljoyEvent,
  KilljoyClient,
  KilljoyError,
  MemoryStorage,
  NotAllowedError,
  type SkippedEvent,
  EncKeyPair,
  Identity,
  RelayClient,
  STREAM_KEY,
  isEvent,
  newEventId,
  newRuleId,
  sealEvent,
  signGrant,
  signPayload,
  wrapStreamKey,
} from "../../src/index.ts";
import { fromB64, fromUtf8 } from "../../src/encoding.ts";
import type { FetchLike } from "../../src/relay.ts";
import { TestDevice } from "../../src/testing.ts";
import { RELAY, SIGNUP_TOKEN, until } from "../support/env.ts";

const HOUR = 3_600_000;

async function failure(promise: Promise<unknown>): Promise<KilljoyError> {
  const error = await promise.then(
    () => undefined,
    (e: unknown) => e,
  );
  expect(error).toBeInstanceOf(KilljoyError);
  return error as KilljoyError;
}

async function collect<T>(events: AsyncIterable<T>): Promise<T[]> {
  const all: T[] = [];
  for await (const event of events) all.push(event);
  return all;
}

const newDevice = () => TestDevice.createAccount({ relay: RELAY, signupToken: SIGNUP_TOKEN, name: "laptop" });

async function join(
  device: TestDevice,
  kind: "app" | "agent",
  admit: Parameters<TestDevice["admit"]>[1] = {},
  storage = new MemoryStorage(),
): Promise<KilljoyClient> {
  const client = await KilljoyClient.open({ storage });
  const { code } = await client.startPairing({ relay: RELAY, name: `test ${kind}`, kind });
  await device.admit(code, admit);
  await client.waitForAdmission({ pollMs: 20 });
  return client;
}

const block = (delayMs: number) => ({
  name: "No video after ten",
  target: { any: [{ category: "video" }] },
  action: [{ do: "block" as const }],
  retire: { delay_ms: delayMs },
});

describe("joining", () => {
  test("an app pairs, is admitted, and survives a restart", async () => {
    const device = await newDevice();
    const storage = new MemoryStorage();
    const client = await KilljoyClient.open({ storage });
    expect(client.state).toBe("new");
    expect(() => client.access()).toThrow(/not joined/);

    const pairing = await client.startPairing({ relay: RELAY, name: "Workout log" });
    expect(pairing.code).toMatch(/^[a-z2-7]{16}$/);
    expect(pairing.formatted.replaceAll("-", "")).toBe(pairing.code);
    expect(client.state).toBe("pairing");

    // The process restarts while the person is finding their phone.
    const reopened = await KilljoyClient.open({ storage });
    expect(reopened.clientId).toBe(client.clientId);
    expect(reopened.state).toBe("pairing");
    expect(reopened.pendingPairing()).toEqual(pairing);

    const waiting = reopened.waitForAdmission({ pollMs: 20 });
    const admitted = await device.admit(pairing.code);
    expect(admitted).toMatchObject({ client: client.clientId, kind: "app", name: "Workout log" });
    const access = await waiting;
    expect(reopened.state).toBe("joined");
    expect(access).toMatchObject({
      account: device.account,
      client: client.clientId,
      kind: "app",
      person: device.person,
      name: "Workout log",
      expiresAt: null,
      ownStream: admitted.stream,
      rules: { addBlock: null, addAllow: false, retire: false },
      problems: [],
    });
    expect(access.streams).toEqual(
      [
        { stream: admitted.stream, class: "ext", own: true, read: true, append: true, epoch: 1, readableEpochs: [1] },
        { stream: device.streamId("summary"), class: "summary", own: false, read: true, append: false, epoch: 1, readableEpochs: [1] },
      ].sort((a, b) => (a.stream! < b.stream! ? -1 : 1)),
    );
    expect(access.describe()).toContain("may read: ");
    expect(reopened.pendingPairing()).toBeUndefined();

    // And again, now joined: the account comes back from storage.
    const later = await KilljoyClient.open({ storage });
    expect(later.state).toBe("joined");
    expect(later.access().ownStream).toBe(admitted.stream);
    expect(later.clients().map(({ kind, valid }) => ({ kind, valid }))).toEqual([
      { kind: "device", valid: true },
      { kind: "app", valid: true },
    ]);
  });

  test("waiting can be aborted, and a code nobody answers expires", async () => {
    const client = await KilljoyClient.open({ storage: new MemoryStorage() });
    await client.startPairing({ relay: RELAY, name: "nobody answers" });
    const abort = new AbortController();
    setTimeout(() => abort.abort(), 100);
    expect((await failure(client.waitForAdmission({ pollMs: 20, signal: abort.signal }))).code).toBe("aborted");
    expect(client.state).toBe("pairing");

    // Eleven minutes later by this client's clock.
    const storage = new MemoryStorage();
    let now = Date.now();
    const slow = await KilljoyClient.open({ storage, now: () => now });
    await slow.startPairing({ relay: RELAY, name: "too slow" });
    now += 11 * 60_000;
    expect((await failure(slow.waitForAdmission({ pollMs: 20 }))).code).toBe("pairing_expired");
    expect(slow.state).toBe("new");
  });

  test("a response that grants another client is refused", async () => {
    const device = await newDevice();
    const victim = await KilljoyClient.open({ storage: new MemoryStorage() });
    const other = await KilljoyClient.open({ storage: new MemoryStorage() });
    const mine = await victim.startPairing({ relay: RELAY, name: "victim" });
    const theirs = await other.startPairing({ relay: RELAY, name: "other" });
    await device.admit(theirs.code);
    // Whoever holds the code copies the other client's answer into this mailbox.
    const { PairingSecret, RelayClient } = await import("../../src/index.ts");
    const relay = new RelayClient({ baseUrl: RELAY, identity: victim.identity });
    const answer = PairingSecret.fromCode(theirs.code).openResponse(await relay.getPairingResponse(PairingSecret.fromCode(theirs.code).id()));
    const forged = PairingSecret.fromCode(mine.code);
    await relay.putPairingResponse(forged.id(), forged.sealResponse(answer));
    expect((await failure(victim.waitForAdmission({ pollMs: 20 }))).code).toBe("client_mismatch");
    expect(victim.state).toBe("pairing");
  });
});

// docs/security.md, question F: the pairing answer carries the admitting
// device's cut-off for version 1 grants, which the joining client pins
// before it reads the relay's listing.
describe("the cut-off in the pairing answer", () => {
  /** A fetch that lists `client`'s grants as registered `byMs` later than the relay did. */
  const restamping =
    (client: () => string, byMs: number): FetchLike =>
    async (input, init) => {
      const response = await fetch(input, init);
      if (byMs === 0 || !new URL(input).pathname.endsWith("/grants") || (init?.method ?? "GET") !== "GET" || !response.ok) return response;
      const listed = (await response.json()) as { grants: { grant: string; registered_at: number }[] };
      for (const entry of listed.grants) {
        if (JSON.parse(fromUtf8(fromB64(entry.grant.split(".")[0]!))).client === client()) entry.registered_at += byMs;
      }
      listed.grants.sort((a, b) => a.registered_at - b.registered_at);
      return new Response(JSON.stringify(listed), { status: response.status, headers: { "content-type": "application/json" } });
    };

  async function joinThrough(device: TestDevice, byMs: number, admit: Parameters<TestDevice["admit"]>[1] = {}) {
    const storage = new MemoryStorage();
    const client = await KilljoyClient.open({ storage, fetch: restamping(() => device.client, byMs) });
    const { code } = await client.startPairing({ relay: RELAY, name: "restamped", kind: "app" });
    await device.admit(code, admit);
    return { client, storage, joined: client.waitForAdmission({ pollMs: 20 }) };
  }

  test("a client joins with the answer's cut-off, saved with the account as it joins", async () => {
    const device = await newDevice();
    const truth = (await device.grants()).firstV2()!;
    const { client, storage, joined } = await joinThrough(device, 0);
    expect((await joined).problems).toEqual([]);
    expect(client.accountRecords().firstV2).toBe(truth);
    // Saved when it joined, not only on a later load.
    expect(JSON.parse((await storage.get("killjoy/account"))!).first_v2).toBe(truth);
  });

  // Moved a millisecond later, as withholding the account's first version 2
  // grant moves it in an account upgraded from version 1, or earlier.
  for (const [byMs, saying] of [
    [1, "the earliest version 2 grant it lists was registered at"],
    [-1, "before the cut-off"],
  ] as const) {
    test(`a listing that moves the first version 2 grant by ${byMs} ms contradicts the answer, and the client doesn't join`, async () => {
      const device = await newDevice();
      const { client, storage, joined } = await joinThrough(device, byMs);
      const refused = await failure(joined);
      expect(refused.code).toBe("cut_off_disputed");
      expect(refused.message).toContain("contradicts the cut-off");
      expect(refused.message).toContain(saying);
      expect(client.state).toBe("pairing");
      expect(await storage.get("killjoy/account")).toBeUndefined();
    });
  }

  test("an answer from an older device carries none: the listing sets it, as before", async () => {
    const device = await newDevice();
    const truth = (await device.grants()).firstV2()!;
    const { client, storage, joined } = await joinThrough(device, 1, { withoutCutOff: true });
    await joined;
    expect(client.accountRecords().firstV2).toBe(truth + 1);
    expect(JSON.parse((await storage.get("killjoy/account"))!).first_v2).toBe(truth + 1);
  });
});

describe("reading", () => {
  test("verified, typed events from the streams the grant allows", async () => {
    const device = await newDevice();
    const summary = device.streamId("summary");
    await device.publish(summary, "core/total", { day: "2026-12-06", category: "video", seconds: 1800 }, { slot: "total/2026-12-06/c/video" });
    await device.publish(summary, "core/total", { day: "2026-12-06", category: "social", seconds: 600 }, { slot: "total/2026-12-06/c/social" });
    // The video total grows; the slot replaces the old event.
    await device.publish(summary, "core/total", { day: "2026-12-06", category: "video", seconds: 2400 }, { slot: "total/2026-12-06/c/video" });
    // Things this client is not allowed to see.
    await device.publish(device.streamId("detail"), "core/usage", { seconds: 30, app: "org.example.video", title: "private" });
    await device.publish(device.streamId("state"), "core/heartbeat", { version: 1, clock: Date.now(), platform: "test" }, { slot: "heartbeat" });

    const client = await join(device, "app");
    const totals = await collect(client.events({ types: ["core/total"] }));
    // `data` is a Total here, without a cast.
    expect(totals.map((event) => [event.data.category, event.data.seconds]).sort()).toEqual([
      ["social", 600],
      ["video", 2400],
    ]);
    expect(totals[0]).toMatchObject({
      stream: summary,
      streamClass: "summary",
      sender: device.client,
      senderKind: "device",
      senderPerson: device.person,
      type: "core/total",
    });
    expect(totals[0]!.seq).toBeGreaterThan(0);
    expect(totals[0]!.received).toBeGreaterThan(0);

    const all = await collect(client.events());
    expect(new Set(all.map((event) => event.streamClass))).toEqual(new Set(["summary"]));
    expect(all.every((event) => !isEvent(event, "core/usage"))).toBe(true);
    expect(await collect(client.events({ streams: ["summary"], after: all.at(-1)!.seq }))).toEqual([]);
    expect(await collect(client.events({ streams: ["own"] }))).toEqual([]);

    // Asking for more than the grant allows says what it does allow.
    for (const stream of ["detail", "state", device.streamId("detail")]) {
      const error = await failure(collect(client.events({ streams: [stream] })));
      expect(error).toBeInstanceOf(NotAllowedError);
      expect((error as NotAllowedError).has).toContain("read: summary, its own stream");
    }
    expect((await failure(collect(client.events({ streams: ["nonsense"] })))).code).toBe("invalid_argument");
  });

  test("an agent granted detail reads every device's usage", async () => {
    const device = await newDevice();
    await device.publish(device.streamId("detail"), "core/usage", { seconds: 30, app: "org.example.video" });
    const agent = await join(device, "agent", { read: ["summary", "detail", "rules"] });
    const usage = await collect(agent.events({ streams: ["detail"], types: ["core/usage"] }));
    expect(usage.map((event) => event.data.app)).toEqual(["org.example.video"]);
    expect(agent.access().streams.find((stream) => stream.class === "detail")).toMatchObject({
      device: device.client,
      read: true,
      append: false,
    });
    expect(agent.streamId("detail", device.client)).toBe(device.streamId("detail"));
  });

  test("events that don't verify are skipped and reported, never passed on", async () => {
    const device = await newDevice();
    const summary = device.streamId("summary");
    const client = await join(device, "app");
    // A core event whose data is not what its type says.
    await device.publish(summary, "core/total", { day: "2026-12-06", seconds: "a lot" });
    await device.publish(summary, "core/total", { day: "2026-12-06", category: "video", seconds: 5 });
    const skipped: SkippedEvent[] = [];
    const events = await collect(client.events({ onSkip: (skip) => skipped.push(skip) }));
    expect(events.map((event) => event.data)).toEqual([{ day: "2026-12-06", category: "video", seconds: 5 }]);
    expect(skipped).toHaveLength(1);
    expect(skipped[0]).toMatchObject({ reason: "malformed", stream: summary, sender: device.client });
  });
});

describe("writing", () => {
  test("an app publishes its own events, and a device reads them", async () => {
    const device = await newDevice();
    const client = await join(device, "app");
    const own = client.access().ownStream!;
    const published = await client.publish("app.workout/finished", { minutes: 42, kind: "run" });
    expect(published).toMatchObject({ stream: own });
    await client.publish("app.workout/status", { streak: 3 }, { slot: "status" });
    await client.publish("app.workout/status", { streak: 4 }, { slot: "status", time: 1_800_000_000_000 });

    // What the app reads back from its own stream.
    const mine = await collect(client.events({ streams: ["own"] }));
    expect(mine.map((event) => [event.type, event.data])).toEqual([
      ["app.workout/finished", { minutes: 42, kind: "run" }],
      ["app.workout/status", { streak: 4 }],
    ]);
    expect(mine[1]!.time).toBe(1_800_000_000_000);
    // The keyed hash of "status", which is all the relay sees.
    expect(mine[1]!.slot).toMatch(/^[A-Za-z0-9_-]{22}$/);
    expect(mine[1]!.slot).not.toBe("status");
    expect(mine[0]!.slot).toBeUndefined();
    expect(mine[0]).toMatchObject({ id: published.id, seq: published.seq, streamClass: "ext", senderKind: "app" });

    // What a device sees: the same events, signed by the app, in its stream.
    const seen = (await device.events()).filter((event) => event.stream === own);
    expect(seen.map((event) => [event.sender, event.body.type, event.body.data])).toEqual([
      [client.clientId, "app.workout/finished", { minutes: 42, kind: "run" }],
      [client.clientId, "app.workout/status", { streak: 4 }],
    ]);

    // Only app events, and only where the grant allows.
    expect((await failure(client.publish("core/total", { day: "2026-12-06", seconds: 1 }))).code).toBe("invalid_argument");
    expect((await failure(client.publish("App.Workout/Finished"))).code).toBe("invalid_argument");
    const elsewhere = await failure(client.publish("app.workout/finished", null, { stream: device.streamId("summary") }));
    expect(elsewhere).toBeInstanceOf(NotAllowedError);
    expect((elsewhere as NotAllowedError).needs).toContain("append on summary stream");
    expect(elsewhere.message).toContain("append: its own stream");
  });

  test("an agent files a proposal, which changes nothing by itself", async () => {
    const device = await newDevice();
    const agent = await join(device, "agent");
    const published = await agent.propose({ add: { kind: "block", ...block(24 * HOUR) }, reason: "Video was over two hours on four days this week." });
    const proposals = await collect(agent.events({ streams: ["own"], types: ["core/proposal"] }));
    expect(proposals).toHaveLength(1);
    expect(proposals[0]!.id).toBe(published.id);
    expect(proposals[0]!.data.reason).toMatch(/Video/);
    expect(proposals[0]!.data.add).toMatchObject({ kind: "block", owner: device.person, subject: device.person, retire: { delay_ms: 24 * HOUR } });
    expect(proposals[0]!.data.add!.id).toMatch(/^r_/);
    const retire = newRuleId();
    await agent.propose({ retire, reason: "It never triggers." });
    expect((await device.events()).filter((event) => event.body.type === "core/proposal")).toHaveLength(2);
    expect((await failure(agent.propose({ reason: "nothing" }))).code).toBe("invalid_argument");
    // A mapping can be proposed too, and must name something a mapping can.
    const game = { op: "add" as const, member: { app: "org.example.game" }, label: { category: "games" } };
    const mapped = await agent.propose({ mapping: game, reason: "This new app is a game." });
    const filed = (await collect(agent.events({ streams: ["own"], types: ["core/proposal"] }))).find((e) => e.id === mapped.id);
    expect(filed?.data).toEqual({ mapping: game, reason: "This new app is a game." });
    const nothing = { op: "add" as const, member: { category: "video" }, label: { category: "games" } };
    expect((await failure(agent.propose({ mapping: nothing }))).code).toBe("invalid_argument");
    expect((await failure(agent.propose({ mapping: { ...game, label: { category: " " } } }))).code).toBe("invalid_argument");
    // A proposal is checked like the rule it would become.
    expect((await failure(agent.propose({ add: { kind: "block", target: { any: [] } } }))).code).toBe("invalid_argument");
  });

  test("a client without rule capabilities is told so", async () => {
    const device = await newDevice();
    const agent = await join(device, "agent");
    const error = await failure(agent.addBlock(block(HOUR)));
    expect(error).toBeInstanceOf(NotAllowedError);
    expect(error.code).toBe("not_allowed");
    expect((error as NotAllowedError).needs).toBe("the rule capability add_block");
    expect((error as NotAllowedError).has).toContain("rules: no rule changes (it can file proposals)");
    expect((await device.events()).filter((event) => event.body.type === "core/rule")).toEqual([]);
  });

  test("an agent with a capped add_block adds a block within its cap, and no other", async () => {
    const device = await newDevice();
    const agent = await join(device, "agent", {
      read: ["summary", "rules"],
      append: ["rules"],
      rules: { add_block: { max_retire_ms: 24 * HOUR } },
    });
    expect(agent.access().rules).toEqual({ addBlock: { maxRetireMs: 24 * HOUR }, addAllow: false, retire: false });
    expect(agent.access().describe()).toContain("add blocks that can be retired within 1 day");

    const { rule, event } = await agent.addBlock(block(12 * HOUR));
    expect(rule).toMatchObject({ kind: "block", owner: device.person, subject: device.person, retire: { delay_ms: 12 * HOUR } });
    expect(event.stream).toBe(device.streamId("rules"));
    const rules = (await device.events()).filter((e) => e.body.type === "core/rule");
    expect(rules.map((e) => [e.sender, e.body.data])).toEqual([[agent.clientId, rule]]);
    const read = await collect(agent.events({ streams: ["rules"], types: ["core/rule"] }));
    expect(read.map((e) => e.data)).toEqual([rule]);

    // Over the cap in each way a block can be.
    const cases: [Parameters<KilljoyClient["addBlock"]>[0], RegExp][] = [
      [block(25 * HOUR), /retirement delay of 25 hours/],
      [{ ...block(HOUR), retire: { delay_ms: HOUR, not_before: Date.now() + 7 * 24 * HOUR } }, /fixed time/],
      [{ ...block(HOUR), retire: { delay_ms: HOUR, approver: device.person } }, /approval/],
      [{ ...block(HOUR), owner: "p_aaaaaaaaaaaaaaaaaaaaaaaaaa" }, /owned by/],
    ];
    for (const [over, needs] of cases) {
      const error = await failure(agent.addBlock(over));
      expect(error).toBeInstanceOf(NotAllowedError);
      expect((error as NotAllowedError).needs).toMatch(needs);
    }
    expect((await failure(agent.addBlock({ ...block(HOUR), action: [] }))).code).toBe("invalid_argument");
    // Nothing but the one allowed rule reached the rules stream.
    expect((await device.events()).filter((e) => e.body.type === "core/rule")).toHaveLength(1);
  });

  test("add_block without append on the rules stream is reported as that", async () => {
    const device = await newDevice();
    const agent = await join(device, "agent", { rules: { add_block: { max_retire_ms: null } } });
    const error = await failure(agent.addBlock(block(HOUR)));
    expect((error as NotAllowedError).needs).toContain("append on rules stream");
  });

  test("adding an allow and starting a retirement need their own rights", async () => {
    const device = await newDevice();
    const blocker = await join(device, "agent", {
      read: ["rules"],
      append: ["rules"],
      rules: { add_block: { max_retire_ms: null } },
    });
    const { rule } = await blocker.addBlock(block(HOUR));
    const { action: _, ...rest } = block(HOUR);
    const allow = { ...rest, name: "Video at lunch" };
    // add_block alone gives neither.
    let error = await failure(blocker.addAllow(allow));
    expect(error).toBeInstanceOf(NotAllowedError);
    expect((error as NotAllowedError).needs).toBe("the rule capability add_allow");
    error = await failure(blocker.retire(rule.id));
    expect((error as NotAllowedError).needs).toBe("the rule capability retire");

    const helper = await join(device, "agent", {
      read: ["rules"],
      append: ["rules"],
      rules: { add_allow: true, retire: true },
    });
    expect(helper.access().rules).toEqual({ addBlock: null, addAllow: true, retire: true });
    const added = await helper.addAllow(allow);
    expect(added.rule).toMatchObject({ kind: "allow", owner: device.person, name: "Video at lunch" });
    expect(added.event.stream).toBe(device.streamId("rules"));
    const retired = await helper.retire(rule.id);
    expect(retired.stream).toBe(device.streamId("rules"));
    expect((await failure(helper.retire("not a rule"))).code).toBe("invalid_argument");
    expect((await failure(helper.addAllow({ ...allow, owner: "p_aaaaaaaaaaaaaaaaaaaaaaaaaa" }))).code).toBe("not_allowed");
    // A device reads both as the helper's.
    const read = (await device.events()).filter((e) => e.sender === helper.clientId);
    expect(read.map((e) => [e.body.type, e.body.data])).toEqual([
      ["core/rule", added.rule],
      ["core/retire", { rule: rule.id }],
    ]);

    // The rights without append on the rules stream are reported as that.
    const unwired = await join(device, "agent", { rules: { add_allow: true, retire: true } });
    expect(((await failure(unwired.addAllow(allow))) as NotAllowedError).needs).toContain("append on rules stream");
    expect(((await failure(unwired.retire(rule.id))) as NotAllowedError).needs).toContain("append on rules stream");
  });
});

describe("cancelling and mapping", () => {
  test("cancelling a retirement needs retire; adding to a category needs add_block, taking out add_allow", async () => {
    const device = await newDevice();
    const helper = await join(device, "app", {
      read: ["rules"],
      append: ["rules"],
      rules: { add_allow: true, retire: true },
    });
    const { rule } = await (await join(device, "agent", { read: ["rules"], append: ["rules"], rules: { add_block: { max_retire_ms: null } } })).addBlock(block(HOUR));
    const retired = await helper.retire(rule.id);
    const cancelled = await helper.cancelRetirement(retired.id);
    expect(cancelled.stream).toBe(device.streamId("rules"));
    expect((await failure(helper.cancelRetirement("not an id"))).code).toBe("invalid_argument");

    const mapping = { op: "add" as const, member: { domain: "example.com" }, label: { category: "video" } };
    const refused = await failure(helper.changeMapping(mapping));
    expect(refused).toBeInstanceOf(NotAllowedError);
    expect((refused as NotAllowedError).needs).toContain("add_block");
    // Taking out needs add_allow, which the helper has.
    await helper.changeMapping({ ...mapping, op: "remove" });

    // A capped add_block is enough to add.
    const mapper = await join(device, "app", {
      read: ["rules"],
      append: ["rules"],
      rules: { add_block: { max_retire_ms: HOUR } },
    });
    await mapper.changeMapping(mapping);
    const out = await failure(mapper.changeMapping({ ...mapping, op: "remove" }));
    expect((out as NotAllowedError).needs).toContain("add_allow");
    expect((await failure(mapper.changeMapping({ ...mapping, op: "move" } as never))).code).toBe("invalid_argument");
    // Without retire, no cancelling.
    expect(((await failure(mapper.cancelRetirement(retired.id))) as NotAllowedError).needs).toBe("the rule capability retire");

    const read = (await device.events()).filter((e) => e.sender === helper.clientId || e.sender === mapper.clientId);
    expect(read.map((e) => [e.body.type, e.body.data])).toEqual([
      ["core/retire", { rule: rule.id }],
      ["core/cancel", { retire: retired.id }],
      ["core/mapping", { ...mapping, op: "remove" }],
      ["core/mapping", mapping],
    ]);

    // What the web app needs to set up its own view of the account.
    const records = mapper.accountRecords();
    expect(records).toMatchObject({ relay: RELAY, account: device.account, person: device.person, ownStream: mapper.access().ownStream });
    expect(records.roots.length).toBeGreaterThan(0);
    expect(records.grants.grants.length).toBeGreaterThanOrEqual(4);
    // The cut-off it saved, which the web app pins in its own core: the
    // account's first version 2 grant, the device's.
    expect(records.firstV2).toBe(Math.min(...records.grants.grants.map((g) => g.registered_at)));
    expect(Math.abs(mapper.relayNow() - Date.now())).toBeLessThan(60_000);
  });
});

describe("following", () => {
  test("subscribe delivers the backlog, then live events, across a key rotation", async () => {
    const device = await newDevice();
    const summary = device.streamId("summary");
    await device.publish(summary, "core/total", { day: "2026-12-06", category: "video", seconds: 60 }, { slot: "a" });
    const client = await join(device, "app");
    const seen: KilljoyEvent[] = [];
    const skipped: SkippedEvent[] = [];
    const subscription = client.subscribe({
      streams: ["summary"],
      onEvent: (event) => void seen.push(event),
      onSkip: (skip) => skipped.push(skip),
    });
    await until(() => seen.length === 1, "the backlog");
    await device.publish(summary, "core/total", { day: "2026-12-06", category: "video", seconds: 120 }, { slot: "a" });
    await until(() => seen.length === 2, "a live event");
    // The client's own events are not in the streams it asked for.
    await client.publish("app.test/noise");

    // The device rotates the summary key. The next event uses an epoch the
    // client has never seen; it fetches the new key and carries on.
    expect(await device.rotate(summary)).toBe(2);
    await device.publish(summary, "core/total", { day: "2026-12-06", category: "video", seconds: 180 }, { slot: "a" });
    await until(() => seen.length === 3, "the event after the rotation");
    expect(seen.map((event) => (isEvent(event, "core/total") ? event.data.seconds : null))).toEqual([60, 120, 180]);
    expect(skipped).toEqual([]);
    expect(subscription.after).toBe(seen[2]!.seq + 0);
    expect(client.access().streams.find((stream) => stream.class === "summary")).toMatchObject({ epoch: 2, readableEpochs: [1, 2] });

    subscription.close();
    expect(await subscription.ended).toBeUndefined();
  });

  test("live() is the same as an iterator, and leaving the loop closes it", async () => {
    const device = await newDevice();
    const client = await join(device, "agent");
    const seen: string[] = [];
    const loop = (async () => {
      for await (const event of client.live({ streams: ["own"] })) {
        seen.push(event.type);
        if (seen.length === 2) break;
      }
    })();
    await client.publish("app.agent/one");
    await client.publish("app.agent/two");
    await loop;
    expect(seen).toEqual(["app.agent/one", "app.agent/two"]);
  });

  test("an epoch announced by a device revoked since stays readable, but is not encrypted to", async () => {
    const device = await newDevice();
    const client = await join(device, "agent", { read: ["summary"] });
    const summary = device.streamId("summary");

    // A second device joins, announces a new epoch of the summary stream
    // (5, clear of the epochs the test device will use), wraps it to the
    // agent and writes to it.
    const phone = Identity.generate();
    const grant = signGrant(device.identity, {
      v: 2,
      account: device.account,
      client: phone.client,
      sign_key: phone.signKeyB64,
      enc_key: phone.encKeyB64,
      kind: "device",
      person: device.person,
      person_key: device.personKey,
      streams: { "*": ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
      issue: true,
      issued_at: device.relay.now(),
      expires_at: null,
      issuer: device.client,
    });
    await device.relay.registerGrant(device.account, grant);
    const relay = new RelayClient({ baseUrl: RELAY, identity: phone });
    const key = EncKeyPair.generate();
    const record = signPayload(phone, STREAM_KEY, {
      v: 1,
      account: device.account,
      stream: summary,
      epoch: 5,
      enc_key: key.publicKeyB64,
      issued_at: relay.now(),
      issuer: phone.client,
    });
    await relay.putStreamKey(device.account, summary, 5, record);
    await relay.putWrappedKey(device.account, summary, 5, client.clientId, wrapStreamKey(key, summary, 5, client.clientId, client.identity.encKey));
    const now = relay.now();
    const envelope = sealEvent({
      sender: phone,
      stream: summary,
      epoch: 5,
      streamKey: key.publicKey,
      id: newEventId(now),
      slotKey: "total",
      body: { type: "core/total", time: now, data: { day: "2026-12-06", category: "video", seconds: 300 } },
    });
    expect((await relay.appendEvents(device.account, [envelope])).accepted).toHaveLength(1);

    // The phone is revoked, and the test device rotates the summary key to
    // epoch 2. What the phone sent before stands, so the agent still reads
    // it, but encrypts only to the test device's epoch.
    await device.revoke(phone.client);
    const access = await client.refresh();
    expect(access.streams.find((s) => s.stream === summary)).toMatchObject({ epoch: 2, readableEpochs: [1, 2, 5] });
    expect(access.problems).toEqual([]);
    const read = await collect(client.events({ streams: ["summary"] }));
    expect(read.map((event) => [event.sender, event.data])).toContainEqual([
      phone.client,
      { day: "2026-12-06", category: "video", seconds: 300 },
    ]);
  });

  test("publishing after a rotation uses the new key", async () => {
    const device = await newDevice();
    const fresh = await KilljoyClient.open({ storage: new MemoryStorage(), freshnessMs: 0 });
    const { code } = await fresh.startPairing({ relay: RELAY, name: "always fresh" });
    await device.admit(code);
    await fresh.waitForAdmission({ pollMs: 20 });
    await device.rotate(fresh.access().ownStream!);
    await fresh.publish("app.test/after-rotation");
    const own = await collect(fresh.events({ streams: ["own"] }));
    expect(own).toHaveLength(1);
    expect(fresh.access().streams.find((stream) => stream.own)!.epoch).toBe(2);
  });

  test("revocation ends the subscription and everything after it", async () => {
    const device = await newDevice();
    const storage = new MemoryStorage();
    const client = await join(device, "app", {}, storage);
    await client.publish("app.test/before");
    let ended: KilljoyError | undefined;
    const subscription = client.subscribe({ onEvent: () => {}, onEnd: (error) => (ended = error) });
    await device.revoke(client.clientId);
    expect((await subscription.ended)?.code).toBe("revoked");
    expect(ended?.code).toBe("revoked");
    expect((await failure(client.refresh())).code).toBe("revoked");
    expect((await failure(client.publish("app.test/after"))).code).toBe("revoked");
    expect((await failure(collect(client.events()))).code).toBe("revoked");
    expect((await failure(KilljoyClient.open({ storage }))).code).toBe("revoked");
    // The device rotated what the client could read.
    expect((await device.events()).map((event) => event.body.type)).toContain("app.test/before");
  });

  test("an expired grant is treated like a revoked one", async () => {
    const device = await newDevice();
    const expiresAt = Date.now() + 15_000;
    const client = await join(device, "app", { expiresAt });
    expect(client.access().expiresAt).toBe(expiresAt);
    await client.publish("app.test/in-time");
    const error = await until(
      () => client.refresh().then(() => undefined, (e: unknown) => e as KilljoyError),
      "the grant to expire",
      40_000,
    );
    expect(error.code).toBe("revoked");
    expect(Date.now()).toBeGreaterThanOrEqual(expiresAt - 1_000);
  });
});
