// Pruning: a device deletes its own old events with a signed prune record
// (docs/protocol.md, "Pruning").

import { runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import type { Account } from "../src/account";
import { extStreamFor, parseGrant, type StreamOp } from "../src/protocol";
import { Identity, RelayClient, b64, newPerson, randomBytes, signEvent, signGrant, signPrune, signRevocation, signStreamKey } from "./client";
import { BASE, addClient, fetchRelay, newAccount, newStream, rootOf, sleep, type TestAccount } from "./helpers";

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

/** A record clearing `client`'s events in `stream`, signed by the device `issuer`. */
function signClear(issuer: Identity, account: string, client: string, stream: string, before: number, issuedAt = Date.now()) {
  return issuer.signValue("killjoy/prune/v1", { v: 1, account, client, stream, before, issued_at: issuedAt, issuer: issuer.client });
}

/** Announces epoch 1 of a given stream, as the root. */
async function announce(t: TestAccount, stream: string) {
  const reply = await t.client.announceKey(t.account, stream, 1, await signStreamKey(t.root, t.account, stream, 1));
  expect(reply.status).toBe(201);
}

/** An app (or agent) with its own derived `ext` stream, which may also append to `also`. */
async function addLimited(t: TestAccount, also: string[] = [], kind: "app" | "agent" = "app") {
  const identity = await Identity.generate();
  const ext = await extStreamFor(t.account, identity.client);
  await announce(t, ext);
  const streams = Object.fromEntries([ext, ...also].map((s) => [s, ["append", "read"] as StreamOp[]]));
  const grant = await signGrant(t.root, identity, { account: t.account, ...t.who, kind, streams });
  expect((await t.client.registerGrant(t.account, grant)).status).toBe(201);
  return { identity, client: new RelayClient(BASE, identity, fetchRelay), ext };
}

async function head(t: TestAccount): Promise<number> {
  return runInDurableObject(env.ACCOUNT.getByName(t.account), (_a, state) =>
    state.storage.sql.exec<{ seq: number }>("SELECT seq FROM meta").one().seq,
  );
}

// Second security review (docs/security.md, 2026-12-07), finding 3: apps and
// agents used to count towards the account's quota alongside devices, could
// never be pruned, and revoking them deleted nothing, so a few of them could
// fill the account and leave every device unable to send. Now they hold one
// share of it and devices the rest, and a device can clear a revoked app's or
// agent's own `ext` stream.
describe("the share of apps and agents", () => {
  it("keeps room for devices whatever apps and agents store", async () => {
    const t = await newAccount();
    const rules = await newStream(t);
    const app = await addLimited(t, [rules]);
    const agent = await addLimited(t, [], "agent");
    const first = await signEvent(app.identity, { stream: app.ext, body: randomBytes(200) });
    expect((await app.client.append(t.account, [first])).status).toBe(200);
    const e = (await counters(t, app.identity.client)).usage!.bytes;
    await setLimits(t, { maxLimitedClientBytes: Math.floor(2.5 * e), maxLimitedBytes: Math.floor(3.5 * e) });

    // An app over its own limit.
    expect((await app.client.append(t.account, [await signEvent(app.identity, { stream: rules, body: randomBytes(200) })])).status).toBe(200);
    const own = await app.client.append(t.account, [await signEvent(app.identity, { stream: app.ext, body: randomBytes(200) })]);
    expect(own.status).toBe(507);
    expect(own.body.error).toMatchObject({ code: "quota_exceeded", quota: "client" });
    expect(own.body.error.message).toContain("app or agent");

    // Apps and agents together over their share.
    expect((await agent.client.append(t.account, [await signEvent(agent.identity, { stream: agent.ext, body: randomBytes(200) })])).status).toBe(200);
    const share = await agent.client.append(t.account, [await signEvent(agent.identity, { stream: agent.ext, body: randomBytes(200) })]);
    expect(share.status).toBe(507);
    expect(share.body.error).toMatchObject({ code: "quota_exceeded", quota: "limited" });
    expect(share.body.error.message).toContain("apps and agents");

    // A device sends as before: a block, many times over what the apps hold.
    const blocks = [];
    for (let i = 0; i < 20; i++) blocks.push(await signEvent(t.root, { stream: rules, body: randomBytes(200) }));
    expect((await t.client.append(t.account, blocks)).status).toBe(200);
  });

  it("keeps what apps already hold over the share, and takes no more from them", async () => {
    const t = await newAccount();
    const app = await addLimited(t);
    const events = [];
    for (let i = 0; i < 3; i++) events.push(await signEvent(app.identity, { stream: app.ext, body: randomBytes(200) }));
    expect((await app.client.append(t.account, events)).status).toBe(200);
    const before = await counters(t, app.identity.client);
    // The share is set below what the app already holds, as on an account
    // from before shares.
    await setLimits(t, { maxLimitedBytes: 10 });
    const refused = await app.client.append(t.account, [await signEvent(app.identity, { stream: app.ext, body: randomBytes(200) })]);
    expect(refused.status).toBe(507);
    expect(refused.body.error.quota).toBe("limited");
    expect(await counters(t, app.identity.client)).toEqual(before);
    const stream = await newStream(t);
    expect((await t.client.append(t.account, [await signEvent(t.root, { stream, body: randomBytes(200) })])).status).toBe(200);
  });

  it.each([false, true])("frees the account once the app that filled it is revoked (packed=%s)", async packed => {
    const t = await newAccount();
    const rules = await newStream(t);
    const app = await addLimited(t, [rules]);
    const other = await addLimited(t);
    const ext = [];
    for (let i = 0; i < 3; i++) ext.push(await signEvent(app.identity, { stream: app.ext, body: randomBytes(200) }));
    const block = await signEvent(app.identity, { stream: rules, body: randomBytes(200) });
    expect((await app.client.append(t.account, [...ext, block])).status).toBe(200);
    // A device's event in the app's stream is the device's, and stays.
    const devices = await signEvent(t.root, { stream: app.ext, body: randomBytes(200) });
    expect((await t.client.append(t.account, [devices])).status).toBe(200);

    // The app has filled the share: the other app can't add.
    const filled = await counters(t, app.identity.client);
    const convert = (enabled: boolean) => runInDurableObject(env.ACCOUNT.getByName(t.account),
      (account: Account) => account["convertStore"](enabled));
    if (packed) await convert(true);
    await setLimits(t, { maxLimitedBytes: filled.usage!.bytes + 10 });
    const later = await signEvent(other.identity, { stream: other.ext, body: randomBytes(200) });
    expect((await other.client.append(t.account, [later])).status).toBe(507);

    // A device revokes the app and clears its own stream, with no 90-day floor.
    expect((await t.client.revoke(t.account, await signRevocation(t.root, t.account, app.identity.client))).status).toBe(201);
    // `before` may reach past the head: the app can't add more.
    const record = await signClear(t.root, t.account, app.identity.client, app.ext, Number.MAX_SAFE_INTEGER);
    const cleared = await t.client.prune(t.account, record);
    expect(cleared.status, JSON.stringify(cleared.body)).toBe(201);
    expect(cleared.body.events).toBe(3);
    if (packed) await convert(false);
    const after = await counters(t, app.identity.client);
    expect(after.usage).toEqual({ bytes: filled.usage!.bytes - cleared.body.bytes, events: 1 });
    expect(after.total).toBe(after.actual);
    expect(cleared.body).toMatchObject({ client_bytes: after.usage!.bytes, account_bytes: after.total });

    // What the app wrote in the rules stream stays, and so does the device's event.
    const ids = (await t.client.read(t.account)).body.events.map((e: { id: string }) => e.id);
    for (const e of ext) expect(ids).not.toContain(e.id);
    expect(ids).toContain(block.id);
    expect(ids).toContain(devices.id);

    expect((await other.client.append(t.account, [later])).status).toBe(200);
    expect((await t.client.listGrants(t.account)).body.prunes).toContainEqual({ prune: record, registered_at: cleared.body.registered_at });
  });

  it("refuses to clear anything but a revoked app's or agent's own stream", async () => {
    const t = await newAccount();
    const rules = await newStream(t);
    const app = await addLimited(t, [rules]);
    await app.client.append(t.account, [
      await signEvent(app.identity, { stream: app.ext, body: randomBytes(200) }),
      await signEvent(app.identity, { stream: rules, body: randomBytes(200) }),
    ]);
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true });
    const tablet = await addClient(t, rootOf(t), {
      kind: "device",
      streams: { "*": ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
    });
    const top = (await head(t)) + 1;
    const expectRefused = async (record: Promise<string>, status: number, by = t.client) => {
      const r = await by.prune(t.account, await record);
      expect(r.status, JSON.stringify(r.body)).toBe(status);
    };

    // Not revoked yet.
    await expectRefused(signClear(t.root, t.account, app.identity.client, app.ext, top), 403);
    expect((await t.client.revoke(t.account, await signRevocation(t.root, t.account, app.identity.client))).status).toBe(201);
    // Any stream but the app's own: the rules stream it wrote to, or another.
    await expectRefused(signClear(t.root, t.account, app.identity.client, rules, top), 403);
    await expectRefused(signClear(t.root, t.account, app.identity.client, await newStream(t), top), 403);
    // A device's stream, revoked or not.
    expect((await t.client.revoke(t.account, await signRevocation(t.root, t.account, tablet.identity.client))).status).toBe(201);
    await expectRefused(signClear(t.root, t.account, tablet.identity.client, await extStreamFor(t.account, tablet.identity.client), top), 403);
    // Signed by one device and sent by another, or sent by a device that may not issue.
    await expectRefused(signClear(t.root, t.account, app.identity.client, app.ext, top), 403, device.client);
    const plain = await addClient(t, rootOf(t), {
      kind: "device",
      streams: { "*": ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
    });
    await expectRefused(signClear(plain.identity, t.account, app.identity.client, app.ext, top), 403, plain.client);
    // An issuer naming itself is malformed: a record for one's own events has none.
    await expectRefused(
      t.root.signValue("killjoy/prune/v1", { v: 1, account: t.account, client: t.root.client, stream: rules, before: 1, issued_at: Date.now(), issuer: t.root.client }),
      400,
    );
    expect((await t.client.listGrants(t.account)).body.prunes).toEqual([]);
    // The app's own stream, by the device that may issue.
    expect((await device.client.prune(t.account, await signClear(device.identity, t.account, app.identity.client, app.ext, top))).status).toBe(201);
    expect((await t.client.read(t.account, { stream: [rules] })).body.events).toHaveLength(1);
  });
});

// Third review (docs/security.md), question B: another member's issuing device
// could register an `app` grant naming one of this person's device keys under
// its own person. The relay then counted that device as an app, in the apps'
// share, and took the newest grant as the one in force. A client now keeps
// the kind and person of its first grant.
describe("a grant that changes a client's kind or person", () => {
  const all = { "*": ["append", "read"] as StreamOp[] };
  const device = { kind: "device" as const, issue: true, streams: all };

  /** This person's phone, the partner's phone, and a stream both append to. */
  async function household() {
    const t = await newAccount();
    const stream = await newStream(t);
    const phone = await addClient(t, rootOf(t), device);
    const partner = await newPerson();
    const asPartner = { person: partner.person, person_key: partner.person_key };
    const partnerPhone = await addClient(t, rootOf(t), { ...device, ...asPartner, personSigner: partner.signer });
    return { t, stream, phone, partnerPhone, asPartner };
  }

  /** Appends one event as `who`: whether the relay took it. */
  async function send(t: TestAccount, who: { identity: Identity; client: RelayClient }, stream: string) {
    const reply = await who.client.append(t.account, [await signEvent(who.identity, { stream, body: randomBytes(200) })]);
    return reply.status === 200 && reply.body.rejected.length === 0 && reply.body.accepted.length === 1;
  }

  it("is refused, and the victim's device stays a device in the devices' share", async () => {
    const { t, stream, phone, partnerPhone, asPartner } = await household();
    expect(await send(t, phone, stream)).toBe(true);
    // The apps' share is nearly gone: a client counted as an app is refused.
    await setLimits(t, { maxLimitedClientBytes: 1, maxLimitedBytes: 1 });
    const before = await counters(t, phone.identity.client);

    // The partner's phone makes this person's phone its app.
    const asApp = await signGrant(partnerPhone.identity, phone.identity, { account: t.account, ...asPartner, kind: "app", streams: {} });
    const refused = await partnerPhone.client.registerGrant(t.account, asApp);
    expect(refused.status).toBe(403);
    expect(refused.body.error.message).toContain("kind and person of its first grant");
    // Nor can its own person's root change its kind, or a device its person.
    const asAgent = await signGrant(t.root, phone.identity, { account: t.account, ...t.who, kind: "agent", streams: {} });
    expect((await t.client.registerGrant(t.account, asAgent)).status).toBe(403);

    // Nothing about the phone changed: same counters, and it still sends as a
    // device, past the apps' exhausted share.
    expect(await counters(t, phone.identity.client)).toEqual(before);
    expect(await send(t, phone, stream)).toBe(true);
    const listed = await t.client.listGrants(t.account);
    expect(listed.body.grants.filter((g: { grant: string }) => g.grant === asApp)).toEqual([]);
  });

  it("registered before the relay refused them, counts for nothing: the first grant stands", async () => {
    const { t, stream, phone, partnerPhone, asPartner } = await household();
    // As an account on a relay from before this rule might hold it: the
    // recasting grant stored after the phone's own.
    const asApp = await signGrant(partnerPhone.identity, phone.identity, { account: t.account, ...asPartner, kind: "app", streams: {} });
    const parsed = await parseGrant(asApp);
    await sleep(2);
    await runInDurableObject(env.ACCOUNT.getByName(t.account), (_account, state) => {
      state.storage.sql.exec(
        "INSERT INTO grants (value, client, payload, registered_at) VALUES (?, ?, ?, ?)",
        asApp,
        phone.identity.client,
        JSON.stringify(parsed.payload),
        Date.now(),
      );
    });
    await setLimits(t, { maxLimitedClientBytes: 1, maxLimitedBytes: 1 });

    // The phone still holds its device grant: it reads, and sends in the
    // devices' share, not the apps'.
    expect((await phone.client.getAccount(t.account)).status).toBe(200);
    expect(await send(t, phone, stream)).toBe(true);
    // The listing keeps both, for readers to judge the same way.
    const listed = await t.client.listGrants(t.account);
    expect(listed.body.grants.filter((g: { grant: string }) => g.grant === asApp)).toHaveLength(1);
  });
});
