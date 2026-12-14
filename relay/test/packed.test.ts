import { evictDurableObject, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { expect, it, vi } from "vitest";
import type { Account } from "../src/account";
import { b64, randomBytes, randomId, signGrant, signStreamKey, signEvent, signPrune, signRevocation, ulid } from "./client";
import { addClient, newAccount, newStream, rootOf, SIGNUP_TOKEN, type TestAccount } from "./helpers";

const stub = (t: TestAccount) => env.ACCOUNT.getByName(t.account);
const convert = (t: TestAccount, packed: boolean) =>
  runInDurableObject(stub(t), (a: Account) => a["convertStore"](packed));

it("migrates receipts and live history, fails atomically, then rolls back including later commits", async () => {
  const t = await newAccount();
  const stream = await newStream(t);
  const slot = b64(randomBytes(16));
  const batch = await Promise.all([slot, slot, undefined].map(slot => signEvent(t.root, { stream, slot })));
  const initial = await t.client.append(t.account, batch);
  const before = await t.client.read(t.account);
  await runInDurableObject(stub(t), (a: Account, ctx) => {
    expect(() => a.changeEventStore(t.account, true)).toThrow("not selected");
    const sql = ctx.storage.sql;
    const original = a["sql"];
    a["sql"] = new Proxy(sql, { get(target, key) {
      if (key !== "exec") return Reflect.get(target, key, target);
      return (query: string, ...args: SqlStorageValue[]) => {
        const result = target.exec(query, ...args);
        if (query === "DROP TABLE events") throw new Error("interrupted");
        return result;
      };
    } });
    try {
      expect(() => a["convertStore"](true)).toThrow("interrupted");
    } finally {
      a["sql"] = original;
    }
  });
  expect(await t.client.read(t.account)).toEqual(before);
  await convert(t, true);
  await evictDurableObject(stub(t));
  expect(await t.client.append(t.account, batch)).toEqual(initial);
  expect(await t.client.read(t.account)).toEqual(before);
  const next = await signEvent(t.root, { stream, slot });
  const accepted = await t.client.append(t.account, [next]);
  const after = await t.client.read(t.account);
  await convert(t, false);
  await evictDurableObject(stub(t));
  expect(await t.client.read(t.account)).toEqual(after);
  expect(await t.client.append(t.account, [next])).toEqual(accepted);
  expect(await t.client.append(t.account, batch)).toEqual(initial);
  expect((await t.client.append(t.account, [await signEvent(t.root, { stream })])).body.accepted[0].seq).toBe(5);
});

it.each([false, true])("replays days, collisions, quota rollback, cross-page slots and authorized prune (packed=%s)", async packed => {
  const t = await newAccount();
  const s = await newStream(t);
  const other = await newStream(t);
  const peer = await addClient(t, rootOf(t), { kind: "device", issue: true, streams: { "*": ["append", "read"] } });
  if (packed) await convert(t, true);
  const slot = b64(randomBytes(16));
  const id = ulid();
  const first = await signEvent(t.root, { stream: s, slot, id });
  const next = await signEvent(t.root, { stream: s, slot, id: ulid().slice(0, 18) + id.slice(-8) });
  const old = await signEvent(t.root, { stream: s });
  const young = await signEvent(t.root, { stream: s });
  const firstBatch = await t.client.append(t.account, [first, old]);
  const now = Date.now();
  const clock = vi.spyOn(Date, "now");
  try {
    clock.mockReturnValue(now + 86400000);
    expect((await t.client.append(t.account, [young])).body.accepted[0].seq).toBe(3);
    await evictDurableObject(stub(t));
    clock.mockReturnValue(now + 2 * 86400000);
    await runInDurableObject(stub(t), (a: Account) => { a.limitsOverride = { maxClientBytes: 2000 }; });
    const big = await signEvent(t.root, { stream: s, body: randomBytes(4096) });
    expect((await t.client.append(t.account, [next, big])).status).toBe(507);
    expect((await t.client.read(t.account)).body.events[0].id).toBe(id);
    await evictDurableObject(stub(t));
    const sameId = await signEvent(t.root, { stream: other, id });
    const result = await t.client.append(t.account, [next, first, sameId]);
    expect(result.body.accepted.map((e: {seq: number}) => e.seq)).toEqual([4, 1]);
    expect(result.body.rejected).toEqual([{ id, code: "conflict" }]);
    await evictDurableObject(stub(t));
    expect(await t.client.append(t.account, [first, old])).toEqual(firstBatch);
    const concurrent = await Promise.all([rootOf(t), peer].map(async device =>
      device.client.append(t.account, [await signEvent(device.identity, { stream: other, slot })])));
    expect(concurrent.map(r => r.body.accepted[0].seq).sort()).toEqual([5, 6]);
    clock.mockReturnValue(now + 90 * 86400000 + 1);
    const prune = await signPrune(t.root, t.account, s, 4);
    expect((await peer.client.prune(t.account, prune)).status).toBe(403);
    expect((await t.client.prune(t.account, prune)).body).toMatchObject({ events: 1, tombstones: 1 });
    await evictDurableObject(stub(t));
    const read = await t.client.read(t.account, { limit: 2 });
    expect(read.body).toMatchObject({ next: 4, more: true, events: [{ id: young.id }, { id: next.id }] });
    const revoke = await signRevocation(t.root, t.account, peer.identity.client);
    expect((await t.client.revoke(t.account, revoke)).status).toBe(201);
    expect((await peer.client.read(t.account)).status).toBe(401);
    if (packed) await convert(t, false);
    expect((await t.client.read(t.account, { limit: 2 })).body).toEqual(read.body);
  } finally {
    clock.mockRestore();
  }
});

it("splits a large append, filters streams, preserves order and retries after eviction", async () => {
  const t = await newAccount();
  await convert(t, true);
  const stream = await newStream(t);
  const batch = await Promise.all(Array.from({ length: 256 }, () => signEvent(t.root, { stream, body: randomBytes(18000) })));
  const sent = await t.client.append(t.account, batch);
  expect(sent.body.accepted).toHaveLength(256);
  await evictDurableObject(stub(t));
  expect(await t.client.append(t.account, batch)).toEqual(sent);
  const first = await t.client.read(t.account, { limit: 1000, stream: [stream] });
  expect(first.body.more).toBe(true);
  // Both conversions must work immediately after an early byte-limit exit.
  await convert(t, false);
  expect(await t.client.read(t.account, { limit: 1000, stream: [stream] })).toEqual(first);
  await convert(t, true);
  const rest = await t.client.read(t.account, { after: first.body.next });
  expect([...first.body.events, ...rest.body.events].map(e => e.id)).toEqual(batch.map(e => e.id));
}, 30000);

it("matches the legacy account on the same signed trace, through a partial prune and a cold retry", async () => {
  const t = await newAccount();
  const second = randomId("a_");
  const grant = await signGrant(t.root, t.root, {
    ...t.who, account: second, personSigner: t.me.signer, kind: "device", issue: true,
    streams: { "*": ["append", "read"] },
  });
  expect((await t.client.createAccount(second, grant, SIGNUP_TOKEN)).status).toBe(201);
  await convert(t, true);
  const stream = await newStream(t);
  const record = await signStreamKey(t.root, second, stream, 1);
  expect((await t.client.announceKey(second, stream, 1, record)).status).toBe(201);
  const slot = b64(randomBytes(16));
  const batch = await Promise.all(Array.from({ length: 24 }, (_, i) =>
    signEvent(t.root, { stream, slot: i % 2 ? slot : undefined, body: randomBytes(100 + i) })));
  const start = Date.now();
  const clock = vi.spyOn(Date, "now").mockReturnValue(start);
  try {
    const both = async (op: (account: string) => Promise<unknown>) => {
      expect(await op(t.account)).toEqual(await op(second));
    };
    for (let i = 0; i < batch.length; i += 3) {
      clock.mockReturnValue(start + i * 86400000);
      await both(account => t.client.append(account, batch.slice(i, i + 3)));
      await both(account => t.client.read(account, { after: Math.floor(i / 2), limit: 5 }));
      await evictDurableObject(stub(t));
    }
    await both(account => t.client.append(account, batch));
    clock.mockReturnValue(start + 99 * 86400000);
    await both(async account => t.client.prune(account, await signPrune(t.root, account, stream, 9)));
    await both(account => t.client.read(account));
    await convert(t, false);
    await both(account => t.client.append(account, batch));
    await both(account => t.client.read(account));
  } finally {
    clock.mockRestore();
  }
});

it("compacts only adjacent surviving history and retains slot lookups after restart and rollback", async () => {
  const t = await newAccount();
  await convert(t, true);
  const detail = await newStream(t);
  const other = await newStream(t);
  const slot = b64(randomBytes(16));
  const first = await signEvent(t.root, { stream: other, slot });
  const start = Date.now();
  const clock = vi.spyOn(Date, "now");
  try {
    for (let day = 0; day < 5; day++) {
      clock.mockReturnValue(start + day * 86400000);
      const batch = [await signEvent(t.root, { stream: detail }),
        day === 0 ? first : await signEvent(t.root, { stream: other })];
      expect((await t.client.append(t.account, batch)).body.accepted).toHaveLength(2);
    }
    clock.mockReturnValue(start + 93 * 86400000);
    const prune = await signPrune(t.root, t.account, detail, 11);
    expect((await t.client.prune(t.account, prune)).body.events).toBe(4);
    await evictDurableObject(stub(t));
    await runInDurableObject(stub(t), (_, ctx) => {
      expect(ctx.storage.sql.exec("SELECT n FROM packed_v1 WHERE n>0").toArray()).toEqual([{ n: 8 }]);
    });
    const seqs = async (after: number) =>
      (await t.client.read(t.account, { after })).body.events.map((e: { seq: number }) => e.seq);
    expect(await seqs(0)).toEqual([2, 4, 6, 8, 9, 10]);
    expect(await seqs(5)).toEqual([6, 8, 9, 10]);
    const next = await signEvent(t.root, { stream: other, slot });
    const appended = await t.client.append(t.account, [next, first]);
    expect(appended.body.accepted.map((e: { seq: number }) => e.seq)).toEqual([11, 2]);
    await convert(t, false);
    expect(await seqs(0)).toEqual([4, 6, 8, 9, 10, 11]);
    expect(await t.client.append(t.account, [next, first])).toEqual(appended);
  } finally {
    clock.mockRestore();
  }
});
