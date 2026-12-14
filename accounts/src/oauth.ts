// Google and GitHub OAuth 2.0 authorization code flow with PKCE (S256) and
// state bound to an HttpOnly cookie. Only stable subject ids and verified
// email addresses are kept; provider tokens, names and avatars are discarded.

import { randomId, randomToken, sha256B64, timingSafeEqualString } from "./crypto";
import { createUser, getIdentity, getUserByEmail, normalizeEmail } from "./db";
import type { AccountsConfig } from "./env";
import { HttpError, parseCookies, sanitizeNextUrl } from "./http";
import { createSession } from "./session";

export type OAuthProvider = "google" | "github";

const OAUTH_COOKIE = "__Host-killjoy_oauth";
const OAUTH_STATE_TTL_SECONDS = 600;
const OAUTH_STATE_TTL_MS = OAUTH_STATE_TTL_SECONDS * 1000;

interface OAuthStateRow {
  state_hash: string;
  cookie_hash: string;
  provider: OAuthProvider;
  mode: "sign_in" | "connect";
  user_id: string | null;
  code_verifier: string;
  next_url: string | null;
  created_at: number;
  expires_at: number;
}

const PROVIDER_ENDPOINTS = {
  google: {
    authorize: "https://accounts.google.com/o/oauth2/v2/auth",
    token: "https://oauth2.googleapis.com/token",
    userinfo: "https://openidconnect.googleapis.com/v1/userinfo",
    scope: "openid email",
  },
  github: {
    authorize: "https://github.com/login/oauth/authorize",
    token: "https://github.com/login/oauth/access_token",
    user: "https://api.github.com/user",
    emails: "https://api.github.com/user/emails",
    scope: "read:user user:email",
  },
} as const;

function buildOAuthCookie(nonce: string): string {
  return `${OAUTH_COOKIE}=${nonce}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=${OAUTH_STATE_TTL_SECONDS}`;
}

export function clearOAuthCookie(): string {
  return `${OAUTH_COOKIE}=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0`;
}

export async function startOAuth(
  db: D1Database,
  config: AccountsConfig,
  origin: string,
  provider: OAuthProvider,
  opts: { mode: "sign_in" | "connect"; userId: string | null; nextUrl?: string | undefined },
  now = Date.now(),
): Promise<{ redirectUrl: string; setCookie: string }> {
  const creds = provider === "google" ? config.google : config.github;
  if (!creds) {
    throw new HttpError("not_found", `${provider} sign-in is not configured`);
  }

  const state = randomToken(32);
  const cookieNonce = randomToken(32);
  const codeVerifier = randomToken(32);
  const codeChallenge = sha256B64(codeVerifier);
  const nextUrl = opts.mode === "connect" ? "/account" : sanitizeNextUrl(opts.nextUrl, "/account");

  await db
    .prepare(
      `INSERT INTO oauth_states
       (state_hash, cookie_hash, provider, mode, user_id, code_verifier, next_url, created_at, expires_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)`,
    )
    .bind(
      sha256B64(state),
      sha256B64(cookieNonce),
      provider,
      opts.mode,
      opts.userId,
      codeVerifier,
      nextUrl,
      now,
      now + OAUTH_STATE_TTL_MS,
    )
    .run();

  const redirectUri = `${origin}/auth/${provider}/callback`;
  const endpoints = PROVIDER_ENDPOINTS[provider];
  const params = new URLSearchParams({
    client_id: creds.clientId,
    redirect_uri: redirectUri,
    response_type: "code",
    scope: endpoints.scope,
    state,
    code_challenge: codeChallenge,
    code_challenge_method: "S256",
  });
  if (provider === "google") {
    params.set("prompt", "select_account");
  }

  return {
    redirectUrl: `${endpoints.authorize}?${params.toString()}`,
    setCookie: buildOAuthCookie(cookieNonce),
  };
}

async function exchangeGoogle(
  creds: { clientId: string; clientSecret: string },
  redirectUri: string,
  code: string,
  codeVerifier: string,
): Promise<{ subject: string; email: string | null }> {
  const tokenRes = await fetch(PROVIDER_ENDPOINTS.google.token, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded", accept: "application/json" },
    body: new URLSearchParams({
      grant_type: "authorization_code",
      client_id: creds.clientId,
      client_secret: creds.clientSecret,
      redirect_uri: redirectUri,
      code,
      code_verifier: codeVerifier,
    }),
  });
  if (!tokenRes.ok) {
    throw new HttpError("bad_request", "Google sign-in failed during code exchange");
  }
  const tokenJson = (await tokenRes.json()) as { access_token?: unknown };
  if (typeof tokenJson.access_token !== "string" || !tokenJson.access_token) {
    throw new HttpError("bad_request", "Google did not return an access token");
  }

  const userRes = await fetch(PROVIDER_ENDPOINTS.google.userinfo, {
    headers: { authorization: `Bearer ${tokenJson.access_token}`, accept: "application/json" },
  });
  if (!userRes.ok) {
    throw new HttpError("bad_request", "could not read Google account info");
  }
  const info = (await userRes.json()) as { sub?: unknown; email?: unknown; email_verified?: unknown };
  if (typeof info.sub !== "string" || !info.sub.trim()) {
    throw new HttpError("bad_request", "Google account info lacked a subject id");
  }
  const email =
    info.email_verified === true && typeof info.email === "string" ? normalizeEmail(info.email) : null;
  return { subject: info.sub.trim(), email };
}

