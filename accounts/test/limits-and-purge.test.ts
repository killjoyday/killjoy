import { env } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vitest";
import { purgeExpired } from "../src/purge";
import { TestBrowser, resetDb } from "./helpers";

interface Outbox {
  messages: Array<{ text_body: string }>;
}

async function outbox(b: TestBrowser): Promise<Outbox> {
  return (await (await b.fetch("/__dev/outbox")).json()) as Outbox;
}

describe("per-address limits on email codes", () => {
  beforeEach(async () => {
    await resetDb();
  });

  it("stops sending to an address after 5 emails in 15 minutes, whoever asks", async () => {
    for (let i = 0; i < 5; i++) {
      const r = await new TestBrowser().fetch("/auth/email/start", {
        method: "POST",
        json: { email: "flood@example.com" },
      });
      expect(r.status).toBe(200);
    }
    const b = new TestBrowser();
    const sixth = await b.fetch("/auth/email/start", { method: "POST", json: { email: "flood@example.com" } });
    expect(sixth.status).toBe(429);
    expect(sixth.headers.get("retry-after")).toBe("900");
    expect((await outbox(b)).messages.length).toBe(5);

    // Another address is unaffected.
    const other = await b.fetch("/auth/email/start", { method: "POST", json: { email: "calm@example.com" } });
    expect(other.status).toBe(200);

    // Older emails stop counting towards the 15 minutes but still count towards the day.
    await env.DB.prepare("UPDATE email_codes SET created_at = ? WHERE email = 'flood@example.com'")
      .bind(Date.now() - 16 * 60 * 1000)
      .run();
    const later = await b.fetch("/auth/email/start", { method: "POST", json: { email: "flood@example.com" } });
    expect(later.status).toBe(200);
  });

  it("stops typed codes after 10 wrong ones in a day, and the emailed link still signs in", async () => {
    const b = new TestBrowser();
    for (let round = 0; round < 2; round++) {
      await b.fetch("/auth/email/start", { method: "POST", json: { email: "guess@example.com" } });
      const real = (await outbox(b)).messages[0]!.text_body.match(/\b(\d{6})\b/)![1]!;
      const wrong = real === "000000" ? "111111" : "000000";
      for (let i = 0; i < 5; i++) {
        const r = await b.fetch("/auth/email/verify", {
          method: "POST",
          json: { email: "guess@example.com", code: wrong },
        });
        expect(r.status).toBe(400);
      }
    }

    // A fresh code is sent, but typing it, even correctly, is refused.
    await b.fetch("/auth/email/start", { method: "POST", json: { email: "guess@example.com" } });
    const text = (await outbox(b)).messages[0]!.text_body;
    const code = text.match(/\b(\d{6})\b/)![1]!;
    const typed = await b.fetch("/auth/email/verify", {
      method: "POST",
      json: { email: "guess@example.com", code },
    });
    expect(typed.status).toBe(429);
    expect(b.cookies.has("__Host-killjoy_session")).toBe(false);

    const token = new URL(text.match(/https?:\/\/\S+/)![0]!).searchParams.get("token")!;
    const confirm = await b.fetch("/auth/email/confirm", {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({ token }).toString(),
    });
    expect(confirm.status).toBe(303);
    expect(b.cookies.has("__Host-killjoy_session")).toBe(true);
  });
});

describe("hourly purge", () => {
  beforeEach(async () => {
    await resetDb();
  });

  it("deletes expired sessions and day-old codes, and keeps live ones", async () => {
    const b = new TestBrowser();
    await b.fetch("/auth/email/start", { method: "POST", json: { email: "old@example.com" } });
    await b.fetch("/auth/email/start", { method: "POST", json: { email: "new@example.com" } });
    const code = (await outbox(b)).messages[0]!.text_body.match(/\b(\d{6})\b/)![1]!;
    await b.fetch("/auth/email/verify", { method: "POST", json: { email: "new@example.com", code } });
    const other = new TestBrowser();
    await other.fetch("/auth/email/start", { method: "POST", json: { email: "new@example.com" } });
    const code2 = (await outbox(other)).messages[0]!.text_body.match(/\b(\d{6})\b/)![1]!;
    await other.fetch("/auth/email/verify", { method: "POST", json: { email: "new@example.com", code: code2 } });

    const now = Date.now();
    await env.DB.prepare("UPDATE email_codes SET created_at = ? WHERE email = 'old@example.com'")
      .bind(now - 25 * 60 * 60 * 1000)
      .run();
    const sessions = await env.DB.prepare("SELECT id FROM sessions ORDER BY created_at").all<{ id: string }>();
    expect(sessions.results.length).toBe(2);
    await env.DB.prepare("UPDATE sessions SET expires_at = ? WHERE id = ?")
      .bind(now - 1, sessions.results[0]!.id)
      .run();

    await purgeExpired(env.DB, now);

    const codes = await env.DB.prepare("SELECT email FROM email_codes").all<{ email: string }>();
    expect(codes.results.map((r) => r.email).sort()).toEqual(["new@example.com", "new@example.com"]);
    const left = await env.DB.prepare("SELECT id FROM sessions").all<{ id: string }>();
    expect(left.results.map((r) => r.id)).toEqual([sessions.results[1]!.id]);
  });
});
