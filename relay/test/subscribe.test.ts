import { evictDurableObject, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { type Envelope, signEvent, signRevocation, createTestAccount, signPrune } from "./client";
import type { Account } from "../src/account";
import { BASE, SIGNUP_TOKEN, addClient, fetchRelay, newAccount, newStream, rootOf, sleep } from "./helpers";
import { subscribe, frame, type Message } from "./socket";

const ids = (m: Message) => m.events.map((e: Envelope) => e.id);

describe("subscribe", () => {
  it("sends hello, the backlog after `after`, then live events", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const e1 = await signEvent(t.root, { stream });
    const e2 = await signEvent(t.root, { stream });
    await t.client.append(t.account, [e1, e2]);

    const sub = await subscribe(t.client, t.account, 1);
    const hello = await sub.next();
    expect(hello).toEqual({ t: "hello", now: expect.any(Number), head: 2 });
    const backlog = await sub.next();
    expect(backlog.t).toBe("events");
    expect(ids(backlog)).toEqual([e2.id]);
    expect(backlog.events[0]).toMatchObject({ seq: 2, received: expect.any(Number) });

    const e3 = await signEvent(t.root, { stream });
    await t.client.append(t.account, [e3]);
    const live = await sub.next();
    expect(ids(live)).toEqual([e3.id]);
    expect(live.events[0].seq).toBe(3);
    sub.ws.close();
  });

  it("sends a large backlog in parts, closing with 4008 until none is left", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const events = await Promise.all([1, 2, 3].map(() => signEvent(t.root, { stream })));
    await t.client.append(t.account, events);
    // Make the limit smaller than two events, so each connection carries one.
    await runInDurableObject(env.ACCOUNT.getByName(t.account), (account: Account) => {
      account.maxBacklogBytes = 100;
    });

    let after = 0;
    for (const [i, event] of events.entries()) {
      const sub = await subscribe(t.client, t.account, after);
      expect((await sub.next()).t).toBe("hello");
      const part = await sub.next();
      expect(ids(part)).toEqual([event.id]);
      after = part.events[0].seq;
      for (let n = 0; n < 20 && !sub.closed(); n++) await sleep(10);
      if (i < events.length - 1) {
        expect(sub.closed()).toMatchObject({ code: 4008 });
      } else {
        // Nothing is left, so the socket stays open for live events.
        expect(sub.closed()).toBeNull();
        expect(sub.pending()).toBe(0);
        sub.ws.close();
      }
    }
  });

  it("keeps delivering after the object hibernates", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const sub = await subscribe(t.client, t.account);
    expect((await sub.next()).t).toBe("hello");
    await evictDurableObject(env.ACCOUNT.getByName(t.account));
    const e = await signEvent(t.root, { stream });
    await t.client.append(t.account, [e]);
    expect(ids(await sub.next())).toEqual([e.id]);
    sub.ws.send(JSON.stringify({ t: "ping" }));
    expect((await sub.next()).t).toBe("pong");
    sub.ws.close();
  });

  it("answers ping with pong", async () => {
    const t = await newAccount();
    const sub = await subscribe(t.client, t.account);
    expect((await sub.next()).t).toBe("hello");
    sub.ws.send(JSON.stringify({ t: "ping" }));
    expect(await sub.next()).toEqual({ t: "pong", now: expect.any(Number) });
    sub.ws.close();
  });

  it("only sends events the subscriber may read", async () => {
    const t = await newAccount();
    const [s1, s2] = [await newStream(t), await newStream(t)];
    const reader = await addClient(t, rootOf(t), { streams: { [s1]: ["read"] } });
    const early = await signEvent(t.root, { stream: s2 });
    await t.client.append(t.account, [early]);

    const sub = await subscribe(reader.client, t.account);
    expect(await sub.next()).toMatchObject({ t: "hello", head: 1 });
    const hidden = await signEvent(t.root, { stream: s2 });
    const shown = await signEvent(t.root, { stream: s1 });
    await t.client.append(t.account, [hidden]);
    await t.client.append(t.account, [shown]);
    expect(ids(await sub.next())).toEqual([shown.id]);
    expect(sub.pending()).toBe(0);
    sub.ws.close();
  });

  it("closes a revoked client's subscription", async () => {
    const t = await newAccount();
    const app = await addClient(t, rootOf(t), { streams: { "*": ["read"] } });
    const sub = await subscribe(app.client, t.account);
    expect((await sub.next()).t).toBe("hello");
    await t.client.revoke(t.account, await signRevocation(t.root, t.account, app.identity.client));
    for (let i = 0; i < 20 && !sub.closed(); i++) await sleep(10);
    expect(sub.closed()).toMatchObject({ code: 4003 });
  });

  it("requires authentication", async () => {
    const t = await newAccount();
    const path = await t.client.subscribePath(t.account);
    const tampered = path.replace("after=0", "after=1");
    const response = await fetchRelay(new Request(BASE + tampered, { headers: { upgrade: "websocket" } }));
    expect(response.status).toBe(401);
    // Header authentication works for upgrades too.
    const plain = `/v1/accounts/${t.account}/subscribe`;
    const headers = await t.client.authHeaders("GET", plain, new Uint8Array());
    const ok = await fetchRelay(new Request(BASE + plain, { headers: { ...headers, upgrade: "websocket" } }));
    expect(ok.status).toBe(101);
    ok.webSocket!.accept();
    ok.webSocket!.close();
  });

  it("rejects a subscribe request that is not an upgrade", async () => {
    const t = await newAccount();
    expect((await t.client.call("GET", `/v1/accounts/${t.account}/subscribe`)).status).toBe(400);
  });

  it("answers the client's close frame, so the client sees its own close code", async () => {
    const t = await newAccount();
    const sub = await subscribe(t.client, t.account);
    expect((await sub.next()).t).toBe("hello");
    const closed = new Promise<{ code: number; reason: string }>((resolve) =>
      sub.ws.addEventListener("close", (event) => resolve({ code: event.code, reason: event.reason })),
    );
    sub.ws.close(1000, "done");
    const result = await Promise.race([closed, sleep(2000).then(() => null)]);
    expect(result).toEqual({ code: 1000, reason: "done" });
    // The socket is gone from the object, so nothing is sent to it again.
    await runInDurableObject(env.ACCOUNT.getByName(t.account), (_account: Account, state) => {
      expect(state.getWebSockets()).toHaveLength(0);
    });
  });
});

