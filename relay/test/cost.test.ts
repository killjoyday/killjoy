// Count actual workerd cursors on the signed HTTP and WebSocket paths. Retain
// cursors until the request finishes so SELECTs have consumed their results.
import { runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { expect, it } from "vitest";
import type { Account } from "../src/account";
import { b64, randomBytes, signEvent, signPrune } from "./client";
import { BASE, fetchRelay, newAccount, newStream } from "./helpers";

async function measure(stub: ReturnType<typeof env.ACCOUNT.getByName>) {
  const cursors: { rowsRead: number; rowsWritten: number }[] = [];
  await runInDurableObject(stub, (account: Account, ctx) => {
    const sql = ctx.storage.sql;
    account["sql"] = new Proxy(sql, {
      get(target, key) {
        if (key !== "exec") return Reflect.get(target, key, target);
        return (query: string, ...args: SqlStorageValue[]) => {
          const cursor = target.exec(query, ...args);
          cursors.push(cursor);
          return cursor;
        };
      },
    });
  });
  return function report(label: string) {
    const reads = cursors.reduce((n, c) => n + c.rowsRead, 0);
    const writes = cursors.reduce((n, c) => n + c.rowsWritten, 0);
    console.log(label, { reads, writes });
    cursors.length = 0;
    return writes;
  };
}

it.each(["new", "existing"])("profiles a device with the %s schema", async layout => {
  const t = await newAccount();
  const detail = await newStream(t);
  const state = await newStream(t);
  const summary = await newStream(t);
  const stub = env.ACCOUNT.getByName(t.account);
  if (layout === "existing") {
    await runInDurableObject(stub, (_, ctx) => {
      ctx.storage.sql.exec("DROP TABLE replaced");
      ctx.storage.sql.exec(`CREATE TABLE replaced (
        id TEXT PRIMARY KEY, stream TEXT NOT NULL, sender TEXT NOT NULL,
        seq INTEGER NOT NULL, received INTEGER NOT NULL
      )`);
    });
  }
  const report = await measure(stub);
  await runInDurableObject(stub, (account: Account) => {
    account.limitsOverride = { pruneMinAgeMs: 0 };
  });
  const ws = (await fetchRelay(new Request(BASE + await t.client.subscribePath(t.account, 0),
    { headers: { upgrade: "websocket" } }))).webSocket!;
  const next = () => new Promise<string>(resolve => ws.addEventListener("message",
    e => resolve(JSON.parse(e.data as string).t), { once: true }));
  const hello = next();
  ws.accept();
  expect(await hello).toBe("hello");
  report("subscribe");
  const pong = next();
  ws.send('{"t":"ping"}');
  expect(await pong).toBe("pong");
  expect(report("ping")).toBe(0);

  const slots = Array.from({ length: 4 }, () => b64(randomBytes(16)));
  const event = (stream: string, slot?: string) =>
    signEvent(t.root, { stream, slot, body: randomBytes(256) });
  const heartbeat = () => event(state, slots[0]);
  const totals = () => [event(summary, slots[1]), event(summary, slots[2])];
  const contribution = () => event(state, slots[3]);
  async function send(label: string, batch: ReturnType<typeof event>[]) {
    const events = await Promise.all(batch);
    const reply = await t.client.append(t.account, events);
    expect(reply.body.accepted).toHaveLength(events.length);
    return report(label);
  }
  const original = heartbeat();
  await send("seed", [original, ...totals(), contribution()]);
  const replacement = layout === "existing" ? 6 : 5;
  expect(await send("idle", [heartbeat()])).toBe(replacement + 2);
  expect(await send("steady", [heartbeat(), ...totals()])).toBe(3 * replacement + 2);
  await send("shared", [contribution()]);
  const retry = await t.client.append(t.account, [await original]);
  expect(retry.body.accepted[0].seq).toBe(1);
  expect(report("replaced retry")).toBe(0);
  const first = event(detail);
  await send("detail", [first]);
  expect(await send("retry", [first])).toBe(0);
  await send("switch", [event(detail), event(detail)]);
  await send("catch-up", Array.from({ length: 256 }, () => event(detail)));
  const read = await t.client.read(t.account, { limit: 1000 });
  expect(read.body.events).toHaveLength(263);
  expect(read.body.events.slice(0, 4).map((e: { seq: number }) => e.seq)).toEqual([6, 7, 8, 9]);
  report("read");
  const prune = await t.client.prune(t.account, await signPrune(t.root, t.account, detail, read.body.next + 1));
  expect(prune.body).toMatchObject({ events: 259, tombstones: 5 });
  report("prune");
  ws.close();
}, 30000);

// Run separately from the small regression case. A day's traffic is compressed
// in time using the test environment’s rate ceiling.
it.runIf(import.meta.env.VITE_COST_DAY === "1").each(["online", "offline"])(
  "replays an eight-hour day with 240 extra switches %s and its eventual prune",
  async mode => {
    const t = await newAccount();
    const detail = await newStream(t);
    const state = await newStream(t);
    const summary = await newStream(t);
    const stub = env.ACCOUNT.getByName(t.account);
    const size = () => runInDurableObject(stub, (_, ctx) => ctx.storage.sql.databaseSize);
    const report = await measure(stub);
    const start = await size();
    const slots = Array.from({ length: 4 }, () => b64(randomBytes(16)));
    let requests = 0;
    let head = 0;
    const event = (stream: string, slot?: string) =>
      signEvent(t.root, { stream, slot, body: randomBytes(256) });
    async function append(batch: ReturnType<typeof event>[]) {
      const reply = await t.client.append(t.account, await Promise.all(batch));
      expect(reply.body.accepted).toHaveLength(batch.length);
      requests++;
      head += batch.length;
    }
    for (let minute = 0; minute < 480; minute++) {
      if (minute % 5 === 0) {
        await append([event(state, slots[0]), event(summary, slots[1]), event(summary, slots[2])]);
      }
      if (minute % 8 === 0) await append([event(detail), event(detail)]);
      if (minute < 60) await append([event(state, slots[3])]);
    }
    report("online");
    const online = await size();
    // Replay the same foreground/open pairs live or in two outbox batches.
    const batches = mode === "offline" ? [256, 224] : Array<number>(240).fill(2);
    for (const count of batches) await append(Array.from({ length: count }, () => event(detail)));
    report(mode + " switches");
    const end = await size();
    const read = await t.client.read(t.account, { limit: 1000 });
    expect(read.body.events).toHaveLength(604);
    expect(read.body.next).toBe(head);
    report("resumed read");
    await runInDurableObject(stub, (account: Account) => {
      account.limitsOverride = { pruneMinAgeMs: 0 };
    });
    const prune = await t.client.prune(t.account, await signPrune(t.root, t.account, detail, head + 1));
    expect(prune.body).toMatchObject({ events: 600, tombstones: 344 });
    report("daily prune");
    console.log({ requests, head, start, online, end, envelopeBytes: prune.body.bytes });
  },
  30000,
);
