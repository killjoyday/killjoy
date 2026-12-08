// Email one-time code sign-in and verified email address change.
// - 6-digit code + link carrying a single-use token
// - 10-minute expiry, 5 tries max, constant-time hash comparison
// - No user enumeration: identical response whether or not the address exists
// - Changing email requires proving the new address before dropping the old one

import {
  randomId,
  randomSixDigitCode,
  randomToken,
  sha256B64,
  timingSafeEqualString,
} from "./crypto";
import { createUser, getIdentity, getUserByEmail, normalizeEmail } from "./db";
import { renderCodeEmail, sendEmail } from "./email";
import type { AccountsConfig } from "./env";
import { HttpError, sanitizeNextUrl } from "./http";
import { createSession } from "./session";

export const EMAIL_CODE_TTL_MS = 10 * 60 * 1000;
export const EMAIL_CODE_MAX_ATTEMPTS = 5;

// Limits per address, whoever asks and from wherever. Without them the
// five tries a code allows could be renewed by asking for another code,
// and anyone could fill a stranger's inbox.
export const EMAIL_CODES_PER_WINDOW = 5;
export const EMAIL_CODE_WINDOW_MS = 15 * 60 * 1000;
export const EMAIL_CODES_PER_DAY = 20;
/** Wrong codes for one address in a day before typed codes stop working. The emailed link still does. */
export const EMAIL_WRONG_CODES_PER_DAY = 10;
const DAY_MS = 24 * 60 * 60 * 1000;
/** Rows are kept this long so the limits above can count them (`purge.ts`). */
export const EMAIL_CODE_KEEP_MS = DAY_MS;

interface EmailCodeRow {
  id: string;
  email: string;
  purpose: "sign_in" | "change_email";
  user_id: string | null;
  code_hash: string;
  link_token_hash: string;
  attempts: number;
  max_attempts: number;
  next_url: string | null;
  created_at: number;
  expires_at: number;
  used_at: number | null;
}

function hashEmailCode(codeId: string, code: string): string {
  return sha256B64(`killjoy/email-code/v1\n${codeId}\n${code}`);
}

/** Refuses another email to an address that has been sent too many. */
async function checkEmailIssuance(db: D1Database, email: string, now: number): Promise<void> {
  const row = await db
    .prepare(
      `SELECT COUNT(*) AS day, COALESCE(SUM(created_at > ?), 0) AS recent
       FROM email_codes WHERE email = ? AND created_at > ?`,
    )
    .bind(now - EMAIL_CODE_WINDOW_MS, email, now - DAY_MS)
    .first<{ day: number; recent: number }>();
  if (!row) return;
  if (row.recent >= EMAIL_CODES_PER_WINDOW) {
    throw new HttpError(
      "rate_limited",
      "too many emails sent to this address; use the latest one or try again in 15 minutes",
      EMAIL_CODE_WINDOW_MS / 1000,
    );
  }
  if (row.day >= EMAIL_CODES_PER_DAY) {
    throw new HttpError("rate_limited", "too many emails sent to this address today", 60 * 60);
  }
}

/** Refuses typed codes for an address that has had too many wrong ones in a day. */
async function checkWrongCodes(db: D1Database, email: string, now: number): Promise<void> {
  const row = await db
    .prepare("SELECT COALESCE(SUM(attempts), 0) AS wrong FROM email_codes WHERE email = ? AND created_at > ?")
    .bind(email, now - DAY_MS)
    .first<{ wrong: number }>();
  if (row && row.wrong >= EMAIL_WRONG_CODES_PER_DAY) {
    throw new HttpError(
      "rate_limited",
      "too many wrong codes for this address; use the link in the email instead",
      60 * 60,
    );
  }
}

export async function startEmailSignIn(
  env: Env,
  config: AccountsConfig,
  origin: string,
  rawEmail: string,
  rawNext: string | undefined,
  now = Date.now(),
): Promise<void> {
  const email = normalizeEmail(rawEmail);
  if (!email) throw new HttpError("bad_request", "enter a valid email address");

  await checkEmailIssuance(env.DB, email, now);

  const nextUrl = sanitizeNextUrl(rawNext, "/account");
  const id = randomId("ec_");
  const code = randomSixDigitCode();
  const linkToken = randomToken(32);

  await env.DB.prepare(
    `INSERT INTO email_codes
     (id, email, purpose, user_id, code_hash, link_token_hash, attempts, max_attempts, next_url, created_at, expires_at)
     VALUES (?, ?, 'sign_in', NULL, ?, ?, 0, ?, ?, ?, ?)`,
  )
    .bind(
      id,
      email,
      hashEmailCode(id, code),
      sha256B64(linkToken),
      EMAIL_CODE_MAX_ATTEMPTS,
      nextUrl,
      now,
      now + EMAIL_CODE_TTL_MS,
    )
    .run();

  const linkUrl = `${origin}/auth/email?token=${encodeURIComponent(linkToken)}`;
  const msg = renderCodeEmail({ purpose: "sign_in", code, linkUrl });
  await sendEmail(env, config, { to: email, ...msg }, now);
}

