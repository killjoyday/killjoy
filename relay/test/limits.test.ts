import { runInDurableObject } from "cloudflare:test";
import { env } from "cloudflare:workers";
import { describe, expect, it } from "vitest";
import { redactErrorForLog } from "../src/http";
import worker from "../src/index";
import { limiterKey } from "../src/limits";
import { b64, base32, Identity, newPerson, randomBytes, randomId, RelayClient, signEvent, signGrant, signRevocation } from "./client";
import { addClient, BASE, fetchRelay, newAccount, newStream, rootOf, SIGNUP_TOKEN, sleep } from "./helpers";

/**
 * Deterministic fixed-window RateLimit implementation with a controllable
 * clock, matching Miniflare's RateLimiterObject semantics so tests can verify
 * window rollover and recovery without waiting 60 real seconds.
 */
function createFakeRateLimiter(limit: number, periodMs: number, now: () => number): RateLimit {
  const buckets = new Map<string, { epoch: number; count: number }>();
  return {
    async limit({ key, delta = 1 }) {
      const epoch = Math.floor(now() / periodMs);
      const existing = buckets.get(key);
      const count = existing && existing.epoch === epoch ? existing.count : 0;
      if (count >= limit) return { success: false };
      buckets.set(key, { epoch, count: count + delta });
      return { success: true };
    },
  };
}

function callWorker(customEnv: Env, request: Request): Promise<Response> {
  return worker.fetch(request as Parameters<typeof worker.fetch>[0], customEnv);
}

const newPairingId = () => base32(randomBytes(10));
const box = (n = 64) => b64(randomBytes(n));

