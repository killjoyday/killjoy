import { env } from "cloudflare:workers";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { handleRequest } from "../src/index";
import { ORIGIN, TestBrowser, resetDb } from "./helpers";

function envWithOAuth(): Env {
  return {
    ...env,
    GOOGLE_CLIENT_ID: "google-test-id",
    GOOGLE_CLIENT_SECRET: "google-test-secret",
    GITHUB_CLIENT_ID: "github-test-id",
    GITHUB_CLIENT_SECRET: "github-test-secret",
  } as unknown as Env;
}

class CustomEnvBrowser {
  readonly cookies = new Map<string, string>();
  private readonly customEnv: Env;

  constructor(customEnv: Env) {
    this.customEnv = customEnv;
  }

  async fetch(
    path: string,
    init: { method?: string; headers?: Record<string, string>; json?: unknown } = {},
  ): Promise<Response> {
    const method = init.method ?? "GET";
    const headers = new Headers(init.headers);
    if (this.cookies.size > 0) {
      headers.set(
        "cookie",
        Array.from(this.cookies.entries())
          .map(([k, v]) => `${k}=${v}`)
          .join("; "),
      );
    }
    if (method !== "GET" && !headers.has("origin")) headers.set("origin", ORIGIN);
    let body: string | undefined;
    if (init.json !== undefined) {
      headers.set("content-type", "application/json");
      body = JSON.stringify(init.json);
    }
    const res = await handleRequest(new Request(`${ORIGIN}${path}`, { method, headers, body }), this.customEnv);
    const setCookies =
      typeof res.headers.getSetCookie === "function" ? res.headers.getSetCookie() : [];
    for (const raw of setCookies) {
      const [pair, ...attrs] = raw.split(";").map((s) => s.trim());
      if (!pair) continue;
      const eq = pair.indexOf("=");
      const name = pair.slice(0, eq);
      const val = pair.slice(eq + 1);
      if (attrs.some((a) => a.toLowerCase() === "max-age=0") || !val) this.cookies.delete(name);
      else this.cookies.set(name, val);
    }
    return res;
  }
}

