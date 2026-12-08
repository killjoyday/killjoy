import { env } from "cloudflare:workers";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { handleRequest } from "../src/index";
import { decryptBundleAtRest } from "../src/crypto";
import { b64, randomBytes } from "../src/encoding";
import { buildSignedKeeperRevocation } from "../client/crypto";
import { ORIGIN, TestBrowser, makeSampleBundle, resetDb } from "./helpers";

describe("bundle encryption at rest, deletion and security controls", () => {
  beforeEach(async () => {
    await resetDb();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("encrypts sign-in bundles at rest under BUNDLE_KEY bound to userId and revokes keeper on delete", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("bundle@example.com");
    const acc = (await (await b.fetch("/api/account")).json()) as { user: { id: string } };
    const sample = makeSampleBundle("https://relay.killjoy.day");

    expect((await b.fetch("/api/bundle", { method: "PUT", json: { mode: "service", bundle: sample } })).status).toBe(
      200,
    );

    // D1 row does not contain plaintext account secret or keeper key
    const row = await env.DB.prepare("SELECT mode, ciphertext FROM bundles WHERE user_id = ?")
      .bind(acc.user.id)
      .first<{ mode: string; ciphertext: string }>();
    expect(row?.mode).toBe("service");
    expect(row!.ciphertext).not.toContain(sample.account_secret);
    expect(row!.ciphertext).not.toContain(sample.keeper.sign_key);

    // Decrypting with wrong user_id fails AAD check
    await expect(
      decryptBundleAtRest(env.BUNDLE_KEY, "u_otheruser00000000000000000", row!.ciphertext),
    ).rejects.toThrow();

    // Deleting sign-in posts a signed keeper self-revocation to the relay
    let postedUrl = "";
    let postedHeaders: Headers | null = null;
    let postedBody = "";
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      postedUrl = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      postedHeaders = new Headers(init?.headers);
      postedBody = String(init?.body ?? "");
      return Response.json({ registered_at: Date.now() }, { status: 201 });
    });

    const del = await b.fetch("/api/account/delete", { method: "POST", json: {} });
    expect(del.status).toBe(200);
    expect(await del.json()).toEqual({ deleted: true, keeper_revoked: true });
    expect(postedUrl).toBe(`https://relay.killjoy.day/v1/accounts/${sample.account}/revocations`);
    expect(postedHeaders!.get("killjoy-client")).toBe(sample.keeper.client);
    expect(postedHeaders!.get("killjoy-signature")).toBeTruthy();
    expect(JSON.parse(postedBody).revocation).toBeTruthy();

    // User, bundle and sessions are gone
    expect((await b.fetch("/api/account")).status).toBe(401);
    expect(await env.DB.prepare("SELECT COUNT(*) AS n FROM users").first<{ n: number }>()).toEqual({ n: 0 });
  });

  it("forwards browser-signed keeper revocation on passkey-mode deletion without ever receiving the bundle", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("pkdel@example.com");
    const acc = (await (await b.fetch("/api/account")).json()) as { user: { id: string } };
    const sample = makeSampleBundle("https://relay.killjoy.day");

    // Seed a passkey row and a passkey-locked bundle directly
    const credId = b64(randomBytes(16));
    await env.DB.prepare(
      "INSERT INTO passkeys (credential_id, user_id, public_key, cose_alg, sign_count, prf_supported, name, created_at) VALUES (?, ?, ?, -7, 0, 1, 'PK', ?)",
    )
      .bind(credId, acc.user.id, b64(randomBytes(32)), Date.now())
      .run();
    await b.fetch("/api/bundle", {
      method: "PUT",
      json: {
        mode: "passkey",
        box: b64(randomBytes(128)),
        passkey_credential_id: credId,
        prf_salt: b64(randomBytes(32)),
      },
    });

    let forwardedTo = "";
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      forwardedTo = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      return Response.json({ registered_at: Date.now() }, { status: 201 });
    });

    const signedRevocation = buildSignedKeeperRevocation(sample);
    const del = await b.fetch("/api/account/delete", {
      method: "POST",
      json: { signed_revocation: signedRevocation },
    });
    expect(del.status).toBe(200);
    expect(await del.json()).toEqual({ deleted: true, keeper_revoked: true });
    expect(forwardedTo).toBe(`https://relay.killjoy.day/v1/accounts/${sample.account}/revocations`);
  });

  it("sets strict CSP with no inline scripts, prevents open redirects, enforces rate limits and hides dev outbox in prod", async () => {
    const b = new TestBrowser();
    const res = await b.fetch("/");
    expect(res.status).toBe(200);
    const csp = res.headers.get("content-security-policy") ?? "";
    expect(csp).toContain("default-src 'none'");
    expect(csp).toContain("script-src 'self'");
    expect(csp).not.toContain("unsafe-inline");
    expect(res.headers.get("x-frame-options")).toBe("DENY");
    expect(res.headers.get("x-content-type-options")).toBe("nosniff");

    const html = await res.text();
    expect(html).not.toMatch(/<script(?![^>]*\bsrc=)/i);
    expect(html).toContain("https://killjoy.day/privacy");

    // Open redirect attempts are ignored and fall back to /account
    await b.signInWithEmail("redir@example.com", "https://evil.example/steal");
    for (const bad of ["//evil.example", "https://evil.example", "/\\evil.example", "/account?x=1"]) {
      const r = await b.fetch(`/?next=${encodeURIComponent(bad)}`);
      expect(r.status).toBe(302);
      expect(r.headers.get("location")).toBe("/account");
    }

    // Rate limiter returns 429 with Retry-After when exceeded
    const tightEnv: Env = {
      ...env,
      DEV_EMAIL_OUTBOX: "0",
      RL_SIGNIN_START: {
        limit: async () => ({ success: false }),
      },
    } as unknown as Env;

    const limited = await handleRequest(
      new Request(`${ORIGIN}/auth/email/start`, {
        method: "POST",
        headers: {
          origin: ORIGIN,
          "content-type": "application/json",
          "cf-connecting-ip": "203.0.113.10",
        },
        body: JSON.stringify({ email: "a@example.com" }),
      }),
      tightEnv,
    );
    expect(limited.status).toBe(429);
    expect(limited.headers.get("retry-after")).toBe("60");

    // Dev outbox and dev agent-link bridge return 404 when DEV_EMAIL_OUTBOX is not "1"
    const prodOutbox = await handleRequest(new Request(`${ORIGIN}/__dev/outbox`), tightEnv);
    expect(prodOutbox.status).toBe(404);
    const prodAgentBridge = await handleRequest(
      new Request(`${ORIGIN}/__dev/agent-links`, { method: "POST", body: "{}" }),
      tightEnv,
    );
    expect(prodAgentBridge.status).toBe(404);
  });
});
