import { expect, test, type Page } from "@playwright/test";
import { ed25519 } from "@noble/curves/ed25519.js";
import { b64, base32, fromB64, fromUtf8, randomBytes, sha256, utf8 } from "../../../sdk/ts/src/encoding.ts";
import { hpkeOpen, hpkeSeal } from "../../../sdk/ts/src/hpke.ts";
import { EncKeyPair, Identity } from "../../../sdk/ts/src/keys.ts";
import { computeCheckCode } from "../../src/crypto.ts";

function makeBundle() {
  const accountId = "a_" + base32(randomBytes(16));
  const personSeed = randomBytes(32);
  const personPub = ed25519.getPublicKey(personSeed);
  const personId = "p_" + base32(sha256(personPub).subarray(0, 16));
  const root = Identity.generate();
  const keeperSignSeed = randomBytes(32);
  const keeperEnc = EncKeyPair.generate();
  const keeper = Identity.fromSeeds(keeperSignSeed, keeperEnc.toBytes());

  const grantPayload = {
    v: 2,
    account: accountId,
    client: keeper.client,
    sign_key: keeper.signKeyB64,
    enc_key: keeper.encKeyB64,
    kind: "device",
    person: personId,
    person_key: b64(personPub),
    streams: { "*": ["append", "read"] },
    rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true },
    issue: true,
    issued_at: Date.now(),
    expires_at: null,
    issuer: root.client,
  };
  const payloadB64 = b64(utf8(JSON.stringify(grantPayload)));
  const grantSig = root.signB64(`killjoy/grant/v2\n${payloadB64}`);

  return {
    v: 1,
    relay: "https://relay.killjoy.day",
    account: accountId,
    roots: [root.signKeyB64],
    account_secret: b64(randomBytes(32)),
    person: personId,
    first_v2: Date.now(),
    keeper: {
      client: keeper.client,
      sign_key: b64(keeperSignSeed),
      enc_key: b64(keeperEnc.toBytes()),
      grant: `${payloadB64}.${grantSig}`,
    },
  };
}

async function emailCode(page: Page, email: string) {
  const outbox = await page.request.get("/__dev/outbox");
  const { messages } = (await outbox.json()) as {
    messages: Array<{ to_email: string; text_body: string }>;
  };
  const msg = messages.find((m) => m.to_email === email.toLowerCase());
  expect(msg).toBeTruthy();
  return msg!.text_body.match(/\b(\d{6})\b/)![1]!;
}

async function enterEmail(page: Page, email: string) {
  await page.fill("#signin-email", email);
  await page.click('#email-start-form button[type="submit"]');
  await expect(page.locator("#verify-code")).toBeFocused();
  await expect(page.locator("#email-status")).toContainText("10 minutes");
  await page.fill("#verify-code", await emailCode(page, email));
}

async function signInWithEmailInBrowser(page: Page, email: string) {
  await page.goto("/");
  await enterEmail(page, email);
  await page.waitForURL("**/account");
}

