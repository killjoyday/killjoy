import { expect, test } from "@playwright/test";
import {
  ALL_STREAMS,
  EncKeyPair,
  GRANT,
  Identity,
  KilljoyClient,
  type KilljoyError,
  MemoryStorage,
  STREAM_KEY,
  base32,
  extStreamFor,
  isEvent,
  openLinkAnswer,
  parseEncKey,
  parseSigned,
  randomBytes,
  signGrant,
  signPayload,
  wrapStreamKey,
} from "../../../sdk/ts/src/index.ts";
import { TestDevice } from "../../../sdk/ts/src/testing.ts";

const RELAY_URL = `http://127.0.0.1:${process.env.ACCOUNTS_E2E_RELAY_PORT || "18791"}`;
const CONNECTOR_RETURN = "http://127.0.0.1:18792/oauth/callback?state=tok123";
const DAY_MS = 24 * 60 * 60 * 1000;
const THIRTY_DAYS_MS = 30 * DAY_MS;

async function signInWithEmailInBrowser(page: import("@playwright/test").Page, baseURL: string, email: string) {
  await page.goto("/");
  await page.fill("#signin-email", email);
  await page.click('#email-start-form button[type="submit"]');
  await expect(page.locator("#email-status")).toContainText("10 minutes");

  const outboxRes = await page.request.get(`${baseURL}/__dev/outbox`);
  const { messages } = (await outboxRes.json()) as {
    messages: Array<{ to_email: string; text_body: string }>;
  };
  const msg = [...messages].reverse().find((m) => m.to_email === email.toLowerCase());
  expect(msg).toBeTruthy();
  const code = msg!.text_body.match(/\b(\d{6})\b/)![1]!;

  await page.fill("#verify-code", code);
  await page.click('#email-verify-form button[type="submit"]');
  await page.waitForURL("**/account");
}

async function createAgentLink(
  page: import("@playwright/test").Page,
  baseURL: string,
  app: { name: string; host: string },
) {
  const idBytes = randomBytes(16);
  const id = base32(idBytes);
  const linkKey = EncKeyPair.generate();
  const agentStorage = new MemoryStorage();
  const agent = await KilljoyClient.open({ storage: agentStorage });

  const res = await page.request.post(`${baseURL}/__dev/agent-links`, {
    data: {
      id,
      key: linkKey.publicKeyB64,
      client: agent.identity.client,
      sign_key: agent.identity.signKeyB64,
      enc_key: agent.identity.encKeyB64,
      app,
      return_to: CONNECTOR_RETURN,
    },
  });
  expect(res.status()).toBe(201);
  return { id, idBytes, linkKey, agent };
}