async function exchangeGitHub(
  creds: { clientId: string; clientSecret: string },
  redirectUri: string,
  code: string,
  codeVerifier: string,
): Promise<{ subject: string; email: string | null }> {
  const tokenRes = await fetch(PROVIDER_ENDPOINTS.github.token, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded", accept: "application/json" },
    body: new URLSearchParams({
      client_id: creds.clientId,
      client_secret: creds.clientSecret,
      redirect_uri: redirectUri,
      code,
      code_verifier: codeVerifier,
    }),
  });
  if (!tokenRes.ok) {
    throw new HttpError("bad_request", "GitHub sign-in failed during code exchange");
  }
  const tokenJson = (await tokenRes.json()) as { access_token?: unknown; error?: unknown };
  if (typeof tokenJson.access_token !== "string" || !tokenJson.access_token) {
    throw new HttpError("bad_request", "GitHub did not return an access token");
  }

  const apiHeaders = {
    authorization: `Bearer ${tokenJson.access_token}`,
    accept: "application/vnd.github+json",
    "user-agent": "killjoy-accounts",
  };
  const userRes = await fetch(PROVIDER_ENDPOINTS.github.user, { headers: apiHeaders });
  if (!userRes.ok) {
    throw new HttpError("bad_request", "could not read GitHub account info");
  }
  const user = (await userRes.json()) as { id?: unknown };
  if (typeof user.id !== "number" || !Number.isInteger(user.id) || user.id <= 0) {
    throw new HttpError("bad_request", "GitHub account info lacked a numeric id");
  }

  let verifiedEmail: string | null = null;
  const emailsRes = await fetch(PROVIDER_ENDPOINTS.github.emails, { headers: apiHeaders });
  if (emailsRes.ok) {
    const emails = (await emailsRes.json()) as Array<{
      email?: unknown;
      verified?: unknown;
      primary?: unknown;
    }>;
    if (Array.isArray(emails)) {
      const primary = emails.find((e) => e.verified === true && e.primary === true && typeof e.email === "string");
      const anyVerified = emails.find((e) => e.verified === true && typeof e.email === "string");
      const chosen = primary ?? anyVerified;
      if (chosen && typeof chosen.email === "string") {
        verifiedEmail = normalizeEmail(chosen.email);
      }
    }
  }

  return { subject: String(user.id), email: verifiedEmail };
}

export async function handleOAuthCallback(
  db: D1Database,
  config: AccountsConfig,
  request: Request,
  url: URL,
  provider: OAuthProvider,
  currentUserId: string | null,
  now = Date.now(),
): Promise<{ redirectUrl: string; setCookies: string[]; mode: OAuthStateRow["mode"] }> {
  const creds = provider === "google" ? config.google : config.github;
  if (!creds) {
    throw new HttpError("not_found", `${provider} sign-in is not configured`);
  }

  const code = url.searchParams.get("code") ?? "";
  const state = url.searchParams.get("state") ?? "";
  const cookieNonce = parseCookies(request).get(OAUTH_COOKIE) ?? "";

  if (!code || !state) {
    throw new HttpError("bad_request", "missing OAuth callback parameters");
  }
  if (!cookieNonce) {
    throw new HttpError("forbidden", "missing OAuth state cookie");
  }

  const stateHash = sha256B64(state);
  const row = await db
    .prepare("SELECT * FROM oauth_states WHERE state_hash = ?")
    .bind(stateHash)
    .first<OAuthStateRow>();

  if (
    !row ||
    row.provider !== provider ||
    !timingSafeEqualString(sha256B64(cookieNonce), row.cookie_hash)
  ) {
    throw new HttpError("forbidden", "invalid or expired OAuth state");
  }

  // Consume the verified state row so it cannot be replayed.
  await db.prepare("DELETE FROM oauth_states WHERE state_hash = ?").bind(stateHash).run();
  if (row.expires_at <= now) {
    throw new HttpError("forbidden", "invalid or expired OAuth state");
  }

  const redirectUri = `${url.origin}/auth/${provider}/callback`;
  const profile =
    provider === "google"
      ? await exchangeGoogle(creds, redirectUri, code, row.code_verifier)
      : await exchangeGitHub(creds, redirectUri, code, row.code_verifier);

  const setCookies = [clearOAuthCookie()];

  if (row.mode === "connect") {
    if (!currentUserId || currentUserId !== row.user_id) {
      throw new HttpError("forbidden", "session changed during sign-in link");
    }
    const existing = await getIdentity(db, provider, profile.subject);
    if (existing && existing.user_id !== currentUserId) {
      throw new HttpError("conflict", `that ${provider === "google" ? "Google" : "GitHub"} account is already linked to another sign-in`);
    }
    if (!existing) {
      await db
        .prepare(
          "INSERT INTO identities (id, user_id, provider, subject, email, created_at) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(randomId("id_"), currentUserId, provider, profile.subject, profile.email, now)
        .run();
    }
    return { redirectUrl: "/account", setCookies, mode: row.mode };
  }

  // Sign-in mode
  let userId: string;
  const existingIdentity = await getIdentity(db, provider, profile.subject);
  if (existingIdentity) {
    userId = existingIdentity.user_id;
  } else {
    const existingByEmail = profile.email ? await getUserByEmail(db, profile.email) : null;
    if (existingByEmail) {
      userId = existingByEmail.id;
    } else {
      const created = await createUser(db, profile.email, now);
      userId = created.id;
    }
    await db
      .prepare(
        "INSERT INTO identities (id, user_id, provider, subject, email, created_at) VALUES (?, ?, ?, ?, ?, ?)",
      )
      .bind(randomId("id_"), userId, provider, profile.subject, profile.email, now)
      .run();
  }

  const { setCookie } = await createSession(db, userId, request, now);
  setCookies.push(setCookie);
  return { redirectUrl: sanitizeNextUrl(row.next_url, "/account"), setCookies, mode: row.mode };
}
