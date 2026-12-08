// Joining an account as an `app` client from a keeper bundle against a real relay.

import { describe, expect, test } from "vitest";
import {
  ALL_STREAMS,
  AccountLink,
  EncKeyPair,
  Identity,
  KilljoyClient,
  KilljoyError,
  MemoryStorage,
  STREAM_KEY,
  admitWithBundle,
  extStreamFor,
  isEvent,
  openLinkAnswer,
  renewWithBundle,
  revokeWithBundle,
  sealLinkAnswer,
  signGrant,
  signPayload,
  wrapStreamKey,
} from "../../src/index.ts";
import { TestDevice } from "../../src/testing.ts";
import { RELAY, SIGNUP_TOKEN } from "../support/env.ts";

describe("KilljoyClient.joinFromBundle", () => {
  test("admits an app client from a keeper bundle, reads events, excludes keeper detail and erases keeper keys", async () => {
    const device = await TestDevice.createAccount({ relay: RELAY, signupToken: SIGNUP_TOKEN, name: "laptop" });
    await device.publish(device.streamId("detail", device.client), "core/usage", {
      seconds: 300,
      app: "firefox",
      domain: "example.org",
    });

    const bundle = await device.makeKeeperBundle();
    const storage = new MemoryStorage();
    const app = await KilljoyClient.open({ storage });
    const access = await app.joinFromBundle(bundle, { name: "Web app" });

    expect(access.kind).toBe("app");
    expect(access.account).toBe(device.account);
    expect(access.person).toBe(device.person);
    expect(access.name).toBe("Web app");
    expect(access.rules.addBlock).toEqual({ maxRetireMs: 24 * 60 * 60 * 1000 });
    expect(access.rules.addAllow).toBe(false);
    expect(access.rules.retire).toBe(true);
    expect(access.expiresAt).not.toBeNull();

    // Reads the real device's detail stream, NOT the keeper's detail stream.
    const detailDevices = access.streams.filter((s) => s.class === "detail" && s.read).map((s) => s.device);
    expect(detailDevices).toContain(device.client);
    expect(detailDevices).not.toContain(bundle.keeper.client);

    // Can read the device's usage event and publish to its own ext stream.
    const events = [];
    for await (const ev of app.events()) events.push(ev);
    expect(events.some((ev) => isEvent(ev, "core/usage") && ev.data.seconds === 300)).toBe(true);

    const published = await app.publish("app.web/check", { ok: true });
    expect(published.stream).toBe(access.ownStream);

    // Never persists the bundle or keeper keys; records only the public keeper id.
    const storedAccount = await storage.get("killjoy/account");
    expect(storedAccount).not.toBeNull();
    expect(storedAccount).not.toContain(bundle.keeper.sign_key);
    expect(storedAccount).not.toContain(bundle.keeper.enc_key);
    expect(app.accountRecords().keepers).toContain(bundle.keeper.client);

    // Once the keeper is revoked, a second client cannot join from the bundle.
    await device.revoke(bundle.keeper.client);
    const second = await KilljoyClient.open({ storage: new MemoryStorage() });
    await expect(second.joinFromBundle(bundle, { name: "Second web app" })).rejects.toMatchObject({
      code: "revoked",
    } satisfies Partial<KilljoyError>);
  });
});

