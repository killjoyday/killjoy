import { describe, expect, it } from "vitest";
import {
  type Envelope,
  type GrantFields,
  type StreamOp,
  Identity,
  RelayClient,
  randomId,
  signEvent,
  newPerson,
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
    expect(response.headers.get("access-control-allow-headers")).toContain("killjoy-signature");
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
    const grant = await signGrant(t.root, t.root, {
      account: other,
      ...t.who,
      personSigner: t.me.signer,
      kind: "device",
      streams: { "*": ["append", "read"] },
      issue: true,
    });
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
    const me = await newPerson();
    const root = await Identity.generate();
    const other = await Identity.generate();
    const grant = await signGrant(root, root, {
      account,
      person: me.person,
      person_key: me.person_key,
      personSigner: me.signer,
      kind: "device",
      streams: { "*": ["append", "read"] },
      issue: true,
    });
    const reply = await new RelayClient(BASE, other, fetchRelay).createAccount(account, grant, SIGNUP_TOKEN);
    expect(reply.status).toBe(401);
    // Nothing was created.
    expect((await new RelayClient(BASE, root, fetchRelay).getAccount(account)).status).toBe(404);
  });

  it("rejects a root grant signed by another key", async () => {
    const account = randomId("a_");
    const root = await Identity.generate();
    const other = await Identity.generate();
    const me = await newPerson();
    const fields = { account, person: me.person, person_key: me.person_key, personSigner: me.signer, kind: "device" as const, streams: {} };
    const [payload, , personSig] = (await signGrant(root, root, fields)).split(".");
    const forged = `${payload}.${(await signGrant(other, root, fields)).split(".")[1]}.${personSig}`;
    const reply = await new RelayClient(BASE, root, fetchRelay).createAccount(account, forged, SIGNUP_TOKEN);
    expect(reply.status).toBe(403);
  });

  it("rejects a grant whose client id is not derived from its key", async () => {
    const account = randomId("a_");
    const root = await Identity.generate();
    const payload = {
      v: 2, account, client: (await Identity.generate()).client, sign_key: root.signKey, enc_key: root.encKey,
      kind: "device", person: randomId("p_"), streams: {}, issue: true, issued_at: Date.now(), expires_at: null,
      issuer: root.client,
    };
    payload.issuer = payload.client;
    const grant = await root.signValue("killjoy/grant/v2", payload);
    const reply = await new RelayClient(BASE, root, fetchRelay).createAccount(account, grant, SIGNUP_TOKEN);
    expect(reply.status).toBe(400);
    expect(reply.body.error.message).toContain("client");
  });

  it("account creation needs a person-signed version 2 root grant", async () => {
    const account = randomId("a_");
    const me = await newPerson();
    const root = await Identity.generate();
    const client = new RelayClient(BASE, root, fetchRelay);
    const fields = {
      account,
      person: me.person,
      person_key: me.person_key,
      kind: "device" as const,
      streams: { "*": ["append", "read"] as StreamOp[] },
      issue: true,
    };
    // Without the person's signature.
    const unsigned = await client.createAccount(account, await signGrant(root, root, fields), SIGNUP_TOKEN);
    expect(unsigned.status).toBe(400);
    // Signed by a key that isn't the person's.
    const stranger = await newPerson();
    const wrong = await client.createAccount(account, await signGrant(root, root, { ...fields, personSigner: stranger.signer }), SIGNUP_TOKEN);
    expect(wrong.status).toBe(400);
    // In the old format.
    const old = await signGrant(root, root, { ...fields, v: 1, person: randomId("p_"), person_key: null });
    expect((await client.createAccount(account, old, SIGNUP_TOKEN)).status).toBe(400);
    expect((await client.getAccount(account)).status).toBe(404);
    const created = await client.createAccount(account, await signGrant(root, root, { ...fields, personSigner: me.signer }), SIGNUP_TOKEN);
    expect(created.status).toBe(201);
  });

  it("returns not_found for an unknown account", async () => {
    const t = await newAccount();
    expect((await t.client.getAccount(randomId("a_"))).status).toBe(404);
  });

  describe("signup tickets", () => {
    const PKCS8_ED25519_PREFIX = new Uint8Array([
      0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
    ]);
    const KEY1_SEED = new Uint8Array(32).fill(0x11);
    const KEY2_SEED = new Uint8Array(32).fill(0x22);
    const UNKNOWN_SEED = new Uint8Array(32).fill(0x33);
    const enc = new TextEncoder();

    async function signTicket(
      seed: Uint8Array,
      payload: Record<string, unknown>,
    ): Promise<string> {
      const pkcs8 = new Uint8Array(PKCS8_ED25519_PREFIX.length + 32);
      pkcs8.set(PKCS8_ED25519_PREFIX, 0);
      pkcs8.set(seed, PKCS8_ED25519_PREFIX.length);
      const priv = await crypto.subtle.importKey("pkcs8", pkcs8, { name: "Ed25519" }, false, ["sign"]);
      const payloadB64 = b64(enc.encode(JSON.stringify(payload)));
      const sig = new Uint8Array(await crypto.subtle.sign("Ed25519", priv, enc.encode(`killjoy/signup/v1\n${payloadB64}`)));
      return `${payloadB64}.${b64(sig)}`;
    }

    async function makeRootGrant(account: string) {
      const me = await newPerson();
      const root = await Identity.generate();
      const grant = await signGrant(root, root, {
        account,
        person: me.person,
        person_key: me.person_key,
        personSigner: me.signer,
        kind: "device",
        streams: { "*": ["append", "read"] },
        issue: true,
      });
      return { root, grant, client: new RelayClient(BASE, root, fetchRelay) };
    }

    const baseSub = () => `u_${"a".repeat(26)}`;
    const randomJti = () => b64(randomBytes(16));

    it("admits a valid signup ticket signed by any key in SIGNUP_TICKET_KEYS", async () => {
      for (const seed of [KEY1_SEED, KEY2_SEED]) {
        const account = randomId("a_");
        const { grant, client } = await makeRootGrant(account);
        const ticket = await signTicket(seed, {
          v: 1,
          sub: baseSub(),
          relay: BASE,
          exp: Date.now() + 60_000,
          jti: randomJti(),
        });
        const reply = await client.createAccountWithTicket(account, grant, ticket);
        expect(reply.status).toBe(201);
        expect((await client.getAccount(account)).status).toBe(200);
      }
    });

    it("rejects a ticket signed by an unknown key", async () => {
      const account = randomId("a_");
      const { grant, client } = await makeRootGrant(account);
      const ticket = await signTicket(UNKNOWN_SEED, {
        v: 1,
        sub: baseSub(),
        relay: BASE,
        exp: Date.now() + 60_000,
        jti: randomJti(),
      });
      const reply = await client.createAccountWithTicket(account, grant, ticket);
      expect(reply.status).toBe(403);
      expect(reply.body.error.code).toBe("forbidden");
    });

    it("rejects an expired ticket or one for another relay", async () => {
      const a1 = randomId("a_");
      const r1 = await makeRootGrant(a1);
      const expired = await signTicket(KEY1_SEED, {
        v: 1,
        sub: baseSub(),
        relay: BASE,
        exp: Date.now() - 1,
        jti: randomJti(),
      });
      expect((await r1.client.createAccountWithTicket(a1, r1.grant, expired)).status).toBe(403);

      const a2 = randomId("a_");
      const r2 = await makeRootGrant(a2);
      const wrongRelay = await signTicket(KEY1_SEED, {
        v: 1,
        sub: baseSub(),
        relay: "https://other.relay.test",
        exp: Date.now() + 60_000,
        jti: randomJti(),
      });
      expect((await r2.client.createAccountWithTicket(a2, r2.grant, wrongRelay)).status).toBe(403);
    });

    it("rejects reusing a ticket jti across accounts, without burning it on bad requests", async () => {
      const jti = randomJti();
      const ticket = await signTicket(KEY1_SEED, {
        v: 1,
        sub: baseSub(),
        relay: BASE,
        exp: Date.now() + 60_000,
        jti,
      });

      // A bad root grant fails before consuming jti.
      const a0 = randomId("a_");
      const r0 = await makeRootGrant(a0);
      expect((await r0.client.createAccountWithTicket(a0, "bad.grant", ticket)).status).toBe(400);

      // First valid use succeeds.
      const a1 = randomId("a_");
      const r1 = await makeRootGrant(a1);
      expect((await r1.client.createAccountWithTicket(a1, r1.grant, ticket)).status).toBe(201);

      // Replay for a second account is rejected.
      const a2 = randomId("a_");
      const r2 = await makeRootGrant(a2);
      const replay = await r2.client.createAccountWithTicket(a2, r2.grant, ticket);
      expect(replay.status).toBe(403);
      expect(replay.body.error.message).toContain("used");
    });

    it("rejects malformed signup tickets with bad_request", async () => {
      const account = randomId("a_");
      const { grant, client } = await makeRootGrant(account);
      expect((await client.createAccountWithTicket(account, grant, "not-a-ticket")).status).toBe(400);
      const badVersion = await signTicket(KEY1_SEED, {
        v: 2,
        sub: baseSub(),
        relay: BASE,
        exp: Date.now() + 60_000,
        jti: randomJti(),
      });
      expect((await client.createAccountWithTicket(account, grant, badVersion)).status).toBe(400);
    });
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

  it("lets a root register a grant for another person only with that person's signature", async () => {
    const t = await newAccount();
    const partner = await newPerson();
    const device = { kind: "device" as const, issue: true, streams: { "*": ["append", "read"] as StreamOp[] } };
    const asPartner = { person: partner.person, person_key: partner.person_key };
    // A root can't make a client for another person on its own word.
    await addClient(t, rootOf(t), { ...device, ...asPartner }, 403);
    // Nor claim the partner's id with a key of its own: the id isn't derived from it.
    const fake = await newPerson();
    await addClient(t, rootOf(t), { ...device, person: partner.person, person_key: fake.person_key, personSigner: fake.signer }, 400);
    // Nor for a person with no key at all.
    await addClient(t, rootOf(t), { ...device, person: randomId("p_"), person_key: null }, 403);
    // With the partner's signature, it registers the partner's first device.
    const phone = await addClient(t, rootOf(t), { ...device, ...asPartner, personSigner: partner.signer });
    expect((await phone.client.getAccount(t.account)).status).toBe(200);
  });

  it("doesn't let a device issue for another person, even with the signature", async () => {
    const t = await newAccount();
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true, streams: { "*": ["append", "read"] } });
    const partner = await newPerson();
    const asPartner = { person: partner.person, person_key: partner.person_key };
    await addClient(t, device, { ...asPartner }, 403);
    await addClient(t, device, { kind: "device", issue: true, streams: { "*": ["append", "read"] }, ...asPartner, personSigner: partner.signer }, 403);
  });

  it("lets a person's second device admit an agent, after the first is gone", async () => {
    const t = await newAccount();
    const partner = await newPerson();
    const device = { kind: "device" as const, issue: true, streams: { "*": ["append", "read"] as StreamOp[] } };
    const asPartner = { person: partner.person, person_key: partner.person_key };
    const phone = await addClient(t, rootOf(t), { ...device, ...asPartner, personSigner: partner.signer });
    // The first device adds a second with no person signature: same person.
    const laptop = await addClient(t, phone, { ...device, ...asPartner });
    // A grant registered in the same millisecond as its issuer's revocation
    // counts as registered after it. The test clock only moves on timers.
    await sleep(2);
    expect((await t.client.revoke(t.account, await signRevocation(t.root, t.account, phone.identity.client))).status).toBe(201);
    const agent = await addClient(t, laptop, { kind: "agent", ...asPartner });
    expect((await agent.client.getAccount(t.account)).status).toBe(200);
    // But the partner's devices issue for the partner only.
    await addClient(t, laptop, { ...t.who }, 403);
    await addClient(t, laptop, { person: partner.person, person_key: null }, 403);
  });

  it("refuses version 1 grants and names in version 2", async () => {
    const t = await newAccount();
    await addClient(t, rootOf(t), { v: 1, person_key: null }, 400);
    const subject = await Identity.generate();
    const named = await t.root.signValue("killjoy/grant/v2", {
      v: 2, account: t.account, client: subject.client, sign_key: subject.signKey, enc_key: subject.encKey,
      kind: "app", ...t.who, name: "Pixel 9", streams: {}, issue: false, issued_at: Date.now(), expires_at: null,
      issuer: t.root.client,
    });
    const reply = await t.client.registerGrant(t.account, named);
    expect(reply.status).toBe(400);
    expect(reply.body.error.message).toContain("name");
  });

  it("stores and lists grants without names", async () => {
    const t = await newAccount();
    await addClient(t, rootOf(t), {});
    const list = await t.client.listGrants(t.account);
    for (const { grant } of list.body.grants as Array<{ grant: string }>) {
      const payload = JSON.parse(atob(grant.split(".")[0]!.replace(/-/g, "+").replace(/_/g, "/")));
      expect(payload).not.toHaveProperty("name");
      expect(payload.v).toBe(2);
    }
  });

  it("rejects a grant signed by someone other than its issuer", async () => {
    const t = await newAccount();
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true });
    const subject = await Identity.generate();
    const grant = await signGrant(device.identity, subject, { account: t.account, ...t.who, kind: "app", streams: {} });
    const forgedSig = (await signGrant(subject, subject, { account: t.account, ...t.who, kind: "app", streams: {} })).split(".")[1];
    const reply = await t.client.registerGrant(t.account, `${grant.split(".")[0]}.${forgedSig}`);
    expect(reply.status).toBe(403);
  });

  it("rejects a self-issued grant whose key is not a root", async () => {
    const t = await newAccount();
    const other = await Identity.generate();
    const grant = await signGrant(other, other, { account: t.account, ...t.who, kind: "device", streams: { "*": ["append", "read"] }, issue: true });
    expect((await t.client.registerGrant(t.account, grant)).status).toBe(403);
  });

  it("rejects a grant for another account and malformed grants", async () => {
    const t = await newAccount();
    const subject = await Identity.generate();
    const grant = await signGrant(t.root, subject, { account: randomId("a_"), ...t.who, kind: "app", streams: {} });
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
    const grant = await signGrant(d1.identity, subject, { account: t.account, ...t.who, kind: "app", streams: {} });
    await sleep(1100);
    expect((await t.client.registerGrant(t.account, grant)).status).toBe(403);
  });

  it("applies only the most recently registered valid grant for a client", async () => {
    const t = await newAccount();
    const device = await addClient(t, rootOf(t), { kind: "device", issue: true, streams: { "*": ["append", "read"] } });
    // Narrow the device with a newer temporary grant that removes `issue` and stream access.
    const narrowed = await signGrant(t.root, device.identity, {
      account: t.account,
      ...t.who,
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
    const lateGrant = await signGrant(device.identity, lateSubject, { account: t.account, ...t.who, kind: "app", streams: {} });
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
    const narrower = await signGrant(device.identity, t.root, { account: t.account, ...t.who, kind: "device", streams: {} });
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
    const reissued = await app.identity.signValue("killjoy/revoke/v1", payload); // claims the root, signed by the app
    expect((await app.client.revoke(t.account, reissued)).status).toBe(403);
    expect((await victim.client.getAccount(t.account)).status).toBe(200);
  });
});
