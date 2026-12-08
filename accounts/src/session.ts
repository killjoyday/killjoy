// Cookie sessions for killjoy-accounts:
// __Host-killjoy_session, HttpOnly, Secure, SameSite=Lax, 30 days sliding.
// Only SHA-256 hashes of session tokens are stored in D1.

import { randomId, randomToken, sha256B64 } from "./crypto";
import type { SessionRow } from "./db";
import { HttpError, parseCookies, summarizeUserAgent } from "./http";

export const SESSION_COOKIE = "__Host-killjoy_session";
export const SESSION_TTL_SECONDS = 30 * 24 * 60 * 60;
export const SESSION_TTL_MS = SESSION_TTL_SECONDS * 1000;
/** Only write a sliding-window update if last_seen_at is older than this. */
const SLIDE_INTERVAL_MS = 60 * 1000;

export function buildSessionCookie(rawToken: string): string {
  return `${SESSION_COOKIE}=${rawToken}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=${SESSION_TTL_SECONDS}`;
}

export function clearSessionCookie(): string {
  return `${SESSION_COOKIE}=; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=0`;
}

export interface ActiveSession {
  session: SessionRow;
  /** Non-null when the sliding window moved forward and the cookie should be refreshed. */
  refreshedCookie: string | null;
}

export async function createSession(
  db: D1Database,
  userId: string,
  request: Request,
  now = Date.now(),
): Promise<{ session: SessionRow; setCookie: string }> {
  const id = randomId("s_");
  const rawToken = randomToken(32);
  const tokenHash = sha256B64(rawToken);
  const userAgent = summarizeUserAgent(request.headers.get("user-agent"));
  const expiresAt = now + SESSION_TTL_MS;

  await db
    .prepare(
      "INSERT INTO sessions (id, token_hash, user_id, user_agent, created_at, last_seen_at, expires_at) VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(id, tokenHash, userId, userAgent, now, now, expiresAt)
    .run();

  return {
    session: {
      id,
      token_hash: tokenHash,
      user_id: userId,
      user_agent: userAgent,
      created_at: now,
      last_seen_at: now,
      expires_at: expiresAt,
    },
    setCookie: buildSessionCookie(rawToken),
  };
}

export async function loadSession(
  request: Request,
  db: D1Database,
  now = Date.now(),
): Promise<ActiveSession | null> {
  const rawToken = parseCookies(request).get(SESSION_COOKIE);
  if (!rawToken || rawToken.length < 32 || rawToken.length > 128) return null;

  const tokenHash = sha256B64(rawToken);
  const row = await db
    .prepare("SELECT * FROM sessions WHERE token_hash = ?")
    .bind(tokenHash)
    .first<SessionRow>();

  if (!row) return null;
  if (row.expires_at <= now) {
    await db.prepare("DELETE FROM sessions WHERE id = ?").bind(row.id).run();
    return null;
  }

  let refreshedCookie: string | null = null;
  if (now - row.last_seen_at >= SLIDE_INTERVAL_MS) {
    const newExpiry = now + SESSION_TTL_MS;
    await db
      .prepare("UPDATE sessions SET last_seen_at = ?, expires_at = ? WHERE id = ?")
      .bind(now, newExpiry, row.id)
      .run();
    row.last_seen_at = now;
    row.expires_at = newExpiry;
    refreshedCookie = buildSessionCookie(rawToken);
  }

  return { session: row, refreshedCookie };
}

export async function requireSession(
  request: Request,
  db: D1Database,
  now = Date.now(),
): Promise<ActiveSession> {
  const active = await loadSession(request, db, now);
  if (!active) throw new HttpError("unauthenticated", "sign in required");
  return active;
}

export async function listUserSessions(
  db: D1Database,
  userId: string,
  now = Date.now(),
): Promise<SessionRow[]> {
  const res = await db
    .prepare("SELECT * FROM sessions WHERE user_id = ? AND expires_at > ? ORDER BY last_seen_at DESC")
    .bind(userId, now)
    .all<SessionRow>();
  return res.results;
}

export async function deleteSessionById(db: D1Database, userId: string, sessionId: string): Promise<boolean> {
  const res = await db
    .prepare("DELETE FROM sessions WHERE id = ? AND user_id = ?")
    .bind(sessionId, userId)
    .run();
  return (res.meta.changes ?? 0) > 0;
}

export async function deleteOtherSessions(
  db: D1Database,
  userId: string,
  currentSessionId: string,
): Promise<number> {
  const res = await db
    .prepare("DELETE FROM sessions WHERE user_id = ? AND id != ?")
    .bind(userId, currentSessionId)
    .run();
  return res.meta.changes ?? 0;
}

export function attachRefreshedCookie(response: Response, refreshedCookie: string | null): Response {
  if (!refreshedCookie) return response;
  const out = new Response(response.body, response);
  out.headers.append("set-cookie", refreshedCookie);
  return out;
}
