// Cryptographic helpers for killjoy-accounts:
// - base64url / base32 / SHA-256 via sdk/ts/src/encoding.ts
// - constant-time comparisons
// - random ids & uniform 6-digit codes
// - link check code (docs/accounts.md)
// - AES-256-GCM at-rest encryption for sign-in mode bundles (BUNDLE_KEY)
// - Ed25519 signup ticket signing & verification (TICKET_SIGNING_KEY)

import { hpkeOpen } from "../../sdk/ts/src/hpke.ts";
import { type Bytes, b64, base32, concat, equalBytes, fromB64, fromBase32, fromUtf8, randomBytes, sha256, utf8 } from "./encoding.ts";
import { HttpError } from "./http.ts";

export { b64, base32, concat, equalBytes, fromB64, fromBase32, fromUtf8, randomBytes, sha256, utf8 };

export const USER_ID_RE = /^u_[a-z2-7]{26}$/;
export const LINK_ID_RE = /^[a-z2-7]{26}$/;
export const ACCOUNT_ID_RE = /^a_[a-z2-7]{26}$/;
export const CLIENT_ID_RE = /^c_[a-z2-7]{26}$/;
export const PERSON_ID_RE = /^p_[a-z2-7]{26}$/;

export const LINK_CHECK_CONTEXT = "killjoy/account/link/v1";
export const LINK_BUNDLE_CONTEXT = "killjoy/account/bundle/v1";
export const LINK_CODE_CONTEXT = "killjoy/link-code/v1";
export const SIGNUP_TICKET_CONTEXT = "killjoy/signup/v1";
export const AT_REST_BUNDLE_CONTEXT = "killjoy/account/at-rest/v1";
export const AT_REST_ATTACH_KEY_CONTEXT = "killjoy/account/attach-key/v1";

/** Decodes canonical base64url without padding, returning null on invalid input. */
export function tryFromB64(value: string): Bytes | null {
  try {
    return fromB64(value);
  } catch {
    return null;
  }
}

/** Decodes canonical lower-case base32 without padding, returning null on invalid input. */
export function tryFromBase32(value: string): Bytes | null {
  try {
    return fromBase32(value);
  } catch {
    return null;
  }
}

/** Constant-time equality over two Uint8Arrays of equal length (returns false if lengths differ). */
export function timingSafeEqualBytes(a: Uint8Array, b: Uint8Array): boolean {
  if (a.byteLength !== b.byteLength) return false;
  return equalBytes(a, b);
}

/** Constant-time equality over two UTF-8 strings (compares their SHA-256 hashes). */
export function timingSafeEqualString(a: string, b: string): boolean {
  return equalBytes(sha256(utf8(a)), sha256(utf8(b)));
}

export function sha256B64(input: string | Uint8Array): string {
  return b64(sha256(typeof input === "string" ? utf8(input) : input));
}

export function randomId(prefix: "u_" | "id_" | "s_" | "c_" | "ch_" | "ec_"): string {
  return prefix + base32(randomBytes(16));
}

export function randomToken(bytes = 32): string {
  return b64(randomBytes(bytes));
}

/** Uniform random 6-digit code ("000000" to "999999") using rejection sampling. */
export function randomSixDigitCode(): string {
  // 1_000_000 divides 4_294_000_000 evenly; reject >= 4_294_000_000 to avoid modulo bias.
  const limit = 4_294_000_000;
  const buf = new Uint32Array(1);
  for (;;) {
    crypto.getRandomValues(buf);
    const n = buf[0]!;
    if (n < limit) return String(n % 1_000_000).padStart(6, "0");
  }
}

/**
 * Computes the link check code per docs/accounts.md:
 * first 6 characters of base32(SHA-256("killjoy/account/link/v1\n" + link id bytes + d_pk)),
 * shown upper-case as `ABC-DEF`.
 */
export function computeCheckCode(linkIdBytes: Uint8Array, devicePkBytes: Uint8Array): string {
  if (linkIdBytes.length !== 16) throw new Error("link id must be 16 bytes");
  if (devicePkBytes.length !== 32) throw new Error("device public key must be 32 bytes");
  const digest = sha256(concat(utf8(`${LINK_CHECK_CONTEXT}\n`), linkIdBytes, devicePkBytes));
  const chars = base32(digest).slice(0, 6).toUpperCase();
  return `${chars.slice(0, 3)}-${chars.slice(3, 6)}`;
}

// --- At-rest encryption for sign-in mode bundles (AES-256-GCM) --------------

async function importBundleKey(keyB64: string): Promise<CryptoKey> {
  const raw = tryFromB64(keyB64);
  if (!raw || raw.byteLength !== 32) {
    throw new HttpError("server_error", "BUNDLE_KEY must be 32 bytes base64url");
  }
  return crypto.subtle.importKey("raw", raw, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
}

export async function encryptBundleAtRest(
  bundleKeyB64: string,
  userId: string,
  plaintextJson: string,
): Promise<string> {
  const key = await importBundleKey(bundleKeyB64);
  const iv = randomBytes(12);
  const aad = utf8(`${AT_REST_BUNDLE_CONTEXT}\n${userId}`);
  const ct = new Uint8Array(
    await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: aad }, key, utf8(plaintextJson)),
  );
  return b64(concat(iv, ct));
}

