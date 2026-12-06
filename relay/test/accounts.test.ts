import { describe, expect, it } from "vitest";
import {
  type Envelope,
  type GrantFields,
  type StreamOp,
  Identity,
  RelayClient,
  randomId,
  signEvent,
  signGrant,
  signRevocation,
  b64,
  randomBytes,
} from "./client";
import { BASE, SIGNUP_TOKEN, addClient, fetchRelay, newAccount, newStream, rootOf, sleep } from "./helpers";

describe("time, CORS and routing", () => {
  it("tells the time without authentication", async () => {
    const response = await fetchRelay(new Request(`${BASE}/v1/time`));
    expect(response.status).toBe(200);
    const { now } = (await response.json()) as { now: number };
    expect(Math.abs(now - Date.now())).toBeLessThan(5000);
    expect(response.headers.get("access-control-allow-origin")).toBe("*");
  });

  it("answers CORS preflight", async () => {
    const response = await fetchRelay(new Request(`${BASE}/v1/accounts/x/events`, { method: "OPTIONS" }));
    expect(response.status).toBe(204);
    expect(response.headers.get("access-control-allow-headers")).toContain("mast-signature");
    expect(response.headers.get("access-control-allow-methods")).toContain("PUT");
  });

  it("uses the protocol's error shape for unknown routes", async () => {
    const response = await fetchRelay(new Request(`${BASE}/v1/nothing`));
    expect(response.status).toBe(404);
    expect(await response.json()).toEqual({ error: { code: "not_found", message: expect.any(String) } });
    expect(response.headers.get("access-control-allow-origin")).toBe("*");
  });
});

describe("accounts", () => {
  it("creates an account and reads it back", async () => {
    const t = await newAccount();
    expect(t.created.body).toEqual({ account: t.account, roots: [t.root.signKey], created_at: expect.any(Number) });
    const reply = await t.client.getAccount(t.account);
    expect(reply).toEqual({ status: 200, body: t.created.body });
  });

  it("requires the signup token", async () => {
    const t = await newAccount();
    const other = randomId("a_");
    const grant = await signGrant(t.root, t.root, { account: other, person: t.person, kind: "device", streams: { "*": ["append", "read"] }, issue: true });
    expect((await t.client.createAccount(other, grant, "wrong")).body.error.code).toBe("forbidden");
    expect((await t.client.createAccount(other, grant)).status).toBe(403);
    expect((await t.client.createAccount(other, grant, SIGNUP_TOKEN)).status).toBe(201);
  });

  it("refuses to create an account twice", async () => {
    const t = await newAccount();
    const reply = await t.client.createAccount(t.account, t.rootGrant, SIGNUP_TOKEN);
    expect(reply.status).toBe(409);
    expect(reply.body.error.code).toBe("conflict");
  });

  it("requires the request to be signed by the root key", async () => {
    const account = randomId("a_");
    const person = randomId("p_");
    const root = await Identity.generate();
    const other = await Identity.generate();
    const grant = await signGrant(root, root, { account, person, kind: "device", streams: { "*": ["append", "read"] }, issue: true });
    const reply = await new RelayClient(BASE, other, fetchRelay).createAccount(account, grant, SIGNUP_TOKEN);
    expect(reply.status).toBe(401);
    // Nothing was created.
    expect((await new RelayClient(BASE, root, fetchRelay).getAccount(account)).status).toBe(404);
  });

  it("rejects a root grant signed by another key", async () => {
    const account = randomId("a_");
    const root = await Identity.generate();
    const other = await Identity.generate();
    const grant = await signGrant(root, root, { account, person: randomId("p_"), kind: "device", streams: {} });
    const forged = `${grant.split(".")[0]}.${(await signGrant(other, root, { account, person: randomId("p_"), kind: "device", streams: {} })).split(".")[1]}`;
    const reply = await new RelayClient(BASE, root, fetchRelay).createAccount(account, forged, SIGNUP_TOKEN);
    expect(reply.status).toBe(403);
  });

  it("rejects a grant whose client id is not derived from its key", async () => {
    const account = randomId("a_");
    const root = await Identity.generate();
    const payload = {
      v: 1, account, client: (await Identity.generate()).client, sign_key: root.signKey, enc_key: root.encKey,
      kind: "device", person: randomId("p_"), streams: {}, issue: true, issued_at: Date.now(), expires_at: null,
      issuer: root.client,
    };
    payload.issuer = payload.client;
    const grant = await root.signValue("mast/grant/v1", payload);
    const reply = await new RelayClient(BASE, root, fetchRelay).createAccount(account, grant, SIGNUP_TOKEN);
    expect(reply.status).toBe(400);
    expect(reply.body.error.message).toContain("client");
  });

  it("returns not_found for an unknown account", async () => {
    const t = await newAccount();
    expect((await t.client.getAccount(randomId("a_"))).status).toBe(404);
  });
});

