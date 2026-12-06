// Pruning: a device deletes its own old events with a signed prune record
// (docs/protocol.md, "Pruning").

import { runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import type { Account } from "../src/account";
import { b64, randomBytes, signEvent, signPrune, signRevocation } from "./client";
import { addClient, newAccount, newStream, rootOf, sleep, type TestAccount } from "./helpers";

/** Sets limit overrides on the account's Durable Object. */
async function setLimits(t: TestAccount, limits: Account["limitsOverride"]) {
  await runInDurableObject(env.ACCOUNT.getByName(t.account), (account: Account) => {
    account.limitsOverride = limits;
  });
}

/** The account's stored byte counters, straight from SQLite. */
async function counters(t: TestAccount, client: string) {
  return runInDurableObject(env.ACCOUNT.getByName(t.account), (_account, state) => {
    const sql = state.storage.sql;
    const usage = sql.exec<{ bytes: number; events: number }>("SELECT bytes, events FROM client_usage WHERE sender = ?", client).toArray()[0];
    const total = sql.exec<{ total_bytes: number }>("SELECT total_bytes FROM quota_state WHERE id = 1").one().total_bytes;
    const actual = sql
      .exec<{ bytes: number }>("SELECT COALESCE(SUM(LENGTH(CAST(envelope AS BLOB))), 0) AS bytes FROM events")
      .one().bytes;
    const tombstones = sql.exec<{ n: number }>("SELECT COUNT(*) AS n FROM replaced WHERE sender = ?", client).one().n;
    return { usage, total, actual, tombstones };
  });
}

async function append(t: TestAccount, stream: string, n: number, slot?: string) {
  const events = [];
  for (let i = 0; i < n; i++) events.push(await signEvent(t.root, { stream, slot, body: randomBytes(200) }));
  const reply = await t.client.append(t.account, events);
  expect(reply.status).toBe(200);
  expect(reply.body.rejected).toEqual([]);
  return reply.body.accepted as Array<{ id: string; seq: number }>;
}

describe("pruning", () => {
  it("deletes the caller's own old events below the watermark and frees their quota", async () => {
    const t = await newAccount();
    const detail = await newStream(t);
    const shared = await newStream(t);
    const other = await addClient(t, rootOf(t), { streams: { [detail]: ["append", "read"] } });
    const mine = await append(t, detail, 4);
    await append(t, shared, 2);
    const theirs = await signEvent(other.identity, { stream: detail, body: randomBytes(200) });
    expect((await other.client.append(t.account, [theirs])).status).toBe(200);

    // At the default 90-day floor nothing this new may go.
    const young = await t.client.prune(t.account, await signPrune(t.root, t.account, detail, mine[3]!.seq));
    expect(young.status).toBe(201);
    expect(young.body).toMatchObject({ events: 0, bytes: 0, tombstones: 0 });
    const before = await counters(t, t.root.client);
    expect(young.body.client_bytes).toBe(before.usage!.bytes);
    expect(young.body.account_bytes).toBe(before.total);

    // Fill the client: one more event is over its quota.
    await setLimits(t, { maxClientBytes: before.usage!.bytes + 10, pruneMinAgeMs: 1 });
    const blocked = await t.client.append(t.account, [await signEvent(t.root, { stream: detail, body: randomBytes(200) })]);
    expect(blocked.status).toBe(507);

    await sleep(5);
    const record = await signPrune(t.root, t.account, detail, mine[3]!.seq);
    const pruned = await t.client.prune(t.account, record);
    expect(pruned.status).toBe(201);
    expect(pruned.body.events).toBe(3);
    expect(pruned.body.bytes).toBeGreaterThan(0);
    const after = await counters(t, t.root.client);
    expect(after.usage).toEqual({ bytes: before.usage!.bytes - pruned.body.bytes, events: before.usage!.events - 3 });
    expect(after.total).toBe(before.total - pruned.body.bytes);
    expect(after.total).toBe(after.actual);
    expect(pruned.body).toMatchObject({ client_bytes: after.usage!.bytes, account_bytes: after.total });

    // What was below the watermark is gone; the rest, the other stream and
    // the other client's events stay. A read from 0 just skips the gaps.
    const read = await t.client.read(t.account, { after: 0 });
    const ids: string[] = read.body.events.map((e: { id: string }) => e.id);
    expect(ids).not.toContain(mine[0]!.id);
    expect(ids).not.toContain(mine[2]!.id);
    expect(ids).toContain(mine[3]!.id);
    expect(ids).toContain(theirs.id);
    expect(ids).toHaveLength(4);

    // The client can send again.
    const again = await t.client.append(t.account, [await signEvent(t.root, { stream: detail, body: randomBytes(200) })]);
    expect(again.status).toBe(200);

    // Registering the same record again deletes nothing more.
    const repeat = await t.client.prune(t.account, record);
    expect(repeat.status).toBe(200);
    expect(repeat.body).toMatchObject({ registered_at: pruned.body.registered_at, events: 0, bytes: 0, tombstones: 0 });

    // The newest record per client and stream is listed with the grants.
    const listed = await other.client.listGrants(t.account);
    expect(listed.body.prunes).toEqual([{ prune: record, registered_at: pruned.body.registered_at }]);
  });

  it("removes the caller's old slot-replacement records", async () => {
    const t = await newAccount();
    const state = await newStream(t);
    const slot = b64(randomBytes(16));
    const first = await append(t, state, 1, slot);
    await append(t, state, 1, slot);
    await append(t, state, 1, slot);
    expect((await counters(t, t.root.client)).tombstones).toBe(2);

    await setLimits(t, { pruneMinAgeMs: 1 });
    await sleep(5);
    const detail = await newStream(t);
    const pruned = await t.client.prune(t.account, await signPrune(t.root, t.account, detail, 1));
    expect(pruned.status).toBe(201);
    expect(pruned.body).toMatchObject({ events: 0, tombstones: 2 });
    expect((await counters(t, t.root.client)).tombstones).toBe(0);
    // The live slotted event stays.
    const read = await t.client.read(t.account, { stream: [state] });
    expect(read.body.events).toHaveLength(1);
    expect(read.body.events[0].id).not.toBe(first[0]!.id);
  });

  it("refuses records it can't trust", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    await append(t, stream, 2);
    const app = await addClient(t, rootOf(t), { kind: "app", streams: { [stream]: ["append", "read"] } });
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true });
    const tablet = await addClient(t, rootOf(t), {
      kind: "device",
      streams: { "*": ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
    });

    const expectRefused = async (reply: Promise<{ status: number; body: any }>, status: number, code: string) => {
      const r = await reply;
      expect(r.status, JSON.stringify(r.body)).toBe(status);
      expect(r.body.error.code).toBe(code);
    };
    // An app, or a device that may not issue, can't ask at all.
    await expectRefused(app.client.prune(t.account, await signPrune(app.identity, t.account, stream, 1)), 403, "forbidden");
    await expectRefused(tablet.client.prune(t.account, await signPrune(tablet.identity, t.account, stream, 1)), 403, "forbidden");
    // Nobody can ask for another client's events, even with its signature.
    await expectRefused(device.client.prune(t.account, await signPrune(t.root, t.account, stream, 2)), 403, "forbidden");
    // A record signed by another key than its client's.
    const forged = (await signPrune(t.root, t.account, stream, 2)).split(".")[0] + "." + (await signPrune(device.identity, t.account, stream, 2)).split(".")[1];
    await expectRefused(t.client.prune(t.account, forged), 403, "forbidden");
    // Stale or early records, records for another account, and watermarks past the head.
    await expectRefused(t.client.prune(t.account, await signPrune(t.root, t.account, stream, 1, Date.now() - 6 * 60_000)), 400, "bad_request");
    await expectRefused(t.client.prune(t.account, await signPrune(t.root, t.account, stream, 1, Date.now() + 6 * 60_000)), 400, "bad_request");
    const other = await newAccount();
    await expectRefused(t.client.prune(t.account, await signPrune(t.root, other.account, stream, 1)), 400, "bad_request");
    const head = (await t.client.read(t.account)).body.next as number;
    await expectRefused(t.client.prune(t.account, await signPrune(t.root, t.account, stream, head + 2)), 400, "bad_request");
    await expectRefused(t.client.prune(t.account, await signPrune(t.root, t.account, stream, 0)), 400, "bad_request");
    await expectRefused(t.client.prune(t.account, "not a record"), 400, "bad_request");
    // None of it was listed.
    expect((await t.client.listGrants(t.account)).body.prunes).toEqual([]);
    expect((await t.client.prune(t.account, await signPrune(t.root, t.account, stream, head + 1))).status).toBe(201);
  });
});

