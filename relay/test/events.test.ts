import { describe, expect, it } from "vitest";
import { type Envelope, b64, randomBytes, randomId, signEvent, signRevocation } from "./client";
import { addClient, newAccount, newStream, rootOf } from "./helpers";

const slot = () => b64(randomBytes(16));

describe("append and read", () => {
  it("assigns seq and received, and reads events back", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const e1 = await signEvent(t.root, { stream });
    const e2 = await signEvent(t.root, { stream, slot: slot() });
    const reply = await t.client.append(t.account, [e1, e2]);
    expect(reply.status).toBe(200);
    expect(reply.body.rejected).toEqual([]);
    const [a1, a2] = reply.body.accepted;
    expect(a1).toEqual({ id: e1.id, seq: 1, received: expect.any(Number) });
    expect(a2).toEqual({ id: e2.id, seq: 2, received: expect.any(Number) });

    const read = await t.client.read(t.account);
    expect(read.status).toBe(200);
    expect(read.body).toEqual({
      events: [
        { ...e1, seq: 1, received: a1.received },
        { ...e2, seq: 2, received: a2.received },
      ],
      next: 2,
      more: false,
    });
  });

  it("returns the original seq when an id is appended again", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const e = await signEvent(t.root, { stream });
    const first = await t.client.append(t.account, [e]);
    const second = await t.client.append(t.account, [e, e]);
    expect(second.body.accepted).toEqual([first.body.accepted[0], first.body.accepted[0]]);
    expect((await t.client.read(t.account)).body.events).toHaveLength(1);
  });

  it("rejects events one by one", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const other = await newStream(t);
    const app = await addClient(t, rootOf(t), { streams: { [stream]: ["append"] } });

    const good = await signEvent(app.identity, { stream });
    const notMine = await signEvent(t.root, { stream });
    const noGrant = await signEvent(app.identity, { stream: other });
    const badSig: Envelope = { ...(await signEvent(app.identity, { stream })), body: b64(randomBytes(48)) };
    const unannounced = await signEvent(app.identity, { stream, epoch: 7 });
    const tooBig = await signEvent(app.identity, { stream, body: randomBytes(50_000) });
    const malformed = { ...(await signEvent(app.identity, { stream })), stream: "s_nope" };

    const reply = await app.client.append(t.account, [good, notMine, noGrant, badSig, unannounced, tooBig, malformed]);
    expect(reply.status).toBe(200);
    expect(reply.body.accepted).toEqual([{ id: good.id, seq: 1, received: expect.any(Number) }]);
    expect(reply.body.rejected).toEqual(
      expect.arrayContaining([
        { id: notMine.id, code: "forbidden" },
        { id: noGrant.id, code: "forbidden" },
        { id: badSig.id, code: "forbidden" },
        { id: unannounced.id, code: "not_found" },
        { id: tooBig.id, code: "too_large" },
        { id: malformed.id, code: "bad_request" },
      ]),
    );
    expect(reply.body.rejected).toHaveLength(6);
  });

  it("rejects an id already used in another stream", async () => {
    const t = await newAccount();
    const [s1, s2] = [await newStream(t), await newStream(t)];
    const e = await signEvent(t.root, { stream: s1 });
    await t.client.append(t.account, [e]);
    const clash = await signEvent(t.root, { stream: s2, id: e.id });
    expect((await t.client.append(t.account, [clash])).body.rejected).toEqual([{ id: e.id, code: "conflict" }]);
  });

  it("limits a request to 256 events", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const e = await signEvent(t.root, { stream, body: randomBytes(1) });
    const reply = await t.client.append(t.account, Array(257).fill(e));
    expect(reply.status).toBe(413);
    expect(reply.body.error.code).toBe("too_large");
    expect((await t.client.append(t.account, Array(256).fill(e))).status).toBe(200);
  });

  it("stops accepting events from a revoked client", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const app = await addClient(t, rootOf(t), { streams: { [stream]: ["append"] } });
    await t.client.revoke(t.account, await signRevocation(t.root, t.account, app.identity.client));
    expect((await app.client.append(t.account, [await signEvent(app.identity, { stream })])).status).toBe(401);
  });

  it("only returns streams the caller may read", async () => {
    const t = await newAccount();
    const [s1, s2] = [await newStream(t), await newStream(t)];
    const reader = await addClient(t, rootOf(t), { streams: { [s1]: ["read"], [s2]: ["append"] } });
    const nothing = await addClient(t, rootOf(t), { streams: { [s1]: ["append"] } });
    const e1 = await signEvent(t.root, { stream: s1 });
    const e2 = await signEvent(t.root, { stream: s2 });
    await t.client.append(t.account, [e1, e2]);

    const read = await reader.client.read(t.account);
    expect(read.body.events.map((e: Envelope) => e.id)).toEqual([e1.id]);
    expect((await reader.client.read(t.account, { stream: [s1] })).body.events).toHaveLength(1);
    const forbidden = await reader.client.read(t.account, { stream: [s1, s2] });
    expect(forbidden.status).toBe(403);
    expect((await nothing.client.read(t.account)).body).toEqual({ events: [], next: 0, more: false });

    // The root reads everything, and can filter.
    expect((await t.client.read(t.account)).body.events).toHaveLength(2);
    expect((await t.client.read(t.account, { stream: [s2] })).body.events.map((e: Envelope) => e.id)).toEqual([e2.id]);
  });

  it("pages with after, limit, next and more", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const events = [];
    for (let i = 0; i < 5; i++) events.push(await signEvent(t.root, { stream }));
    await t.client.append(t.account, events);

    const page1 = await t.client.read(t.account, { limit: 2 });
    expect(page1.body.events.map((e: Envelope) => e.seq)).toEqual([1, 2]);
    expect(page1.body).toMatchObject({ next: 2, more: true });
    const page2 = await t.client.read(t.account, { after: 2, limit: 3 });
    expect(page2.body.events.map((e: Envelope) => e.seq)).toEqual([3, 4, 5]);
    expect(page2.body).toMatchObject({ next: 5, more: false });
    expect((await t.client.read(t.account, { after: 5 })).body).toEqual({ events: [], next: 5, more: false });
    expect((await t.client.read(t.account, { limit: 5000 })).body.events).toHaveLength(5);
    expect((await t.client.read(t.account, { limit: 0 })).status).toBe(400);
  });
});

