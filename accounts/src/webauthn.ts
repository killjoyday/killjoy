// Server-side WebAuthn passkey registration & authentication verification.
// Pure WebCrypto + minimal CBOR/COSE/DER parsing so it runs cleanly inside
// Cloudflare Workers with zero Node dependencies.
//
// Supports discoverable credentials, userVerification = "required",
// COSE algorithms ES256 (-7), EdDSA (-8) and RS256 (-257), and tracks
// per-credential PRF support.

import {
  b64,
  concat,
  fromUtf8,
  randomId,
  randomToken,
  sha256,
  timingSafeEqualBytes,
  timingSafeEqualString,
  tryFromB64,
  utf8,
} from "./crypto";
import { listPasskeys, type PasskeyRow } from "./db";
import { HttpError } from "./http";

const CHALLENGE_TTL_MS = 5 * 60 * 1000;
const FLAG_UP = 0x01;
const FLAG_UV = 0x04;
const FLAG_AT = 0x40;

interface ChallengeRow {
  id: string;
  challenge: string;
  purpose: "register" | "authenticate" | "prf";
  user_id: string | null;
  created_at: number;
  expires_at: number;
}

// --- Minimal strict CBOR decoder (RFC 8949 subset for WebAuthn) --------------

type CborValue = number | string | Uint8Array | boolean | null | CborValue[] | Map<unknown, CborValue>;

class CborReader {
  private readonly data: Uint8Array;
  private readonly view: DataView;
  offset = 0;

  constructor(data: Uint8Array) {
    this.data = data;
    this.view = new DataView(data.buffer, data.byteOffset, data.byteLength);
  }

  private need(n: number): void {
    if (this.offset + n > this.data.byteLength) {
      throw new HttpError("bad_request", "truncated CBOR data");
    }
  }

  private readUint(ai: number): number {
    if (ai < 24) return ai;
    if (ai === 24) {
      this.need(1);
      return this.data[this.offset++]!;
    }
    if (ai === 25) {
      this.need(2);
      const v = this.view.getUint16(this.offset, false);
      this.offset += 2;
      return v;
    }
    if (ai === 26) {
      this.need(4);
      const v = this.view.getUint32(this.offset, false);
      this.offset += 4;
      return v;
    }
    if (ai === 27) {
      this.need(8);
      const hi = this.view.getUint32(this.offset, false);
      const lo = this.view.getUint32(this.offset + 4, false);
      this.offset += 8;
      const v = hi * 2 ** 32 + lo;
      if (!Number.isSafeInteger(v)) throw new HttpError("bad_request", "CBOR integer overflow");
      return v;
    }
    throw new HttpError("bad_request", "unsupported CBOR additional info");
  }

  read(depth = 0): CborValue {
    if (depth > 8) throw new HttpError("bad_request", "CBOR nesting too deep");
    this.need(1);
    const head = this.data[this.offset++]!;
    const major = head >> 5;
    const ai = head & 0x1f;

    switch (major) {
      case 0:
        return this.readUint(ai);
      case 1:
        return -1 - this.readUint(ai);
      case 2: {
        const len = this.readUint(ai);
        this.need(len);
        const out = this.data.slice(this.offset, this.offset + len);
        this.offset += len;
        return out;
      }
      case 3: {
        const len = this.readUint(ai);
        this.need(len);
        const bytes = this.data.subarray(this.offset, this.offset + len);
        this.offset += len;
        return fromUtf8(bytes);
      }
      case 4: {
        const len = this.readUint(ai);
        if (len > 128) throw new HttpError("bad_request", "CBOR array too large");
        const arr: CborValue[] = [];
        for (let i = 0; i < len; i++) arr.push(this.read(depth + 1));
        return arr;
      }
      case 5: {
        const len = this.readUint(ai);
        if (len > 128) throw new HttpError("bad_request", "CBOR map too large");
        const map = new Map<unknown, CborValue>();
        for (let i = 0; i < len; i++) {
          const k = this.read(depth + 1);
          const v = this.read(depth + 1);
          map.set(k, v);
        }
        return map;
      }
      case 7:
        if (ai === 20) return false;
        if (ai === 21) return true;
        if (ai === 22 || ai === 23) return null;
        throw new HttpError("bad_request", "unsupported CBOR simple value");
      default:
        throw new HttpError("bad_request", "unsupported CBOR major type");
    }
  }
}

