// Device link endpoints (/v1/links, /v1/links/{id}/answer, /v1/links/{id}/bundle)
// per docs/accounts.md, "Linking a device".
//
// Each link lives 10 minutes from its first write. Each side is write-once
// (identical retries return 200; a different value returns 409 conflict).

import { LINK_ID_RE, computeCheckCode, tryFromB64, tryFromBase32 } from "./crypto";
import type { LinkRow } from "./db";
import { HttpError } from "./http";

export const LINK_TTL_MS = 10 * 60 * 1000;
/** HPKE enc (32 bytes) + Poly1305 tag (16 bytes). */
export const MIN_LINK_BOX_BYTES = 48;
export const MAX_LINK_BOX_BYTES = 16 * 1024;
const MAX_NAME_LENGTH = 128;

export interface CreateLinkInput {
  id: string;
  key: string;
  name: string;
  kind: "device" | "app";
  purpose: "join" | "attach";
}

export function validateLinkId(id: unknown): { id: string; bytes: Uint8Array } {
  if (typeof id !== "string" || !LINK_ID_RE.test(id)) {
    throw new HttpError("bad_request", "id must be 26 lower-case base32 characters");
  }
  const bytes = tryFromBase32(id);
  if (!bytes || bytes.byteLength !== 16) {
    throw new HttpError("bad_request", "id must be canonical base32 of 16 bytes");
  }
  return { id, bytes };
}

function validateBox(raw: unknown): string {
  if (typeof raw !== "string") throw new HttpError("bad_request", "box must be base64url");
  const bytes = tryFromB64(raw);
  if (!bytes || bytes.byteLength < MIN_LINK_BOX_BYTES) {
    throw new HttpError("bad_request", "box must be valid base64url HPKE ciphertext");
  }
  if (bytes.byteLength > MAX_LINK_BOX_BYTES) {
    throw new HttpError("too_large", `box is larger than ${MAX_LINK_BOX_BYTES} bytes`);
  }
  return raw;
}

export async function createLink(
  db: D1Database,
  body: Record<string, unknown>,
  now = Date.now(),
): Promise<{ status: 200 | 201; id: string; expiresAt: number }> {
  const { id } = validateLinkId(body.id);

  if (typeof body.key !== "string" || tryFromB64(body.key)?.byteLength !== 32) {
    throw new HttpError("bad_request", "key must be a 32-byte base64url X25519 public key");
  }
  if (typeof body.name !== "string" || body.name.length > MAX_NAME_LENGTH) {
    throw new HttpError("bad_request", `name must be a string up to ${MAX_NAME_LENGTH} characters`);
  }
  if (body.kind !== "device" && body.kind !== "app") {
    throw new HttpError("bad_request", 'kind must be "device" or "app"');
  }
  if (body.purpose !== "join" && body.purpose !== "attach") {
    throw new HttpError("bad_request", 'purpose must be "join" or "attach"');
  }

  const name = body.name.trim();
  const existing = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (existing) {
    if (existing.expires_at > now) {
      if (
        existing.device_key === body.key &&
        existing.name === name &&
        existing.kind === body.kind &&
        existing.purpose === body.purpose
      ) {
        return { status: 200, id, expiresAt: existing.expires_at };
      }
      throw new HttpError("conflict", "link id is already in use");
    }
    await db.prepare("DELETE FROM links WHERE id = ? AND expires_at <= ?").bind(id, now).run();
  }

  const expiresAt = now + LINK_TTL_MS;
  try {
    await db
      .prepare(
        `INSERT INTO links (id, device_key, name, kind, purpose, user_id, answer_box, bundle_box, created_at, expires_at)
         VALUES (?, ?, ?, ?, ?, NULL, NULL, NULL, ?, ?)`,
      )
      .bind(id, body.key, name, body.kind, body.purpose, now, expiresAt)
      .run();
  } catch {
    // Handle concurrent creation race cleanly.
    const raced = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
    if (
      raced &&
      raced.expires_at > now &&
      raced.device_key === body.key &&
      raced.name === name &&
      raced.kind === body.kind &&
      raced.purpose === body.purpose
    ) {
      return { status: 200, id, expiresAt: raced.expires_at };
    }
    throw new HttpError("conflict", "link id is already in use");
  }

  return { status: 201, id, expiresAt };
}

export async function putLinkAnswer(
  db: D1Database,
  rawId: string,
  userId: string,
  body: Record<string, unknown>,
  now = Date.now(),
): Promise<200 | 201> {
  const { id } = validateLinkId(rawId);
  const box = validateBox(body.box);

  const link = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (!link || link.expires_at <= now) {
    throw new HttpError("not_found", "link not found or expired");
  }

  if (link.answer_box !== null) {
    if (link.answer_box === box && link.user_id === userId) return 200;
    throw new HttpError("conflict", "link answer has already been written");
  }

  const res = await db
    .prepare(
      "UPDATE links SET answer_box = ?, user_id = ? WHERE id = ? AND answer_box IS NULL AND expires_at > ?",
    )
    .bind(box, userId, id, now)
    .run();

  if ((res.meta.changes ?? 0) !== 1) {
    const again = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
    if (again && again.expires_at > now && again.answer_box === box && again.user_id === userId) {
      return 200;
    }
    throw new HttpError("conflict", "link answer has already been written");
  }
  return 201;
}

export async function getLinkAnswer(db: D1Database, rawId: string, now = Date.now()): Promise<string> {
  const { id } = validateLinkId(rawId);
  const link = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (!link || link.expires_at <= now || link.answer_box === null) {
    throw new HttpError("not_found", "nothing here yet");
  }
  return link.answer_box;
}

export async function putLinkBundle(
  db: D1Database,
  rawId: string,
  body: Record<string, unknown>,
  now = Date.now(),
): Promise<200 | 201> {
  const { id } = validateLinkId(rawId);
  const box = validateBox(body.box);

  const link = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (!link || link.expires_at <= now) {
    throw new HttpError("not_found", "link not found or expired");
  }
  // No check of `purpose`: a join is answered with an offer to make an account
  // when the sign-in has none (`renderLinkPage`), and the device then sends a
  // bundle as on an attach. The box is sealed to a key only that answer held.
  if (link.answer_box === null) {
    throw new HttpError("conflict", "link has not been answered yet");
  }
  if (link.bundle_box !== null) {
    if (link.bundle_box === box) return 200;
    throw new HttpError("conflict", "link bundle has already been written");
  }

  const res = await db
    .prepare("UPDATE links SET bundle_box = ? WHERE id = ? AND bundle_box IS NULL AND expires_at > ?")
    .bind(box, id, now)
    .run();

  if ((res.meta.changes ?? 0) !== 1) {
    const again = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
    if (again && again.expires_at > now && again.bundle_box === box) return 200;
    throw new HttpError("conflict", "link bundle has already been written");
  }
  return 201;
}

export async function getLinkBundle(
  db: D1Database,
  rawId: string,
  userId: string,
  now = Date.now(),
): Promise<string> {
  const { id } = validateLinkId(rawId);
  const link = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (!link || link.expires_at <= now || link.user_id !== userId || link.bundle_box === null) {
    throw new HttpError("not_found", "nothing here yet");
  }
  return link.bundle_box;
}

export function checkCodeForLink(link: LinkRow): string {
  const idBytes = tryFromBase32(link.id);
  const keyBytes = tryFromB64(link.device_key);
  if (!idBytes || !keyBytes) throw new HttpError("server_error", "corrupted link record");
  return computeCheckCode(idBytes, keyBytes);
}