async function resolveOrCreateEmailUser(db: D1Database, email: string, now: number): Promise<string> {
  const existingIdentity = await getIdentity(db, "email", email);
  if (existingIdentity) return existingIdentity.user_id;

  const existingUser = await getUserByEmail(db, email);
  if (existingUser) {
    await db
      .prepare("INSERT OR IGNORE INTO identities (id, user_id, provider, subject, email, created_at) VALUES (?, ?, 'email', ?, ?, ?)")
      .bind(randomId("id_"), existingUser.id, email, email, now)
      .run();
    return existingUser.id;
  }

  const user = await createUser(db, email, now);
  await db
    .prepare("INSERT INTO identities (id, user_id, provider, subject, email, created_at) VALUES (?, ?, 'email', ?, ?, ?)")
    .bind(randomId("id_"), user.id, email, email, now)
    .run();
  return user.id;
}

export async function verifyEmailSignInCode(
  db: D1Database,
  request: Request,
  rawEmail: string,
  rawCode: string,
  now = Date.now(),
): Promise<{ userId: string; setCookie: string; nextUrl: string }> {
  const email = normalizeEmail(rawEmail);
  const code = rawCode.replace(/[\s-]/g, "");
  if (!email || !/^\d{6}$/.test(code)) {
    throw new HttpError("bad_request", "invalid or expired code");
  }
  await checkWrongCodes(db, email, now);

  const row = await db
    .prepare(
      `SELECT * FROM email_codes
       WHERE email = ? AND purpose = 'sign_in' AND used_at IS NULL AND expires_at > ?
       ORDER BY created_at DESC LIMIT 1`,
    )
    .bind(email, now)
    .first<EmailCodeRow>();

  if (!row || row.attempts >= row.max_attempts) {
    throw new HttpError("bad_request", "invalid or expired code");
  }

  const candidateHash = hashEmailCode(row.id, code);
  if (!timingSafeEqualString(candidateHash, row.code_hash)) {
    await db
      .prepare("UPDATE email_codes SET attempts = attempts + 1 WHERE id = ?")
      .bind(row.id)
      .run();
    throw new HttpError("bad_request", "invalid or expired code");
  }

  const claimed = await db
    .prepare(
      "UPDATE email_codes SET used_at = ? WHERE id = ? AND used_at IS NULL AND attempts < max_attempts AND expires_at > ?",
    )
    .bind(now, row.id, now)
    .run();

  if ((claimed.meta.changes ?? 0) !== 1) {
    throw new HttpError("bad_request", "invalid or expired code");
  }

  const userId = await resolveOrCreateEmailUser(db, email, now);
  const { setCookie } = await createSession(db, userId, request, now);
  return { userId, setCookie, nextUrl: sanitizeNextUrl(row.next_url, "/account") };
}

export async function startEmailChange(
  env: Env,
  config: AccountsConfig,
  origin: string,
  userId: string,
  rawNewEmail: string,
  now = Date.now(),
): Promise<void> {
  const email = normalizeEmail(rawNewEmail);
  if (!email) throw new HttpError("bad_request", "enter a valid email address");
  await checkEmailIssuance(env.DB, email, now);

  const id = randomId("ec_");
  const code = randomSixDigitCode();
  const linkToken = randomToken(32);

  await env.DB.prepare(
    `INSERT INTO email_codes
     (id, email, purpose, user_id, code_hash, link_token_hash, attempts, max_attempts, next_url, created_at, expires_at)
     VALUES (?, ?, 'change_email', ?, ?, ?, 0, ?, '/account', ?, ?)`,
  )
    .bind(
      id,
      email,
      userId,
      hashEmailCode(id, code),
      sha256B64(linkToken),
      EMAIL_CODE_MAX_ATTEMPTS,
      now,
      now + EMAIL_CODE_TTL_MS,
    )
    .run();

  const linkUrl = `${origin}/auth/email?token=${encodeURIComponent(linkToken)}`;
  const msg = renderCodeEmail({ purpose: "change_email", code, linkUrl });
  await sendEmail(env, config, { to: email, ...msg }, now);
}

async function applyVerifiedEmailChange(
  db: D1Database,
  userId: string,
  newEmail: string,
  now: number,
): Promise<void> {
  const otherUser = await getUserByEmail(db, newEmail);
  if (otherUser && otherUser.id !== userId) {
    throw new HttpError("conflict", "that email address is already linked to another sign-in");
  }
  const otherIdentity = await getIdentity(db, "email", newEmail);
  if (otherIdentity && otherIdentity.user_id !== userId) {
    throw new HttpError("conflict", "that email address is already linked to another sign-in");
  }

  await db.batch([
    db.prepare("UPDATE users SET email = ?, updated_at = ? WHERE id = ?").bind(newEmail, now, userId),
    db.prepare("DELETE FROM identities WHERE user_id = ? AND provider = 'email'").bind(userId),
    db
      .prepare(
        "INSERT INTO identities (id, user_id, provider, subject, email, created_at) VALUES (?, ?, 'email', ?, ?, ?)",
      )
      .bind(randomId("id_"), userId, newEmail, newEmail, now),
  ]);
}

