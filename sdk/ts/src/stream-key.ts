// Wrapping a stream epoch's private key to each reader. The signed record
// that announces the public key is checked with `GrantSet.verifyStreamKey`.
// See "Stream keys" in docs/protocol.md.

import { b64, fromB64, utf8 } from "./encoding.ts";
import { KilljoyError } from "./errors.ts";
import { hpkeSeal } from "./hpke.ts";
import { EncKeyPair, type Identity } from "./keys.ts";

export const KEYWRAP_CONTEXT = "killjoy/keywrap/v1";

/** HPKE associated data for a wrapped stream private key. */
export function keywrapAad(stream: string, epoch: number, reader: string): string {
  return `${stream}\n${epoch}\n${reader}`;
}

/**
 * Encrypts a stream epoch's private key to one reader, as base64url. The
 * plaintext is the clamped 32-byte key, which is what the Rust core wraps.
 * `ikmE` fixes the HPKE ephemeral key, for test vectors only.
 */
export function wrapStreamKey(
  key: EncKeyPair,
  stream: string,
  epoch: number,
  reader: string,
  readerKey: Uint8Array,
  ikmE?: Uint8Array,
): string {
  return b64(hpkeSeal(readerKey, KEYWRAP_CONTEXT, utf8(keywrapAad(stream, epoch, reader)), key.toBytes(), ikmE));
}

/** Decrypts a stream key wrapped to `reader`. */
export function unwrapStreamKey(reader: Identity, wrapped: string, stream: string, epoch: number): EncKeyPair {
  const secret = reader.open(KEYWRAP_CONTEXT, utf8(keywrapAad(stream, epoch, reader.client)), fromB64(wrapped));
  if (secret.length !== 32) throw new KilljoyError("decrypt", "could not decrypt");
  return EncKeyPair.fromBytes(secret);
}
