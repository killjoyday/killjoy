// Typed D1 data-access helpers for killjoy-accounts.

import { randomId } from "./crypto";

export interface UserRow {
  id: string;
  email: string | null;
  created_at: number;
  updated_at: number;
}

export interface IdentityRow {
  id: string;
  user_id: string;
  provider: "google" | "github" | "email";
  subject: string;
  email: string | null;
  created_at: number;
}

export interface PasskeyRow {
  credential_id: string;
  user_id: string;
  public_key: string;
  cose_alg: number;
  sign_count: number;
  transports: string | null;
  prf_supported: number;
  name: string;
  created_at: number;
  last_used_at: number | null;
}

export interface SessionRow {
  id: string;
  token_hash: string;
  user_id: string;
  user_agent: string;
  created_at: number;
  last_seen_at: number;
  expires_at: number;
}

export interface BundleRow {
  user_id: string;
  mode: "service" | "passkey";
  ciphertext: string;
  passkey_credential_id: string | null;
  prf_salt: string | null;
  updated_at: number;
}

export interface LinkRow {
  id: string;
  device_key: string;
  name: string;
  kind: "device" | "app" | "agent";
  purpose: "join" | "attach";
  user_id: string | null;
  answer_box: string | null;
  bundle_box: string | null;
  client_id: string | null;
  sign_key: string | null;
  enc_key: string | null;
  app_host: string | null;
  return_to: string | null;
  code_hash: string | null;
  code_used_at: number | null;
  attach_key_enc: string | null;
  created_at: number;
  expires_at: number;
}

export interface ConnectionRow {
  user_id: string;
  client_id: string;
  app_name: string;
  app_host: string;
  created_at: number;
}

export function normalizeEmail(raw: string): string | null {
  const email = raw.trim().toLowerCase();
  if (email.length < 3 || email.length > 254) return null;
  // Simple, safe RFC-compatible check without catastrophic backtracking.
  if (!/^[^\s@<>()[\]\\,;:"']+@[^\s@<>()[\]\\,;:"']+\.[^\s@<>()[\]\\,;:"']{2,}$/.test(email)) {
    return null;
  }
  return email;
}

export async function getUserById(db: D1Database, userId: string): Promise<UserRow | null> {
  return db.prepare("SELECT * FROM users WHERE id = ?").bind(userId).first<UserRow>();
}

export async function getUserByEmail(db: D1Database, email: string): Promise<UserRow | null> {
  return db.prepare("SELECT * FROM users WHERE email = ?").bind(email).first<UserRow>();
}

export async function createUser(db: D1Database, email: string | null, now = Date.now()): Promise<UserRow> {
  const id = randomId("u_");
  await db
    .prepare("INSERT INTO users (id, email, created_at, updated_at) VALUES (?, ?, ?, ?)")
    .bind(id, email, now, now)
    .run();
  return { id, email, created_at: now, updated_at: now };
}

export async function getIdentity(
  db: D1Database,
  provider: "google" | "github" | "email",
  subject: string,
): Promise<IdentityRow | null> {
  return db
    .prepare("SELECT * FROM identities WHERE provider = ? AND subject = ?")
    .bind(provider, subject)
    .first<IdentityRow>();
}

export async function listIdentities(db: D1Database, userId: string): Promise<IdentityRow[]> {
  const res = await db
    .prepare("SELECT * FROM identities WHERE user_id = ? ORDER BY created_at ASC")
    .bind(userId)
    .all<IdentityRow>();
  return res.results;
}

export async function listPasskeys(db: D1Database, userId: string): Promise<PasskeyRow[]> {
  const res = await db
    .prepare("SELECT * FROM passkeys WHERE user_id = ? ORDER BY created_at ASC")
    .bind(userId)
    .all<PasskeyRow>();
  return res.results;
}

export async function countSignInMethods(db: D1Database, userId: string): Promise<number> {
  const idRow = await db
    .prepare("SELECT COUNT(*) AS n FROM identities WHERE user_id = ?")
    .bind(userId)
    .first<{ n: number }>();
  const pkRow = await db
    .prepare("SELECT COUNT(*) AS n FROM passkeys WHERE user_id = ?")
    .bind(userId)
    .first<{ n: number }>();
  return (idRow?.n ?? 0) + (pkRow?.n ?? 0);
}

export async function getBundle(db: D1Database, userId: string): Promise<BundleRow | null> {
  return db.prepare("SELECT * FROM bundles WHERE user_id = ?").bind(userId).first<BundleRow>();
}

export async function getLink(db: D1Database, id: string, now = Date.now()): Promise<LinkRow | null> {
  const row = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (!row || row.expires_at <= now) return null;
  return row;
}

export async function listConnections(db: D1Database, userId: string): Promise<ConnectionRow[]> {
  const res = await db
    .prepare("SELECT * FROM connections WHERE user_id = ? ORDER BY created_at DESC")
    .bind(userId)
    .all<ConnectionRow>();
  return res.results;
}

export async function deleteConnection(db: D1Database, userId: string, clientId: string): Promise<boolean> {
  const res = await db
    .prepare("DELETE FROM connections WHERE user_id = ? AND client_id = ?")
    .bind(userId, clientId)
    .run();
  return (res.meta.changes ?? 0) > 0;
}