// Second security review (docs/security.md, 2026-12-07), finding 3: an app or
// agent's events count towards the account's quota for good. It can't prune
// them, no device may prune another client's events, and revoking it deletes
// nothing, so a few limited clients can fill the account and leave every
// device unable to send a new block, cancellation or acceptance. Skipped
// until the owner decides how a device frees what a revoked app or agent
// stored; the fix changes the pruning protocol.
describe("quota held by a revoked app", () => {
  it.skip("frees the account once the app that filled it is revoked (finding 3, needs a protocol decision)", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const app = await addClient(t, rootOf(t), { streams: { [stream]: ["append"] } });
    const own = await signEvent(t.root, { stream, body: randomBytes(200) });
    expect((await t.client.append(t.account, [own])).status).toBe(200);

    // The app fills what is left of the account.
    const appEvents = [];
    for (let i = 0; i < 4; i++) appEvents.push(await signEvent(app.identity, { stream, body: randomBytes(200) }));
    expect((await app.client.append(t.account, appEvents)).status).toBe(200);
    const { total } = await counters(t, app.identity.client);
    await setLimits(t, { maxAccountBytes: total + 10, pruneMinAgeMs: 1 });
    const block = await signEvent(t.root, { stream, body: randomBytes(200) });
    expect((await t.client.append(t.account, [block])).status).toBe(507);

    // The device revokes the app. Nothing it can do frees the app's bytes:
    // the app can't prune, and no device may prune another client's events.
    expect((await t.client.revoke(t.account, await signRevocation(t.root, t.account, app.identity.client))).status).toBe(201);
    const after = await counters(t, app.identity.client);
    expect(after.usage!.bytes).toBe(0);
    expect((await t.client.append(t.account, [block])).status).toBe(200);
  });
});
