// The examples, run against a local relay with a test device admitting them.

import { describe, expect, test } from "vitest";
import { dayOf, formatDuration, usageByCategory } from "../../examples/today.ts";
import { type AgentAction, watch } from "../../examples/usage-agent.ts";
import { WORKOUT_FINISHED, earnItRule, logWorkout } from "../../examples/workout-logger.ts";
import { KilljoyClient, MemoryStorage, Rule, newRuleId, validateRule } from "../../src/index.ts";
import { type AdmitOptions, TestDevice } from "../../src/testing.ts";
import { RELAY, SIGNUP_TOKEN, until } from "../support/env.ts";

const DAY = "2026-12-06";

async function setup(kind: "app" | "agent", admit: AdmitOptions = {}) {
  const device = await TestDevice.createAccount({ relay: RELAY, signupToken: SIGNUP_TOKEN, name: "phone" });
  const client = await KilljoyClient.open({ storage: new MemoryStorage() });
  const { code } = await client.startPairing({ relay: RELAY, name: "example", kind });
  await device.admit(code, admit);
  await client.waitForAdmission({ pollMs: 20 });
  const total = (category: string | undefined, seconds: number, extra: object = {}) =>
    device.publish(device.streamId("summary"), "core/total", { day: DAY, ...(category ? { category } : {}), seconds, ...extra }, {
      slot: `total/${DAY}/${category ?? JSON.stringify(extra)}`,
    });
  return { device, client, total };
}

describe("examples", () => {
  test("workout-logger: the event arrives, and the earn-it rule that counts it is a valid rule", async () => {
    const { device, client } = await setup("app");
    const published = await logWorkout(client, { minutes: 35, kind: "run" });
    const seen = (await device.events()).find((event) => event.id === published.id);
    expect(seen).toMatchObject({ sender: client.clientId, body: { type: WORKOUT_FINISHED, data: { minutes: 35, kind: "run" } } });

    const rule = Rule.parse(earnItRule(device.person, newRuleId(), client.clientId));
    validateRule(rule);
    expect(rule.unless?.when).toEqual({
      aggregate: {
        source: { events: { type: WORKOUT_FINISHED, from: client.clientId, field: "minutes" } },
        window: "day",
        scope: "shared",
        cmp: "at_least",
        value: 30,
      },
    });
    // A device owner can publish it as it is.
    await device.publish(device.streamId("rules"), "core/rule", rule);
  });

  test("today: sums the day's totals by category", async () => {
    const { client, total } = await setup("app");
    await total("video", 3000);
    await total("video", 5400);
    await total("social", 600);
    await total(undefined, 99, { service: "example" });
    await client.publish("app.example/noise", { day: DAY, category: "video", seconds: 1 });
    const totals = await usageByCategory(client, DAY);
    expect([...totals]).toEqual([
      ["video", 5400],
      ["social", 600],
    ]);
    expect(await usageByCategory(client, "2026-12-05")).toEqual(new Map());
    expect(formatDuration(5400)).toBe("1h 30m");
    expect(formatDuration(600)).toBe("10m");
    expect(dayOf(new Date(2026, 11, 7, 3, 59).getTime())).toBe("2026-12-06");
    expect(dayOf(new Date(2026, 11, 7, 4, 0).getTime())).toBe("2026-12-07");
  });

  test("usage-agent: files one proposal when a category passes the limit", async () => {
    const { device, client, total } = await setup("agent");
    await total("video", 1000);
    const actions: AgentAction[] = [];
    const stop = new AbortController();
    const watching = watch(client, { limitSeconds: 3600, signal: stop.signal, onAction: (action) => actions.push(action) });
    await total("video", 4000);
    await until(() => actions.length === 1, "the agent to act");
    await total("video", 4500);
    await total("social", 100);
    await new Promise((resolve) => setTimeout(resolve, 300));
    stop.abort();
    await watching;
    expect(actions).toEqual([{ category: "video", day: DAY, seconds: 4000, did: "proposed", event: actions[0]!.event }]);
    const proposals = (await device.events()).filter((event) => event.body.type === "core/proposal");
    expect(proposals).toHaveLength(1);
    expect(proposals[0]!.body.data).toMatchObject({
      reason: expect.stringContaining("video reached 67 minutes"),
      add: { kind: "block", name: "Daily limit: video", retire: { delay_ms: 24 * 3_600_000 } },
    });
  });

  test("usage-agent: adds the block itself when its grant allows, within its cap", async () => {
    const { device, client, total } = await setup("agent", {
      read: ["summary"],
      append: ["rules"],
      rules: { add_block: { max_retire_ms: 3_600_000 } },
    });
    const actions: AgentAction[] = [];
    const stop = new AbortController();
    const watching = watch(client, { limitSeconds: 3600, signal: stop.signal, onAction: (action) => actions.push(action) });
    await total("video", 4000);
    await until(() => actions.length === 1, "the agent to act");
    stop.abort();
    await watching;
    expect(actions[0]).toMatchObject({ did: "added", category: "video" });
    const rules = (await device.events()).filter((event) => event.body.type === "core/rule");
    expect(rules).toHaveLength(1);
    expect(rules[0]).toMatchObject({ id: actions[0]!.event, sender: client.clientId });
    expect(rules[0]!.body.data).toMatchObject({ owner: device.person, retire: { delay_ms: 3_600_000 } });
  });
});