export function decodeCbor(bytes: Uint8Array): { value: CborValue; bytesRead: number } {
  const reader = new CborReader(bytes);
  const value = reader.read();
  return { value, bytesRead: reader.offset };
}

// --- COSE public key -> WebCrypto CryptoKey ----------------------------------

export async function importCosePublicKey(
  coseBytes: Uint8Array,
): Promise<{ alg: number; key: CryptoKey }> {
  const { value } = decodeCbor(coseBytes);
  if (!(value instanceof Map)) throw new HttpError("bad_request", "COSE key must be a CBOR map");
  const kty = value.get(1);
  const alg = value.get(3);

  // ES256: EC2 (2), P-256 (1), alg -7
  if (kty === 2 && alg === -7) {
    const crv = value.get(-1);
    const x = value.get(-2);
    const y = value.get(-3);
    if (crv !== 1 || !(x instanceof Uint8Array) || !(y instanceof Uint8Array) || x.length !== 32 || y.length !== 32) {
      throw new HttpError("bad_request", "malformed ES256 COSE key");
    }
    const uncompressed = concat(Uint8Array.of(0x04), x, y);
    const key = await crypto.subtle.importKey(
      "raw",
      uncompressed,
      { name: "ECDSA", namedCurve: "P-256" },
      false,
      ["verify"],
    );
    return { alg: -7, key };
  }

  // EdDSA: OKP (1), Ed25519 (6), alg -8
  if (kty === 1 && alg === -8) {
    const crv = value.get(-1);
    const x = value.get(-2);
    if (crv !== 6 || !(x instanceof Uint8Array) || x.length !== 32) {
      throw new HttpError("bad_request", "malformed EdDSA COSE key");
    }
    const key = await crypto.subtle.importKey("raw", new Uint8Array(x), { name: "Ed25519" }, false, ["verify"]);
    return { alg: -8, key };
  }

  // RS256: RSA (3), alg -257
  if (kty === 3 && alg === -257) {
    const n = value.get(-1);
    const e = value.get(-2);
    if (!(n instanceof Uint8Array) || !(e instanceof Uint8Array) || n.length < 256 || e.length === 0) {
      throw new HttpError("bad_request", "malformed RS256 COSE key");
    }
    const key = await crypto.subtle.importKey(
      "jwk",
      { kty: "RSA", n: b64(n), e: b64(e), alg: "RS256", ext: true },
      { name: "RSASSA-PKCS1-v1_5", hash: "SHA-256" },
      false,
      ["verify"],
    );
    return { alg: -257, key };
  }

  throw new HttpError("bad_request", "unsupported passkey algorithm");
}

/** Converts an ASN.1 DER ECDSA signature to raw 64-byte IEEE P1363 (r || s). */
export function derToP1363(der: Uint8Array, coordSize = 32): Uint8Array<ArrayBuffer> | null {
  if (der.length < 8 || der[0] !== 0x30) return null;
  let offset = 1;
  let seqLen = der[offset++]!;
  if (seqLen & 0x80) {
    const lenBytes = seqLen & 0x7f;
    if (lenBytes !== 1 || offset >= der.length) return null;
    seqLen = der[offset++]!;
  }
  if (offset + seqLen !== der.length) return null;

  const readInt = (): Uint8Array | null => {
    if (offset + 2 > der.length || der[offset++] !== 0x02) return null;
    const len = der[offset++]!;
    if (len === 0 || offset + len > der.length) return null;
    let slice = der.subarray(offset, offset + len);
    offset += len;
    while (slice.length > coordSize && slice[0] === 0x00) slice = slice.subarray(1);
    if (slice.length > coordSize) return null;
    const padded = new Uint8Array(coordSize);
    padded.set(slice, coordSize - slice.length);
    return padded;
  };

  const r = readInt();
  const s = readInt();
  if (!r || !s || offset !== der.length) return null;
  return concat(r, s);
}

