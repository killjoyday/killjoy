import { env } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vitest";
import { EncKeyPair } from "../../sdk/ts/src/keys.ts";
import { hpkeOpen, hpkeSeal } from "../../sdk/ts/src/hpke.ts";
import { b64, base32, fromB64, fromUtf8, randomBytes, utf8 } from "../src/encoding";
import {
  LINK_BUNDLE_CONTEXT,
  LINK_CHECK_CONTEXT,
  computeCheckCode,
  ed25519PublicKeyFromSeed,
  verifySignupTicket,
} from "../src/crypto";
import { openAttachedBundle, openPasskeyBox, sealLinkAnswer, sealPasskeyBox } from "../client/crypto";
import { TestBrowser, makeSampleBundle, resetDb } from "./helpers";

describe("device links and signup tickets", () => {
  beforeEach(async () => {
    await resetDb();
  });

  it("runs a full attach flow (with signup ticket, HPKE boxes, CORS) and then a join flow in both modes", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("device@example.com");

    // 1. New device starts an attach link (unauthenticated, cross-origin CORS)
    const idBytes = randomBytes(16);
    const linkId = base32(idBytes);
    const deviceKeys = EncKeyPair.generate();
    const expectedCode = computeCheckCode(idBytes, deviceKeys.publicKey);

    const createRes = await b.fetch("/v1/links", {
      method: "POST",
      omitOrigin: true,
      json: {
        id: linkId,
        key: deviceKeys.publicKeyB64,
        name: "ThinkPad",
        kind: "device",
        purpose: "attach",
      },
    });
    expect(createRes.status).toBe(201);
    expect(createRes.headers.get("access-control-allow-origin")).toBe("*");

    // Idempotent retry returns 200; conflicting payload returns 409
    const retryRes = await b.fetch("/v1/links", {
      method: "POST",
      omitOrigin: true,
      json: {
        id: linkId,
        key: deviceKeys.publicKeyB64,
        name: "ThinkPad",
        kind: "device",
        purpose: "attach",
      },
    });
    expect(retryRes.status).toBe(200);
    const conflictRes = await b.fetch("/v1/links", {
      method: "POST",
      omitOrigin: true,
      json: {
        id: linkId,
        key: EncKeyPair.generate().publicKeyB64,
        name: "ThinkPad",
        kind: "device",
        purpose: "attach",
      },
    });
    expect(conflictRes.status).toBe(409);

    // 2. /link/{id} renders the check code and device name
    const pageHtml = await (await b.fetch(`/link/${linkId}`)).text();
    expect(pageHtml).toContain(expectedCode);
    expect(pageHtml).toContain("ThinkPad");
    expect(pageHtml).toContain("This code must match the one shown on ThinkPad");
    expect(pageHtml).not.toContain("recovery bundle");

    // Client polling before answer gets 404
    const earlyPoll = await b.fetch(`/v1/links/${linkId}/answer`);
    expect(earlyPoll.status).toBe(404);
    expect(earlyPoll.headers.get("access-control-allow-origin")).toBe("*");

    // 3. Page requests a signup ticket (sign-in has no account yet) and writes attach answer
    const ticketRes = await b.fetch("/api/tickets", { method: "POST", json: {} });
    expect(ticketRes.status).toBe(201);
    const { ticket } = (await ticketRes.json()) as { ticket: string };
    const pubKey = await ed25519PublicKeyFromSeed(env.TICKET_SIGNING_KEY);
    const verifiedTicket = await verifySignupTicket(pubKey, ticket);
    expect(verifiedTicket).not.toBeNull();
    expect(verifiedTicket!.relay).toBe("https://relay.killjoy.day");

    const pageKeys = EncKeyPair.generate();
    const attachAnswerBox = sealLinkAnswer(
      deviceKeys.publicKeyB64,
      linkId,
      JSON.stringify({ attach: { key: pageKeys.publicKeyB64, signup_ticket: ticket } }),
    );
    expect(
      (await b.fetch(`/v1/links/${linkId}/answer`, { method: "PUT", json: { box: attachAnswerBox } })).status,
    ).toBe(201);

    // Write-once: different answer returns 409; identical returns 200
    expect(
      (await b.fetch(`/v1/links/${linkId}/answer`, { method: "PUT", json: { box: attachAnswerBox } })).status,
    ).toBe(200);
    const otherBox = sealLinkAnswer(deviceKeys.publicKeyB64, linkId, JSON.stringify({ attach: { key: pageKeys.publicKeyB64 } }));
    expect(
      (await b.fetch(`/v1/links/${linkId}/answer`, { method: "PUT", json: { box: otherBox } })).status,
    ).toBe(409);

    // 4. Device reads answer, opens HPKE box, seals bundle to pageKeys, uploads bundle
    const ansRes = await b.fetch(`/v1/links/${linkId}/answer`);
    expect(ansRes.status).toBe(200);
    const { box: receivedAns } = (await ansRes.json()) as { box: string };
    const openedAttach = JSON.parse(
      fromUtf8(hpkeOpen(deviceKeys.toBytes(), LINK_CHECK_CONTEXT, idBytes, fromB64(receivedAns))),
    ) as { attach: { key: string; signup_ticket: string } };
    expect(openedAttach.attach.key).toBe(pageKeys.publicKeyB64);
    expect(openedAttach.attach.signup_ticket).toBe(ticket);

    const sampleBundle = makeSampleBundle();
    const bundleBox = b64(
      hpkeSeal(fromB64(openedAttach.attach.key), LINK_BUNDLE_CONTEXT, idBytes, utf8(JSON.stringify(sampleBundle))),
    );
    expect(
      (await b.fetch(`/v1/links/${linkId}/bundle`, { method: "PUT", omitOrigin: true, json: { box: bundleBox } }))
        .status,
    ).toBe(201);

    // Write-once on bundle side
    expect(
      (await b.fetch(`/v1/links/${linkId}/bundle`, { method: "PUT", omitOrigin: true, json: { box: bundleBox } }))
        .status,
    ).toBe(200);
    expect(
      (
        await b.fetch(`/v1/links/${linkId}/bundle`, {
          method: "PUT",
          omitOrigin: true,
          json: { box: b64(randomBytes(64)) },
        })
      ).status,
    ).toBe(409);

    // 5. Page reads bundle box, opens it, saves bundle in service mode
    const gotBundleBox = (await (await b.fetch(`/v1/links/${linkId}/bundle`)).json()) as { box: string };
    const openedBundleJson = openAttachedBundle(pageKeys, linkId, gotBundleBox.box);
    expect(JSON.parse(openedBundleJson)).toEqual(sampleBundle);

    const saveRes = await b.fetch("/api/bundle", {
      method: "PUT",
      json: { mode: "service", bundle: sampleBundle },
    });
    expect(saveRes.status).toBe(200);

    // Now that the sign-in has an account, issuing another signup ticket returns 409
    expect((await b.fetch("/api/tickets", { method: "POST", json: {} })).status).toBe(409);

    // 6. A second device runs a join link and receives the bundle
    const joinIdBytes = randomBytes(16);
    const joinId = base32(joinIdBytes);
    const phoneKeys = EncKeyPair.generate();
    expect(
      (
        await b.fetch("/v1/links", {
          method: "POST",
          omitOrigin: true,
          json: {
            id: joinId,
            key: phoneKeys.publicKeyB64,
            name: "Pixel",
            kind: "device",
            purpose: "join",
          },
        })
      ).status,
    ).toBe(201);

    // Page reads bundle from service, seals to phoneKeys, puts answer
    const stored = (await (await b.fetch("/api/bundle")).json()) as { mode: "service"; bundle: typeof sampleBundle };
    expect(stored.mode).toBe("service");
    const joinBox = sealLinkAnswer(phoneKeys.publicKeyB64, joinId, JSON.stringify(stored.bundle));
    expect((await b.fetch(`/v1/links/${joinId}/answer`, { method: "PUT", json: { box: joinBox } })).status).toBe(201);

    const phoneAns = (await (await b.fetch(`/v1/links/${joinId}/answer`)).json()) as { box: string };
    const phonePlain = fromUtf8(hpkeOpen(phoneKeys.toBytes(), LINK_CHECK_CONTEXT, joinIdBytes, fromB64(phoneAns.box)));
    expect(JSON.parse(phonePlain)).toEqual(sampleBundle);

    // Passkey mode roundtrip for join box
    const prfOutput = randomBytes(32);
    const acc = (await (await b.fetch("/api/account")).json()) as { user: { id: string } };
    const pkBox = sealPasskeyBox(prfOutput, acc.user.id, JSON.stringify(sampleBundle));
    const unlocked = openPasskeyBox(prfOutput, acc.user.id, pkBox);
    expect(JSON.parse(unlocked)).toEqual(sampleBundle);
  });

  it("enforces 10-minute expiry on links and 3/day cap on signup tickets", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("limits@example.com");

    // 3 signup tickets succeed, 4th returns 429 with Retry-After
    for (let i = 0; i < 3; i++) {
      const r = await b.fetch("/api/tickets", { method: "POST", json: {} });
      expect(r.status).toBe(201);
    }
    const fourth = await b.fetch("/api/tickets", { method: "POST", json: {} });
    expect(fourth.status).toBe(429);
    expect(Number(fourth.headers.get("retry-after"))).toBeGreaterThan(0);

    // Link expiry
    const linkId = base32(randomBytes(16));
    const devKeys = EncKeyPair.generate();
    await b.fetch("/v1/links", {
      method: "POST",
      omitOrigin: true,
      json: { id: linkId, key: devKeys.publicKeyB64, name: "Old", kind: "app", purpose: "join" },
    });
    await env.DB.prepare("UPDATE links SET expires_at = ? WHERE id = ?")
      .bind(Date.now() - 1000, linkId)
      .run();

    expect((await b.fetch(`/link/${linkId}`)).status).toBe(404);
    expect(
      (await b.fetch(`/v1/links/${linkId}/answer`, { method: "PUT", json: { box: b64(randomBytes(64)) } })).status,
    ).toBe(404);
    expect((await b.fetch(`/v1/links/${linkId}/answer`)).status).toBe(404);
  });
});

