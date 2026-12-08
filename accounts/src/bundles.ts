// Bundle storage for both modes ("service" sign-in mode encrypted at rest under
// BUNDLE_KEY, and "passkey" lock mode storing an opaque browser-encrypted box)
// plus sign-in deletion with keeper self-revocation.

import {
  ACCOUNT_ID_RE,
  CLIENT_ID_RE,
  type BundleV1,
  b64,
  decryptBundleAtRest,
  encryptBundleAtRest,
  parseBundleV1,
  sha256B64,
  signEd25519Raw,
  tryFromB64,
  utf8,
} from "./crypto";
import { getBundle, type PasskeyRow } from "./db";
import type { AccountsConfig } from "./env";
import { HttpError } from "./http";

const MAX_PASSKEY_BOX_BYTES = 16 * 1024;
const MIN_PASSKEY_BOX_BYTES = 28; // 12-byte nonce + 16-byte Poly1305 tag

export type StoredBundleView =
  | { mode: "service"; bundle: BundleV1; updated_at: number }
  | {
      mode: "passkey";
      box: string;
      passkey_credential_id: string;
      prf_salt: string;
      user_id: string;
      updated_at: number;
    };

export async function readUserBundle(env: Env, userId: string): Promise<StoredBundleView | null> {
  const row = await getBundle(env.DB, userId);
  if (!row) return null;

  if (row.mode === "service") {
    const plain = await decryptBundleAtRest(env.BUNDLE_KEY, userId, row.ciphertext);
    const bundle = parseBundleV1(JSON.parse(plain));
    return { mode: "service", bundle, updated_at: row.updated_at };
  }

  if (!row.passkey_credential_id || !row.prf_salt) {
    throw new HttpError("server_error", "passkey bundle metadata is missing");
  }
  return {
    mode: "passkey",
    box: row.ciphertext,
    passkey_credential_id: row.passkey_credential_id,
    prf_salt: row.prf_salt,
    user_id: row.user_id,
    updated_at: row.updated_at,
  };
}

export async function storeUserBundle(
  env: Env,
  userId: string,
  body: Record<string, unknown>,
  now = Date.now(),
): Promise<{ mode: "service" | "passkey"; updated_at: number }> {
  const mode = body.mode;
  if (mode === "service") {
    const bundle = parseBundleV1(body.bundle);
    const ciphertext = await encryptBundleAtRest(env.BUNDLE_KEY, userId, JSON.stringify(bundle));
    await env.DB.prepare(
      `INSERT INTO bundles (user_id, mode, ciphertext, passkey_credential_id, prf_salt, updated_at)
       VALUES (?, 'service', ?, NULL, NULL, ?)
       ON CONFLICT(user_id) DO UPDATE SET
         mode = 'service',
         ciphertext = excluded.ciphertext,
         passkey_credential_id = NULL,
         prf_salt = NULL,
         updated_at = excluded.updated_at`,
    )
      .bind(userId, ciphertext, now)
      .run();
    return { mode: "service", updated_at: now };
  }

  if (mode === "passkey") {
    if (typeof body.box !== "string") throw new HttpError("bad_request", "box is required");
    const boxBytes = tryFromB64(body.box);
    if (!boxBytes || boxBytes.byteLength < MIN_PASSKEY_BOX_BYTES) {
      throw new HttpError("bad_request", "box must be valid base64url");
    }
    if (boxBytes.byteLength > MAX_PASSKEY_BOX_BYTES) {
      throw new HttpError("too_large", "passkey box is too large");
    }
    if (typeof body.prf_salt !== "string" || tryFromB64(body.prf_salt)?.byteLength !== 32) {
      throw new HttpError("bad_request", "prf_salt must be 32 bytes base64url");
    }
    if (typeof body.passkey_credential_id !== "string" || !body.passkey_credential_id) {
      throw new HttpError("bad_request", "passkey_credential_id is required");
    }

    const cred = await env.DB.prepare(
      "SELECT * FROM passkeys WHERE credential_id = ? AND user_id = ?",
    )
      .bind(body.passkey_credential_id, userId)
      .first<PasskeyRow>();
    if (!cred) {
      throw new HttpError("bad_request", "passkey does not belong to this sign-in");
    }

    await env.DB.batch([
      env.DB.prepare("UPDATE passkeys SET prf_supported = 1 WHERE credential_id = ?").bind(
        cred.credential_id,
      ),
      env.DB.prepare(
        `INSERT INTO bundles (user_id, mode, ciphertext, passkey_credential_id, prf_salt, updated_at)
         VALUES (?, 'passkey', ?, ?, ?, ?)
         ON CONFLICT(user_id) DO UPDATE SET
           mode = 'passkey',
           ciphertext = excluded.ciphertext,
           passkey_credential_id = excluded.passkey_credential_id,
           prf_salt = excluded.prf_salt,
           updated_at = excluded.updated_at`,
      ).bind(userId, body.box, cred.credential_id, body.prf_salt, now),
    ]);

    return { mode: "passkey", updated_at: now };
  }

  throw new HttpError("bad_request", 'mode must be "service" or "passkey"');
}

