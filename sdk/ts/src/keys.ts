// Key types: a client's identity, public keys as other clients see them,
// stream key pairs and the account secret. See "Keys" and "Streams" in
// docs/protocol.md.
//
// Ed25519 and X25519 come from @noble/curves. WebCrypto has both in current
// browsers, Node, Deno and workerd, but not in every browser still in use,
// and it cannot derive an X25519 public key from stored private bytes without
// a PKCS#8 detour. One audited implementation everywhere is simpler.

import { ed25519, x25519 } from "@noble/curves/ed25519.js";
import { b64, base32, fromB64Exact, hkdf32, hmacSha256, randomBytes, sha256, utf8 } from "./encoding.ts";
import { KilljoyError, malformed } from "./errors.ts";
import { hpkeOpen } from "./hpke.ts";

export const SLOT_CONTEXT = "killjoy/slot/v1";
export const STREAM_CONTEXT = "killjoy/stream/v1";

export type StreamClass = "summary" | "rules" | "state" | "detail" | "ext";

/** `c_` + base32(SHA-256(signing public key)[0..16]). */
export function clientIdFor(signKey: Uint8Array): string {
  return "c_" + base32(sha256(signKey).subarray(0, 16));
}

/**
 * Decodes a base64url Ed25519 public key, failing for bytes that are not a
 * curve point.
 */
export function parseSignKey(value: string): Uint8Array {
  const bytes = fromB64Exact("signing key", value, 32);
  try {
    ed25519.Point.fromBytes(bytes, false);
  } catch {
    throw malformed("signing key", "not a valid Ed25519 public key");
  }
  return bytes;
}

/** Decodes a base64url X25519 public key. Any 32 bytes are one. */
export function parseEncKey(value: string): Uint8Array {
  return fromB64Exact("encryption key", value, 32);
}

/**
 * Checks a 64-byte Ed25519 signature the way the Rust core does
 * (`verify_strict`): non-canonical encodings and small-order keys and nonce
 * points are rejected, so a signature that verifies here verifies there.
 */
export function verifySignature(signKey: Uint8Array, message: Uint8Array, signature: Uint8Array): boolean {
  if (signKey.length !== 32 || signature.length !== 64) return false;
  try {
    if (ed25519.Point.fromBytes(signKey, false).isSmallOrder()) return false;
    if (ed25519.Point.fromBytes(signature.subarray(0, 32), false).isSmallOrder()) return false;
    return ed25519.verify(signature, message, signKey, { zip215: false });
  } catch {
    return false;
  }
}

/** `verifySignature` with a base64url signature. A malformed one is just false. */
export function verifySignatureB64(signKey: Uint8Array, message: Uint8Array, signatureB64: string): boolean {
  let signature: Uint8Array;
  try {
    signature = fromB64Exact("signature", signatureB64, 64);
  } catch {
    return false;
  }
  return verifySignature(signKey, message, signature);
}

/** Throws `client_mismatch` unless `client` is the id derived from `signKey`. */
export function checkClient(signKey: Uint8Array, client: string): void {
  if (clientIdFor(signKey) !== client) {
    throw new KilljoyError("client_mismatch", `client id ${client} does not match the signing key`);
  }
}

/** X25519 clamping. A clamped and an unclamped secret are the same key. */
function clamp(secret: Uint8Array): Uint8Array {
  const out = Uint8Array.from(secret);
  out[0]! &= 248;
  out[31]! &= 127;
  out[31]! |= 64;
  return out;
}

/** An X25519 key pair: a client's encryption key, or one stream epoch's key. */
export class EncKeyPair {
  readonly #secret: Uint8Array;
  readonly publicKey: Uint8Array;