// Both gates are independent in the Vitest bindings. The accounts have the
// same public API but different event storage.

it.each(["a_aaaaaaaaaaaaaaaaaaaaaaaaaa", "a_bbbbbbbbbbbbbbbbbbbbbbbbbb"])(
  "negotiates signed requests on %s across eviction, lost replies and revocation",
  async account => {
    const t = await createTestAccount(BASE, fetchRelay, SIGNUP_TOKEN, account);
    expect(t.created.status).toBe(201);
    const stream = await newStream(t);
    const stub = env.ACCOUNT.getByName(account);
    const sub = await subscribe(t.client, account);
    expect(await sub.next()).toMatchObject({ requests: 1 });
    const peer = await addClient(t, rootOf(t), { streams: { [stream]: ["read"] } });
    const reader = await subscribe(peer.client, account);
    await reader.next();
    await evictDurableObject(stub);
    let id = 0;
    for (const op of ["grants", "streams"] as const) {
      sub.ws.send(JSON.stringify(await frame(t.client, account, ++id, op)));
      const reply = await sub.next();
      expect(reply).toMatchObject({ t: "result", id, status: 200 });
      expect(JSON.parse(reply.body)).toEqual((await t.client.call("GET", `/v1/accounts/${account}/${op}`)).body);
    }
    const event = await signEvent(t.root, { stream });
    sub.ws.send(JSON.stringify(await frame(t.client, account, ++id, "events", [event])));
    const delivery = await reader.next();
    expect(ids(delivery)).toEqual([event.id]);
    expect(ids(await sub.next())).toEqual([event.id]);
    sub.ws.close(); // pretend the ack was lost
    const retry = await t.client.append(account, [event]);
    expect(retry.body.accepted[0]).toEqual({ id: event.id, seq: 1, received: delivery.events[0].received });
    const resumed = await subscribe(t.client, account, 1);
    expect(await resumed.next()).toMatchObject({ requests: 1, head: 1 });
    resumed.ws.send(JSON.stringify(await frame(t.client, account, 3, "events", [event])));
    expect(JSON.parse((await resumed.next()).body)).toEqual(retry.body);
    const forbidden = await signEvent(peer.identity, { stream });
    reader.ws.send(JSON.stringify(await frame(peer.client, account, 4, "events", [forbidden])));
    expect(JSON.parse((await reader.next()).body).rejected[0].code).toBe("forbidden");
    await runInDurableObject(stub, (a: Account) => { a.limitsOverride = { maxClientBytes: 1 }; });
    resumed.ws.send(JSON.stringify(await frame(t.client, account, 5, "events", [await signEvent(t.root, { stream })])));
    const quota = await resumed.next();
    expect(quota.status).toBe(507);
    expect(JSON.parse(quota.body).error.quota).toBe("client");
    await runInDurableObject(stub, (a: Account) => { a.limitsOverride = { appendRateEvents: 1 }; });
    resumed.ws.send(JSON.stringify(await frame(t.client, account, 6, "events", [event])));
    expect(await resumed.next()).toMatchObject({ status: 429, retry_after: expect.stringMatching(/^\d+$/) });
    expect((await t.client.append(account, [event])).status).toBe(429);
    await runInDurableObject(stub, (a: Account) => { a.limitsOverride = {}; });
    expect((await t.client.prune(account, await signPrune(t.root, account, stream, 2))).body.events).toBe(0);
    await t.client.revoke(account, await signRevocation(t.root, account, peer.identity.client));
    await sleep(20);
    expect(reader.closed()?.code).toBe(4003);
    resumed.ws.close();
    if (account.startsWith("a_a")) {
      await stub.changeEventStore(account, false);
      expect(await t.client.append(account, [event])).toEqual(retry);
      await stub.changeEventStore(account, true);
      expect(await t.client.append(account, [event])).toEqual(retry);
    }
  },
);

