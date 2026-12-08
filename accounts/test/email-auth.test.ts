import { env } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vitest";
import { TestBrowser, resetDb } from "./helpers";

describe("email code sign-in and email change", () => {
  beforeEach(async () => {
    await resetDb();
  });

  it("signs in with a 6-digit code and returns identical responses for new vs existing addresses (no enumeration)", async () => {
    const b1 = new TestBrowser();
    const rNew = await b1.fetch("/auth/email/start", {
      method: "POST",
      json: { email: "Alice@Example.com" },
    });
    expect(rNew.status).toBe(200);
    const bodyNew = await rNew.json();

    // Check email in dev outbox: plain and HTML parts, code + link + 10 min notice, hashed in D1
    const outbox = (await (await b1.fetch("/__dev/outbox")).json()) as {
      messages: Array<{ to_email: string; from_email: string; subject: string; text_body: string; html_body: string }>;
    };
    expect(outbox.messages.length).toBe(1);
    const msg = outbox.messages[0]!;
    expect(msg.to_email).toBe("alice@example.com");
    expect(msg.from_email).toBe("Killjoy <sign-in@killjoy.day>");
    expect(msg.text_body).toContain("10 minutes");
    expect(msg.html_body).toContain("10 minutes");
    const code = msg.text_body.match(/\b(\d{6})\b/)![1]!;
    expect(msg.html_body).toContain(code);

    // Code stored in D1 must be hashed, never plaintext
    const stored = await env.DB.prepare("SELECT code_hash, link_token_hash FROM email_codes").first<{
      code_hash: string;
      link_token_hash: string;
    }>();
    expect(stored?.code_hash).not.toContain(code);

    const vRes = await b1.fetch("/auth/email/verify", {
      method: "POST",
      json: { email: "alice@example.com", code },
    });
    expect(vRes.status).toBe(200);
    expect(b1.cookies.has("__Host-killjoy_session")).toBe(true);

    // Reusing the same code fails
    const b2 = new TestBrowser();
    const reuse = await b2.fetch("/auth/email/verify", {
      method: "POST",
      json: { email: "alice@example.com", code },
    });
    expect(reuse.status).toBe(400);

    // Requesting a code for an existing address returns the exact same shape as for an unknown address
    const rExisting = await b2.fetch("/auth/email/start", {
      method: "POST",
      json: { email: "alice@example.com" },
    });
    const rUnknown = await b2.fetch("/auth/email/start", {
      method: "POST",
      json: { email: "nobody@example.com" },
    });
    expect(rExisting.status).toBe(200);
    expect(rUnknown.status).toBe(200);
    expect(await rExisting.json()).toEqual(bodyNew);
    expect(await rUnknown.json()).toEqual(bodyNew);
  });

  it("locks a code out after 5 failed attempts and rejects expired codes", async () => {
    const b = new TestBrowser();
    await b.fetch("/auth/email/start", { method: "POST", json: { email: "bob@example.com" } });
    const outbox = (await (await b.fetch("/__dev/outbox")).json()) as {
      messages: Array<{ text_body: string }>;
    };
    const realCode = outbox.messages[0]!.text_body.match(/\b(\d{6})\b/)![1]!;
    const wrongCode = realCode === "000000" ? "111111" : "000000";

    for (let i = 0; i < 5; i++) {
      const fail = await b.fetch("/auth/email/verify", {
        method: "POST",
        json: { email: "bob@example.com", code: wrongCode },
      });
      expect(fail.status).toBe(400);
    }

    // Even the real code now fails after 5 wrong tries
    const afterLock = await b.fetch("/auth/email/verify", {
      method: "POST",
      json: { email: "bob@example.com", code: realCode },
    });
    expect(afterLock.status).toBe(400);

    // Test expiry
    await b.fetch("/auth/email/start", { method: "POST", json: { email: "carol@example.com" } });
    const outbox2 = (await (await b.fetch("/__dev/outbox")).json()) as {
      messages: Array<{ text_body: string }>;
    };
    const carolCode = outbox2.messages[0]!.text_body.match(/\b(\d{6})\b/)![1]!;
    await env.DB.prepare("UPDATE email_codes SET expires_at = ? WHERE email = 'carol@example.com'")
      .bind(Date.now() - 1000)
      .run();
    const expiredRes = await b.fetch("/auth/email/verify", {
      method: "POST",
      json: { email: "carol@example.com", code: carolCode },
    });
    expect(expiredRes.status).toBe(400);
  });

  it("signs in via email confirmation link without consuming token on GET", async () => {
    const b = new TestBrowser();
    await b.fetch("/auth/email/start", { method: "POST", json: { email: "dana@example.com" } });
    const outbox = (await (await b.fetch("/__dev/outbox")).json()) as {
      messages: Array<{ text_body: string }>;
    };
    const linkUrl = new URL(outbox.messages[0]!.text_body.match(/https?:\/\/\S+/)![0]!);
    const token = linkUrl.searchParams.get("token")!;

    // GET renders confirmation page and does not consume the token (mail-scanner safe)
    const g1 = await b.fetch(`/auth/email?token=${encodeURIComponent(token)}`);
    expect(g1.status).toBe(200);
    expect(b.cookies.has("__Host-killjoy_session")).toBe(false);
    const g2 = await b.fetch(`/auth/email?token=${encodeURIComponent(token)}`);
    expect(g2.status).toBe(200);

    // POST consumes it and signs the user in
    const p1 = await b.fetch("/auth/email/confirm", {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ token }).toString(),
    });
    expect(p1.status).toBe(303);
    expect(p1.headers.get("location")).toBe("/account");
    expect(b.cookies.has("__Host-killjoy_session")).toBe(true);

    // Replaying the token fails
    const p2 = await b.fetch("/auth/email/confirm", {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ token }).toString(),
    });
    expect(p2.status).toBe(400);
  });

  it("honours an emailed sign-in link only in the browser that asked for it", async () => {
    const asker = new TestBrowser();
    await asker.fetch("/auth/email/start", { method: "POST", json: { email: "erin@example.com" } });
    expect(asker.cookies.has("__Host-killjoy_email")).toBe(true);
    const outbox = (await (await asker.fetch("/__dev/outbox")).json()) as {
      messages: Array<{ text_body: string }>;
    };
    const token = new URL(outbox.messages[0]!.text_body.match(/https?:\/\/\S+/)![0]!).searchParams.get("token")!;

    // Someone else's browser, sent the link: no button, and the confirm is refused.
    const other = new TestBrowser();
    const page = await other.fetch(`/auth/email?token=${encodeURIComponent(token)}`);
    expect(page.status).toBe(200);
    const html = await page.text();
    expect(html).toContain("Finish signing in where you started");
    expect(html).not.toContain("/auth/email/confirm");
    const refused = await other.fetch("/auth/email/confirm", {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ token }).toString(),
    });
    expect(refused.status).toBe(403);
    expect(other.cookies.has("__Host-killjoy_session")).toBe(false);

    // The refusal did not use the link up: it still works where it was asked for.
    const ok = await asker.fetch("/auth/email/confirm", {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ token }).toString(),
    });
    expect(ok.status).toBe(303);
    expect(asker.cookies.has("__Host-killjoy_session")).toBe(true);
  });

  it("proves the new email before dropping the old one on email change", async () => {
    const b = new TestBrowser();
    await b.signInWithEmail("old@example.com");

    const startRes = await b.fetch("/api/account/email/start", {
      method: "POST",
      json: { email: "new@example.com" },
    });
    expect(startRes.status).toBe(200);

    // Before verifying, account still has old@example.com
    const before = (await (await b.fetch("/api/account")).json()) as { user: { email: string } };
    expect(before.user.email).toBe("old@example.com");

    const outbox = (await (await b.fetch("/__dev/outbox")).json()) as {
      messages: Array<{ to_email: string; text_body: string }>;
    };
    const msg = outbox.messages.find((m) => m.to_email === "new@example.com")!;
    const code = msg.text_body.match(/\b(\d{6})\b/)![1]!;

    const verifyRes = await b.fetch("/api/account/email/verify", {
      method: "POST",
      json: { email: "new@example.com", code },
    });
    expect(verifyRes.status).toBe(200);

    const after = (await (await b.fetch("/api/account")).json()) as {
      user: { email: string };
      identities: Array<{ provider: string; email: string }>;
    };
    expect(after.user.email).toBe("new@example.com");
    expect(after.identities).toHaveLength(1);
    expect(after.identities[0]!.email).toBe("new@example.com");
  });
});
