// The subscription's reconnect logic, against a scripted WebSocket: resume
// from the last event, backoff, pings, and the two ways it ends for good.

import { describe, expect, test } from "vitest";
import { type Envelope, Identity, MastError, RelayClient, type WebSocketLike, newAccountId, stripAuthQuery } from "../../src/index.ts";

class FakeSocket implements WebSocketLike {
  readonly url: string;
  readonly sent: string[] = [];
  closed = false;
  readonly #listeners = new Map<string, ((event: any) => void)[]>();

  constructor(url: string) {
    this.url = url;
  }

  send(data: string): void {
    this.sent.push(data);
  }

  close(): void {
    this.closed = true;
  }

  addEventListener(type: string, listener: (event: any) => void): void {
    this.#listeners.set(type, [...(this.#listeners.get(type) ?? []), listener]);
  }

  emit(type: string, event: object = {}): void {
    for (const listener of this.#listeners.get(type) ?? []) listener(event);
  }

  hello(head = 0): void {
    this.emit("open");
    this.emit("message", { data: JSON.stringify({ t: "hello", now: Date.now(), head }) });
  }

  events(...seqs: number[]): void {
    this.emit("message", { data: JSON.stringify({ t: "events", events: seqs.map(envelope) }) });
  }

  get after(): number {
    return Number(new URL(this.url).searchParams.get("after"));
  }
}

const envelope = (seq: number): Envelope => ({
  id: "01JEF0000000000000000000" + String(seq).padStart(2, "0"),
  stream: "s_aaaaaaaaaaaaaaaaaaaaaaaaaa",
  sender: "c_aaaaaaaaaaaaaaaaaaaaaaaaaa",
  epoch: 1,
  body: "AAAA",
  sig: "AAAA",
  seq,
  received: 1,
});

const tick = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

function setup(respond: () => Response = () => Response.json({ account, roots: [], created_at: 1 })) {
  const sockets: FakeSocket[] = [];
  const relay = new RelayClient({
    baseUrl: "https://relay.example/base/",
    identity: Identity.generate(),
    fetch: async () => respond(),
    webSocket: (url) => {
      const socket = new FakeSocket(url);
      sockets.push(socket);
      return socket;
    },
  });
  return { relay, sockets };
}

const account = newAccountId();

describe("subscription", () => {
  test("signs the upgrade in the query and keeps the base path", () => {
    const { relay, sockets } = setup();
    const subscription = relay.subscribe(account, { after: 7, onEvents: () => {} });
    const url = new URL(sockets[0]!.url);
    expect(url.protocol).toBe("wss:");
    expect(url.pathname).toBe(`/base/v1/accounts/${account}/subscribe`);
    expect(url.searchParams.get("mast_client")).toBe(relay.identity.client);
    const stripped = stripAuthQuery(url.pathname + url.search);
    expect(stripped?.pathAndQuery).toBe(`/base/v1/accounts/${account}/subscribe?after=7`);
    expect(stripped?.auth.client).toBe(relay.identity.client);
    subscription.close();
    expect(sockets[0]!.closed).toBe(true);
  });

  test("resumes after the last delivered event and never repeats one", async () => {
    const { relay, sockets } = setup();
    const seen: number[] = [];
    const retries: number[] = [];
    const subscription = relay.subscribe(account, {
      onEvents: (events) => seen.push(...events.map((event) => event.seq!)),
      onDisconnect: (_error, retryInMs) => retries.push(retryInMs),
      initialBackoffMs: 4,
      maxBackoffMs: 10,
    });
    sockets[0]!.hello();
    sockets[0]!.events(1, 2);
    sockets[0]!.events(2, 3);
    // A malformed envelope costs only itself.
    sockets[0]!.emit("message", { data: JSON.stringify({ t: "events", events: [{ nonsense: true }, envelope(4)] }) });
    sockets[0]!.emit("message", { data: "not json" });
    expect(seen).toEqual([1, 2, 3, 4]);
    expect(subscription.after).toBe(4);

    sockets[0]!.emit("close", { code: 1006 });
    await tick(20);
    expect(sockets).toHaveLength(2);
    expect(sockets[1]!.after).toBe(4);
    // The relay replays from before; what was delivered is not delivered again.
    sockets[1]!.hello();
    sockets[1]!.events(3, 4, 5);
    expect(seen).toEqual([1, 2, 3, 4, 5]);
    // A late message from the old socket is ignored.
    sockets[0]!.events(9);
    expect(seen).toEqual([1, 2, 3, 4, 5]);
    expect(retries).toHaveLength(1);
    subscription.close();
    expect(await subscription.ended).toBeUndefined();
  });

  test("backs off further each time, up to the limit, and starts over after a good connection", async () => {
    const { relay, sockets } = setup();
    const retries: number[] = [];
    const subscription = relay.subscribe(account, {
      onEvents: () => {},
      onDisconnect: (_error, retryInMs) => retries.push(retryInMs),
      initialBackoffMs: 8,
      maxBackoffMs: 20,
    });
    for (let i = 0; i < 4; i++) {
      while (sockets.length <= i) await tick(2);
      sockets[i]!.emit("error");
      // Both an error and the close that follows it count once.
      sockets[i]!.emit("close", { code: 1006 });
    }
    while (retries.length < 4) await tick(2);
    // Half to all of 8, 16, 20, 20.
    expect(retries[0]).toBeGreaterThanOrEqual(4);
    expect(retries[0]).toBeLessThanOrEqual(8);
    expect(retries[1]).toBeGreaterThanOrEqual(8);
    expect(retries[2]).toBeGreaterThanOrEqual(10);
    expect(Math.max(...retries)).toBeLessThanOrEqual(20);
    while (sockets.length < 5) await tick(2);
    sockets[4]!.hello();
    sockets[4]!.emit("close", { code: 1001 });
    expect(retries[4]).toBeLessThanOrEqual(8);
    subscription.close();
  });

  test("pings, and replaces a connection that has gone quiet", async () => {
    const { relay, sockets } = setup();
    const subscription = relay.subscribe(account, { onEvents: () => {}, pingIntervalMs: 10, initialBackoffMs: 1 });
    sockets[0]!.hello();
    await tick(15);
    expect(sockets[0]!.sent).toContain('{"t":"ping"}');
    while (sockets.length < 2) await tick(5);
    expect(sockets[0]!.closed).toBe(true);
    subscription.close();
  });

  test("ends with `revoked` when the relay closes with 4003", async () => {
    const { relay, sockets } = setup();
    const subscription = relay.subscribe(account, { onEvents: () => {}, initialBackoffMs: 1 });
    sockets[0]!.hello();
    sockets[0]!.emit("close", { code: 4003, reason: "client no longer has a valid grant" });
    const ended = await subscription.ended;
    expect(ended).toBeInstanceOf(MastError);
    expect(ended?.code).toBe("revoked");
    await tick(10);
    expect(sockets).toHaveLength(1);
  });

  test("ends when a connection that never opened is refused over HTTP too", async () => {
    const refusedBy = (status: number, code: string) =>
      setup(() => Response.json({ error: { code, message: "no" } }, { status }));
    const revoked = refusedBy(401, "unauthenticated");
    const first = revoked.relay.subscribe(account, { onEvents: () => {}, initialBackoffMs: 1 });
    revoked.sockets[0]!.emit("error");
    expect((await first.ended)?.code).toBe("revoked");

    const missing = refusedBy(404, "not_found");
    const second = missing.relay.subscribe(account, { onEvents: () => {}, initialBackoffMs: 1 });
    missing.sockets[0]!.emit("error");
    expect((await second.ended)?.code).toBe("relay");

    // The relay being down or busy is worth another try.
    const busy = refusedBy(429, "rate_limited");
    const third = busy.relay.subscribe(account, { onEvents: () => {}, initialBackoffMs: 1 });
    busy.sockets[0]!.emit("error");
    while (busy.sockets.length < 2) await tick(2);
    third.close();
  });
});