describe("admitWithBundle and KilljoyClient.joinFromAdmission", () => {
  test("admits an external agent, round-trips through an admitted link box, renews for a new device, and revokes", async () => {
    const device = await TestDevice.createAccount({ relay: RELAY, signupToken: SIGNUP_TOKEN, name: "laptop" });
    await device.publish(device.streamId("detail", device.client), "core/usage", {
      seconds: 420,
      app: "org.mozilla.firefox",
      domain: "news.ycombinator.com",
    });

    // Admit another app first so there is an existing `ext` stream to read.
    const otherApp = await KilljoyClient.open({ storage: new MemoryStorage() });
    const otherCode = await otherApp.startPairing({ relay: RELAY, name: "Workout", kind: "app" });
    const otherAdmitted = await device.admit(otherCode.code, { read: ["summary"] });
    await otherApp.waitForAdmission({ pollMs: 50 });
    await otherApp.publish("app.workout/finished", { minutes: 30 });

    const bundle = await device.makeKeeperBundle();

    // The connector creates a fresh agent identity and an AccountLink.
    const agentStorage = new MemoryStorage();
    const agent = await KilljoyClient.open({ storage: agentStorage });
    const link = AccountLink.generate();

    // Browser admits the agent with the "Everything" preset (30-day block cap, no loosen).
    const thirtyDays = 30 * 24 * 60 * 60 * 1000;
    const admitted = await admitWithBundle(bundle, {
      target: {
        client: agent.identity.client,
        sign_key: agent.identity.signKeyB64,
        enc_key: agent.identity.encKeyB64,
        kind: "agent",
        name: "Claude",
      },
      access: {
        read: ["summary", "rules", "state", "detail", "ext"],
        rules: { add_block: { max_retire_ms: thirtyDays }, add_allow: false, retire: false },
        expiresInMs: null,
      },
    });

    expect(admitted.account).toBe(device.account);
    expect(admitted.person).toBe(device.person);
    expect(admitted.ext_stream).toBe(extStreamFor(device.account, agent.identity.client));
    expect(admitted.keepers).toContain(bundle.keeper.client);

    // Seal as an `admitted` link answer and open on the connector side.
    const box = sealLinkAnswer(link.publicKey, link.idBytes, { admitted });
    const opened = link.openAnswer(box);
    expect(opened.kind).toBe("admitted");
    if (opened.kind !== "admitted") throw new Error("expected admitted answer");
    expect(() => openLinkAnswer(new Uint8Array(32).fill(7), link.idBytes, box)).toThrow();

    // Agent joins from the opened admission record.
    const access = await agent.joinFromAdmission(opened.admitted, { name: "Claude" });
    expect(access.kind).toBe("agent");
    expect(access.expiresAt).toBeNull();
    expect(access.rules).toEqual({
      addBlock: { maxRetireMs: thirtyDays },
      addAllow: false,
      retire: false,
    });
    expect(access.ownStream).toBe(admitted.ext_stream);

    // Can read device usage, other app's ext event, and keeper's core/directory naming Claude.
    const events = [];
    for await (const ev of agent.events()) events.push(ev);
    expect(events.some((ev) => isEvent(ev, "core/usage") && ev.data.seconds === 420)).toBe(true);
    expect(events.some((ev) => ev.type === "app.workout/finished" && ev.stream === otherAdmitted.stream)).toBe(true);
    expect(
      events.some(
        (ev) =>
          isEvent(ev, "core/directory") &&
          ev.sender === bundle.keeper.client &&
          ev.data.streams.some((s) => s.owner === agent.identity.client && s.name === "Claude"),
      ),
    ).toBe(true);

    // Agent can publish to its own derived ext stream.
    const pub = await agent.publish("app.claude/note", { ok: true });
    expect(pub.stream).toBe(admitted.ext_stream);

    // Renew access keeps the exact same rule caps and picks up a newly added device's detail stream.
    const phone = Identity.generate();
    const phoneGrant = signGrant(device.identity, {
      v: 2,
      account: device.account,
      client: phone.client,
      sign_key: phone.signKeyB64,
      enc_key: phone.encKeyB64,
      kind: "device",
      person: device.person,
      person_key: device.personKey,
      streams: { [ALL_STREAMS]: ["append", "read"] },
      rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
      issue: true,
      issued_at: device.relay.now(),
      expires_at: null,
      issuer: device.client,
    });
    await device.relay.registerGrant(device.account, phoneGrant);
    // Announce Phone's detail stream and wrap it to the keeper (as a real device does).
    const phoneDetail = device.streamId("detail", phone.client);
    const phoneDetailKey = EncKeyPair.generate();
    const phoneDetailRecord = signPayload(device.identity, STREAM_KEY, {
      v: 1,
      account: device.account,
      stream: phoneDetail,
      epoch: 1,
      enc_key: phoneDetailKey.publicKeyB64,
      issued_at: device.relay.now(),
      issuer: device.client,
    });
    await device.relay.putStreamKey(device.account, phoneDetail, 1, phoneDetailRecord);
    const keeperEncKey = Identity.fromSeeds(
      new Uint8Array(32),
      new Uint8Array(32),
    );
    void keeperEncKey;
    const grantsNow = await device.grants();
    const keeperGrant = grantsNow.newestGrant(bundle.keeper.client)!;
    const { parseEncKey } = await import("../../src/index.ts");
    await device.relay.putWrappedKey(
      device.account,
      phoneDetail,
      1,
      bundle.keeper.client,
      wrapStreamKey(phoneDetailKey, phoneDetail, 1, bundle.keeper.client, parseEncKey(keeperGrant.enc_key)),
    );

    await renewWithBundle(bundle, agent.identity.client, { name: "Claude", includeExt: true });
    const renewed = await agent.refresh();
    expect(renewed.rules).toEqual({
      addBlock: { maxRetireMs: thirtyDays },
      addAllow: false,
      retire: false,
    });
    const detailDevices = renewed.streams.filter((s) => s.class === "detail" && s.read).map((s) => s.device);
    expect(detailDevices).toContain(device.client);
    expect(detailDevices).toContain(phone.client);
    expect(renewed.streams.find((s) => s.stream === phoneDetail)?.readableEpochs).toEqual([1]);

    // Revoke via keeper bundle -> agent fails with `revoked`.
    await revokeWithBundle(bundle, agent.identity.client);
    await expect(agent.refresh()).rejects.toMatchObject({ code: "revoked" } satisfies Partial<KilljoyError>);
  });

  test("joinFromAdmission fails with cut_off_disputed when first_v2 contradicts the relay listing", async () => {
    const device = await TestDevice.createAccount({ relay: RELAY, signupToken: SIGNUP_TOKEN, name: "laptop" });
    const bundle = await device.makeKeeperBundle();
    const agent = await KilljoyClient.open({ storage: new MemoryStorage() });

    const admitted = await admitWithBundle(bundle, {
      target: {
        client: agent.identity.client,
        sign_key: agent.identity.signKeyB64,
        enc_key: agent.identity.encKeyB64,
        kind: "agent",
        name: "Claude",
      },
      access: { read: ["summary", "rules", "state", "detail", "ext"] },
    });

    // Wrong first_v2 must be rejected and leave the client unjoined.
    await expect(
      agent.joinFromAdmission({ ...admitted, first_v2: (admitted.first_v2 ?? 1000) + 1 }),
    ).rejects.toMatchObject({ code: "cut_off_disputed" } satisfies Partial<KilljoyError>);
    expect(() => agent.access()).toThrowError(/not joined/);

    // Wrong client trying to use another client's admission record fails with revoked (no grant for this client).
    const imposter = await KilljoyClient.open({ storage: new MemoryStorage() });
    await expect(imposter.joinFromAdmission(admitted)).rejects.toMatchObject({
      code: "revoked",
    } satisfies Partial<KilljoyError>);
    expect(() => imposter.access()).toThrowError(/not joined/);
  });
});