test.describe("browser flows: passkey PRF and /link/{id}", () => {
  test("registers a PRF passkey, signs back in with it, completes passkey-locked attach and join links, and switches modes", async ({
    browser,
    baseURL,
  }) => {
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

    // 1. Sign in with email and register a PRF-capable passkey
    await signInWithEmailInBrowser(page, "prf-user@example.com");
    await page.click("#add-passkey-btn");
    await expect(page.locator(".tag.accent", { hasText: /^Can lock account$/ })).toBeVisible({ timeout: 10_000 });

    // 2. Sign out and sign back in using the discoverable passkey
    await page.click('button:has-text("Sign out")');
    await page.waitForURL(`${baseURL}/`);
    await page.click("#passkey-signin-btn");
    await page.waitForURL("**/account");
    await expect(page.locator("h1")).toHaveText("Account");

    // 3. Attach a device via other-device /link/{id} (always defaults to ordinary service mode with no choice)
    const attachIdBytes = randomBytes(16);
    const attachId = base32(attachIdBytes);
    const device1 = EncKeyPair.generate();
    const expectedCode = computeCheckCode(attachIdBytes, device1.publicKey);

    const createAttach = await page.request.post(`${baseURL}/v1/links`, {
      data: {
        id: attachId,
        key: device1.publicKeyB64,
        name: "Workstation",
        kind: "device",
        purpose: "attach",
      },
    });
    expect(createAttach.status()).toBe(201);

    await page.goto(`/link/${attachId}`);
    await expect(page.locator("#link-check-code")).toHaveText(expectedCode);
    await expect(page.locator("h1")).toContainText("Workstation");
    await expect(page.locator('input[name="bundle_mode"]')).toHaveCount(0);

    await page.click("#link-approve-btn");
    await expect(page.locator("#link-status")).toContainText("Waiting for your device");

    // Device 1 polls answer, decrypts page_pk + signup_ticket, uploads HPKE-sealed bundle
    const ans1Res = await page.request.get(`${baseURL}/v1/links/${attachId}/answer`);
    expect(ans1Res.status()).toBe(200);
    const { box: ans1Box } = (await ans1Res.json()) as { box: string };
    const openedAttach = JSON.parse(
      fromUtf8(hpkeOpen(device1.toBytes(), "killjoy/account/link/v1", attachIdBytes, fromB64(ans1Box))),
    ) as { attach: { key: string; signup_ticket?: string } };
    expect(openedAttach.attach.signup_ticket).toBeTruthy();

    const bundle = makeBundle();
    const sealedBundle = b64(
      hpkeSeal(
        fromB64(openedAttach.attach.key),
        "killjoy/account/bundle/v1",
        attachIdBytes,
        utf8(JSON.stringify(bundle)),
      ),
    );
    const putBundle = await page.request.put(`${baseURL}/v1/links/${attachId}/bundle`, {
      data: { box: sealedBundle },
    });
    expect(putBundle.status()).toBe(201);

    // Browser opens bundle and stores it in default mode.
    await expect(page.locator("#link-status")).toContainText("Done. Your Killjoy account is ready.", {
      timeout: 15_000,
    });

    // Enable passkey lock on /account afterwards.
    await page.goto("/account");
    await page.click("#switch-to-passkey-btn");
    await expect(page.locator("text=Locked with a passkey")).toBeVisible({ timeout: 10_000 });

    // 4. Join a second device from the passkey-locked account
    const joinIdBytes = randomBytes(16);
    const joinId = base32(joinIdBytes);
    const device2 = EncKeyPair.generate();
    const joinCode = computeCheckCode(joinIdBytes, device2.publicKey);

    const createJoin = await page.request.post(`${baseURL}/v1/links`, {
      data: {
        id: joinId,
        key: device2.publicKeyB64,
        name: "Phone",
        kind: "device",
        purpose: "join",
      },
    });
    expect(createJoin.status()).toBe(201);

    await page.goto(`/link/${joinId}`);
    await expect(page.locator("#link-check-code")).toHaveText(joinCode);
    await page.click("#link-approve-btn");
    await expect(page.locator("#link-status")).toContainText("Approved. You can return to your device now.", {
      timeout: 10_000,
    });

    const joinAnsRes = await page.request.get(`${baseURL}/v1/links/${joinId}/answer`);
    expect(joinAnsRes.status()).toBe(200);
    const { box: joinBox } = (await joinAnsRes.json()) as { box: string };
    const openedJoin = JSON.parse(
      fromUtf8(hpkeOpen(device2.toBytes(), "killjoy/account/link/v1", joinIdBytes, fromB64(joinBox))),
    );
    expect(openedJoin).toEqual(bundle);

    // 5. Switch from Passkey lock -> ordinary -> back to Passkey lock on /account
    await page.goto("/account");
    await page.click("#switch-to-service-btn");
    await expect(page.locator("text=Killjoy stores a copy of your keys")).toBeVisible({ timeout: 10_000 });
    await page.click("#switch-to-passkey-btn");
    await expect(page.locator("text=Locked with a passkey")).toBeVisible({ timeout: 10_000 });

    await context.close();
  });

  test("same-device new-account link auto-approves and redirects, and same-device existing-account join asks once", async ({
    browser,
    baseURL,
  }) => {
    const context = await browser.newContext();
    const page = await context.newPage();

    // Intercept loopback return to inspect query params cleanly.
    await page.route("http://127.0.0.1:18799/**", async (route) => {
      await route.fulfill({ status: 200, contentType: "text/plain", body: "loopback-ok" });
    });

    // 1. Same-device join with no account yet -> auto-approves straight to loopback return,
    //    because the person signs in after the device asked.
    const id1Bytes = randomBytes(16);
    const id1 = base32(id1Bytes);
    const dev1 = EncKeyPair.generate();
    const create1 = await page.request.post(`${baseURL}/v1/links`, {
      data: {
        id: id1,
        key: dev1.publicKeyB64,
        name: "Galaxy A56",
        kind: "device",
        purpose: "join",
        return: "http://127.0.0.1:18799/return",
      },
    });
    expect(create1.status()).toBe(201);
    await signInWithEmailInBrowser(page, "samedevice-browser@example.com");

    await page.goto(`/link/${id1}`);
    await page.waitForURL("http://127.0.0.1:18799/return**", { timeout: 10_000 });
    const ret1 = new URL(page.url());
    expect(ret1.searchParams.get("link")).toBe(id1);
    const code1 = ret1.searchParams.get("code")!;
    expect(code1).toBeTruthy();

    // Missing code returns 404; valid code returns the attach offer once.
    expect((await page.request.get(`${baseURL}/v1/links/${id1}/answer`)).status()).toBe(404);
    const ans1 = await page.request.get(`${baseURL}/v1/links/${id1}/answer?code=${encodeURIComponent(code1)}`);
    expect(ans1.status()).toBe(200);
    const { box: box1 } = (await ans1.json()) as { box: string };
    const opened1 = JSON.parse(
      fromUtf8(hpkeOpen(dev1.toBytes(), "killjoy/account/link/v1", id1Bytes, fromB64(box1))),
    ) as { attach: { key: string; signup_ticket: string } };
    expect(opened1.attach.signup_ticket).toBeTruthy();

    // Device uploads its sealed bundle; server opens and stores it in service mode.
    const bundle = makeBundle();
    const sealedBundle = b64(
      hpkeSeal(fromB64(opened1.attach.key), "killjoy/account/bundle/v1", id1Bytes, utf8(JSON.stringify(bundle))),
    );
    expect((await page.request.put(`${baseURL}/v1/links/${id1}/bundle`, { data: { box: sealedBundle } })).status()).toBe(
      201,
    );

    // 2. Same-device join when account exists -> asks once with no check code, redirects with fragment for "tab".
    const id2Bytes = randomBytes(16);
    const id2 = base32(id2Bytes);
    const dev2 = EncKeyPair.generate();
    const create2 = await page.request.post(`${baseURL}/v1/links`, {
      data: {
        id: id2,
        key: dev2.publicKeyB64,
        name: "Firefox",
        kind: "device",
        purpose: "join",
        return: "tab",
      },
    });
    expect(create2.status()).toBe(201);

    await page.goto(`/link/${id2}`);
    await expect(page.locator("h1")).toHaveText("Add Firefox to your Killjoy account?");
    await expect(page.locator("#link-check-code")).toHaveCount(0);
    await page.click("#link-approve-btn");
    await page.waitForURL(`**/link/${id2}/done#**`, { timeout: 10_000 });
    const doneUrl = new URL(page.url());
    const hashParams = new URLSearchParams(doneUrl.hash.slice(1));
    expect(hashParams.get("link")).toBe(id2);
    const code2 = hashParams.get("code")!;
    expect(code2).toBeTruthy();
    await expect(page.locator("body")).not.toContainText(code2);

    const ans2 = await page.request.get(`${baseURL}/v1/links/${id2}/answer?code=${encodeURIComponent(code2)}`);
    expect(ans2.status()).toBe(200);
    const { box: box2 } = (await ans2.json()) as { box: string };
    expect(JSON.parse(fromUtf8(hpkeOpen(dev2.toBytes(), "killjoy/account/link/v1", id2Bytes, fromB64(box2))))).toEqual(
      bundle,
    );

    await context.close();
  });

  test("shows a clear fallback when the passkey authenticator does not support PRF", async ({
    browser,
    baseURL,
  }) => {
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
        hasPrf: false,
      },
    });

    await signInWithEmailInBrowser(page, "noprf-user@example.com");
    await page.click("#add-passkey-btn");
    await expect(page.locator("#passkey-note")).toContainText("cannot lock your account", {
      timeout: 10_000,
    });
    // After reload, passkey is tagged "Sign-in only"
    await expect(page.locator("text=Sign-in only")).toBeVisible({ timeout: 10_000 });

    await context.close();
  });
});