describe("request authentication", () => {
  it("rejects a bad signature", async () => {
    const t = await newAccount();
    const headers = await t.client.authHeaders("GET", `/v1/accounts/${t.account}/grants`, new Uint8Array());
    const response = await fetchRelay(new Request(`${BASE}/v1/accounts/${t.account}`, { headers }));
    expect(response.status).toBe(401);
  });

  it("rejects a body that doesn't match the signature", async () => {
    const t = await newAccount();
    const path = `/v1/accounts/${t.account}/grants`;
    const headers = await t.client.authHeaders("POST", path, new TextEncoder().encode('{"grant":"a"}'));
    const response = await fetchRelay(new Request(BASE + path, { method: "POST", headers, body: '{"grant":"b"}' }));
    expect(response.status).toBe(401);
  });

  it("rejects a time more than 5 minutes off", async () => {
    const t = await newAccount();
    const path = `/v1/accounts/${t.account}`;
    expect((await t.client.call("GET", path, undefined, { time: Date.now() - 6 * 60_000 })).status).toBe(401);
    expect((await t.client.call("GET", path, undefined, { time: Date.now() + 6 * 60_000 })).status).toBe(401);
    expect((await t.client.call("GET", path, undefined, { time: Date.now() - 4 * 60_000 })).status).toBe(200);
  });

  it("rejects an unknown client and missing headers", async () => {
    const t = await newAccount();
    const stranger = new RelayClient(BASE, await Identity.generate(), fetchRelay);
    const reply = await stranger.getAccount(t.account);
    expect(reply.status).toBe(401);
    expect(reply.body.error.code).toBe("unauthenticated");
    expect((await fetchRelay(new Request(`${BASE}/v1/accounts/${t.account}`))).status).toBe(401);
  });
});

