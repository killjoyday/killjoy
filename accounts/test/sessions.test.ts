import { env } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vitest";
import { TestBrowser, resetDb } from "./helpers";

describe("sessions, cookie security and Origin CSRF checks", () => {
  beforeEach(async () => {
    await resetDb();
  });

  it("sets __Host- cookie flags, stores only hashed tokens, slides expiry, and lists/ends sessions", async () => {
    const b1 = new TestBrowser();
    await b1.fetch("/auth/email/start", { method: "POST", json: { email: "sess@example.com" } });
    const outbox = (await (await b1.fetch("/__dev/outbox")).json()) as { messages: Array<{ text_body: string }> };
    const code = outbox.messages[0]!.text_body.match(/\b(\d{6})\b/)![1]!;

    const verify = await b1.fetch("/auth/email/verify", {
      method: "POST",
      headers: { "user-agent": "Mozilla/5.0 (X11; Linux x86_64) Chrome/130.0.0.0" },
      json: { email: "sess@example.com", code },
    });
    expect(verify.status).toBe(200);

    const setCookie = verify.headers.get("set-cookie") ?? "";
    expect(setCookie).toContain("__Host-killjoy_session=");
    expect(setCookie).toContain("HttpOnly");
    expect(setCookie).toContain("Secure");
    expect(setCookie).toContain("SameSite=Lax");
    expect(setCookie).toContain("Path=/");
    expect(setCookie).toContain("Max-Age=2592000");

    const rawToken = b1.cookies.get("__Host-killjoy_session")!;
    const dbRow = await env.DB.prepare("SELECT id, token_hash, expires_at FROM sessions").first<{
      id: string;
      token_hash: string;
      expires_at: number;
    }>();
    expect(dbRow).not.toBeNull();
    expect(dbRow!.token_hash).not.toBe(rawToken);

    // Backdate last_seen_at by 2 minutes to verify sliding expiry refresh
    await env.DB.prepare("UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE id = ?")
      .bind(Date.now() - 120_000, Date.now() + 1000 * 60 * 60, dbRow!.id)
      .run();

    const slidRes = await b1.fetch("/api/account");
    expect(slidRes.status).toBe(200);
    expect(slidRes.headers.get("set-cookie")).toContain("__Host-killjoy_session=");
    const slidRow = await env.DB.prepare("SELECT expires_at FROM sessions WHERE id = ?")
      .bind(dbRow!.id)
      .first<{ expires_at: number }>();
    expect(slidRow!.expires_at).toBeGreaterThan(Date.now() + 29 * 24 * 60 * 60 * 1000);

    // Sign in from a second browser, list sessions, and end the other session
    const b2 = new TestBrowser();
    await b2.signInWithEmail("sess@example.com");

    const acc = (await (await b1.fetch("/api/account")).json()) as {
      sessions: Array<{ id: string; current: boolean }>;
    };
    expect(acc.sessions).toHaveLength(2);
    const other = acc.sessions.find((s) => !s.current)!;

    const endRes = await b1.fetch(`/api/sessions/${other.id}`, { method: "DELETE" });
    expect(endRes.status).toBe(200);

    // Ended session is immediately rejected
    expect((await b2.fetch("/api/account")).status).toBe(401);
    expect((await b1.fetch("/api/account")).status).toBe(200);

    // Sign out clears session
    const out = await b1.fetch("/auth/sign-out", { method: "POST", json: {} });
    expect(out.status).toBe(200);
    expect(b1.cookies.has("__Host-killjoy_session")).toBe(false);
    expect((await b1.fetch("/api/account")).status).toBe(401);
  });

  it("rejects state-changing cookie requests with missing or foreign Origin", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("csrf@example.com");

    const noOrigin = await b.fetch("/auth/sign-out", { method: "POST", json: {}, omitOrigin: true });
    expect(noOrigin.status).toBe(403);

    const evilOrigin = await b.fetch("/auth/sign-out", {
      method: "POST",
      headers: { origin: "https://evil.example" },
      json: {},
    });
    expect(evilOrigin.status).toBe(403);

    // Session is still valid
    expect((await b.fetch("/api/account")).status).toBe(200);
  });
});
