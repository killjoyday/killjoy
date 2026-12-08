import { env } from "cloudflare:workers";
import { beforeEach, describe, expect, it } from "vitest";
import { handleRequest } from "../src/index";
import { ORIGIN, resetDb } from "./helpers";

// The app directories' reviewers sign in as REVIEW_EMAIL with the fixed code
// REVIEW_CODE, and nothing is emailed. Without both secrets that address is
// like any other.

const REVIEW_EMAIL = "review@example.com";
const REVIEW_CODE = "246810";

function withReview(extra: Record<string, string>): Env {
  return { ...env, ...extra } as unknown as Env;
}

function post(path: string, body: unknown, ip = "203.0.113.20"): Request {
  return new Request(`${ORIGIN}${path}`, {
    method: "POST",
    headers: { origin: ORIGIN, "content-type": "application/json", "cf-connecting-ip": ip },
    body: JSON.stringify(body),
  });
}

async function outboxTo(email: string): Promise<string[]> {
  const rows = await env.DB.prepare("SELECT text_body FROM dev_outbox WHERE to_email = ?")
    .bind(email)
    .all<{ text_body: string }>();
  return rows.results.map((r) => r.text_body);
}

async function signIn(e: Env, code: string): Promise<Response> {
  const start = await handleRequest(post("/auth/email/start", { email: "Review@Example.com" }), e);
  expect(start.status).toBe(200);
  return handleRequest(post("/auth/email/verify", { email: REVIEW_EMAIL, code }), e);
}

describe("review sign-in", () => {
  beforeEach(async () => {
    await resetDb();
  });

  it("signs the review address in with the fixed code and emails nothing", async () => {
    const e = withReview({ REVIEW_EMAIL: "Review@Example.com", REVIEW_CODE });

    const first = await signIn(e, REVIEW_CODE);
    expect(first.status).toBe(200);
    expect(first.headers.get("set-cookie")).toContain("__Host-killjoy_session=");
    // Each code row is still used once; the next sign-in asks again and gets the same code.
    const reuse = await handleRequest(post("/auth/email/verify", { email: REVIEW_EMAIL, code: REVIEW_CODE }), e);
    expect(reuse.status).toBe(400);
    expect((await signIn(e, REVIEW_CODE)).status).toBe(200);
    expect(await outboxTo(REVIEW_EMAIL)).toEqual([]);

    // Both sign-ins reached the same ordinary account.
    const users = await env.DB.prepare("SELECT COUNT(*) AS n FROM users WHERE email = ?").bind(REVIEW_EMAIL).first<{ n: number }>();
    expect(users?.n).toBe(1);

    // Anyone else still gets an email and a random code.
    const other = await handleRequest(post("/auth/email/start", { email: "someone@example.com" }), e);
    expect(other.status).toBe(200);
    expect(await outboxTo("someone@example.com")).toHaveLength(1);
  });

  it("keeps the usual limits on the review address", async () => {
    const e = withReview({ REVIEW_EMAIL, REVIEW_CODE });
    const start = await handleRequest(post("/auth/email/start", { email: REVIEW_EMAIL }), e);
    expect(start.status).toBe(200);
    for (let i = 0; i < 5; i++) {
      const wrong = await handleRequest(post("/auth/email/verify", { email: REVIEW_EMAIL, code: "135791" }), e);
      expect(wrong.status).toBe(400);
    }
    // Five wrong tries use the code up, fixed or not.
    const right = await handleRequest(post("/auth/email/verify", { email: REVIEW_EMAIL, code: REVIEW_CODE }), e);
    expect(right.status).toBe(400);

    // And the per-address email limit (5 in 15 minutes) counts its requests too.
    for (let i = 0; i < 4; i++) {
      expect((await handleRequest(post("/auth/email/start", { email: REVIEW_EMAIL }), e)).status).toBe(200);
    }
    expect((await handleRequest(post("/auth/email/start", { email: REVIEW_EMAIL }), e)).status).toBe(429);
  });

  it("is off without both secrets or with a code that isn't six digits", async () => {
    const cases: Record<string, string>[] = [
      {},
      { REVIEW_EMAIL },
      { REVIEW_CODE },
      { REVIEW_EMAIL, REVIEW_CODE: "12345" },
      { REVIEW_EMAIL, REVIEW_CODE: "abcdef" },
      { REVIEW_EMAIL: "not an address", REVIEW_CODE },
    ];
    for (const extra of cases) {
      await resetDb();
      const e = withReview(extra);
      const res = await signIn(e, REVIEW_CODE);
      const sent = await outboxTo(REVIEW_EMAIL);
      // An ordinary email went out, with a random code.
      expect(sent).toHaveLength(1);
      const emailed = sent[0]!.match(/\b(\d{6})\b/)![1]!;
      if (emailed !== REVIEW_CODE) expect(res.status).toBe(400);
    }
  });
});