describe("per-address edge rate limits", () => {
  it("limits /v1/pairings/* per address, returns 429 with Retry-After, and recovers after the window", async () => {
    let clock = 1_000_000;
    const customEnv: Env = {
      ...env,
      RL_PAIRING: createFakeRateLimiter(3, 10_000, () => clock),
      RL_PAIRING_PERIOD_S: "10" as Env["RL_PAIRING_PERIOD_S"],
    };
    const ip1 = "198.51.100.1";
    const ip2 = "198.51.100.2";
    const id = newPairingId();

    const put = (ip: string) =>
      callWorker(
        customEnv,
        new Request(`${BASE}/v1/pairings/${id}/request`, {
          method: "PUT",
          headers: { "cf-connecting-ip": ip },
          body: JSON.stringify({ box: box() }),
        }),
      );
    const get = (ip: string) =>
      callWorker(
        customEnv,
        new Request(`${BASE}/v1/pairings/${id}/request`, { headers: { "cf-connecting-ip": ip } }),
      );

    expect((await put(ip1)).status).toBe(201);
    expect((await get(ip1)).status).toBe(200);
    expect((await get(ip1)).status).toBe(200);

    // 4th request in the same window is limited.
    const limited = await get(ip1);
    expect(limited.status).toBe(429);
    expect(limited.headers.get("retry-after")).toBe("10");
    expect(limited.headers.get("access-control-expose-headers")).toContain("retry-after");
    expect(await limited.json()).toEqual({ error: { code: "rate_limited", message: expect.any(String) } });

    // Another address is unaffected.
    expect((await get(ip2)).status).toBe(200);

    // GET /v1/time is unaffected for the limited address.
    const timeRes = await callWorker(
      customEnv,
      new Request(`${BASE}/v1/time`, { headers: { "cf-connecting-ip": ip1 } }),
    );
    expect(timeRes.status).toBe(200);

    // After the window advances, ip1 recovers.
    clock += 10_000;
    expect((await get(ip1)).status).toBe(200);
  });

  it("limits account creation per address and recovers after the window", async () => {
    let clock = 2_000_000;
    const customEnv: Env = {
      ...env,
      RL_SIGNUP: createFakeRateLimiter(2, 60_000, () => clock),
      RL_SIGNUP_PERIOD_S: "60" as Env["RL_SIGNUP_PERIOD_S"],
    };
    const ip1 = "198.51.100.10";
    const ip2 = "198.51.100.11";

    const createFrom = async (ip: string) => {
      const root = await Identity.generate();
      const account = randomId("a_");
      const me = await newPerson();
      const grant = await signGrant(root, root, {
        account,
        person: me.person,
        person_key: me.person_key,
        personSigner: me.signer,
        kind: "device",
        streams: { "*": ["append", "read"] },
        issue: true,
      });
      const client = new RelayClient(BASE, root, (req) => {
        const headers = new Headers(req.headers);
        headers.set("cf-connecting-ip", ip);
        return callWorker(customEnv, new Request(req, { headers }));
      });
      const body = JSON.stringify({ account, root_grant: grant, signup_token: SIGNUP_TOKEN });
      const authHeaders = await client.authHeaders("POST", "/v1/accounts", new TextEncoder().encode(body));
      return callWorker(
        customEnv,
        new Request(`${BASE}/v1/accounts`, {
          method: "POST",
          headers: { ...authHeaders, "content-type": "application/json", "cf-connecting-ip": ip },
          body,
        }),
      );
    };

    expect((await createFrom(ip1)).status).toBe(201);
    expect((await createFrom(ip1)).status).toBe(201);

    const limited = await createFrom(ip1);
    expect(limited.status).toBe(429);
    expect(limited.headers.get("retry-after")).toBe("60");
    expect(await limited.json()).toEqual({ error: { code: "rate_limited", message: expect.any(String) } });

    // A second address can still create an account.
    expect((await createFrom(ip2)).status).toBe(201);

    // After the window advances, ip1 recovers.
    clock += 60_000;
    expect((await createFrom(ip1)).status).toBe(201);
  });

  it("limits failed authentication per address without counting or blocking authenticated requests", async () => {
    let clock = 3_000_000;
    const customEnv: Env = {
      ...env,
      RL_AUTH_FAIL: createFakeRateLimiter(4, 60_000, () => clock),
      RL_AUTH_FAIL_PERIOD_S: "60" as Env["RL_AUTH_FAIL_PERIOD_S"],
    };
    const ip = "198.51.100.20";
    const t = await newAccount();
    const revoked = await addClient(t, rootOf(t), { kind: "app" });
    await t.client.revoke(t.account, await signRevocation(t.root, t.account, revoked.identity.client));
    const stranger = await Identity.generate();

    const fetchWithIp = (req: Request) => {
      const headers = new Headers(req.headers);
      headers.set("cf-connecting-ip", ip);
      return callWorker(customEnv, new Request(req, { headers }));
    };

    const goodClient = new RelayClient(BASE, t.root, fetchWithIp);
    const revokedClient = new RelayClient(BASE, revoked.identity, fetchWithIp);
    const strangerClient = new RelayClient(BASE, stranger, fetchWithIp);

    // 10 authenticated requests do not consume any of the 4 auth-fail slots.
    for (let i = 0; i < 10; i++) {
      expect((await goodClient.getAccount(t.account)).status).toBe(200);
    }

    // Failure 1: missing auth headers (rejected at Worker edge).
    expect((await fetchWithIp(new Request(`${BASE}/v1/accounts/${t.account}`))).status).toBe(401);

    // Failure 2: bad signature.
    const wrongSigHeaders = await t.client.authHeaders("GET", `/v1/accounts/${t.account}/grants`, new Uint8Array());
    expect(
      (await fetchWithIp(new Request(`${BASE}/v1/accounts/${t.account}`, { headers: wrongSigHeaders }))).status,
    ).toBe(401);

    // Failure 3: unknown client.
    expect((await strangerClient.getAccount(t.account)).status).toBe(401);

    // Failure 4: revoked client.
    expect((await revokedClient.getAccount(t.account)).status).toBe(401);

    // Failure 5: over limit -> 429 with Retry-After.
    const limited = await revokedClient.getAccount(t.account);
    expect(limited.status).toBe(429);
    expect(limited.body).toEqual({ error: { code: "rate_limited", message: expect.any(String) } });

    const limitedRaw = await fetchWithIp(new Request(`${BASE}/v1/accounts/${t.account}`));
    expect(limitedRaw.status).toBe(429);
    expect(limitedRaw.headers.get("retry-after")).toBe("60");

    // Authenticated requests from the SAME address still succeed!
    expect((await goodClient.getAccount(t.account)).status).toBe(200);

    // After the window advances, the address recovers (returns 401 again instead of 429).
    clock += 60_000;
    expect((await revokedClient.getAccount(t.account)).status).toBe(401);
  });

  it("enforces the real Wrangler RateLimit binding end-to-end", async () => {
    const ip = "203.0.113.55";
    const id = newPairingId();
    // Exhaust the high test-environment binding (100_000/60s) in a single delta call.
    const exhausted = await env.RL_PAIRING.limit({ key: limiterKey(ip), delta: 100_000 });
    expect(exhausted.success).toBe(true);

    const response = await fetchRelay(
      new Request(`${BASE}/v1/pairings/${id}/request`, { headers: { "cf-connecting-ip": ip } }),
    );
    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("60");
    expect(await response.json()).toEqual({ error: { code: "rate_limited", message: expect.any(String) } });
  });
});