export async function decryptBundleAtRest(
  bundleKeyB64: string,
  userId: string,
  ciphertextB64: string,
): Promise<string> {
  const key = await importBundleKey(bundleKeyB64);
  const bytes = tryFromB64(ciphertextB64);
  if (!bytes || bytes.byteLength < 28) {
    throw new HttpError("server_error", "stored bundle is corrupted");
  }
  const iv = bytes.slice(0, 12);
  const ct = bytes.slice(12);
  const aad = utf8(`${AT_REST_BUNDLE_CONTEXT}\n${userId}`);
  try {
    const plain = new Uint8Array(
      await crypto.subtle.decrypt({ name: "AES-GCM", iv, additionalData: aad }, key, ct),
    );
    return fromUtf8(plain);
  } catch {
    throw new HttpError("server_error", "could not decrypt stored bundle");
  }
}

export function hashLinkCode(linkId: string, code: string): string {
  return sha256B64(`${LINK_CODE_CONTEXT}\n${linkId}\n${code}`);
}

export async function encryptAttachKeyAtRest(
  bundleKeyB64: string,
  linkId: string,
  userId: string,
  secretKeyB64: string,
): Promise<string> {
  const key = await importBundleKey(bundleKeyB64);
  const iv = randomBytes(12);
  const aad = utf8(`${AT_REST_ATTACH_KEY_CONTEXT}\n${linkId}\n${userId}`);
  const ct = new Uint8Array(
    await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData: aad }, key, utf8(secretKeyB64)),
  );
  return b64(concat(iv, ct));
}

export async function decryptAttachKeyAtRest(
  bundleKeyB64: string,
  linkId: string,
  userId: string,
  ciphertextB64: string,
): Promise<string> {
  const key = await importBundleKey(bundleKeyB64);
  const bytes = tryFromB64(ciphertextB64);
  if (!bytes || bytes.byteLength < 28) {
    throw new HttpError("server_error", "stored attach key is corrupted");
  }
  const iv = bytes.slice(0, 12);
  const ct = bytes.slice(12);
  const aad = utf8(`${AT_REST_ATTACH_KEY_CONTEXT}\n${linkId}\n${userId}`);
  try {
    const plain = new Uint8Array(
      await crypto.subtle.decrypt({ name: "AES-GCM", iv, additionalData: aad }, key, ct),
    );
    return fromUtf8(plain);
  } catch {
    throw new HttpError("server_error", "could not decrypt stored attach key");
  }
}

export function openLinkBundleBox(secretKeyBytes: Uint8Array, linkId: string, boxB64: string): string {
  const aad = tryFromBase32(linkId);
  const box = tryFromB64(boxB64);
  if (!aad || !box) throw new HttpError("bad_request", "invalid bundle box");
  try {
    return fromUtf8(hpkeOpen(secretKeyBytes, LINK_BUNDLE_CONTEXT, aad, box));
  } catch {
    throw new HttpError("bad_request", "could not open bundle box");
  }
}

// --- Ed25519 signup ticket signing & verification ---------------------------

const PKCS8_ED25519_PREFIX = new Uint8Array([
  0x30, 0x2e, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2b, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
]);

export interface SignupTicketPayload {
  v: 1;
  sub: string;
  relay: string;
  exp: number;
  jti: string;
}

async function importEd25519Seed(seedB64: string): Promise<CryptoKey> {
  const seed = tryFromB64(seedB64);
  if (!seed || seed.byteLength !== 32) {
    throw new HttpError("server_error", "TICKET_SIGNING_KEY must be a 32-byte base64url Ed25519 seed");
  }
  const pkcs8 = concat(PKCS8_ED25519_PREFIX, seed);
  return crypto.subtle.importKey("pkcs8", pkcs8, { name: "Ed25519" }, true, ["sign"]);
}

export async function ed25519PublicKeyFromSeed(seedB64: string): Promise<string> {
  const priv = await importEd25519Seed(seedB64);
  const jwk = (await crypto.subtle.exportKey("jwk", priv)) as { x?: string };
  if (!jwk.x) throw new Error("could not derive Ed25519 public key");
  return jwk.x;
}

export async function signEd25519Raw(seedBytes: Uint8Array, message: Bytes): Promise<Bytes> {
  const pkcs8 = concat(PKCS8_ED25519_PREFIX, seedBytes);
  const priv = await crypto.subtle.importKey("pkcs8", pkcs8, { name: "Ed25519" }, false, ["sign"]);
  return new Uint8Array(await crypto.subtle.sign("Ed25519", priv, message));
}

export async function signSignupTicket(
  seedB64: string,
  payload: SignupTicketPayload,
): Promise<{ payloadText: string; ticket: string }> {
  const priv = await importEd25519Seed(seedB64);
  const payloadText = JSON.stringify(payload);
  const payloadB64 = b64(utf8(payloadText));
  const signingInput = utf8(`${SIGNUP_TICKET_CONTEXT}\n${payloadB64}`);
  const sig = new Uint8Array(await crypto.subtle.sign("Ed25519", priv, signingInput));
  return { payloadText, ticket: `${payloadB64}.${b64(sig)}` };
}