it("refuses stale frames and signatures for another body or client", async () => {
  const account = "a_cccccccccccccccccccccccccc";
  const t = await createTestAccount(BASE, fetchRelay, SIGNUP_TOKEN, account);
  const other = await addClient(t, rootOf(t), {});
  for (const bad of [
    await frame(t.client, account, 1, "grants", [], Date.now() - 360000),
    await frame(other.client, account, 1, "grants"),
    { ...await frame(t.client, account, 1, "events"), body: '{"events":[{}]}' },
  ]) {
    const sub = await subscribe(t.client, account);
    await sub.next();
    sub.ws.send(JSON.stringify(bad));
    expect(await sub.next()).toMatchObject({ status: 401 });
    sub.ws.close();
  }
});

it("keeps an unnegotiated socket read-only", async () => {
  const t = await newAccount();
  const stream = await newStream(t);
  const sub = await subscribe(t.client, t.account);
  expect(await sub.next()).not.toHaveProperty("requests");
  const event = await signEvent(t.root, { stream });
  sub.ws.send(JSON.stringify(await frame(t.client, t.account, 1, "events", [event])));
  expect(await sub.next()).toMatchObject({ status: 0, id: 1 });
  expect((await t.client.read(t.account)).body.events).toEqual([]);
  expect((await t.client.append(t.account, [event])).body.accepted[0].seq).toBe(1);
  expect(ids(await sub.next())).toEqual([event.id]);
  sub.ws.close();
});
