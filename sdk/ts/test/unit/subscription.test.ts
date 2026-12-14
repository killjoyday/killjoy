// The subscription's reconnect logic, against a scripted WebSocket: resume
// from the last event, backoff, pings, and the two ways it ends for good.

import { describe, expect, test } from "vitest";
import { type Envelope, Identity, KilljoyError, RelayClient, RelayError, type WebSocketLike, newAccountId, stripAuthQuery } from "../../src/index.ts";
import { parseRetryAfterMs } from "../../src/relay.ts";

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
    this.emit("message", { data: JSON.stringify({ t: "events", events: seqs.map((seq) => envelope(seq)) }) });
  }

  stamped(...stamps: [seq: number, received: number][]): void {
    const events = stamps.map(([seq, received]) => envelope(seq, received));
    this.emit("message", { data: JSON.stringify({ t: "events", events }) });
  }

  get after(): number {
    return Number(new URL(this.url).searchParams.get("after"));
  }
}

const envelope = (seq: number, received = 1): Envelope => ({
  id: "01JEF0000000000000000000" + String(seq).padStart(2, "0"),
  stream: "s_aaaaaaaaaaaaaaaaaaaaaaaaaa",
  sender: "c_aaaaaaaaaaaaaaaaaaaaaaaaaa",
  epoch: 1,
  body: "AAAA",
  sig: "AAAA",
  seq,
  received,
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
    expect(url.searchParams.get("killjoy_client")).toBe(relay.identity.client);
    const stripped = stripAuthQuery(url.pathname + url.search);
    expect(stripped?.pathAndQuery).toBe(`/base/v1/accounts/${account}/subscribe?after=7`);
    expect(stripped?.auth.client).toBe(relay.identity.client);
    subscription.close();
    expect(sockets[0]!.closed).toBe(true);
  });

  test("resumes after the last delivered event", async () => {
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
    sockets[0]!.events(3);
    // A malformed envelope costs only itself.
    sockets[0]!.emit("message", { data: JSON.stringify({ t: "events", events: [{ nonsense: true }, envelope(4)] }) });
    sockets[0]!.emit("message", { data: "not json" });
    expect(seen).toEqual([1, 2, 3, 4]);
    expect(subscription.after).toBe(4);

    sockets[0]!.emit("close", { code: 1006 });
    await tick(20);
    expect(sockets).toHaveLength(2);
    expect(sockets[1]!.after).toBe(4);
    sockets[1]!.hello();
    sockets[1]!.events(5);
    expect(seen).toEqual([1, 2, 3, 4, 5]);
    // A late message from the old socket is ignored.
    sockets[0]!.events(9);
    expect(seen).toEqual([1, 2, 3, 4, 5]);
    expect(retries).toHaveLength(1);
    subscription.close();
    expect(await subscription.ended).toBeUndefined();
  });

  test("refuses a batch whose stamps are implausible, and resumes before it", async () => {
    const { relay, sockets } = setup();
    const seen: number[] = [];
    const errors: string[] = [];
    const subscription = relay.subscribe(account, {
      onEvents: (events) => seen.push(...events.map((event) => event.seq!)),
      onDisconnect: (error) => errors.push(error.message),
      initialBackoffMs: 1,
    });
    const now = Date.now();
    sockets[0]!.hello();
    sockets[0]!.stamped([1, now - 1_000], [2, now]);
    // An event repeated: seq must rise strictly. Nothing of the batch counts.
    sockets[0]!.stamped([3, now], [2, now]);
    expect(seen).toEqual([1, 2]);
    expect(errors[0]).toMatch(/seq 2, not after 3/);
    while (sockets.length < 2) await tick(2);
    expect(sockets[1]!.after).toBe(2);

    // `received` falling, even across a reconnect.
    sockets[1]!.hello();
    sockets[1]!.stamped([3, now - 1]);
    expect(errors[1]).toMatch(/stamped earlier/);
    while (sockets.length < 3) await tick(2);

    // A `received` more than five minutes ahead of this clock.
    sockets[2]!.hello();
    sockets[2]!.stamped([3, now + 6 * 60_000]);
    expect(errors[2]).toMatch(/in the future/);
    while (sockets.length < 4) await tick(2);
    sockets[3]!.hello();
    sockets[3]!.stamped([3, now + 60_000]);
    expect(seen).toEqual([1, 2, 3]);
    subscription.close();
  });

  test("connects again at once when the relay closes with 4008 after a large backlog", async () => {
    const { relay, sockets } = setup();
    const seen: number[] = [];
    const retries: number[] = [];
    const subscription = relay.subscribe(account, {
      onEvents: (events) => seen.push(...events.map((event) => event.seq!)),
      onDisconnect: (_error, retryInMs) => retries.push(retryInMs),
      initialBackoffMs: 10_000,
    });
    sockets[0]!.hello(3);
    sockets[0]!.events(1, 2);
    sockets[0]!.emit("close", { code: 4008, reason: "more backlog" });
    while (sockets.length < 2) await tick(1);
    expect(sockets[1]!.after).toBe(2);
    sockets[1]!.hello(3);
    sockets[1]!.events(3);
    expect(seen).toEqual([1, 2, 3]);
    // Not a failure: no backoff, nothing reported.
    expect(retries).toEqual([]);
    subscription.close();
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
    expect(ended).toBeInstanceOf(KilljoyError);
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

describe("reads and appends", () => {
  test("refuse stamps a relay could use to move a delay", async () => {
    const now = Date.now();
    const page = (...stamps: [number, number][]) => () =>
      Response.json({ events: stamps.map(([seq, received]) => envelope(seq, received)), next: 9, more: false });
    const read = (respond: () => Response, after = 0) => setup(respond).relay.fetchEvents(account, { after });

    expect((await read(page([1, now - 5], [2, now]))).events).toHaveLength(2);
    await expect(read(page([1, now]), 1)).rejects.toThrowError(/seq 1, not after 1/);
    await expect(read(page([2, now], [3, now - 1]))).rejects.toThrowError(/stamped earlier/);
    await expect(read(page([1, now + 6 * 60_000]))).rejects.toThrowError(/in the future/);

    const appended = (received: number) => () =>
      Response.json({ accepted: [{ id: envelope(1).id, seq: 1, received }], rejected: [] });
    await setup(appended(now)).relay.appendEvents(account, [envelope(1)]);
    await expect(setup(appended(now + 6 * 60_000)).relay.appendEvents(account, [envelope(1)])).rejects.toThrowError(
      /in the future/,
    );
  });

  test("retries 429 honouring Retry-After and surfaces quota_exceeded without retrying", async () => {
    expect(parseRetryAfterMs("3", 1_000)).toBe(3_000);
    expect(parseRetryAfterMs("9999", 1_000)).toBe(5 * 60_000);
    expect(parseRetryAfterMs(new Date(10_000).toUTCString(), 7_000)).toBe(3_000);
    expect(parseRetryAfterMs("invalid", 1_000)).toBeUndefined();

    // First call returns 429 with Retry-After: 1; second succeeds.
    let calls = 0;
    const { relay } = setup(() => {
      calls += 1;
      if (calls === 1) {
        return Response.json(
          { error: { code: "rate_limited", message: "slow down" } },
          { status: 429, headers: { "retry-after": "1" } },
        );
      }
      return Response.json({ now: 1234 });
    });
    const started = Date.now();
    expect(await relay.time()).toBe(1234);
    expect(calls).toBe(2);
    expect(Date.now() - started).toBeGreaterThanOrEqual(900);

    // 507 quota_exceeded is surfaced immediately as non-retryable RelayError.
    let quotaCalls = 0;
    const quota = setup(() => {
      quotaCalls += 1;
      return Response.json(
        { error: { code: "quota_exceeded", message: "client storage quota exceeded" } },
        { status: 507 },
      );
    });
    const err = await quota.relay.appendEvents(account, [envelope(1)]).catch((e: unknown) => e);
    expect(err).toBeInstanceOf(RelayError);
    expect((err as RelayError).relayCode).toBe("quota_exceeded");
    expect((err as RelayError).status).toBe(507);
    expect((err as RelayError).quota).toBeUndefined();
    expect((err as RelayError).retryable).toBe(false);
    expect(quotaCalls).toBe(1);
  });

  test("says when the apps' and agents' share of the account is full", async () => {
    const full = setup(() =>
      Response.json(
        { error: { code: "quota_exceeded", quota: "limited", message: "the account's apps and agents have used their share" } },
        { status: 507 },
      ),
    );
    const err = (await full.relay.appendEvents(account, [envelope(1)]).catch((e: unknown) => e)) as RelayError;
    expect(err).toBeInstanceOf(RelayError);
    expect(err.quota).toBe("limited");
    expect(err.code).toBe("relay");
    expect(err.retryable).toBe(false);
    expect(err.message).toMatch(/apps and agents have used their share/);
    expect(err.message).toMatch(/revoking apps and agents/);
  });

  test("subscription honours Retry-After on 429 without treating it as revocation", async () => {
    const busy = setup(() =>
      Response.json(
        { error: { code: "rate_limited", message: "slow down" } },
        { status: 429, headers: { "retry-after": "1" } },
      ),
    );
    let reportedRetryMs = 0;
    const sub = busy.relay.subscribe(account, {
      onEvents: () => {},
      initialBackoffMs: 1,
      onDisconnect: (_err, retryInMs) => {
        reportedRetryMs = retryInMs;
      },
    });
    busy.sockets[0]!.emit("error");
    await tick(20);
    // Must not have ended as revoked, and must schedule reconnect >= 1000 ms.
    expect(reportedRetryMs).toBeGreaterThanOrEqual(1_000);
    expect(busy.sockets).toHaveLength(1);
    sub.close();
    expect(await sub.ended).toBeUndefined();
  });
});

test("offers are optional and a lost append reply retries the identical signed HTTP body", async () => {
  const socket = new FakeSocket("");
  const sent: Request[] = [];
  const relay = new RelayClient({
    baseUrl: "https://relay.example",
    identity: Identity.generate(),
    webSocket: () => socket,
    fetch: async (url, init) => {
      const req = new Request(url, init);
      sent.push(req);
      return Response.json(req.method === "GET" ? { streams: [] } : { accepted: [], rejected: [] });
    },
  });
  const sub = relay.subscribe(account, { onEvents: () => {} });
  try {
    socket.hello();
    await relay.listStreams(account);
    expect(sent.length).toBe(1);
    const message = (value: object) => socket.emit("message", { data: JSON.stringify(value) });
    message({ t: "hello", now: Date.now(), head: 0, requests: 1 });
    const refresh = relay.listStreams(account);
    const frame = JSON.parse(socket.sent[0]!);
    expect(frame).toMatchObject({ t: "request", op: "streams", body: "" });
    message({ t: "result", id: 999, status: 0, body: "" });
    message({ t: "result", id: frame.id, status: 200, body: '{"streams":[]}' });
    expect(await refresh).toEqual([]);
    expect(sent.length).toBe(1);
    const append = relay.appendEvents(account, [envelope(1)]);
    const pending = JSON.parse(socket.sent[1]!);
    expect(pending.op).toBe("events");
    sub.close();
    await append;
    expect(sent.length).toBe(2);
    expect(await sent[1]!.text()).toBe(pending.body);
    expect(sent[1]!.headers.get("killjoy-signature")).toBe(pending.signature);
  } finally {
    sub.close();
  }
});
