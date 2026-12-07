// Joining an account as an `app` client from a keeper bundle against a real relay.

import { describe, expect, test } from "vitest";
import { MastClient, MastError, MemoryStorage, isEvent } from "../../src/index.ts";
import { TestDevice } from "../../src/testing.ts";
import { RELAY, SIGNUP_TOKEN } from "../support/env.ts";

describe("MastClient.joinFromBundle", () => {
  test("admits an app client from a keeper bundle, reads events, excludes keeper detail and erases keeper keys", async () => {
    const device = await TestDevice.createAccount({ relay: RELAY, signupToken: SIGNUP_TOKEN, name: "laptop" });
    await device.publish(device.streamId("detail", device.client), "core/usage", {
      seconds: 300,
      app: "firefox",
      domain: "example.org",
    });

    const bundle = await device.makeKeeperBundle();
    const storage = new MemoryStorage();
    const app = await MastClient.open({ storage });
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
    const storedAccount = await storage.get("mast/account");
    expect(storedAccount).not.toBeNull();
    expect(storedAccount).not.toContain(bundle.keeper.sign_key);
    expect(storedAccount).not.toContain(bundle.keeper.enc_key);
    expect(app.accountRecords().keepers).toContain(bundle.keeper.client);

    // Once the keeper is revoked, a second client cannot join from the bundle.
    await device.revoke(bundle.keeper.client);
    const second = await MastClient.open({ storage: new MemoryStorage() });
    await expect(second.joinFromBundle(bundle, { name: "Second web app" })).rejects.toMatchObject({
      code: "revoked",
    } satisfies Partial<MastError>);
  });
});