// --- WebAuthn ceremonies -----------------------------------------------------

export async function createRegistrationOptions(
  db: D1Database,
  rpId: string,
  user: { id: string; email: string | null },
  now = Date.now(),
) {
  const challengeId = randomId("ch_");
  const challenge = randomToken(32);
  await db
    .prepare(
      "INSERT INTO webauthn_challenges (id, challenge, purpose, user_id, created_at, expires_at) VALUES (?, ?, 'register', ?, ?, ?)",
    )
    .bind(challengeId, challenge, user.id, now, now + CHALLENGE_TTL_MS)
    .run();

  const existing = await listPasskeys(db, user.id);
  const label = user.email ?? user.id;

  return {
    challenge_id: challengeId,
    publicKey: {
      rp: { name: "Killjoy", id: rpId },
      user: {
        id: b64(utf8(user.id)),
        name: label,
        displayName: label,
      },
      challenge,
      pubKeyCredParams: [
        { type: "public-key", alg: -7 },
        { type: "public-key", alg: -8 },
        { type: "public-key", alg: -257 },
      ],
      timeout: 300_000,
      authenticatorSelection: {
        residentKey: "required",
        requireResidentKey: true,
        userVerification: "required",
      },
      excludeCredentials: existing.map((p) => ({
        type: "public-key",
        id: p.credential_id,
      })),
      attestation: "none",
      extensions: { prf: {} },
    },
  };
}

function parseClientData(
  clientDataB64: string,
  expectedType: "webauthn.create" | "webauthn.get",
  expectedChallenge: string,
  expectedOrigin: string,
): Uint8Array {
  const raw = tryFromB64(clientDataB64);
  if (!raw) throw new HttpError("bad_request", "invalid clientDataJSON encoding");
  let parsed: { type?: unknown; challenge?: unknown; origin?: unknown };
  try {
    parsed = JSON.parse(fromUtf8(raw)) as { type?: unknown; challenge?: unknown; origin?: unknown };
  } catch {
    throw new HttpError("bad_request", "clientDataJSON is not valid JSON");
  }
  if (parsed.type !== expectedType) {
    throw new HttpError("bad_request", "unexpected WebAuthn ceremony type");
  }
  if (typeof parsed.challenge !== "string" || !timingSafeEqualString(parsed.challenge, expectedChallenge)) {
    throw new HttpError("forbidden", "WebAuthn challenge mismatch");
  }
  if (parsed.origin !== expectedOrigin) {
    throw new HttpError("forbidden", "WebAuthn origin mismatch");
  }
  return raw;
}

async function consumeChallenge(
  db: D1Database,
  challengeId: string,
  purpose: "register" | "authenticate",
  userId: string | null,
  now: number,
): Promise<ChallengeRow> {
  const row = await db
    .prepare("SELECT * FROM webauthn_challenges WHERE id = ?")
    .bind(challengeId)
    .first<ChallengeRow>();
  if (row) {
    await db.prepare("DELETE FROM webauthn_challenges WHERE id = ?").bind(challengeId).run();
  }
  if (!row || row.purpose !== purpose || row.expires_at <= now) {
    throw new HttpError("forbidden", "invalid or expired passkey challenge");
  }
  if (purpose === "register" && row.user_id !== userId) {
    throw new HttpError("forbidden", "challenge belongs to another sign-in");
  }
  return row;
}

