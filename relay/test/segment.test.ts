import { evictDurableObject, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { expect, it } from "vitest";
import { verifyEvent } from "../src/protocol";
import { sha256, utf8 } from "../src/encoding";
import { b64, randomBytes, signEvent, signPrune } from "./client";
import type { Account } from "../src/account";
import { compact, restore } from "../scripts/lab/segment";
import { cases, replay, type Scenario } from "../scripts/lab/workloads";
import { newAccount, newStream } from "./helpers";

it.runIf(import.meta.env.VITE_SEGMENTS === "1").each(Object.keys(cases) as Scenario[])(
  "measures rolling SQL tail and immutable checkpoint for %s",
  async name => {
    const t = await newAccount();
    const { batches, keys } = await replay(name);
    const all = batches.flat();
    const frames = batches.map(batch => JSON.stringify(batch) + "\n");
    await runInDurableObject(env.ACCOUNT.getByName(t.account), (_, ctx) => {
      const sql = ctx.storage.sql;
      sql.exec("CREATE TABLE lab (id INTEGER PRIMARY KEY, data TEXT)");
      sql.exec("INSERT INTO lab VALUES (0, '')");
      let written = 0, rewritten = 0, tail = 0;
      for (const frame of frames) {
        written += sql.exec("UPDATE lab SET data = data || ? WHERE id = 0", frame).rowsWritten;
        tail += frame.length;
        rewritten += tail;
      }
      expect(written).toBe(batches.length);
      const load = (id: number) => sql.exec<{ data: string }>("SELECT data FROM lab WHERE id = ?", id).one().data;
      const recovered = load(0).trim().split("\n").flatMap(line => JSON.parse(line));
      expect(recovered).toEqual(all);
      const sealed = JSON.stringify(compact(recovered));
      expect(() => ctx.storage.transactionSync(() => {
        sql.exec("INSERT INTO lab VALUES (1, ?)", sealed);
        sql.exec("UPDATE lab SET data = '' WHERE id = 0");
        throw new Error("interrupted");
      })).toThrow("interrupted");
      expect(load(0).length).toBe(tail);
      ctx.storage.transactionSync(() => {
        written += sql.exec("INSERT INTO lab VALUES (1, ?)", sealed).rowsWritten;
        written += sql.exec("UPDATE lab SET data = '' WHERE id = 0").rowsWritten;
      });
      const restored = restore(JSON.parse(load(1)));
      expect(restored.head).toBe(all.length);
      for (const { id, stream, sender, seq, received } of all) {
        expect(restored.receipts.get(id)).toEqual({ id, stream, sender, seq, received });
      }
      expect(restored.live).toEqual(all.filter(e => !e.slot || !all.some(later =>
        later.seq > e.seq && later.slot === e.slot && later.sender === e.sender && later.stream === e.stream)));
      console.log({ name, written, tail, rewritten, sealed: sealed.length, live: restored.live.length });
    });
    for (const e of restore(compact(all)).live) {
      expect(await verifyEvent(e, keys.get(e.sender)!)).toBe(true);
    }
  }, 30000,
);

// Exercise the cold lookup separately from the append lower bound. Only
// candidate segments are decoded. No decision is made from a short hash.
it("recovers old receipts after eviction, disambiguates collisions and preserves holes", async () => {
  const t = await newAccount();
  const state = await newStream(t);
  const detail = await newStream(t);
  const slot = b64(randomBytes(16));
  const events = await Promise.all([state, detail, state].map(stream =>
    signEvent(t.root, { stream, slot: stream === state ? slot : undefined })));
  const reply = await t.client.append(t.account, events);
  const stamped = events.map((e, i) => ({ ...e, ...reply.body.accepted[i] }));
  const segment = compact(stamped);
  const stub = env.ACCOUNT.getByName(t.account);
  const hash = async (id: string) => new DataView((await sha256(utf8.encode(id))).buffer).getUint32(0);
  const hashes = await Promise.all(events.map(e => hash(e.id)));
  await runInDurableObject(stub, (_, ctx) => {
    const sql = ctx.storage.sql;
    sql.exec("CREATE TABLE archive (n INTEGER PRIMARY KEY, ids BLOB, data TEXT)");
    // Pad to 90 days of 468 fingerprints. Day one is a forced false hit.
    for (let n = 1; n <= 90; n++) {
      const ids = crypto.getRandomValues(new Uint32Array(468));
      if (n === 1 || n === 90) ids.set(hashes);
      const data = n === 90 ? segment : { ...segment, entries: [] };
      sql.exec("INSERT INTO archive VALUES (?, ?, ?)", n, ids.buffer, JSON.stringify(data));
    }
  });
  await evictDurableObject(stub);
  const retry = await t.client.append(t.account, [events[0]!]);
  expect(retry.body.accepted[0]).toEqual(reply.body.accepted[0]);
  await runInDurableObject(stub, (account: Account, ctx) => {
    const sql = ctx.storage.sql;
    const cursor = sql.exec<{ n: number; ids: ArrayBuffer }>("SELECT n, ids FROM archive ORDER BY n");
    const index = cursor.toArray();
    expect(cursor.rowsRead).toBe(90);
    expect(index.reduce((sum, row) => sum + row.ids.byteLength, 0)).toBe(168480);
    const load = (n: number) => JSON.parse(sql.exec<{ data: string }>(
      "SELECT data FROM archive WHERE n = ?", n).one().data) as typeof segment;
    const lookup = () => {
      for (const row of index) {
        if (!new Uint32Array(row.ids).includes(hashes[0]!)) continue;
        const r = restore(load(row.n)).receipts.get(events[0]!.id);
        if (r) return r;
      }
      return undefined;
    };
    expect(lookup()).toMatchObject(retry.body.accepted[0]);
    account.limitsOverride = { pruneMinAgeMs: 0 };
  });
  const pruned = await t.client.prune(t.account, await signPrune(t.root, t.account, detail, 3));
  expect(pruned.body).toMatchObject({ events: 1, tombstones: 1 });
  // Apply the two known removals only after the real relay authorizes them.
  segment.entries[0] = segment.entries[1] = null;
  const remaining = restore(segment);
  expect(remaining.head).toBe(3);
  expect(remaining.receipts.size).toBe(1);
  expect(remaining.live).toEqual((await t.client.read(t.account)).body.events);
});
