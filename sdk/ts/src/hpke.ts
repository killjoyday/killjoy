// HPKE (RFC 9180) as the protocol uses it: base mode, single shot, with
// DHKEM(X25519, HKDF-SHA256), HKDF-SHA256 and ChaCha20-Poly1305. An output is
// carried as `enc (32 bytes) || ciphertext`.
//
// WebCrypto has neither HPKE nor ChaCha20-Poly1305, so this composes the
// audited noble primitives the SDK already needs. It is about sixty lines of
// RFC 9180 section 4 to 5.2 and is checked against the RFC's own test vector
// (A.2) and against what the Rust `hpke` crate produces from the same
// ephemeral input (testdata/vectors).

import { chacha20poly1305 } from "@noble/ciphers/chacha.js";
import { x25519 } from "@noble/curves/ed25519.js";
import { expand, extract } from "@noble/hashes/hkdf.js";
import { sha256 } from "@noble/hashes/sha2.js";
import { concat, randomBytes, utf8 } from "./encoding.ts";
import { KilljoyError } from "./errors.ts";

const KEM_ID = 0x0020; // DHKEM(X25519, HKDF-SHA256)
const KDF_ID = 0x0001; // HKDF-SHA256
const AEAD_ID = 0x0003; // ChaCha20-Poly1305
const ENC_LEN = 32;
const VERSION = utf8("HPKE-v1");
const EMPTY = new Uint8Array();

function i2osp2(value: number): Uint8Array {
  return Uint8Array.of(value >> 8, value & 0xff);
}

const KEM_SUITE = concat(utf8("KEM"), i2osp2(KEM_ID));
const HPKE_SUITE = concat(utf8("HPKE"), i2osp2(KEM_ID), i2osp2(KDF_ID), i2osp2(AEAD_ID));

function labeledExtract(suite: Uint8Array, salt: Uint8Array, label: string, ikm: Uint8Array): Uint8Array {
  return extract(sha256, concat(VERSION, suite, utf8(label), ikm), salt);
}

function labeledExpand(suite: Uint8Array, prk: Uint8Array, label: string, info: Uint8Array, length: number): Uint8Array {
  return expand(sha256, prk, concat(i2osp2(length), VERSION, suite, utf8(label), info), length);
}

/** `DeriveKeyPair` of RFC 9180 section 7.1.3: the private key for `ikm`. */
export function deriveKeyPair(ikm: Uint8Array): { secret: Uint8Array; public: Uint8Array } {
  const prk = labeledExtract(KEM_SUITE, EMPTY, "dkp_prk", ikm);
  const secret = labeledExpand(KEM_SUITE, prk, "sk", EMPTY, 32);
  return { secret, public: x25519.getPublicKey(secret) };
}

function dh(secret: Uint8Array, publicKey: Uint8Array): Uint8Array {
  // noble throws when the result is all zeros, which is what RFC 9180
  // section 7.1.4 asks to be rejected (a low-order public key).
  return x25519.getSharedSecret(secret, publicKey);
}

function sharedSecret(dhOut: Uint8Array, enc: Uint8Array, recipientPublic: Uint8Array): Uint8Array {
  const prk = labeledExtract(KEM_SUITE, EMPTY, "eae_prk", dhOut);
  return labeledExpand(KEM_SUITE, prk, "shared_secret", concat(enc, recipientPublic), 32);
}

/** The AEAD key and nonce of a base-mode context, for its first message. */
function keySchedule(shared: Uint8Array, info: Uint8Array): { key: Uint8Array; nonce: Uint8Array } {
  const pskIdHash = labeledExtract(HPKE_SUITE, EMPTY, "psk_id_hash", EMPTY);
  const infoHash = labeledExtract(HPKE_SUITE, EMPTY, "info_hash", info);
  const context = concat(Uint8Array.of(0), pskIdHash, infoHash);
  const secret = labeledExtract(HPKE_SUITE, shared, "secret", EMPTY);
  return {
    key: labeledExpand(HPKE_SUITE, secret, "key", context, 32),
    nonce: labeledExpand(HPKE_SUITE, secret, "base_nonce", context, 12),
  };
}

/**
 * Encrypts `plaintext` to `recipient` (an X25519 public key). `ikmE` fixes
 * the ephemeral key and exists for test vectors; leave it out otherwise.
 */
export function hpkeSeal(
  recipient: Uint8Array,
  info: string,
  aad: Uint8Array,
  plaintext: Uint8Array,
  ikmE: Uint8Array = randomBytes(32),
): Uint8Array {
  const ephemeral = deriveKeyPair(ikmE);
  let shared: Uint8Array;
  try {
    shared = sharedSecret(dh(ephemeral.secret, recipient), ephemeral.public, recipient);
  } catch {
    // Only a malformed or low-order public key gets here.
    throw new KilljoyError("encrypt", "could not encrypt to that key");
  }
  const { key, nonce } = keySchedule(shared, utf8(info));
  return concat(ephemeral.public, chacha20poly1305(key, nonce, aad).encrypt(plaintext));
}

/** Decrypts an `enc || ciphertext` made by `hpkeSeal` for `recipientSecret`. */
export function hpkeOpen(recipientSecret: Uint8Array, info: string, aad: Uint8Array, sealed: Uint8Array): Uint8Array {
  try {
    if (sealed.length < ENC_LEN) throw new Error("too short");
    const enc = sealed.subarray(0, ENC_LEN);
    const shared = sharedSecret(dh(recipientSecret, enc), enc, x25519.getPublicKey(recipientSecret));
    const { key, nonce } = keySchedule(shared, utf8(info));
    return chacha20poly1305(key, nonce, aad).decrypt(sealed.subarray(ENC_LEN));
  } catch {
    throw new KilljoyError("decrypt", "could not decrypt");
  }
}