export async function verifyRegistration(
  db: D1Database,
  opts: {
    userId: string;
    rpId: string;
    origin: string;
    challengeId: string;
    rawId: string;
    clientDataJSON: string;
    attestationObject: string;
    transports?: string[] | undefined;
    prfSupported: boolean;
    name?: string | undefined;
  },
  now = Date.now(),
): Promise<PasskeyRow> {
  const ch = await consumeChallenge(db, opts.challengeId, "register", opts.userId, now);
  parseClientData(opts.clientDataJSON, "webauthn.create", ch.challenge, opts.origin);

  const rawIdBytes = tryFromB64(opts.rawId);
  const attBytes = tryFromB64(opts.attestationObject);
  if (!rawIdBytes || rawIdBytes.length === 0 || rawIdBytes.length > 1024 || !attBytes) {
    throw new HttpError("bad_request", "invalid passkey registration payload");
  }

  const { value: attObj } = decodeCbor(attBytes);
  if (!(attObj instanceof Map)) throw new HttpError("bad_request", "attestationObject must be a CBOR map");
  const authData = attObj.get("authData");
  if (!(authData instanceof Uint8Array) || authData.length < 55) {
    throw new HttpError("bad_request", "authData is missing or too short");
  }

  const expectedRpHash = sha256(utf8(opts.rpId));
  if (!timingSafeEqualBytes(authData.subarray(0, 32), expectedRpHash)) {
    throw new HttpError("forbidden", "WebAuthn rpIdHash mismatch");
  }

  const flags = authData[32]!;
  if ((flags & FLAG_UP) === 0 || (flags & FLAG_UV) === 0 || (flags & FLAG_AT) === 0) {
    throw new HttpError("forbidden", "passkey registration requires user presence, user verification and attested credential data");
  }

  const view = new DataView(authData.buffer, authData.byteOffset, authData.byteLength);
  const signCount = view.getUint32(33, false);
  const credIdLen = view.getUint16(53, false);
  if (55 + credIdLen >= authData.length) {
    throw new HttpError("bad_request", "authData credential id out of bounds");
  }
  const credId = authData.subarray(55, 55 + credIdLen);
  if (!timingSafeEqualBytes(credId, rawIdBytes)) {
    throw new HttpError("bad_request", "credential id mismatch");
  }

  const coseSlice = authData.subarray(55 + credIdLen);
  const { bytesRead } = decodeCbor(coseSlice);
  const coseBytes = coseSlice.subarray(0, bytesRead);
  const { alg } = await importCosePublicKey(coseBytes);

  const credIdB64 = b64(credId);
  const existing = await db
    .prepare("SELECT credential_id FROM passkeys WHERE credential_id = ?")
    .bind(credIdB64)
    .first<{ credential_id: string }>();
  if (existing) {
    throw new HttpError("conflict", "this passkey is already registered");
  }

  const cleanName = (opts.name ?? "").trim().slice(0, 64) || "Passkey";
  const transportsJson =
    Array.isArray(opts.transports) && opts.transports.every((t) => typeof t === "string")
      ? JSON.stringify(opts.transports.slice(0, 8))
      : null;

  const row: PasskeyRow = {
    credential_id: credIdB64,
    user_id: opts.userId,
    public_key: b64(coseBytes),
    cose_alg: alg,
    sign_count: signCount,
    transports: transportsJson,
    prf_supported: opts.prfSupported ? 1 : 0,
    name: cleanName,
    created_at: now,
    last_used_at: null,
  };

  await db
    .prepare(
      `INSERT INTO passkeys
       (credential_id, user_id, public_key, cose_alg, sign_count, transports, prf_supported, name, created_at, last_used_at)
       VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, NULL)`,
    )
    .bind(
      row.credential_id,
      row.user_id,
      row.public_key,
      row.cose_alg,
      row.sign_count,
      row.transports,
      row.prf_supported,
      row.name,
      row.created_at,
    )
    .run();

  return row;
}

