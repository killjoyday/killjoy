// Encodings, hashes and randomness, as "Conventions" in docs/protocol.md
// defines them. Hashes come from @noble/hashes rather than WebCrypto because
// WebCrypto's are asynchronous, and signing inputs are built in many places
// that are simpler synchronous.

import { expand, extract } from "@noble/hashes/hkdf.js";
import { hmac } from "@noble/hashes/hmac.js";
import { sha256 as nobleSha256 } from "@noble/hashes/sha2.js";
import { malformed } from "./errors.ts";

const encoder = new TextEncoder();
const decoder = new TextDecoder("utf-8", { fatal: true, ignoreBOM: false });

export function utf8(text: string): Uint8Array {
  return encoder.encode(text);
}

/** Decodes UTF-8, failing on invalid bytes instead of replacing them. */
export function fromUtf8(bytes: Uint8Array): string {
  try {
    return decoder.decode(bytes);
  } catch {
    throw malformed("text", "not valid UTF-8");
  }
}

export function concat(...parts: Uint8Array[]): Uint8Array {
  const out = new Uint8Array(parts.reduce((n, p) => n + p.length, 0));
  let offset = 0;
  for (const part of parts) {
    out.set(part, offset);
    offset += part.length;
  }
  return out;
}

export function equalBytes(a: Uint8Array, b: Uint8Array): boolean {
  if (a.length !== b.length) return false;
  let diff = 0;
  for (let i = 0; i < a.length; i++) diff |= a[i]! ^ b[i]!;
  return diff === 0;
}

const B64 = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
const B64_VALUE = new Int8Array(128).fill(-1);
for (let i = 0; i < B64.length; i++) B64_VALUE[B64.charCodeAt(i)] = i;

/** base64url without padding. */
export function b64(bytes: Uint8Array): string {
  let out = "";
  for (let i = 0; i < bytes.length; i += 3) {
    const a = bytes[i]!;
    const b = bytes[i + 1];
    const c = bytes[i + 2];
    out += B64[a >> 2]! + B64[((a & 3) << 4) | ((b ?? 0) >> 4)]!;
    if (b !== undefined) out += B64[((b & 15) << 2) | ((c ?? 0) >> 6)]!;
    if (c !== undefined) out += B64[c & 63]!;
  }
  return out;
}

/**
 * Decodes base64url without padding. Padding, the standard alphabet and
 * non-zero trailing bits are rejected, so every value has one encoding.
 */
export function fromB64(value: string): Uint8Array {
  if (typeof value !== "string") throw malformed("base64url", "not a string");
  const rest = value.length % 4;
  if (rest === 1) throw malformed("base64url", "impossible length");
  const out = new Uint8Array(Math.floor((value.length * 3) / 4));
  let bits = 0;
  let acc = 0;
  let n = 0;
  for (let i = 0; i < value.length; i++) {
    const code = value.charCodeAt(i);
    const v = code < 128 ? B64_VALUE[code]! : -1;
    if (v < 0) throw malformed("base64url", "character outside the alphabet");
    acc = ((acc << 6) | v) & 0xffff;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      out[n++] = (acc >> bits) & 0xff;
    }
  }
  if ((acc & ((1 << bits) - 1)) !== 0) throw malformed("base64url", "non-zero trailing bits");
  return out;
}

/** `fromB64` that also checks the decoded length. */
export function fromB64Exact(what: string, value: string, length: number): Uint8Array {
  const bytes = fromB64(value);
  if (bytes.length !== length) throw malformed(what, `expected ${length} bytes, got ${bytes.length}`);
  return bytes;
}

const B32 = "abcdefghijklmnopqrstuvwxyz234567";

/** RFC 4648 base32, lower case, without padding. */
export function base32(bytes: Uint8Array): string {
  let out = "";
  let bits = 0;
  let acc = 0;
  for (const byte of bytes) {
    acc = ((acc << 8) | byte) & 0xffff;
    bits += 8;
    while (bits >= 5) {
      bits -= 5;
      out += B32[(acc >> bits) & 31]!;
    }
  }
  if (bits > 0) out += B32[(acc << (5 - bits)) & 31]!;
  return out;
}

/** Decodes lower-case base32 without padding, rejecting non-zero trailing bits. */
export function fromBase32(value: string): Uint8Array {
  if (typeof value !== "string") throw malformed("base32", "not a string");
  // Unpadded base32 of whole bytes can only have these lengths modulo 8.
  if (![0, 2, 4, 5, 7].includes(value.length % 8)) throw malformed("base32", "impossible length");
  const out = new Uint8Array(Math.floor((value.length * 5) / 8));
  let bits = 0;
  let acc = 0;
  let n = 0;
  for (let i = 0; i < value.length; i++) {
    const v = B32.indexOf(value[i]!);
    if (v < 0) throw malformed("base32", "character outside the lower-case alphabet");
    acc = ((acc << 5) | v) & 0xffff;
    bits += 5;
    if (bits >= 8) {
      bits -= 8;
      out[n++] = (acc >> bits) & 0xff;
    }
  }
  if ((acc & ((1 << bits) - 1)) !== 0) throw malformed("base32", "non-zero trailing bits");
  return out;
}

export function sha256(bytes: Uint8Array): Uint8Array {
  return nobleSha256(bytes);
}

/** base64url(SHA-256(bytes)), the form signing inputs use for bodies. */
export function sha256B64(bytes: Uint8Array): string {
  return b64(sha256(bytes));
}

export function hmacSha256(key: Uint8Array, message: Uint8Array): Uint8Array {
  return hmac(nobleSha256, key, message);
}

/** HKDF-SHA256 with no salt and a 32-byte output. */
export function hkdf32(ikm: Uint8Array, info: string): Uint8Array {
  return expand(nobleSha256, extract(nobleSha256, ikm), utf8(info), 32);
}

/** Bytes from the platform's random source (`crypto.getRandomValues`). */
export function randomBytes(length: number): Uint8Array {
  const bytes = new Uint8Array(length);
  crypto.getRandomValues(bytes);
  return bytes;
}