describe("a join by a sign-in with no account", () => {
  beforeEach(async () => {
    await resetDb();
  });

  async function signedIn(email: string): Promise<TestBrowser> {
    const b = new TestBrowser();
    await b.fetch("/auth/email/start", { method: "POST", json: { email } });
    const outbox = (await (await b.fetch("/__dev/outbox")).json()) as { messages: Array<{ text_body: string }> };
    const code = outbox.messages[0]!.text_body.match(/\b(\d{6})\b/)![1]!;
    await b.fetch("/auth/email/verify", { method: "POST", json: { email, code } });
    return b;
  }

  it("offers a device a new account and takes its bundle; tells an app it can only join", async () => {
    const b = await signedIn("fresh@example.com");
    const keys = EncKeyPair.generate();

    const deviceId = base32(randomBytes(16));
    await b.fetch("/v1/links", {
      method: "POST",
      json: { id: deviceId, key: keys.publicKeyB64, name: "Phone", kind: "device", purpose: "join" },
    });
    const page = await (await b.fetch(`/link/${deviceId}`, { headers: { accept: "text/html" } })).text();
    expect(page).toContain('data-link-purpose="attach"');
    expect(page).toContain("starts a new account on Phone");
    expect(page).toContain('id="link-approve-btn"');
    expect(page).not.toContain("recovery bundle");

    // The page answers with an offer; the device then sends its bundle, as on an attach.
    const offer = sealLinkAnswer(keys.publicKeyB64, deviceId, JSON.stringify({ attach: { key: keys.publicKeyB64 } }));
    expect((await b.fetch(`/v1/links/${deviceId}/answer`, { method: "PUT", json: { box: offer } })).status).toBe(201);
    const bundleBox = sealLinkAnswer(keys.publicKeyB64, deviceId, "{}");
    const put = await new TestBrowser().fetch(`/v1/links/${deviceId}/bundle`, { method: "PUT", json: { box: bundleBox } });
    expect(put.status).toBe(201);

    const appId = base32(randomBytes(16));
    await b.fetch("/v1/links", {
      method: "POST",
      json: { id: appId, key: keys.publicKeyB64, name: "Browser", kind: "app", purpose: "join" },
    });
    const appPage = await (await b.fetch(`/link/${appId}`, { headers: { accept: "text/html" } })).text();
    expect(appPage).toContain("Set up your first device");
    expect(appPage).toContain("Get Android app");
    expect(appPage).toContain("Get browser extension");
    expect(appPage).toContain(`id="resume-setup" href="/link/${appId}"`);
    expect(appPage).not.toContain('id="link-approve-btn"');
  });
});

