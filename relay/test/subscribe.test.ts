import { evictDurableObject, runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { type Envelope, RelayClient, signEvent, signRevocation } from "./client";
import type { Account } from "../src/account";
import { BASE, addClient, fetchRelay, newAccount, newStream, rootOf, sleep } from "./helpers";

type Message = { t: string; [key: string]: any };

/** Opens a subscription and queues what arrives. */
async function subscribe(client: RelayClient, account: string, after = 0) {
  const response = await fetchRelay(
    new Request(BASE + (await client.subscribePath(account, after)), { headers: { upgrade: "websocket" } }),
  );
  expect(response.status).toBe(101);
  const ws = response.webSocket!;
  const queue: Message[] = [];
  const waiters: Array<(m: Message) => void> = [];
  let closed: { code: number; reason: string } | null = null;
  ws.addEventListener("message", (event) => {
    const message = JSON.parse(event.data as string) as Message;
    const waiter = waiters.shift();
    if (waiter) waiter(message);
    else queue.push(message);
  });
  ws.addEventListener("close", (event) => {
    closed = { code: event.code, reason: event.reason };
  });
  ws.accept();
  return {
    ws,
    next(): Promise<Message> {
      const queued = queue.shift();
      if (queued) return Promise.resolve(queued);
      return new Promise((resolve, reject) => {
        waiters.push(resolve);
        setTimeout(() => reject(new Error("no message within 2s")), 2000);
      });
    },
    pending: () => queue.length,
    closed: () => closed,
  };
}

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
