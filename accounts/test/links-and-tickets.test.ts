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
    expect(pageHtml).toContain("Never approve a link someone else sent you");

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
    expect(page).toContain("Approving makes a new one on Phone");
    expect(page).toContain('id="link-approve-btn"');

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
    expect(appPage).toContain("can only join one");
    expect(appPage).not.toContain('id="link-approve-btn"');
  });
});