describe("slot replacement", () => {
  it("replaces the older event in a slot and gives the new one a fresh seq", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const s = slot();
    const plain = await signEvent(t.root, { stream });
    const old = await signEvent(t.root, { stream, slot: s });
    await t.client.append(t.account, [old, plain]);
    const replacement = await signEvent(t.root, { stream, slot: s });
    const reply = await t.client.append(t.account, [replacement]);
    expect(reply.body.accepted).toEqual([{ id: replacement.id, seq: 3, received: expect.any(Number) }]);

    const read = await t.client.read(t.account);
    expect(read.body.events.map((e: Envelope) => [e.id, e.seq])).toEqual([
      [plain.id, 2],
      [replacement.id, 3],
    ]);
  });

  it("refuses an empty slot, which would sign the same as no slot", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const plain = await signEvent(t.root, { stream });
    // The same signature covers the event with no slot and with an empty one.
    const reply = await t.client.append(t.account, [{ ...plain, slot: "" }]);
    expect(reply.body.rejected).toEqual([{ id: plain.id, code: "bad_request" }]);
    expect((await t.client.append(t.account, [plain])).body.accepted).toHaveLength(1);
  });

  it("doesn't bring a replaced event back when it is sent again", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const s = slot();
    const old = await signEvent(t.root, { stream, slot: s });
    const first = await t.client.append(t.account, [old]);
    const replacement = await signEvent(t.root, { stream, slot: s });
    await t.client.append(t.account, [replacement]);

    const retry = await t.client.append(t.account, [old]);
    expect(retry.body.accepted).toEqual(first.body.accepted);
    expect((await t.client.read(t.account)).body.events.map((e: Envelope) => e.id)).toEqual([replacement.id]);
  });

  it("replaces within one batch", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const s = slot();
    const a = await signEvent(t.root, { stream, slot: s });
    const b = await signEvent(t.root, { stream, slot: s });
    await t.client.append(t.account, [a, b]);
    expect((await t.client.read(t.account)).body.events.map((e: Envelope) => e.id)).toEqual([b.id]);
  });

  it("keeps slots separate per sender and per stream", async () => {
    const t = await newAccount();
    const [s1, s2] = [await newStream(t), await newStream(t)];
    const app = await addClient(t, rootOf(t), { streams: { "*": ["append", "read"] } });
    const s = slot();
    const mine = await signEvent(t.root, { stream: s1, slot: s });
    const theirs = await signEvent(app.identity, { stream: s1, slot: s });
    const elsewhere = await signEvent(t.root, { stream: s2, slot: s });
    await t.client.append(t.account, [mine, elsewhere]);
    await app.client.append(t.account, [theirs]);
    expect((await t.client.read(t.account)).body.events.map((e: Envelope) => e.id)).toEqual([mine.id, elsewhere.id, theirs.id]);
  });
});

describe("limits on ids", () => {
  it("rejects a malformed stream id in a read", async () => {
    const t = await newAccount();
    expect((await t.client.read(t.account, { stream: [randomId("a_")] })).status).toBe(400);
  });
});
