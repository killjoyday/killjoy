// Device link endpoints (/v1/links, /v1/links/{id}/answer, /v1/links/{id}/bundle)
// per docs/accounts.md, "Linking a device".
//
// Each link lives 10 minutes from its first write. Each side is write-once
// (identical retries return 200; a different value returns 409 conflict).

import { ed25519 } from "@noble/curves/ed25519.js";
import { storeUserBundle } from "./bundles";
import {
  CLIENT_ID_RE,
  LINK_ID_RE,
  base32,
  computeCheckCode,
  decryptAttachKeyAtRest,
  encryptAttachKeyAtRest,
  hashLinkCode,
  openLinkBundleBox,
  parseBundleV1,
  randomToken,
  sha256,
  timingSafeEqualString,
  tryFromB64,
  tryFromBase32,
} from "./crypto";
import type { LinkRow } from "./db";
import { HttpError } from "./http";

export const LINK_TTL_MS = 10 * 60 * 1000;
/** HPKE enc (32 bytes) + Poly1305 tag (16 bytes). */
export const MIN_LINK_BOX_BYTES = 48;
export const MAX_LINK_BOX_BYTES = 16 * 1024;
const MAX_NAME_LENGTH = 128;
const MAX_HOST_LENGTH = 255;
const MAX_RETURN_LENGTH = 512;
const CONTROL_CHARS_RE = /[\x00-\x1f\x7f]/;
const ACCOUNTS_APP_RETURN_URL = "https://accounts.killjoy.day/app/return";

export interface CreateLinkInput {
  id: string;
  key: string;
  name: string;
  kind: "device" | "app";
  purpose: "join" | "attach";
  return?: string;
}

export interface LinkReturnOptions {
  requestOrigin?: string;
  allowRequestOriginAppReturn?: boolean;
}

export interface CreateAgentLinkInput {
  id: string;
  key: string;
  client: string;
  sign_key: string;
  enc_key: string;
  app: {
    name: string;
    host: string;
  };
  return_to: string;
}

export interface CreateAgentLinkResult {
  status: 200 | 201;
  id: string;
  expires_at: number;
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

export function validateLinkReturn(raw: unknown, opts: LinkReturnOptions = {}): string | null {
  if (raw === undefined || raw === null) return null;
  if (typeof raw !== "string" || raw.length === 0 || raw.length > MAX_RETURN_LENGTH || CONTROL_CHARS_RE.test(raw)) {
    throw new HttpError("bad_request", "return address is not allowed");
  }
  if (raw === "tab") return "tab";

  let parsed: URL;
  try {
    parsed = new URL(raw);
  } catch {
    throw new HttpError("bad_request", "return address is not allowed");
  }
  if (parsed.username !== "" || parsed.password !== "" || parsed.hash !== "") {
    throw new HttpError("bad_request", "return address is not allowed");
  }

  // 1. Android verified App Link on accounts.killjoy.day (exact path, no query).
  if (
    parsed.protocol === "https:" &&
    parsed.hostname === "accounts.killjoy.day" &&
    parsed.port === "" &&
    parsed.pathname === "/app/return" &&
    parsed.search === ""
  ) {
    return ACCOUNTS_APP_RETURN_URL;
  }

  // Dev/test-only: allow the current test Worker's own /app/return origin.
  if (
    opts.allowRequestOriginAppReturn &&
    opts.requestOrigin &&
    parsed.origin === opts.requestOrigin &&
    parsed.pathname === "/app/return" &&
    parsed.search === ""
  ) {
    return `${opts.requestOrigin}/app/return`;
  }

  // 2. Desktop loopback: http://127.0.0.1:<port>/<path>
  if (
    parsed.protocol === "http:" &&
    parsed.hostname === "127.0.0.1" &&
    parsed.port !== "" &&
    parsed.pathname.startsWith("/")
  ) {
    return parsed.toString();
  }

  // 3. Web app: https://app.killjoy.day/<path>
  if (
    parsed.protocol === "https:" &&
    parsed.hostname === "app.killjoy.day" &&
    parsed.port === "" &&
    parsed.pathname.startsWith("/")
  ) {
    return parsed.toString();
  }

  throw new HttpError("bad_request", "return address is not allowed");
}

export async function createLink(
  db: D1Database,
  body: Record<string, unknown>,
  opts: LinkReturnOptions = {},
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
  const returnTo = validateLinkReturn(body.return, opts);

  const name = body.name.trim();
  const existing = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (
    existing &&
    existing.expires_at > now &&
    existing.kind === body.kind &&
    existing.device_key === body.key &&
    existing.name === name &&
    existing.purpose === body.purpose &&
    existing.return_to === returnTo
  ) {
    return { status: 200, id, expiresAt: existing.expires_at };
  }
  if (existing) {
    if (existing.expires_at > now) {
      throw new HttpError("conflict", "link id is already in use");
    }
    await db.prepare("DELETE FROM links WHERE id = ? AND expires_at <= ?").bind(id, now).run();
  }

  const expiresAt = now + LINK_TTL_MS;
  try {
    await db
      .prepare(
        `INSERT INTO links (id, device_key, name, kind, purpose, user_id, answer_box, bundle_box, return_to, created_at, expires_at)
         VALUES (?, ?, ?, ?, ?, NULL, NULL, NULL, ?, ?, ?)`,
      )
      .bind(id, body.key, name, body.kind, body.purpose, returnTo, now, expiresAt)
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
      raced.purpose === body.purpose &&
      raced.return_to === returnTo
    ) {
      return { status: 200, id, expiresAt: raced.expires_at };
    }
    throw new HttpError("conflict", "link id is already in use");
  }