describe("per-client append rate limit", () => {
  it("caps events appended per client per window, isolates clients, and recovers", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const other = await addClient(t, rootOf(t), { streams: { [stream]: ["append", "read"] } });

    const stub = env.ACCOUNT.getByName(t.account);
    await runInDurableObject(stub, (account) => {
      account.limitsOverride = { appendRateEvents: 5, appendRateWindowMs: 150 };
    });

    const batch1 = [await signEvent(t.root, { stream }), await signEvent(t.root, { stream }), await signEvent(t.root, { stream })];
    const batch2 = [await signEvent(t.root, { stream }), await signEvent(t.root, { stream })];
    expect((await t.client.append(t.account, batch1)).status).toBe(200);
    expect((await t.client.append(t.account, batch2)).status).toBe(200);

    // 6th event in the same window is refused with 429 and Retry-After.
    const overEvent = await signEvent(t.root, { stream });
    const overBody = JSON.stringify({ events: [overEvent] });
    const overPath = `/v1/accounts/${t.account}/events`;
    const overHeaders = await t.client.authHeaders("POST", overPath, new TextEncoder().encode(overBody));
    const limited = await fetchRelay(
      new Request(BASE + overPath, {
        method: "POST",
        headers: { ...overHeaders, "content-type": "application/json" },
        body: overBody,
      }),
    );
    expect(limited.status).toBe(429);
    expect(Number(limited.headers.get("retry-after"))).toBeGreaterThanOrEqual(1);
    expect(await limited.json()).toEqual({ error: { code: "rate_limited", message: expect.any(String) } });

    // Another client on the same account is not affected.
    expect((await other.client.append(t.account, [await signEvent(other.identity, { stream })])).status).toBe(200);

    // After the window passes, the first client recovers and the event is accepted.
    await sleep(180);
    const recovered = await t.client.append(t.account, [overEvent]);
    expect(recovered.status).toBe(200);
    expect(recovered.body.accepted).toHaveLength(1);
  });
});