test("email verification keeps the chosen address, retries inline and remembers only the method", async ({ page }) => {
  await page.setViewportSize({ width: 360, height: 760 });
  await page.clock.install();
  await page.goto("/");
  const email = "retry@example.com";
  await page.fill("#signin-email", email);
  await page.getByRole("button", { name: "Continue with email" }).click();
  await expect(page.locator("#verify-code")).toBeFocused();
  await expect(page.locator("#signin-methods")).toBeHidden();
  await expect(page.locator("#resend-code")).toBeDisabled();
  await expect(page.locator("#sent-address")).toHaveText(email);
  await page.clock.fastForward(31_000);
  await expect(page.locator("#resend-code")).toBeEnabled();
  const resent = page.waitForResponse((response) => response.url().endsWith("/auth/email/start"));
  await page.click("#resend-code");
  expect((await resent).ok()).toBe(true);
  await expect(page.locator("#verify-code")).toBeFocused();
  await expect(page.locator("#resend-code")).toBeDisabled();
  await page.click("#change-email");
  await expect(page.locator("#signin-email")).toHaveValue(email);
  await page.fill("#signin-email", "corrected@example.com");
  await page.getByRole("button", { name: "Continue with email" }).click();
  await expect(page.locator("#sent-address")).toHaveText("corrected@example.com");
  const code = await emailCode(page, "corrected@example.com");
  await page.fill("#verify-code", code === "000000" ? "111111" : "000000");
  await expect(page.locator("#code-error")).toBeVisible();
  await page.fill("#verify-code", code.slice(0, 3) + "-" + code.slice(3));
  await page.waitForURL("**/account");
  await page.getByRole("button", { name: "Sign out", exact: true }).click();
  await expect(page.locator("#email-start-form")).toContainText("last used");
  await expect(page.locator("#signin-email")).toHaveValue("");
});

