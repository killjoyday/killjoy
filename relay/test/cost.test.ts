// Count actual workerd cursors on the signed HTTP and WebSocket paths. Retain
// cursors until the request finishes so SELECTs have consumed their results.
import { runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { expect, it } from "vitest";
import type { Account } from "../src/account";
import { b64, randomBytes, signEvent, signPrune } from "./client";
import { BASE, fetchRelay, newAccount, newStream } from "./helpers";

it("profiles a device on the local relay", async () => {
  const t = await newAccount();
  const detail = await newStream(t);
  const state = await newStream(t);
  const summary = await newStream(t);
  const stub = env.ACCOUNT.getByName(t.account);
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
    account.limitsOverride = { pruneMinAgeMs: 0 };
  });
  function report(label: string) {
    const reads = cursors.reduce((n, c) => n + c.rowsRead, 0);
    const writes = cursors.reduce((n, c) => n + c.rowsWritten, 0);
    console.log(label, { reads, writes });
    cursors.length = 0;
    return writes;
  }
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
  await send("seed", [heartbeat(), ...totals(), contribution()]);
  await send("idle", [heartbeat()]);
  await send("steady", [heartbeat(), ...totals()]);
  await send("shared", [contribution()]);
  const first = event(detail);
  await send("detail", [first]);
  await send("retry", [first]);
  await send("switch", [event(detail), event(detail)]);
  await send("catch-up", Array.from({ length: 256 }, () => event(detail)));
  const read = await t.client.read(t.account);
  expect(read.status).toBe(200);
  report("read");
  const prune = await t.client.prune(t.account, await signPrune(t.root, t.account, detail, 269));
  expect(prune.body.events).toBe(259);
  report("prune");
  ws.close();
}, 30000);
