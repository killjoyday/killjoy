// Signup ticket issuance (docs/accounts.md, "A new account"):
// - Ed25519 over "killjoy/signup/v1\n" + payload_b64
// - payload: { v: 1, sub: "u_...", relay: "https://relay.killjoy.day", exp: ms, jti: "..." }
// - At most 3 tickets per sign-in per 24 hours, and only when the sign-in has no account yet.

import { base32, randomBytes, signSignupTicket } from "./crypto";
import { getBundle } from "./db";
import type { AccountsConfig } from "./env";
import { HttpError } from "./http";

export const TICKET_TTL_MS = 10 * 60 * 1000;
export const TICKETS_PER_DAY = 3;
const DAY_MS = 24 * 60 * 60 * 1000;

export async function issueSignupTicket(
  env: Env,
  config: AccountsConfig,
  userId: string,
  now = Date.now(),
): Promise<{ ticket: string; exp: number; relay: string; jti: string }> {
  const existingBundle = await getBundle(env.DB, userId);
  if (existingBundle) {
    throw new HttpError("conflict", "this sign-in already has an account attached");
  }

  const windowStart = now - DAY_MS;
  const recent = await env.DB.prepare(
    "SELECT created_at FROM signup_tickets WHERE user_id = ? AND created_at > ? ORDER BY created_at ASC",
  )
    .bind(userId, windowStart)
    .all<{ created_at: number }>();

  if (recent.results.length >= TICKETS_PER_DAY) {
    const oldest = recent.results[0]!.created_at;
    const retryAfterSeconds = Math.max(1, Math.ceil((oldest + DAY_MS - now) / 1000));
    throw new HttpError(
      "rate_limited",
      `at most ${TICKETS_PER_DAY} new-account tickets may be issued per day`,
      retryAfterSeconds,
    );
  }

  const jti = base32(randomBytes(16));
  const exp = now + TICKET_TTL_MS;
  const { ticket } = await signSignupTicket(env.TICKET_SIGNING_KEY, {
    v: 1,
    sub: userId,
    relay: config.relayUrl,
    exp,
    jti,
  });

  await env.DB.prepare(
    "INSERT INTO signup_tickets (jti, user_id, created_at, expires_at) VALUES (?, ?, ?, ?)",
  )
    .bind(jti, userId, now, exp)
    .run();

  return { ticket, exp, relay: config.relayUrl, jti };
}