test("switching accounts keeps the requested device and asks before starting empty", async ({ page }) => {
  await signInWithEmailInBrowser(page, "before@example.com");
  const id = base32(randomBytes(16));
  const created = await page.request.post("/v1/links", {
    data: { id, name: "My phone", key: EncKeyPair.generate().publicKeyB64, kind: "device", purpose: "join", return: "tab" },
  });
  expect(created.status()).toBe(201);
  await page.goto(`/link/${id}`);
  await page.getByRole("button", { name: "Switch accounts" }).click();
  await expect(page.locator("#signin-methods")).toContainText("My phone");
  await enterEmail(page, "after@example.com");
  await page.waitForURL(`**/link/${id}`);
  await expect(page.locator("#link-approve-btn")).toHaveText("Create account on My phone");
  await expect(page.locator("main")).toContainText("after@example.com");
  await expect(page.locator("#link-check-code")).toHaveCount(0);
});

test("web setup can resume after the first device connects and still requires approval", async ({ page, baseURL }) => {
  const id = base32(randomBytes(16));
  const created = await page.request.post("/v1/links", {
    data: {
      id, name: "This browser", key: EncKeyPair.generate().publicKeyB64,
      kind: "app", purpose: "join", return: "https://app.killjoy.day/",
    },
  });
  expect(created.status()).toBe(201);
  await page.goto(`/link/${id}`);
  await enterEmail(page, "dashboard-first@example.com");
  await expect(page.getByRole("heading", { name: "Set up your first device" })).toBeVisible();
  await page.click("#resume-setup");
  await expect(page.locator("#setup-status")).toContainText("No device");
  await expect(page.locator("#link-approve-btn")).toHaveCount(0);
  const saved = await page.request.put("/api/bundle", {
    headers: { origin: baseURL! }, data: { mode: "service", bundle: makeBundle() },
  });
  expect(saved.ok()).toBe(true);
  await page.click("#resume-setup");
  await expect(page.locator("#link-approve-btn")).toHaveText("Add This browser");
  await expect(page.locator("#link-check-code")).toHaveCount(0);
  expect(new URL(page.url()).pathname).toBe(`/link/${id}`);
});