describe("storage byte quotas", () => {
  it("refuses appends over per-client quota atomically, allows retries and non-growing slot replacements", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const other = await addClient(t, rootOf(t), { streams: { [stream]: ["append", "read"] } });

    const slot = b64(randomBytes(16));
    const e1 = await signEvent(t.root, { stream, slot, body: randomBytes(120) });
    const e2 = await signEvent(t.root, { stream, body: randomBytes(120) });
    expect((await t.client.append(t.account, [e1, e2])).status).toBe(200);

    // Read the exact stored byte count for t.root and set maxClientBytes to allow no further growth.
    const stub = env.ACCOUNT.getByName(t.account);
    const storedBytes = await runInDurableObject(stub, (account, state) => {
      const row = state.storage.sql
        .exec<{ bytes: number; events: number }>(
          "SELECT bytes, events FROM client_usage WHERE sender = ?",
          t.root.client,
        )
        .one();
      const total = state.storage.sql.exec<{ total_bytes: number; seq: number }>("SELECT total_bytes, seq FROM quota_state WHERE id = 1").one();
      expect(row.events).toBe(2);
      expect(total.total_bytes).toBe(row.bytes);
      expect(total.seq).toBe(2);
      // Room for 100 more bytes (less than one new ~450-byte event).
      account.limitsOverride = { maxClientBytes: row.bytes + 100, maxAccountBytes: row.bytes * 20, maxLimitedBytes: row.bytes * 10 };
      return row.bytes;
    });
    expect(storedBytes).toBeGreaterThan(0);

    // A batch that crosses the client quota is refused atomically with 507 quota_exceeded.
    const e3 = await signEvent(t.root, { stream, body: randomBytes(120) });
    const refused = await t.client.append(t.account, [e3]);
    expect(refused.status).toBe(507);
    expect(refused.body).toEqual({
      error: { code: "quota_exceeded", quota: "client", message: expect.stringContaining("this device") },
    });

    // Nothing was written and seq did not advance.
    expect((await t.client.read(t.account)).body.events).toHaveLength(2);

    // Idempotent retry of an existing event ID still succeeds at quota.
    const retry = await t.client.append(t.account, [e2]);
    expect(retry.status).toBe(200);
    expect(retry.body.accepted).toHaveLength(1);
    expect(retry.body.accepted[0].seq).toBe(2);

    // A slot replacement that does not grow storage (smaller body) still succeeds at quota.
    const smallerReplacement = await signEvent(t.root, { stream, slot, body: randomBytes(40) });
    const replaced = await t.client.append(t.account, [smallerReplacement]);
    expect(replaced.status).toBe(200);
    expect(replaced.body.accepted).toHaveLength(1);

    // A slot replacement that grows past the client quota is refused.
    const largerReplacement = await signEvent(t.root, { stream, slot, body: randomBytes(400) });
    const tooBig = await t.client.append(t.account, [largerReplacement]);
    expect(tooBig.status).toBe(507);
    expect(tooBig.body.error.code).toBe("quota_exceeded");

    // Another client in the same account is still under its own client quota and account quota.
    const otherEvent = await signEvent(other.identity, { stream, body: randomBytes(120) });
    expect((await other.client.append(t.account, [otherEvent])).status).toBe(200);
  });

  it("refuses appends over the devices' share across multiple devices and rolls back multi-event batches", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const tablet = await addClient(t, rootOf(t), { kind: "device", streams: { [stream]: ["append", "read"] } });

    const e1 = await signEvent(t.root, { stream, body: randomBytes(200) });
    expect((await t.client.append(t.account, [e1])).status).toBe(200);

    const stub = env.ACCOUNT.getByName(t.account);
    await runInDurableObject(stub, (account, state) => {
      const { total_bytes } = state.storage.sql
        .exec<{ total_bytes: number }>("SELECT total_bytes FROM quota_state WHERE id = 1")
        .one();
      // Devices may hold roughly one more event, not two.
      account.limitsOverride = {
        maxClientBytes: total_bytes * 10,
        maxLimitedBytes: total_bytes * 10,
        maxAccountBytes: total_bytes * 10 + Math.floor(total_bytes * 2.4),
      };
    });

    // A two-event batch from the tablet where event 1 would fit but event 2
    // crosses the devices' share must be rolled back completely.
    const b1 = await signEvent(tablet.identity, { stream, body: randomBytes(200) });
    const b2 = await signEvent(tablet.identity, { stream, body: randomBytes(200) });
    const refused = await tablet.client.append(t.account, [b1, b2]);
    expect(refused.status).toBe(507);
    expect(refused.body).toEqual({
      error: { code: "quota_exceeded", quota: "devices", message: expect.stringContaining("devices") },
    });
    expect((await t.client.read(t.account)).body.events.map((e: { id: string }) => e.id)).toEqual([e1.id]);

    // A single event that fits succeeds.
    expect((await tablet.client.append(t.account, [b1])).status).toBe(200);
    // The next single event exceeds the devices' share.
    expect((await tablet.client.append(t.account, [b2])).status).toBe(507);
  });

  it("backfills quota counters transparently for pre-existing accounts or after a rollback", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const e1 = await signEvent(t.root, { stream, body: randomBytes(150) });
    const e2 = await signEvent(t.root, { stream, body: randomBytes(150) });
    expect((await t.client.append(t.account, [e1, e2])).status).toBe(200);

    const stub = env.ACCOUNT.getByName(t.account);
    await runInDurableObject(stub, (account, state) => {
      const actual = state.storage.sql
        .exec<{ bytes: number }>("SELECT SUM(LENGTH(CAST(envelope AS BLOB))) AS bytes FROM events")
        .one().bytes;
      // Simulate an account created before quota tables existed.
      state.storage.sql.exec("DROP TABLE quota_state");
      state.storage.sql.exec("DROP TABLE client_usage");
      account.limitsOverride = { maxClientBytes: actual + 50, maxAccountBytes: actual * 10, maxLimitedBytes: actual };
    });

    // Next append rebuilds counters from events and immediately enforces the quota.
    const e3 = await signEvent(t.root, { stream, body: randomBytes(150) });
    const refused = await t.client.append(t.account, [e3]);
    expect(refused.status).toBe(507);
    expect(refused.body.error).toMatchObject({ code: "quota_exceeded", quota: "client" });
  });
});

describe("URL redaction in error logs (decision J)", () => {
  it("strips query strings containing WebSocket signatures from logged errors", () => {
    const err = new Error(
      "failed on https://relay.test/v1/accounts/a_123/subscribe?after=5&killjoy_client=c_abc&killjoy_time=123&killjoy_sig=SUPER_SECRET_SIG",
    );
    const logged = redactErrorForLog(err);
    expect(logged).not.toContain("SUPER_SECRET_SIG");
    expect(logged).not.toContain("killjoy_sig");
    expect(logged).toContain("/subscribe?[redacted]");
  });
});