export async function verifyEmailChangeCode(
  db: D1Database,
  userId: string,
  rawEmail: string,
  rawCode: string,
  now = Date.now(),
): Promise<string> {
  const email = normalizeEmail(rawEmail);
  const code = rawCode.replace(/[\s-]/g, "");
  if (!email || !/^\d{6}$/.test(code)) {
    throw new HttpError("bad_request", "invalid or expired code");
  }
  await checkWrongCodes(db, email, now);

  const row = await db
    .prepare(
      `SELECT * FROM email_codes
       WHERE user_id = ? AND email = ? AND purpose = 'change_email' AND used_at IS NULL AND expires_at > ?
       ORDER BY created_at DESC LIMIT 1`,
    )
    .bind(userId, email, now)
    .first<EmailCodeRow>();

  if (!row || row.attempts >= row.max_attempts) {
    throw new HttpError("bad_request", "invalid or expired code");
  }

  const candidateHash = hashEmailCode(row.id, code);
  if (!timingSafeEqualString(candidateHash, row.code_hash)) {
    await db
      .prepare("UPDATE email_codes SET attempts = attempts + 1 WHERE id = ?")
      .bind(row.id)
      .run();
    throw new HttpError("bad_request", "invalid or expired code");
  }

  const claimed = await db
    .prepare(
      "UPDATE email_codes SET used_at = ? WHERE id = ? AND used_at IS NULL AND attempts < max_attempts AND expires_at > ?",
    )
    .bind(now, row.id, now)
    .run();

  if ((claimed.meta.changes ?? 0) !== 1) {
    throw new HttpError("bad_request", "invalid or expired code");
  }

  await applyVerifiedEmailChange(db, userId, email, now);
  return email;
}

export async function inspectEmailLinkToken(
  db: D1Database,
  rawToken: string,
  now = Date.now(),
): Promise<{ purpose: "sign_in" | "change_email"; userId: string | null } | null> {
  if (!rawToken || rawToken.length < 32 || rawToken.length > 128) return null;
  const row = await db
    .prepare("SELECT purpose, user_id, used_at, attempts, max_attempts, expires_at FROM email_codes WHERE link_token_hash = ?")
    .bind(sha256B64(rawToken))
    .first<Pick<EmailCodeRow, "purpose" | "user_id" | "used_at" | "attempts" | "max_attempts" | "expires_at">>();
  if (!row || row.used_at !== null || row.expires_at <= now || row.attempts >= row.max_attempts) {
    return null;
  }
  return { purpose: row.purpose, userId: row.user_id };
}

export async function confirmEmailLinkToken(
  db: D1Database,
  request: Request,
  rawToken: string,
  currentUserId: string | null,
  now = Date.now(),
): Promise<{ purpose: "sign_in" | "change_email"; setCookie: string | null; nextUrl: string }> {
  if (!rawToken || rawToken.length < 32 || rawToken.length > 128) {
    throw new HttpError("bad_request", "invalid or expired link");
  }
  const row = await db
    .prepare("SELECT * FROM email_codes WHERE link_token_hash = ?")
    .bind(sha256B64(rawToken))
    .first<EmailCodeRow>();

  if (!row || row.used_at !== null || row.expires_at <= now || row.attempts >= row.max_attempts) {
    throw new HttpError("bad_request", "invalid or expired link");
  }

  if (row.purpose === "change_email") {
    if (!currentUserId || currentUserId !== row.user_id) {
      throw new HttpError("forbidden", "sign in to the account that requested this email change");
    }
  }

  const claimed = await db
    .prepare(
      "UPDATE email_codes SET used_at = ? WHERE id = ? AND used_at IS NULL AND attempts < max_attempts AND expires_at > ?",
    )
    .bind(now, row.id, now)
    .run();

  if ((claimed.meta.changes ?? 0) !== 1) {
    throw new HttpError("bad_request", "invalid or expired link");
  }

  if (row.purpose === "change_email") {
    await applyVerifiedEmailChange(db, row.user_id!, row.email, now);
    return { purpose: "change_email", setCookie: null, nextUrl: "/account" };
  }

  const userId = await resolveOrCreateEmailUser(db, row.email, now);
  const { setCookie } = await createSession(db, userId, request, now);
  return { purpose: "sign_in", setCookie, nextUrl: sanitizeNextUrl(row.next_url, "/account") };
}