describe("Google and GitHub OAuth", () => {
  beforeEach(async () => {
    await resetDb();
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("does not offer unconfigured OAuth providers on / and returns 404 for their routes", async () => {
    const b = new TestBrowser();
    const html = await (await b.fetch("/")).text();
    expect(html).not.toContain("Continue with Google");
    expect(html).not.toContain("Continue with GitHub");
    expect((await b.fetch("/auth/google/start")).status).toBe(404);
    expect((await b.fetch("/auth/github/start")).status).toBe(404);
  });

  it("completes Google OAuth with PKCE and state, rejecting mismatched state/cookie", async () => {
    const b = new CustomEnvBrowser(envWithOAuth());
    const home = await (await b.fetch("/")).text();
    expect(home).toContain("Continue with Google");
    expect(home).toContain("Continue with GitHub");
    expect(home.indexOf("Continue with Google")).toBeLessThan(home.indexOf("Continue with GitHub"));
    expect(home.indexOf("Continue with GitHub")).toBeLessThan(home.indexOf("Continue with email"));
    expect(home.indexOf("Continue with email")).toBeLessThan(home.indexOf("Sign in with a passkey"));

    const start = await b.fetch("/auth/google/start?next=/account");
    expect(start.status).toBe(302);
    const redirect = new URL(start.headers.get("location")!);
    expect(redirect.origin).toBe("https://accounts.google.com");
    expect(redirect.searchParams.get("scope")).toBe("openid email");
    expect(redirect.searchParams.get("code_challenge_method")).toBe("S256");
    expect(redirect.searchParams.get("code_challenge")).toBeTruthy();
    const state = redirect.searchParams.get("state")!;

    let seenCodeVerifier = "";
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url === "https://oauth2.googleapis.com/token") {
        const params = new URLSearchParams(String(init?.body ?? ""));
        seenCodeVerifier = params.get("code_verifier") ?? "";
        return Response.json({ access_token: "g-access-token" });
      }
      if (url === "https://openidconnect.googleapis.com/v1/userinfo") {
        return Response.json({
          sub: "google-sub-12345",
          email: "alice@example.com",
          email_verified: true,
          name: "Should Not Be Stored",
          picture: "https://example.com/pic.png",
        });
      }
      throw new Error(`unexpected fetch: ${url}`);
    });

    // Missing cookie -> rejected
    const stranger = new CustomEnvBrowser(envWithOAuth());
    const badCb = await stranger.fetch(`/auth/google/callback?code=authcode&state=${encodeURIComponent(state)}`);
    expect(badCb.status).toBe(403);

    // Replay after consumed state fails too, so start a fresh flow for valid completion
    const start2 = await b.fetch("/auth/google/start");
    const state2 = new URL(start2.headers.get("location")!).searchParams.get("state")!;
    const cb = await b.fetch(`/auth/google/callback?code=authcode&state=${encodeURIComponent(state2)}`);
    expect(cb.status).toBe(302);
    expect(cb.headers.get("location")).toBe("/account");
    expect(b.cookies.has("__Host-killjoy_session")).toBe(true);
    expect(seenCodeVerifier.length).toBeGreaterThan(20);

    const acc = (await (await b.fetch("/api/account")).json()) as {
      user: { email: string };
      identities: Array<{ id: string; provider: string; email: string }>;
    };
    expect(acc.user.email).toBe("alice@example.com");
    expect(acc.identities).toHaveLength(1);
    expect(acc.identities[0]!.provider).toBe("google");

    // Cannot remove the last sign-in method
    const delLast = await b.fetch(`/api/identities/${acc.identities[0]!.id}`, { method: "DELETE" });
    expect(delLast.status).toBe(409);
  });

  it("connects GitHub to an existing sign-in, uses verified email only, and allows removing one method when two exist", async () => {
    const b = new CustomEnvBrowser(envWithOAuth());

    // First sign in with Google
    const gStart = await b.fetch("/auth/google/start");
    const gState = new URL(gStart.headers.get("location")!).searchParams.get("state")!;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.toString() : input.url;
      if (url === "https://oauth2.googleapis.com/token") return Response.json({ access_token: "g-tok" });
      if (url === "https://openidconnect.googleapis.com/v1/userinfo") {
        return Response.json({ sub: "g-1", email: "user@example.com", email_verified: true });
      }
      if (url === "https://github.com/login/oauth/access_token") return Response.json({ access_token: "gh-tok" });
      if (url === "https://api.github.com/user") return Response.json({ id: 987654, login: "octo" });
      if (url === "https://api.github.com/user/emails") {
        return Response.json([
          { email: "unverified@example.com", primary: true, verified: false },
          { email: "verified-gh@example.com", primary: false, verified: true },
        ]);
      }
      throw new Error(`unexpected fetch: ${url}`);
    });
    expect((await b.fetch(`/auth/google/callback?code=c1&state=${encodeURIComponent(gState)}`)).status).toBe(302);

    // Connect GitHub
    const conn = await b.fetch("/auth/github/connect", { method: "POST", json: {} });
    expect(conn.status).toBe(200);
    const { url: ghUrl } = (await conn.json()) as { url: string };
    const parsedGh = new URL(ghUrl);
    expect(parsedGh.searchParams.get("scope")).toBe("read:user user:email");
    const ghState = parsedGh.searchParams.get("state")!;

    const ghCb = await b.fetch(`/auth/github/callback?code=c2&state=${encodeURIComponent(ghState)}`);
    expect(ghCb.status).toBe(302);
    // Adding a second method is not a login with that method.
    expect(b.cookies.get("__Host-killjoy_method")).toBe("google");
    expect(ghCb.headers.get("location")).toBe("/account");

    const acc = (await (await b.fetch("/api/account")).json()) as {
      identities: Array<{ id: string; provider: string; email: string }>;
    };
    expect(acc.identities).toHaveLength(2);
    const ghIdent = acc.identities.find((i) => i.provider === "github")!;
    expect(ghIdent.email).toBe("verified-gh@example.com");

    // Now removing one identity succeeds
    const del = await b.fetch(`/api/identities/${ghIdent.id}`, { method: "DELETE" });
    expect(del.status).toBe(200);
    const accAfter = (await (await b.fetch("/api/account")).json()) as { identities: unknown[] };
    expect(accAfter.identities).toHaveLength(1);
  });
});