describe("grants", () => {
  it("registers grants and lists them", async () => {
    const t = await newAccount();
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true, streams: { "*": ["append", "read"] } });
    const app = await addClient(t, device, { kind: "app" });
    expect((await app.client.getAccount(t.account)).status).toBe(200);

    const list = await app.client.listGrants(t.account);
    expect(list.status).toBe(200);
    expect(list.body.grants.map((g: { grant: string }) => g.grant)).toEqual([t.rootGrant, device.grant, app.grant]);
    expect(list.body.grants[0].registered_at).toEqual(expect.any(Number));
    expect(list.body.revocations).toEqual([]);
  });

  it("is idempotent", async () => {
    const t = await newAccount();
    const app = await addClient(t, rootOf(t), {});
    const again = await t.client.registerGrant(t.account, app.grant);
    expect(again.status).toBe(200);
    const list = await t.client.listGrants(t.account);
    expect(list.body.grants).toHaveLength(2);
    expect(again.body.registered_at).toBe(list.body.grants[1].registered_at);
  });

  it("only accepts grants from devices that may issue", async () => {
    const t = await newAccount();
    const app = await addClient(t, rootOf(t), { kind: "app" });
    await addClient(t, app, {}, 403);
    const device = await addClient(t, rootOf(t), { kind: "device", issue: false });
    await addClient(t, device, {}, 403);
  });

  it("lets only a device grant with every right carry issue", async () => {
    const t = await newAccount();
    const all: Record<string, StreamOp[]> = { "*": ["append", "read"] };
    const full = { add_block: { max_retire_ms: null }, add_allow: true, retire: true };
    // Each of these could hand out a grant wider than itself.
    const narrower: Partial<GrantFields>[] = [
      { kind: "app", streams: { ...all }, rules: full },
      { kind: "agent", streams: { ...all }, rules: full },
      { kind: "device", streams: { "*": ["read"] }, rules: full },
      { kind: "device", streams: {}, rules: full },
      { kind: "device", streams: { ...all }, rules: { ...full, add_block: { max_retire_ms: 3600000 } } },
      { kind: "device", streams: { ...all }, rules: { ...full, add_allow: false } },
      { kind: "device", streams: { ...all }, rules: { add_allow: true, retire: true } },
      { kind: "device", streams: { ...all }, rules: null },
    ];
    for (const fields of narrower) {
      await addClient(t, rootOf(t), { ...fields, issue: true }, 400);
      await addClient(t, rootOf(t), { ...fields, rules: fields.rules ?? undefined, issue: false }, 201);
    }
    const device = await addClient(t, rootOf(t), { kind: "device", streams: { ...all }, rules: full, issue: true });
    await addClient(t, device, {}, 201);
  });

  it("lets only the root issue a grant for another person", async () => {
    const t = await newAccount();
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true, streams: { "*": ["append", "read"] } });
    const partner = randomId("p_");
    // A device can't make itself a client that speaks for someone else.
    await addClient(t, device, { person: partner }, 403);
    await addClient(t, device, { kind: "device", issue: true, streams: { "*": ["append", "read"] }, person: partner }, 403);
    // The root is where people are added. Their devices then issue for them only.
    const partnerPhone = await addClient(t, rootOf(t), {
      kind: "device",
      issue: true,
      streams: { "*": ["append", "read"] },
      person: partner,
    });
    await addClient(t, partnerPhone, { person: partner }, 201);
    await addClient(t, partnerPhone, { person: t.person }, 403);
  });

  it("rejects a grant signed by someone other than its issuer", async () => {
    const t = await newAccount();
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true });
    const subject = await Identity.generate();
    const grant = await signGrant(device.identity, subject, { account: t.account, person: t.person, kind: "app", streams: {} });
    const forgedSig = (await signGrant(subject, subject, { account: t.account, person: t.person, kind: "app", streams: {} })).split(".")[1];
    const reply = await t.client.registerGrant(t.account, `${grant.split(".")[0]}.${forgedSig}`);
    expect(reply.status).toBe(403);
  });

  it("rejects a self-issued grant whose key is not a root", async () => {
    const t = await newAccount();
    const other = await Identity.generate();
    const grant = await signGrant(other, other, { account: t.account, person: t.person, kind: "device", streams: { "*": ["append", "read"] }, issue: true });
    expect((await t.client.registerGrant(t.account, grant)).status).toBe(403);
  });

  it("rejects a grant for another account and malformed grants", async () => {
    const t = await newAccount();
    const subject = await Identity.generate();
    const grant = await signGrant(t.root, subject, { account: randomId("a_"), person: t.person, kind: "app", streams: {} });
    expect((await t.client.registerGrant(t.account, grant)).status).toBe(400);
    expect((await t.client.registerGrant(t.account, "not-a-grant")).status).toBe(400);
    expect((await t.client.registerGrant(t.account, `${b64(randomBytes(10))}.${b64(randomBytes(64))}`)).status).toBe(400);
  });

  it("rejects expired grants, and stops honouring a grant when it expires", async () => {
    const t = await newAccount();
    await addClient(t, rootOf(t), { expires_at: Date.now() - 1 }, 403);
    const app = await addClient(t, rootOf(t), { expires_at: Date.now() + 1000 });
    expect((await app.client.getAccount(t.account)).status).toBe(200);
    await sleep(1100);
    expect((await app.client.getAccount(t.account)).status).toBe(401);
  });

  it("accepts chains of up to 4 grants", async () => {
    const t = await newAccount();
    const device = { kind: "device" as const, issue: true };
    const d1 = await addClient(t, rootOf(t), device);
    const d2 = await addClient(t, d1, device);
    const d3 = await addClient(t, d2, device); // root → d1 → d2 → d3: 4 grants
    expect((await d3.client.getAccount(t.account)).status).toBe(200);
    const tooLong = await addClient(t, d3, device, 403);
    expect((await tooLong.client.getAccount(t.account)).status).toBe(401);
  });

  it("invalidates a whole chain when an issuer's grant expires before the child is registered", async () => {
    const t = await newAccount();
    const d1 = await addClient(t, rootOf(t), { kind: "device", issue: true, expires_at: Date.now() + 1000 });
    const subject = await Identity.generate();
    const grant = await signGrant(d1.identity, subject, { account: t.account, person: t.person, kind: "app", streams: {} });
    await sleep(1100);
    expect((await t.client.registerGrant(t.account, grant)).status).toBe(403);
  });

  it("applies only the most recently registered valid grant for a client", async () => {
    const t = await newAccount();
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true, streams: { "*": ["append", "read"] } });
    // Narrow the device with a newer temporary grant that removes `issue` and stream access.
    const narrowed = await signGrant(t.root, device.identity, {
      account: t.account,
      person: t.person,
      kind: "device",
      issue: false,
      streams: {},
      expires_at: Date.now() + 1000,
    });
    expect((await t.client.registerGrant(t.account, narrowed)).status).toBe(201);
    // While the narrowed grant is valid, the device cannot issue grants or revocations.
    await addClient(t, device, {}, 403);
    const victim = await addClient(t, rootOf(t), {});
    expect((await device.client.revoke(t.account, await signRevocation(device.identity, t.account, victim.identity.client))).status).toBe(403);

    // Once the narrowed grant expires, the older grant applies again.
    await sleep(1100);
    await addClient(t, device, {}, 201);
  });
});