  return { status: 201, id, expiresAt };
}

/**
 * Creates a short-lived agent link for the hosted connector (`docs/connector.md`,
 * "Connecting / By signing in"). Reachable only via the Worker's RPC entrypoint
 * over a service binding — never through the public `POST /v1/links` route.
 */
export async function createAgentLink(
  db: D1Database,
  rawInput: unknown,
  allowedConnectorOrigins: readonly string[],
  now = Date.now(),
): Promise<CreateAgentLinkResult> {
  if (typeof rawInput !== "object" || rawInput === null || Array.isArray(rawInput)) {
    throw new HttpError("bad_request", "agent link input must be an object");
  }
  const input = rawInput as Record<string, unknown>;
  const { id } = validateLinkId(input.id);

  if (typeof input.key !== "string" || tryFromB64(input.key)?.byteLength !== 32) {
    throw new HttpError("bad_request", "key must be a 32-byte base64url X25519 public key");
  }
  if (typeof input.sign_key !== "string") {
    throw new HttpError("bad_request", "sign_key must be a 32-byte base64url Ed25519 public key");
  }
  const signKeyBytes = tryFromB64(input.sign_key);
  if (!signKeyBytes || signKeyBytes.byteLength !== 32) {
    throw new HttpError("bad_request", "sign_key must be a 32-byte base64url Ed25519 public key");
  }
  try {
    ed25519.Point.fromBytes(signKeyBytes, false);
  } catch {
    throw new HttpError("bad_request", "sign_key is not a valid Ed25519 public key");
  }
  const derivedClient = "c_" + base32(sha256(signKeyBytes).subarray(0, 16));
  if (typeof input.client !== "string" || !CLIENT_ID_RE.test(input.client) || input.client !== derivedClient) {
    throw new HttpError("bad_request", "client must match the id derived from sign_key");
  }
  if (typeof input.enc_key !== "string" || tryFromB64(input.enc_key)?.byteLength !== 32) {
    throw new HttpError("bad_request", "enc_key must be a 32-byte base64url X25519 public key");
  }

  if (typeof input.app !== "object" || input.app === null || Array.isArray(input.app)) {
    throw new HttpError("bad_request", "app must be an object with name and host");
  }
  const app = input.app as Record<string, unknown>;
  if (typeof app.name !== "string" || CONTROL_CHARS_RE.test(app.name)) {
    throw new HttpError("bad_request", `app.name must be a string up to ${MAX_NAME_LENGTH} characters`);
  }
  const appName = app.name.trim();
  if (!appName || appName.length > MAX_NAME_LENGTH) {
    throw new HttpError("bad_request", `app.name must be 1 to ${MAX_NAME_LENGTH} characters`);
  }
  if (typeof app.host !== "string" || CONTROL_CHARS_RE.test(app.host) || /\s/.test(app.host.trim())) {
    throw new HttpError("bad_request", `app.host must be a hostname up to ${MAX_HOST_LENGTH} characters`);
  }
  const appHost = app.host.trim();
  if (!appHost || appHost.length > MAX_HOST_LENGTH) {
    throw new HttpError("bad_request", `app.host must be 1 to ${MAX_HOST_LENGTH} characters`);
  }

  if (typeof input.return_to !== "string") {
    throw new HttpError("bad_request", "return_to must be a URL on an allowed connector origin");
  }
  let returnUrl: URL;
  try {
    returnUrl = new URL(input.return_to);
  } catch {
    throw new HttpError("bad_request", "return_to must be a valid URL");
  }
  if (
    (returnUrl.protocol !== "https:" && returnUrl.protocol !== "http:") ||
    returnUrl.username !== "" ||
    returnUrl.password !== "" ||
    !allowedConnectorOrigins.includes(returnUrl.origin)
  ) {
    throw new HttpError("bad_request", "return_to must be on an allowed connector origin");
  }
  const returnTo = returnUrl.toString();

  const matches = (row: LinkRow): boolean =>
    row.kind === "agent" &&
    row.device_key === input.key &&
    row.name === appName &&
    row.client_id === input.client &&
    row.sign_key === input.sign_key &&
    row.enc_key === input.enc_key &&
    row.app_host === appHost &&
    row.return_to === returnTo;

  const existing = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (existing) {
    if (existing.expires_at > now) {
      if (matches(existing)) return { status: 200, id, expires_at: existing.expires_at };
      throw new HttpError("conflict", "link id is already in use");
    }
    await db.prepare("DELETE FROM links WHERE id = ? AND expires_at <= ?").bind(id, now).run();
  }

  const expiresAt = now + LINK_TTL_MS;
  try {
    await db
      .prepare(
        `INSERT INTO links
           (id, device_key, name, kind, purpose, user_id, answer_box, bundle_box,
            client_id, sign_key, enc_key, app_host, return_to, created_at, expires_at)
         VALUES (?, ?, ?, 'agent', 'join', NULL, NULL, NULL, ?, ?, ?, ?, ?, ?, ?)`,
      )
      .bind(id, input.key, appName, input.client, input.sign_key, input.enc_key, appHost, returnTo, now, expiresAt)
      .run();
  } catch {
    const raced = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
    if (raced && raced.expires_at > now && matches(raced)) {
      return { status: 200, id, expires_at: raced.expires_at };
    }
    throw new HttpError("conflict", "link id is already in use");
  }

  return { status: 201, id, expires_at: expiresAt };
}