test.describe("browser flows: agent consent, real relay admission, Connections renew and disconnect", () => {
  test("admits agents in the browser for every access choice, checks registered grants field by field, renews for a new device, and disconnects", async ({
    browser,
    baseURL,
  }) => {
    const context = await browser.newContext();
    const page = await context.newPage();

    // Intercept connector callback redirects so Playwright can inspect the exact URL.
    await page.route("http://127.0.0.1:18792/**", async (route) => {
      await route.fulfill({
        status: 200,
        contentType: "text/plain",
        body: `callback:${route.request().url()}`,
      });
    });

    // 1. Set up a real Killjoy account on the local relay with one device + one existing app ext stream.
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "Laptop",
    });
    await device.publish(device.streamId("detail", device.client), "core/usage", {
      seconds: 600,
      app: "org.mozilla.firefox",
      domain: "example.org",
    });

    const workoutApp = await KilljoyClient.open({ storage: new MemoryStorage() });
    const workoutCode = await workoutApp.startPairing({ relay: RELAY_URL, name: "Workout", kind: "app" });
    const workoutAdmitted = await device.admit(workoutCode.code, { read: ["summary"] });
    await workoutApp.waitForAdmission({ pollMs: 50 });
    await workoutApp.publish("app.workout/finished", { minutes: 45 });

    const bundle = await device.makeKeeperBundle();

    // Sign in and save the keeper bundle in service mode.
    await signInWithEmailInBrowser(page, baseURL!, "agent-e2e@example.com");
    const saveBundle = await page.request.put(`${baseURL}/api/bundle`, {
      headers: { origin: baseURL! },
      data: { mode: "service", bundle },
    });
    expect(saveBundle.status()).toBe(200);

    // 2. Test Cancel -> redirects to return_to with result=denied, writes no answer or connection.
    const cancelled = await createAgentLink(page, baseURL!, { name: "CancelledApp", host: "cancel.example" });
    await page.goto(`/link/${cancelled.id}`);
    await expect(page.locator("h1")).toHaveText("Connect CancelledApp");
    await expect(page.locator("#agent-app-host")).toHaveText("cancel.example");
    await expect(page.locator("#link-check-code")).toHaveCount(0);
    await page.click("#agent-cancel-btn");
    await page.waitForURL("http://127.0.0.1:18792/**");
    const cancelUrl = new URL(page.url());
    expect(cancelUrl.searchParams.get("state")).toBe("tok123");
    expect(cancelUrl.searchParams.get("result")).toBe("denied");
    expect((await page.request.get(`${baseURL}/v1/links/${cancelled.id}/answer`)).status()).toBe(404);

    // 3. Test every access choice + loosen combination and inspect each registered grant field by field.
    const cases: Array<{
      name: string;
      host: string;
      choice: "everything" | "coach" | "read";
      loosen: boolean;
      expectRulesStreamOps: string[];
      expectRules:
        | undefined
        | { add_block?: { max_retire_ms: number | null }; add_allow: boolean; retire: boolean };
    }> = [
      {
        name: "Claude",
        host: "claude.ai",
        choice: "everything",
        loosen: false,
        expectRulesStreamOps: ["append", "read"],
        expectRules: { add_block: { max_retire_ms: THIRTY_DAYS_MS }, add_allow: false, retire: false },
      },
      {
        name: "CoachBot",
        host: "coach.example",
        choice: "coach",
        loosen: false,
        expectRulesStreamOps: ["append", "read"],
        expectRules: { add_block: { max_retire_ms: DAY_MS }, add_allow: false, retire: false },
      },
      {
        name: "ReaderBot",
        host: "reader.example",
        choice: "read",
        loosen: false,
        expectRulesStreamOps: ["read"],
        expectRules: undefined,
      },
      {
        name: "LoosenReader",
        host: "loosen.example",
        choice: "read",
        loosen: true,
        expectRulesStreamOps: ["append", "read"],
        expectRules: { add_allow: true, retire: true },
      },
      {
        name: "ChatGPT",
        host: "chatgpt.com",
        choice: "everything",
        loosen: true,
        expectRulesStreamOps: ["append", "read"],
        expectRules: { add_block: { max_retire_ms: THIRTY_DAYS_MS }, add_allow: true, retire: true },
      },
    ];

    let claudeAgent!: KilljoyClient;
    for (const c of cases) {
      const link = await createAgentLink(page, baseURL!, { name: c.name, host: c.host });
      await page.goto(`/link/${link.id}`);
      await expect(page.locator("h1")).toHaveText(`Connect ${c.name}`);
      await expect(page.locator("#agent-app-host")).toHaveText(c.host);
      await expect(page.locator("#link-check-code")).toHaveCount(0);

      await page.check(`input[name="agent_access"][value="${c.choice}"]`);
      if (c.loosen) {
        await page.check("#agent-loosen-switch");
      } else {
        await expect(page.locator("#agent-loosen-switch")).not.toBeChecked();
      }

      await page.click("#agent-approve-btn");
      await page.waitForURL("http://127.0.0.1:18792/**", { timeout: 15_000 });
      const returned = new URL(page.url());
      expect(returned.searchParams.get("state")).toBe("tok123");
      expect(returned.searchParams.get("link")).toBe(link.id);
      expect(returned.searchParams.get("result")).toBe("approved");

      // Open the sealed admitted answer and verify every field of the registered grant on the relay.
      const ansRes = await page.request.get(`${baseURL}/v1/links/${link.id}/answer`);
      expect(ansRes.status()).toBe(200);
      const { box } = (await ansRes.json()) as { box: string };
      const opened = openLinkAnswer(link.linkKey.toBytes(), link.idBytes, box);
      expect(opened.kind).toBe("admitted");
      if (opened.kind !== "admitted") throw new Error("expected admitted");

      const expectedExt = extStreamFor(device.account, link.agent.identity.client);
      expect(opened.admitted.ext_stream).toBe(expectedExt);
      expect(opened.admitted.account).toBe(device.account);
      expect(opened.admitted.person).toBe(device.person);
      expect(opened.admitted.keepers).toContain(bundle.keeper.client);

      const listed = await device.relay.listGrants(device.account);
      const matchingGrants = listed.grants
        .map((g) => parseSigned(GRANT, g.grant, device.account).payload)
        .filter((g) => g.client === link.agent.identity.client);
      expect(matchingGrants).toHaveLength(1);
      const g = matchingGrants[0]!;
      expect(g.v).toBe(2);
      expect(g.account).toBe(device.account);
      expect(g.client).toBe(link.agent.identity.client);
      expect(g.sign_key).toBe(link.agent.identity.signKeyB64);
      expect(g.enc_key).toBe(link.agent.identity.encKeyB64);
      expect(g.kind).toBe("agent");
      expect(g.person).toBe(device.person);
      expect(g.issue).toBe(false);
      expect(g.expires_at).toBeNull();
      expect(g.issuer).toBe(bundle.keeper.client);
      expect(g.rules).toEqual(c.expectRules);

      expect(g.streams[device.streamId("summary")]).toEqual(["read"]);
      expect(g.streams[device.streamId("rules")]).toEqual(c.expectRulesStreamOps);
      expect(g.streams[device.streamId("state")]).toEqual(["read"]);
      expect(g.streams[device.streamId("detail", device.client)]).toEqual(["read"]);
      expect(g.streams[device.streamId("detail", bundle.keeper.client)]).toBeUndefined();
      expect(g.streams[workoutAdmitted.stream!]).toEqual(["read"]);
      expect(g.streams[expectedExt]).toEqual(["append", "read"]);

      // Join the agent client from the opened admission record and verify it reads & writes.
      const access = await link.agent.joinFromAdmission(opened.admitted, { name: c.name });
      expect(access.kind).toBe("agent");
      expect(access.ownStream).toBe(expectedExt);
      if (c.name === "Claude") {
        claudeAgent = link.agent;
        const events = [];
        for await (const ev of claudeAgent.events()) events.push(ev);
        expect(events.some((ev) => isEvent(ev, "core/usage") && ev.data.seconds === 600)).toBe(true);
        expect(events.some((ev) => ev.type === "app.workout/finished")).toBe(true);
        expect(
          events.some(
            (ev) =>
              isEvent(ev, "core/directory") &&
              ev.sender === bundle.keeper.client &&
              ev.data.streams.some((s) => s.owner === claudeAgent.identity.client && s.name === "Claude"),
          ),
        ).toBe(true);
        const pub = await claudeAgent.publish("app.claude/hello", { ok: true });
        expect(pub.stream).toBe(expectedExt);
      }
    }

    // 4. Add a second device on the relay after Claude was admitted, then Renew access on /account.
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
    const grantsNow = await device.grants();
    const keeperEnc = parseEncKey(grantsNow.newestGrant(bundle.keeper.client)!.enc_key);
    await device.relay.putWrappedKey(
      device.account,
      phoneDetail,
      1,
      bundle.keeper.client,
      wrapStreamKey(phoneDetailKey, phoneDetail, 1, bundle.keeper.client, keeperEnc),
    );

    await page.goto("/account");
    const claudeRow = page.locator(`[data-connection-row="${claudeAgent.identity.client}"]`);
    await expect(claudeRow).toBeVisible();
    await expect(claudeRow).toContainText("Claude");
    await expect(claudeRow).toContainText("claude.ai");

    await claudeRow.locator("[data-renew-connection]").click();
    await expect(page.locator("#account-status")).toContainText("Renewed access for Claude", { timeout: 15_000 });

    const renewed = await claudeAgent.refresh();
    expect(renewed.rules).toEqual({
      addBlock: { maxRetireMs: THIRTY_DAYS_MS },
      addAllow: false,
      retire: false,
    });
    const detailDevices = renewed.streams.filter((s) => s.class === "detail" && s.read).map((s) => s.device);
    expect(detailDevices).toContain(device.client);
    expect(detailDevices).toContain(phone.client);
    expect(renewed.streams.find((s) => s.stream === phoneDetail)?.readableEpochs).toEqual([1]);

    // 5. Disconnect Claude on /account -> keeper revokes it on the relay and row is removed.
    await claudeRow.locator("[data-disconnect-connection]").click();
    await expect(claudeRow).toHaveCount(0, { timeout: 15_000 });
    await expect(claudeAgent.refresh()).rejects.toMatchObject({ code: "revoked" } satisfies Partial<KilljoyError>);

    await context.close();
  });

  test("admits an agent when the recovery bundle is locked with a PRF passkey", async ({ browser, baseURL }) => {
    const context = await browser.newContext();
    const page = await context.newPage();
    const cdp = await context.newCDPSession(page);
    await cdp.send("WebAuthn.enable");
    await cdp.send("WebAuthn.addVirtualAuthenticator", {
      options: {
        protocol: "ctap2",
        transport: "internal",
        hasResidentKey: true,
        hasUserVerification: true,
        isUserVerified: true,
        hasPrf: true,
      },
    });
    await page.route("http://127.0.0.1:18792/**", async (route) => {
      await route.fulfill({ status: 200, contentType: "text/plain", body: "ok" });
    });

    const device = await TestDevice.createAccount({ relay: RELAY_URL, signupToken: "test", name: "Workstation" });
    const bundle = await device.makeKeeperBundle();

    await signInWithEmailInBrowser(page, baseURL!, "agent-prf@example.com");
    await page.click("#add-passkey-btn");
    await expect(page.locator(".tag.accent", { hasText: /^Can lock account$/ })).toBeVisible({ timeout: 10_000 });

    // Store bundle in service mode, then switch to passkey lock mode in the browser.
    expect(
      (
        await page.request.put(`${baseURL}/api/bundle`, {
          headers: { origin: baseURL! },
          data: { mode: "service", bundle },
        })
      ).status(),
    ).toBe(200);
    await page.goto("/account");
    await page.click("#switch-to-passkey-btn");
    await expect(page.locator("text=Locked with a passkey")).toBeVisible({ timeout: 10_000 });

    // Approve an agent link using the passkey-locked bundle.
    const link = await createAgentLink(page, baseURL!, { name: "Claude", host: "claude.ai" });
    await page.goto(`/link/${link.id}`);
    await expect(page.locator("#agent-approve-btn")).toContainText("Unlock with passkey and approve");
    await expect(page.locator("body")).toContainText("passkey-locked recovery bundle stays locked");
    await page.click("#agent-approve-btn");
    await page.waitForURL("http://127.0.0.1:18792/**", { timeout: 15_000 });
    expect(new URL(page.url()).searchParams.get("result")).toBe("approved");

    const { box } = (await (await page.request.get(`${baseURL}/v1/links/${link.id}/answer`)).json()) as { box: string };
    const opened = openLinkAnswer(link.linkKey.toBytes(), link.idBytes, box);
    expect(opened.kind).toBe("admitted");
    if (opened.kind !== "admitted") throw new Error("expected admitted");
    const access = await link.agent.joinFromAdmission(opened.admitted, { name: "Claude" });
    expect(access.kind).toBe("agent");

    await context.close();
  });
});