  private constructor(secret: Uint8Array) {
    this.#secret = clamp(secret);
    this.publicKey = x25519.getPublicKey(this.#secret);
  }

  static generate(): EncKeyPair {
    return new EncKeyPair(randomBytes(32));
  }

  static fromBytes(secret: Uint8Array): EncKeyPair {
    if (secret.length !== 32) throw malformed("encryption key", `expected 32 bytes, got ${secret.length}`);
    return new EncKeyPair(secret);
  }

  /** The clamped private key: the bytes that are wrapped to readers. */
  toBytes(): Uint8Array {
    return Uint8Array.from(this.#secret);
  }

  get publicKeyB64(): string {
    return b64(this.publicKey);
  }

  /** Decrypts an HPKE output sealed to this key. */
  open(info: string, aad: Uint8Array, sealed: Uint8Array): Uint8Array {
    return hpkeOpen(this.#secret, info, aad, sealed);
  }

  /** Overwrites the private key bytes in memory. */
  zeroize(): void {
    this.#secret.fill(0);
  }
}

/**
 * A client's own keys: an Ed25519 signing key pair and an X25519 encryption
 * key pair. Whoever holds these bytes is the client, so store them as
 * carefully as a password (see "Storing the identity" in docs/sdk.md).
 */
export class Identity {
  static readonly BYTES = 64;

  readonly #signSeed: Uint8Array;
  readonly #enc: EncKeyPair;
  /** The Ed25519 public key: the client's `sign_key`. */
  readonly signKey: Uint8Array;
  readonly client: string;

  private constructor(signSeed: Uint8Array, encSecret: Uint8Array) {
    if (signSeed.length !== 32) throw malformed("identity", "the signing seed must be 32 bytes");
    this.#signSeed = Uint8Array.from(signSeed);
    this.#enc = EncKeyPair.fromBytes(encSecret);
    this.signKey = ed25519.getPublicKey(this.#signSeed);
    this.client = clientIdFor(this.signKey);
  }

  static generate(): Identity {
    return new Identity(randomBytes(32), randomBytes(32));
  }

  /** Builds an identity from a 32-byte Ed25519 seed and a 32-byte X25519 private key. */
  static fromSeeds(signSeed: Uint8Array, encSecret: Uint8Array): Identity {
    return new Identity(signSeed, encSecret);
  }

  /** Restores an identity from `toBytes`. The Rust core uses the same layout. */
  static fromBytes(bytes: Uint8Array): Identity {
    if (bytes.length !== Identity.BYTES) {
      throw malformed("identity", `expected ${Identity.BYTES} bytes, got ${bytes.length}`);
    }
    return new Identity(bytes.subarray(0, 32), bytes.subarray(32));
  }

  /** The Ed25519 seed followed by the X25519 private key, for storage. */
  toBytes(): Uint8Array {
    const out = new Uint8Array(Identity.BYTES);
    out.set(this.#signSeed, 0);
    out.set(this.#enc.toBytes(), 32);
    return out;
  }

  get signKeyB64(): string {
    return b64(this.signKey);
  }

  /** The X25519 public key: the client's `enc_key`. */
  get encKey(): Uint8Array {
    return this.#enc.publicKey;
  }

  get encKeyB64(): string {
    return b64(this.#enc.publicKey);
  }

  sign(message: Uint8Array): Uint8Array {
    return ed25519.sign(message, this.#signSeed);
  }

  /** base64url Ed25519 signature over the UTF-8 bytes of `message`. */
  signB64(message: string): string {
    return b64(this.sign(utf8(message)));
  }

  /** Decrypts an HPKE output sealed to this client's encryption key. */
  open(info: string, aad: Uint8Array, sealed: Uint8Array): Uint8Array {
    return this.#enc.open(info, aad, sealed);
  }

  /** `slot_secret = HKDF-SHA256(signing private key seed, info = "killjoy/slot/v1")`. */
  slotSecret(): Uint8Array {
    return hkdf32(this.#signSeed, SLOT_CONTEXT);
  }

  /**
   * The `slot` for a logical key: base64url(HMAC-SHA256(slot_secret,
   * logical_key)[0..16]). Two events from this client with the same logical
   * key replace each other, and the relay can't tell what the key means.
   */
  slot(logicalKey: string): string {
    return b64(hmacSha256(this.slotSecret(), utf8(logicalKey)).subarray(0, 16));
  }

  /** Overwrites both private key seeds in memory. */
  zeroize(): void {
    this.#signSeed.fill(0);
    this.#enc.zeroize();
  }
}

/** The message HMACed with the account secret to derive a core stream's id. */
export function streamIdInput(streamClass: Exclude<StreamClass, "ext">, owner?: string): string {
  return `${STREAM_CONTEXT}\n${streamClass}\n${owner ?? ""}`;
}

/** The 32-byte secret shared by an account's clients. The relay never sees it. */
export class AccountSecret {
  readonly #bytes: Uint8Array;

  private constructor(bytes: Uint8Array) {
    if (bytes.length !== 32) throw malformed("account secret", `expected 32 bytes, got ${bytes.length}`);
    this.#bytes = Uint8Array.from(bytes);
  }

  static generate(): AccountSecret {
    return new AccountSecret(randomBytes(32));
  }

  static fromBytes(bytes: Uint8Array): AccountSecret {
    return new AccountSecret(bytes);
  }

  static fromB64(value: string): AccountSecret {
    return new AccountSecret(fromB64Exact("account secret", value, 32));
  }

  toB64(): string {
    return b64(this.#bytes);
  }

  /**
   * The id of a core stream: `s_` + base32(HMAC-SHA256(account_secret,
   * input)[0..16]). `owner` is the device's client id for `detail` and absent
   * for the others. `ext` streams have random ids instead.
   */
  streamId(streamClass: Exclude<StreamClass, "ext">, owner?: string): string {
    if ((streamClass === "detail") !== (owner !== undefined)) {
      throw new KilljoyError("invalid_argument", "a detail stream needs its device, and only a detail stream has one");
    }
    const mac = hmacSha256(this.#bytes, utf8(streamIdInput(streamClass, owner)));
    return "s_" + base32(mac.subarray(0, 16));
  }
}