describe("revocations", () => {
  it("stops a revoked client at once but keeps grants it registered before", async () => {
    const t = await newAccount();
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true });
    const app = await addClient(t, device, {});
    const lateSubject = await Identity.generate();
    const lateGrant = await signGrant(device.identity, lateSubject, { account: t.account, person: t.person, kind: "app", streams: {} });
    // A grant registered in the same millisecond as its issuer's revocation
    // counts as registered after it. The test clock only moves on timers.
    await sleep(2);

    const revocation = await signRevocation(t.root, t.account, device.identity.client);
    const reply = await t.client.revoke(t.account, revocation);
    expect(reply.status).toBe(201);
    expect((await t.client.revoke(t.account, revocation)).body.registered_at).toBe(reply.body.registered_at);

    expect((await device.client.getAccount(t.account)).status).toBe(401);
    // The app's grant was registered before the revocation, so it stays valid.
    expect((await app.client.getAccount(t.account)).status).toBe(200);
    // A grant the revoked device signed but nobody registered in time is refused.
    expect((await t.client.registerGrant(t.account, lateGrant)).status).toBe(403);

    const list = await t.client.listGrants(t.account);
    expect(list.body.revocations).toEqual([{ revocation, registered_at: reply.body.registered_at }]);
  });

  it("lets only a root revoke a root or register a grant for it", async () => {
    const t = await newAccount();
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true });
    // A stolen device that may issue can't take the account from its root.
    const revocation = await signRevocation(device.identity, t.account, t.root.client);
    expect((await device.client.revoke(t.account, revocation)).status).toBe(403);
    // Nor replace the root's grant with a narrower one, which as the newest would apply.
    const narrower = await signGrant(device.identity, t.root, { account: t.account, person: t.person, kind: "device", streams: {} });
    expect((await device.client.registerGrant(t.account, narrower)).status).toBe(403);
    expect((await t.client.getAccount(t.account)).status).toBe(200);
    // The root can still revoke the device.
    expect((await t.client.revoke(t.account, await signRevocation(t.root, t.account, device.identity.client))).status).toBe(201);
  });

  it("takes effect when registered, however far back revoked_at is dated", async () => {
    const t = await newAccount();
    const stream = await newStream(t);
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true, streams: { "*": ["append", "read"] } });
    // The device issues a grant and sends an event (think of a block).
    const app = await addClient(t, device, {});
    const block = await signEvent(device.identity, { stream });
    expect((await device.client.append(t.account, [block])).body.accepted).toHaveLength(1);

    // It is then revoked with a revoked_at from before any of that.
    const reply = await t.client.revoke(t.account, await signRevocation(t.root, t.account, device.identity.client, 0));
    expect(reply.status).toBe(201);

    // The revocation stops the device from now on, and unmakes nothing:
    // the grant it issued is still valid and its event is still served.
    expect((await device.client.getAccount(t.account)).status).toBe(401);
    expect((await app.client.getAccount(t.account)).status).toBe(200);
    const read = await t.client.read(t.account);
    expect(read.body.events.map((e: Envelope) => e.id)).toEqual([block.id]);
    expect(read.body.events[0].received).toBeLessThan(reply.body.registered_at + 1);
  });

  it("only accepts revocations from issuing devices, signed by them", async () => {
    const t = await newAccount();
    const app = await addClient(t, rootOf(t), {});
    const plainDevice = await addClient(t, rootOf(t), { kind: "device", issue: false });
    const victim = await addClient(t, rootOf(t), {});
    expect((await app.client.revoke(t.account, await signRevocation(app.identity, t.account, victim.identity.client))).status).toBe(403);
    expect(
      (await plainDevice.client.revoke(t.account, await signRevocation(plainDevice.identity, t.account, victim.identity.client))).status,
    ).toBe(403);

    const forged = await signRevocation(app.identity, t.account, victim.identity.client);
    const payload = JSON.parse(atob(forged.split(".")[0]!.replace(/-/g, "+").replace(/_/g, "/")));
    payload.issuer = t.root.client;
    const reissued = await app.identity.signValue("mast/revoke/v1", payload); // claims the root, signed by the app
    expect((await app.client.revoke(t.account, reissued)).status).toBe(403);
    expect((await victim.client.getAccount(t.account)).status).toBe(200);
  });
});