/** Checks that a relay URL is safe to POST a revocation to (guards against SSRF). */
export function isAllowedRelayUrl(rawRelay: string, configuredRelayUrl: string): boolean {
  let parsed: URL;
  try {
    parsed = new URL(rawRelay);
  } catch {
    return false;
  }
  const normalized = parsed.origin;
  if (normalized === configuredRelayUrl) return true;
  if (parsed.protocol !== "https:") return false;
  const host = parsed.hostname.toLowerCase();
  if (
    host === "localhost" ||
    host.endsWith(".localhost") ||
    host.endsWith(".local") ||
    host.endsWith(".internal") ||
    /^(\d{1,3}\.){3}\d{1,3}$/.test(host) ||
    host.includes(":")
  ) {
    return false;
  }
  return true;
}

/** Signs and posts a keeper's self-revocation to its relay. Returns true if the relay accepted it. */
export async function revokeKeeperFromBundle(
  bundle: BundleV1,
  config: AccountsConfig,
  now = Date.now(),
): Promise<boolean> {
  if (!isAllowedRelayUrl(bundle.relay, config.relayUrl)) return false;

  const seed = tryFromB64(bundle.keeper.sign_key);
  if (!seed || seed.byteLength !== 32) return false;

  const revPayload = {
    v: 1,
    account: bundle.account,
    client: bundle.keeper.client,
    revoked_at: now,
    issuer: bundle.keeper.client,
  };
  const payloadB64 = b64(utf8(JSON.stringify(revPayload)));
  const revSig = await signEd25519Raw(seed, utf8(`killjoy/revoke/v1\n${payloadB64}`));
  const revocation = `${payloadB64}.${b64(revSig)}`;

  const path = `/v1/accounts/${bundle.account}/revocations`;
  const bodyText = JSON.stringify({ revocation });
  const bodyBytes = utf8(bodyText);
  const timeStr = String(now);
  const reqSig = await signEd25519Raw(
    seed,
    utf8(`killjoy/request/v1\nPOST\n${path}\n${timeStr}\n${sha256B64(bodyBytes)}`),
  );

  try {
    const relayOrigin = new URL(bundle.relay).origin;
    const res = await fetch(`${relayOrigin}${path}`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "killjoy-client": bundle.keeper.client,
        "killjoy-time": timeStr,
        "killjoy-signature": b64(reqSig),
      },
      body: bodyText,
    });
    return res.ok;
  } catch {
    return false;
  }
}

export interface SignedRevocationForward {
  relay: string;
  account: string;
  client: string;
  time: string;
  signature: string;
  revocation: string;
}

/**
 * Forwards a keeper self-revocation that the browser built and signed after
 * unlocking a passkey-locked bundle. The server never sees the bundle or keys.
 */
export async function forwardSignedRevocation(
  raw: unknown,
  config: AccountsConfig,
): Promise<boolean> {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    throw new HttpError("bad_request", "signed_revocation must be an object");
  }
  const o = raw as Record<string, unknown>;
  if (
    typeof o.relay !== "string" ||
    typeof o.account !== "string" ||
    !ACCOUNT_ID_RE.test(o.account) ||
    typeof o.client !== "string" ||
    !CLIENT_ID_RE.test(o.client) ||
    typeof o.time !== "string" ||
    !/^\d{1,16}$/.test(o.time) ||
    typeof o.signature !== "string" ||
    !tryFromB64(o.signature) ||
    typeof o.revocation !== "string" ||
    o.revocation.split(".").length !== 2
  ) {
    throw new HttpError("bad_request", "signed_revocation has invalid fields");
  }
  if (!isAllowedRelayUrl(o.relay, config.relayUrl)) {
    throw new HttpError("bad_request", "relay URL is not allowed");
  }
  const relayOrigin = new URL(o.relay).origin;
  const path = `/v1/accounts/${o.account}/revocations`;
  try {
    const res = await fetch(`${relayOrigin}${path}`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        "killjoy-client": o.client,
        "killjoy-time": o.time,
        "killjoy-signature": o.signature,
      },
      body: JSON.stringify({ revocation: o.revocation }),
    });
    return res.ok;
  } catch {
    return false;
  }
}

export async function deleteSignIn(
  env: Env,
  config: AccountsConfig,
  userId: string,
  body: Record<string, unknown>,
  now = Date.now(),
): Promise<{ deleted: true; keeper_revoked: boolean }> {
  const row = await getBundle(env.DB, userId);
  let keeperRevoked = false;

  if (row) {
    if (row.mode === "service") {
      try {
        const plain = await decryptBundleAtRest(env.BUNDLE_KEY, userId, row.ciphertext);
        const bundle = parseBundleV1(JSON.parse(plain));
        keeperRevoked = await revokeKeeperFromBundle(bundle, config, now);
      } catch {
        keeperRevoked = false;
      }
    } else if (body.signed_revocation !== undefined && body.signed_revocation !== null) {
      keeperRevoked = await forwardSignedRevocation(body.signed_revocation, config);
    }
  }

  // Delete child rows explicitly alongside users (SQLite foreign_keys may vary per connection).
  await env.DB.batch([
    env.DB.prepare("DELETE FROM connections WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM bundles WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM sessions WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM passkeys WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM identities WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM email_codes WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM links WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM signup_tickets WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM oauth_states WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM webauthn_challenges WHERE user_id = ?").bind(userId),
    env.DB.prepare("DELETE FROM users WHERE id = ?").bind(userId),
  ]);

  return { deleted: true, keeper_revoked: keeperRevoked };
}
