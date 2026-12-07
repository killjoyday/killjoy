// Deletes rows that have served their purpose, once an hour (`scheduled` in
// `index.ts`). Sessions, links and sign-in state go when they expire. Email
// codes and signup tickets are kept for a day, because the per-address and
// per-sign-in limits count them.

import { EMAIL_CODE_KEEP_MS } from "./email-auth";

const TICKET_KEEP_MS = 24 * 60 * 60 * 1000;

export async function purgeExpired(db: D1Database, now = Date.now()): Promise<void> {
  await db.batch([
    db.prepare("DELETE FROM sessions WHERE expires_at <= ?").bind(now),
    db.prepare("DELETE FROM links WHERE expires_at <= ?").bind(now),
    db.prepare("DELETE FROM oauth_states WHERE expires_at <= ?").bind(now),
    db.prepare("DELETE FROM webauthn_challenges WHERE expires_at <= ?").bind(now),
    db.prepare("DELETE FROM email_codes WHERE created_at <= ?").bind(now - EMAIL_CODE_KEEP_MS),
    db.prepare("DELETE FROM signup_tickets WHERE created_at <= ?").bind(now - TICKET_KEEP_MS),
  ]);
}