/**
 * A passkey-locked account is never replaced by a bundle the service opens:
 * that would turn keys the service can't read into keys it can, without the
 * person having removed the lock. They remove it on the account page first.
 */
async function refuseIfPasskeyLocked(db: D1Database, userId: string): Promise<void> {
  const row = await db.prepare("SELECT mode FROM bundles WHERE user_id = ?").bind(userId).first<{ mode: string }>();
  if (row?.mode === "passkey") {
    throw new HttpError("conflict", "this account is locked with a passkey; remove the lock before replacing it");
  }
}

export async function putLinkAnswer(
  env: Env,
  rawId: string,
  userId: string,
  body: Record<string, unknown>,
  now = Date.now(),
): Promise<{ status: 200 | 201; code?: string }> {
  const { id } = validateLinkId(rawId);
  const box = validateBox(body.box);

  const link = await env.DB.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (!link || link.expires_at <= now) {
    throw new HttpError("not_found", "link not found or expired");
  }

  const isSameDevice = link.kind !== "agent" && link.return_to !== null;
  let attachKeyEnc: string | null = null;
  if (body.attach_key !== undefined && body.attach_key !== null) {
    if (!isSameDevice) {
      throw new HttpError("bad_request", "attach_key is only valid on same-device links");
    }
    if (typeof body.attach_key !== "string" || tryFromB64(body.attach_key)?.byteLength !== 32) {
      throw new HttpError("bad_request", "attach_key must be a 32-byte base64url X25519 secret key");
    }
    await refuseIfPasskeyLocked(env.DB, userId);
    attachKeyEnc = await encryptAttachKeyAtRest(env.BUNDLE_KEY, id, userId, body.attach_key);
  }

  if (link.answer_box !== null) {
    if (link.answer_box === box && link.user_id === userId) {
      if (isSameDevice) {
        if (link.code_used_at !== null) {
          throw new HttpError("conflict", "link answer has already been collected");
        }
        const code = randomToken(24);
        const codeHash = hashLinkCode(id, code);
        const updated = await env.DB.prepare(
          "UPDATE links SET code_hash = ? WHERE id = ? AND user_id = ? AND code_used_at IS NULL AND expires_at > ?",
        )
          .bind(codeHash, id, userId, now)
          .run();
        if ((updated.meta.changes ?? 0) !== 1) {
          throw new HttpError("conflict", "link answer has already been collected");
        }
        return { status: 200, code };
      }
      return { status: 200 };
    }
    throw new HttpError("conflict", "link answer has already been written");
  }

  const code = isSameDevice ? randomToken(24) : undefined;
  const codeHash = code ? hashLinkCode(id, code) : null;

  const res = await env.DB.prepare(
    `UPDATE links
     SET answer_box = ?, user_id = ?, code_hash = ?, code_used_at = NULL, attach_key_enc = ?
     WHERE id = ? AND answer_box IS NULL AND expires_at > ?`,
  )
    .bind(box, userId, codeHash, attachKeyEnc, id, now)
    .run();

  if ((res.meta.changes ?? 0) !== 1) {
    const again = await env.DB.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
    if (again && again.expires_at > now && again.answer_box === box && again.user_id === userId) {
      if (isSameDevice) {
        if (again.code_used_at !== null) {
          throw new HttpError("conflict", "link answer has already been collected");
        }
        const retryCode = randomToken(24);
        const retryHash = hashLinkCode(id, retryCode);
        const updated = await env.DB.prepare(
          "UPDATE links SET code_hash = ? WHERE id = ? AND user_id = ? AND code_used_at IS NULL AND expires_at > ?",
        )
          .bind(retryHash, id, userId, now)
          .run();
        if ((updated.meta.changes ?? 0) !== 1) {
          throw new HttpError("conflict", "link answer has already been collected");
        }
        return { status: 200, code: retryCode };
      }
      return { status: 200 };
    }
    throw new HttpError("conflict", "link answer has already been written");
  }

  if (link.kind === "agent" && link.client_id && link.app_host !== null) {
    await env.DB.prepare(
      `INSERT INTO connections (user_id, client_id, app_name, app_host, created_at)
       VALUES (?, ?, ?, ?, ?)
       ON CONFLICT(user_id, client_id) DO UPDATE SET
         app_name = excluded.app_name,
         app_host = excluded.app_host`,
    )
      .bind(userId, link.client_id, link.name, link.app_host, now)
      .run();
  }

  return code ? { status: 201, code } : { status: 201 };
}