export async function createAuthenticationOptions(
  db: D1Database,
  rpId: string,
  now = Date.now(),
) {
  const challengeId = randomId("ch_");
  const challenge = randomToken(32);
  await db
    .prepare(
      "INSERT INTO webauthn_challenges (id, challenge, purpose, user_id, created_at, expires_at) VALUES (?, ?, 'authenticate', NULL, ?, ?)",
    )
    .bind(challengeId, challenge, now, now + CHALLENGE_TTL_MS)
    .run();

  return {
    challenge_id: challengeId,
    publicKey: {
      challenge,
      rpId,
      timeout: 300_000,
      userVerification: "required",
    },
  };
}

export async function verifyAuthentication(
  db: D1Database,
  opts: {
    rpId: string;
    origin: string;
    challengeId: string;
    credentialId: string;
    clientDataJSON: string;
    authenticatorData: string;
    signature: string;
    prfObserved?: boolean | undefined;
  },
  now = Date.now(),
): Promise<PasskeyRow> {
  const ch = await consumeChallenge(db, opts.challengeId, "authenticate", null, now);
  const rawClientData = parseClientData(opts.clientDataJSON, "webauthn.get", ch.challenge, opts.origin);

  const authData = tryFromB64(opts.authenticatorData);
  const sigBytes = tryFromB64(opts.signature);
  if (!authData || authData.length < 37 || !sigBytes || sigBytes.length === 0) {
    throw new HttpError("bad_request", "invalid passkey assertion payload");
  }

  const expectedRpHash = sha256(utf8(opts.rpId));
  if (!timingSafeEqualBytes(authData.subarray(0, 32), expectedRpHash)) {
    throw new HttpError("forbidden", "WebAuthn rpIdHash mismatch");
  }

  const flags = authData[32]!;
  if ((flags & FLAG_UP) === 0 || (flags & FLAG_UV) === 0) {
    throw new HttpError("forbidden", "passkey sign-in requires user verification");
  }

  const cred = await db
    .prepare("SELECT * FROM passkeys WHERE credential_id = ?")
    .bind(opts.credentialId)
    .first<PasskeyRow>();
  if (!cred) {
    throw new HttpError("unauthenticated", "passkey not recognised");
  }

  const view = new DataView(authData.buffer, authData.byteOffset, authData.byteLength);
  const newSignCount = view.getUint32(33, false);
  if ((cred.sign_count > 0 || newSignCount > 0) && newSignCount <= cred.sign_count) {
    throw new HttpError("forbidden", "passkey signature counter did not advance");
  }

  const coseBytes = tryFromB64(cred.public_key);
  if (!coseBytes) throw new HttpError("server_error", "stored passkey key is malformed");
  const { alg, key } = await importCosePublicKey(coseBytes);

  const signedData = concat(authData, sha256(rawClientData));
  let ok = false;
  if (alg === -7) {
    const p1363 = derToP1363(sigBytes, 32);
    if (p1363) {
      ok = await crypto.subtle.verify({ name: "ECDSA", hash: "SHA-256" }, key, p1363, signedData);
    }
  } else if (alg === -8) {
    if (sigBytes.length === 64) {
      ok = await crypto.subtle.verify("Ed25519", key, sigBytes, signedData);
    }
  } else if (alg === -257) {
    ok = await crypto.subtle.verify("RSASSA-PKCS1-v1_5", key, sigBytes, signedData);
  }

  if (!ok) {
    throw new HttpError("unauthenticated", "passkey signature did not verify");
  }

  const prfSupported = opts.prfObserved ? 1 : cred.prf_supported;
  await db
    .prepare("UPDATE passkeys SET sign_count = ?, last_used_at = ?, prf_supported = ? WHERE credential_id = ?")
    .bind(newSignCount, now, prfSupported, cred.credential_id)
    .run();

  return { ...cred, sign_count: newSignCount, last_used_at: now, prf_supported: prfSupported };
}