describe("same-device links, return allowlist, /app/return and assetlinks.json", () => {
  beforeEach(async () => {
    await resetDb();
  });

  it("enforces the return allowlist on POST /v1/links", async () => {
    const b = new TestBrowser();
    const keys = EncKeyPair.generate();

    const allowed = [
      "https://accounts.killjoy.day/app/return",
      "http://127.0.0.1:43123/account/return",
      "http://127.0.0.1:9000/",
      "https://app.killjoy.day/",
      "https://app.killjoy.day/sign-in/return",
      "tab",
    ];
    for (const ret of allowed) {
      const id = base32(randomBytes(16));
      const res = await b.fetch("/v1/links", {
        method: "POST",
        omitOrigin: true,
        json: { id, key: keys.publicKeyB64, name: "Phone", kind: "device", purpose: "join", return: ret },
      });
      expect(res.status, `expected allowed return: ${ret}`).toBe(201);
    }

    const rejected: unknown[] = [
      "",
      123,
      "https://evil.example/return",
      "https://app.killjoy.day.evil.com/return",
      "http://app.killjoy.day/return",
      "https://app.killjoy.day:8443/return",
      "https://accounts.killjoy.day/other",
      "https://accounts.killjoy.day/app/return?foo=bar",
      "https://accounts.killjoy.day/app/return#frag",
      "http://accounts.killjoy.day/app/return",
      "http://127.0.0.1/no-port",
      "https://127.0.0.1:43123/tls",
      "http://localhost:43123/localhost",
      "http://[::1]:43123/ipv6",
      "http://user:pass@127.0.0.1:43123/creds",
      "http://127.0.0.1:43123/frag#hash",
      "javascript:alert(1)",
    ];
    for (const ret of rejected) {
      const id = base32(randomBytes(16));
      const res = await b.fetch("/v1/links", {
        method: "POST",
        omitOrigin: true,
        json: { id, key: keys.publicKeyB64, name: "Phone", kind: "device", purpose: "join", return: ret },
      });
      expect(res.status, `expected rejected return: ${String(ret)}`).toBe(400);
    }
  });

  it("gates GET /v1/links/{id}/answer behind a hashed single-use code on same-device links", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("samedevice@example.com");
    const sample = makeSampleBundle();
    await b.fetch("/api/bundle", { method: "PUT", json: { mode: "service", bundle: sample } });

    const idBytes = randomBytes(16);
    const linkId = base32(idBytes);
    const deviceKeys = EncKeyPair.generate();
    const createRes = await b.fetch("/v1/links", {
      method: "POST",
      omitOrigin: true,
      json: {
        id: linkId,
        key: deviceKeys.publicKeyB64,
        name: "Galaxy A56",
        kind: "device",
        purpose: "join",
        return: "https://accounts.killjoy.day/app/return",
      },
    });
    expect(createRes.status).toBe(201);

    // Same-device /link/{id} has no check code and asks once naming the device.
    const pageHtml = await (await b.fetch(`/link/${linkId}`, { headers: { accept: "text/html" } })).text();
    expect(pageHtml).toContain("Add Galaxy A56 to your Killjoy account?");
    expect(pageHtml).not.toContain("link-check-code");
    expect(pageHtml).not.toContain("Check code");
    expect(pageHtml).toContain('data-return-to="https://accounts.killjoy.day/app/return"');

    // Before approval: 404.
    const before = await b.fetch(`/v1/links/${linkId}/answer`);
    expect(before.status).toBe(404);
    const beforeBody = await before.json();

    // Approve: PUT /answer returns a one-time code >= 128 bits, stored hashed in D1.
    const box = sealLinkAnswer(deviceKeys.publicKeyB64, linkId, JSON.stringify(sample));
    const putRes = await b.fetch(`/v1/links/${linkId}/answer`, { method: "PUT", json: { box } });
    expect(putRes.status).toBe(201);
    const { code } = (await putRes.json()) as { code: string };
    expect(code).toBeTruthy();
    expect(fromB64(code).byteLength).toBeGreaterThanOrEqual(16);

    const row = await env.DB.prepare("SELECT code_hash, code_used_at FROM links WHERE id = ?")
      .bind(linkId)
      .first<{ code_hash: string; code_used_at: number | null }>();
    expect(row?.code_hash).toBeTruthy();
    expect(row?.code_hash).not.toContain(code);
    expect(row?.code_used_at).toBeNull();

    // Missing or wrong code gets the exact same not_found response as before approval.
    const noCode = await b.fetch(`/v1/links/${linkId}/answer`);
    expect(noCode.status).toBe(404);
    expect(await noCode.json()).toEqual(beforeBody);

    const wrongCode = await b.fetch(`/v1/links/${linkId}/answer?code=wrong-code`);
    expect(wrongCode.status).toBe(404);
    expect(await wrongCode.json()).toEqual(beforeBody);

    // Correct code releases the sealed box once.
    const ok = await b.fetch(`/v1/links/${linkId}/answer?code=${encodeURIComponent(code)}`);
    expect(ok.status).toBe(200);
    const { box: gotBox } = (await ok.json()) as { box: string };
    expect(gotBox).toBe(box);

    // Reusing the same code gets not_found (single use).
    const replay = await b.fetch(`/v1/links/${linkId}/answer?code=${encodeURIComponent(code)}`);
    expect(replay.status).toBe(404);
    expect(await replay.json()).toEqual(beforeBody);
  });

  it("asks before setting up a device when the browser was already signed in", async () => {
    // A session that was here before the device asked may not be the person's own.
    const b = new TestBrowser();
    await b.signInWithEmail("already@example.com");

    const linkId = base32(randomBytes(16));
    expect(
      (
        await b.fetch("/v1/links", {
          method: "POST",
          omitOrigin: true,
          json: {
            id: linkId,
            key: EncKeyPair.generate().publicKeyB64,
            name: "Galaxy A56",
            kind: "device",
            purpose: "join",
            return: "https://accounts.killjoy.day/app/return",
          },
        })
      ).status,
    ).toBe(201);

    const pageHtml = await (await b.fetch(`/link/${linkId}`, { headers: { accept: "text/html" } })).text();
    expect(pageHtml).toContain('data-auto-approve="0"');
    expect(pageHtml).toContain("Set up Galaxy A56");
    expect(pageHtml).toContain("Signed in as already@example.com");
    expect(pageHtml).toContain("link-approve-btn");
    expect(pageHtml).not.toContain("link-check-code");
  });

  it("auto-approves a same-device new-account link and stores the uploaded bundle server-side", async () => {
    const b = new TestBrowser();

    const idBytes = randomBytes(16);
    const linkId = base32(idBytes);
    const deviceKeys = EncKeyPair.generate();
    expect(
      (
        await b.fetch("/v1/links", {
          method: "POST",
          omitOrigin: true,
          json: {
            id: linkId,
            key: deviceKeys.publicKeyB64,
            name: "Galaxy A56",
            kind: "device",
            purpose: "join",
            return: "https://accounts.killjoy.day/app/return",
          },
        })
      ).status,
    ).toBe(201);

    // The person signs in after the device asked, as the app's flow has it.
    await new Promise((resolve) => setTimeout(resolve, 5));
    await b.signInWithEmail("newphone@example.com");

    const pageHtml = await (await b.fetch(`/link/${linkId}`, { headers: { accept: "text/html" } })).text();
    expect(pageHtml).toContain('data-auto-approve="1"');
    expect(pageHtml).toContain("Setting up Galaxy A56");
    expect(pageHtml).not.toContain("link-check-code");
    expect(pageHtml).not.toContain("How should");

    // Simulate the page auto-approving with an attach_key so it can redirect immediately.
    const { ticket } = (await (await b.fetch("/api/tickets", { method: "POST", json: {} })).json()) as {
      ticket: string;
    };
    const pageKeys = EncKeyPair.generate();
    const answerBox = sealLinkAnswer(
      deviceKeys.publicKeyB64,
      linkId,
      JSON.stringify({ attach: { key: pageKeys.publicKeyB64, signup_ticket: ticket } }),
    );
    const putAns = await b.fetch(`/v1/links/${linkId}/answer`, {
      method: "PUT",
      json: { box: answerBox, attach_key: b64(pageKeys.toBytes()) },
    });
    expect(putAns.status).toBe(201);
    const { code } = (await putAns.json()) as { code: string };

    // Uploading bundle before the device redeems the return code is refused.
    const sample = makeSampleBundle();
    const bundleBox = b64(
      hpkeSeal(pageKeys.publicKey, LINK_BUNDLE_CONTEXT, idBytes, utf8(JSON.stringify(sample))),
    );
    expect(
      (await b.fetch(`/v1/links/${linkId}/bundle`, { method: "PUT", omitOrigin: true, json: { box: bundleBox } }))
        .status,
    ).toBe(409);

    // Device redeems code, gets attach answer, then uploads bundle.
    const ans = await b.fetch(`/v1/links/${linkId}/answer?code=${encodeURIComponent(code)}`);
    expect(ans.status).toBe(200);

    // A bogus ciphertext fails without poisoning the bundle slot.
    expect(
      (
        await b.fetch(`/v1/links/${linkId}/bundle`, {
          method: "PUT",
          omitOrigin: true,
          json: { box: b64(randomBytes(80)) },
        })
      ).status,
    ).toBe(400);

    // Valid bundle succeeds and is stored for the user in service mode.
    expect(
      (await b.fetch(`/v1/links/${linkId}/bundle`, { method: "PUT", omitOrigin: true, json: { box: bundleBox } }))
        .status,
    ).toBe(201);

    const stored = (await (await b.fetch("/api/bundle")).json()) as { mode: string; bundle: typeof sample };
    expect(stored.mode).toBe("service");
    expect(stored.bundle).toEqual(sample);
  });

  it("never replaces a passkey-locked account from a device's link", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("locked@example.com");
    const acc = (await (await b.fetch("/api/account")).json()) as { user: { id: string } };
    const credId = b64(randomBytes(16));
    await env.DB.prepare(
      "INSERT INTO passkeys (credential_id, user_id, public_key, cose_alg, sign_count, prf_supported, name, created_at) VALUES (?, ?, ?, -7, 0, 1, 'PK', ?)",
    )
      .bind(credId, acc.user.id, b64(randomBytes(32)), Date.now())
      .run();
    const lockedBox = b64(randomBytes(128));
    expect(
      (
        await b.fetch("/api/bundle", {
          method: "PUT",
          json: { mode: "passkey", box: lockedBox, passkey_credential_id: credId, prf_salt: b64(randomBytes(32)) },
        })
      ).status,
    ).toBe(200);

    for (const ret of ["https://accounts.killjoy.day/app/return", undefined]) {
      const idBytes = randomBytes(16);
      const linkId = base32(idBytes);
      const deviceKeys = EncKeyPair.generate();
      expect(
        (
          await b.fetch("/v1/links", {
            method: "POST",
            omitOrigin: true,
            json: {
              id: linkId,
              key: deviceKeys.publicKeyB64,
              name: "Galaxy A56",
              kind: "device",
              purpose: "attach",
              ...(ret ? { return: ret } : {}),
            },
          })
        ).status,
      ).toBe(201);

      // The page offers no way to replace it.
      const pageHtml = await (await b.fetch(`/link/${linkId}`, { headers: { accept: "text/html" } })).text();
      expect(pageHtml).toContain("locked with a passkey");
      expect(pageHtml).not.toContain("link-approve-btn");
      expect(pageHtml).not.toContain("link-check-code");

      if (!ret) continue;
      // And the service refuses the key that would let it open the device's bundle.
      const pageKeys = EncKeyPair.generate();
      const answerBox = sealLinkAnswer(
        deviceKeys.publicKeyB64,
        linkId,
        JSON.stringify({ attach: { key: pageKeys.publicKeyB64 } }),
      );
      const putAns = await b.fetch(`/v1/links/${linkId}/answer`, {
        method: "PUT",
        json: { box: answerBox, attach_key: b64(pageKeys.toBytes()) },
      });
      expect(putAns.status).toBe(409);
    }

    const stored = (await (await b.fetch("/api/bundle")).json()) as { mode: string; box: string };
    expect(stored.mode).toBe("passkey");
    expect(stored.box).toBe(lockedBox);
  });

  it("serves /app/return and /link/{id}/done without ever echoing the code, and serves assetlinks.json", async () => {
    const b = new TestBrowser();
    const secretCode = "SUPER_SECRET_ONE_TIME_CODE_12345";
    const appReturn = await b.fetch(`/app/return?link=aaaaaaaaaaaaaaaaaaaaaaaaaa&code=${secretCode}`);
    expect(appReturn.status).toBe(200);
    const appReturnHtml = await appReturn.text();
    expect(appReturnHtml).toContain("Go back to the Killjoy app");
    expect(appReturnHtml).not.toContain(secretCode);

    const done = await b.fetch("/link/aaaaaaaaaaaaaaaaaaaaaaaaaa/done");
    expect(done.status).toBe(200);
    const doneHtml = await done.text();
    expect(doneHtml).toContain("close this tab");
    expect(doneHtml).not.toContain(secretCode);

    const assetLinksRes = await b.fetch("/.well-known/assetlinks.json");
    expect(assetLinksRes.status).toBe(200);
    expect(assetLinksRes.headers.get("content-type")).toContain("application/json");
    const statements = (await assetLinksRes.json()) as Array<{
      relation: string[];
      target: { namespace: string; package_name: string; sha256_cert_fingerprints: string[] };
    }>;
    expect(statements).toHaveLength(1);
    expect(statements[0]!.relation).toEqual(["delegate_permission/common.handle_all_urls"]);
    expect(statements[0]!.target.namespace).toBe("android_app");
    expect(statements[0]!.target.package_name).toBe("day.killjoy");
    expect(statements[0]!.target.sha256_cert_fingerprints).toContain(
      "39:63:BC:E4:E9:0D:57:9B:CB:8D:F8:E9:9C:35:84:29:51:55:D2:60:EB:6F:58:C5:9E:B4:F3:36:70:C3:0A:01",
    );
    expect(statements[0]!.target.sha256_cert_fingerprints.length).toBeGreaterThanOrEqual(2);
  });
});