export async function verifySignupTicket(
  publicKeyB64: string,
  ticket: string,
): Promise<SignupTicketPayload | null> {
  const parts = ticket.split(".");
  if (parts.length !== 2 || !parts[0] || !parts[1]) return null;
  const payloadBytes = tryFromB64(parts[0]);
  const sigBytes = tryFromB64(parts[1]);
  const pubBytes = tryFromB64(publicKeyB64);
  if (!payloadBytes || !sigBytes || sigBytes.byteLength !== 64 || !pubBytes || pubBytes.byteLength !== 32) {
    return null;
  }
  try {
    const pub = await crypto.subtle.importKey("raw", pubBytes, { name: "Ed25519" }, false, ["verify"]);
    const ok = await crypto.subtle.verify("Ed25519", pub, sigBytes, utf8(`${SIGNUP_TICKET_CONTEXT}\n${parts[0]}`));
    if (!ok) return null;
    const parsed = JSON.parse(fromUtf8(payloadBytes)) as Partial<SignupTicketPayload>;
    if (
      parsed.v !== 1 ||
      typeof parsed.sub !== "string" ||
      !USER_ID_RE.test(parsed.sub) ||
      typeof parsed.relay !== "string" ||
      !parsed.relay ||
      typeof parsed.exp !== "number" ||
      !Number.isInteger(parsed.exp) ||
      typeof parsed.jti !== "string" ||
      !parsed.jti
    ) {
      return null;
    }
    return parsed as SignupTicketPayload;
  } catch {
    return null;
  }
}

/** Validates a v1 bundle object as defined in docs/accounts.md. */
export interface BundleV1 {
  v: 1;
  relay: string;
  account: string;
  roots: string[];
  account_secret: string;
  person: string;
  first_v2?: number;
  keeper: {
    client: string;
    sign_key: string;
    enc_key: string;
    grant: string;
  };
}

export function parseBundleV1(raw: unknown): BundleV1 {
  if (typeof raw !== "object" || raw === null || Array.isArray(raw)) {
    throw new HttpError("bad_request", "bundle must be an object");
  }
  const o = raw as Record<string, unknown>;
  if (o.v !== 1) throw new HttpError("bad_request", "bundle version must be 1");
  if (typeof o.relay !== "string" || !/^https?:\/\/[^\s/]+/.test(o.relay)) {
    throw new HttpError("bad_request", "bundle relay must be an HTTP(S) URL");
  }
  if (typeof o.account !== "string" || !ACCOUNT_ID_RE.test(o.account)) {
    throw new HttpError("bad_request", "bundle account id is invalid");
  }
  if (!Array.isArray(o.roots) || o.roots.length === 0 || !o.roots.every((r) => typeof r === "string" && tryFromB64(r)?.byteLength === 32)) {
    throw new HttpError("bad_request", "bundle roots must be non-empty 32-byte keys");
  }
  if (typeof o.account_secret !== "string" || tryFromB64(o.account_secret)?.byteLength !== 32) {
    throw new HttpError("bad_request", "bundle account_secret must be 32 bytes");
  }
  if (typeof o.person !== "string" || !PERSON_ID_RE.test(o.person)) {
    throw new HttpError("bad_request", "bundle person id is invalid");
  }
  if (o.first_v2 !== undefined && (typeof o.first_v2 !== "number" || !Number.isInteger(o.first_v2) || o.first_v2 < 0)) {
    throw new HttpError("bad_request", "bundle first_v2 must be a non-negative integer");
  }
  if (typeof o.keeper !== "object" || o.keeper === null || Array.isArray(o.keeper)) {
    throw new HttpError("bad_request", "bundle keeper is missing");
  }
  const k = o.keeper as Record<string, unknown>;
  if (typeof k.client !== "string" || !CLIENT_ID_RE.test(k.client)) {
    throw new HttpError("bad_request", "bundle keeper.client is invalid");
  }
  if (typeof k.sign_key !== "string" || tryFromB64(k.sign_key)?.byteLength !== 32) {
    throw new HttpError("bad_request", "bundle keeper.sign_key must be 32 bytes");
  }
  if (typeof k.enc_key !== "string" || tryFromB64(k.enc_key)?.byteLength !== 32) {
    throw new HttpError("bad_request", "bundle keeper.enc_key must be 32 bytes");
  }
  if (typeof k.grant !== "string" || k.grant.split(".").length < 2) {
    throw new HttpError("bad_request", "bundle keeper.grant is invalid");
  }
  const out: BundleV1 = {
    v: 1,
    relay: o.relay,
    account: o.account,
    roots: o.roots as string[],
    account_secret: o.account_secret,
    person: o.person,
    keeper: {
      client: k.client,
      sign_key: k.sign_key,
      enc_key: k.enc_key,
      grant: k.grant,
    },
  };
  if (o.first_v2 !== undefined) out.first_v2 = o.first_v2;
  return out;
}