export async function getLinkAnswer(
  db: D1Database,
  rawId: string,
  rawCode: string | null = null,
  now = Date.now(),
): Promise<string> {
  const { id } = validateLinkId(rawId);
  const link = await db.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (!link || link.expires_at <= now || link.answer_box === null) {
    throw new HttpError("not_found", "nothing here yet");
  }

  // Same-device links release their answer only once, to a request carrying
  // the one-time return code. Anything else gets `not_found`, identical to an
  // unanswered link.
  if (link.kind !== "agent" && link.return_to !== null) {
    if (
      typeof rawCode !== "string" ||
      rawCode.length === 0 ||
      !link.code_hash ||
      link.code_used_at !== null ||
      !timingSafeEqualString(hashLinkCode(id, rawCode), link.code_hash)
    ) {
      throw new HttpError("not_found", "nothing here yet");
    }
    const claimed = await db
      .prepare("UPDATE links SET code_used_at = ? WHERE id = ? AND code_used_at IS NULL AND expires_at > ?")
      .bind(now, id, now)
      .run();
    if ((claimed.meta.changes ?? 0) !== 1) {
      throw new HttpError("not_found", "nothing here yet");
    }
  }

  return link.answer_box;
}

export async function putLinkBundle(
  env: Env,
  rawId: string,
  body: Record<string, unknown>,
  now = Date.now(),
): Promise<200 | 201> {
  const { id } = validateLinkId(rawId);
  const box = validateBox(body.box);

  const link = await env.DB.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
  if (!link || link.expires_at <= now) {
    throw new HttpError("not_found", "link not found or expired");
  }
  if (link.kind === "agent") {
    throw new HttpError("conflict", "agent links do not accept bundles");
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

  const isSameDevice = link.return_to !== null;
  if (isSameDevice && link.code_used_at === null) {
    throw new HttpError("conflict", "link answer has not been collected yet");
  }

  // Same-device attach/new-account: the browser redirected straight back to
  // the device after approval, leaving the ephemeral attach secret encrypted
  // under BUNDLE_KEY so the service can open and store the bundle here.
  if (isSameDevice && link.attach_key_enc !== null && link.user_id !== null) {
    const skB64 = await decryptAttachKeyAtRest(env.BUNDLE_KEY, id, link.user_id, link.attach_key_enc);
    const skBytes = tryFromB64(skB64);
    if (!skBytes || skBytes.byteLength !== 32) {
      throw new HttpError("server_error", "corrupted attach key");
    }
    const bundleJson = openLinkBundleBox(skBytes, id, box);
    let parsed: unknown;
    try {
      parsed = JSON.parse(bundleJson);
    } catch {
      throw new HttpError("bad_request", "bundle is not valid JSON");
    }
    const bundle = parseBundleV1(parsed);
    // Checked again here: the lock may have been set after the approval.
    await refuseIfPasskeyLocked(env.DB, link.user_id);

    const res = await env.DB.prepare(
      "UPDATE links SET bundle_box = ?, attach_key_enc = NULL WHERE id = ? AND bundle_box IS NULL AND expires_at > ?",
    )
      .bind(box, id, now)
      .run();
    if ((res.meta.changes ?? 0) !== 1) {
      const again = await env.DB.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
      if (again && again.expires_at > now && again.bundle_box === box) return 200;
      throw new HttpError("conflict", "link bundle has already been written");
    }
    await storeUserBundle(env, link.user_id, { mode: "service", bundle }, now);
    return 201;
  }

  const res = await env.DB.prepare(
    "UPDATE links SET bundle_box = ? WHERE id = ? AND bundle_box IS NULL AND expires_at > ?",
  )
    .bind(box, id, now)
    .run();

  if ((res.meta.changes ?? 0) !== 1) {
    const again = await env.DB.prepare("SELECT * FROM links WHERE id = ?").bind(id).first<LinkRow>();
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
