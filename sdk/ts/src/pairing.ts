// The pairing mailbox. See "Pairing mailbox" in docs/protocol.md.
//
// ChaCha20-Poly1305 comes from @noble/ciphers: WebCrypto doesn't have it.

import { chacha20poly1305 } from "@noble/ciphers/chacha.js";
import { b64, base32, concat, fromB64, fromBase32, fromUtf8, hkdf32, randomBytes, sha256, utf8 } from "./encoding.ts";
import { KilljoyError, malformed } from "./errors.ts";
import { ACCOUNT_ID, PERSON_ID, STREAM_ID } from "./ids.ts";
import { type Infer, type Schema, array, integer, object, optional, pattern, string } from "./schema.ts";
import { ClientKind } from "./signed.ts";

export const PAIRING_CONTEXT = "killjoy/pairing/v1";

/** A mailbox lives for 10 minutes from its first write. */
export const PAIRING_TTL_MS = 10 * 60 * 1000;

const SECRET_LEN = 10;
const NONCE_LEN = 12;

/** What a new client puts in the pairing mailbox. */
export const PairingRequest = object("PairingRequest", {
  sign_key: string(),
  enc_key: string(),
  name: string(),
  kind: ClientKind,
});
export type PairingRequest = Infer<typeof PairingRequest>;

/** What an existing device answers with. */
export const PairingResponse = object("PairingResponse", {
  /** Base URL of the relay. */
  relay: string(),
  account: pattern(ACCOUNT_ID, "an account id"),
  person: pattern(PERSON_ID, "a person id"),
  /** The new client's grant, as `payload_b64.sig_b64`. */
  grant: string(),
  /** base64url Ed25519 public keys of the account's roots. */
  roots: array(string()),
  /** base64url of the 32-byte account secret. */
  account_secret: string(),
  /**
   * For an app or agent, the `ext` stream its own events go to, which its
   * grant lets it append to. The answer to a device has none.
   */
  ext_stream: optional(pattern(STREAM_ID, "a stream id")),
  /**
   * The admitting device's cut-off for version 1 grants (when the account's
   * first version 2 grant was registered), as that device has it pinned. The
   * new client pins it before it reads the relay's listing, which then can't
   * move it, and refuses to join on a listing that contradicts it. Absent from
   * a device that has none, and from builds before it (docs/protocol.md,
   * "Pairing mailbox").
   */
  first_v2: optional(integer(Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER)),
});
export type PairingResponse = Infer<typeof PairingResponse>;

/**
 * The 10-byte secret a new client shows as a 16-character code. Whoever
 * knows it can read and write the mailbox.
 */
export class PairingSecret {
  readonly #bytes: Uint8Array;

  private constructor(bytes: Uint8Array) {
    if (bytes.length !== SECRET_LEN) throw malformed("pairing code", "expected 16 base32 characters");
    this.#bytes = Uint8Array.from(bytes);
  }

  static generate(): PairingSecret {
    return new PairingSecret(randomBytes(SECRET_LEN));
  }

  static fromBytes(bytes: Uint8Array): PairingSecret {
    return new PairingSecret(bytes);
  }

  /** Parses a typed code. Case, spaces and hyphens are ignored. */
  static fromCode(code: string): PairingSecret {
    return new PairingSecret(fromBase32(code.replace(/[\s-]/g, "").toLowerCase()));
  }

  /** The 16 lower-case base32 characters a person reads or types. */
  code(): string {
    return base32(this.#bytes);
  }

  /** The code in groups of four, which is easier to read aloud. */
  formattedCode(): string {
    return this.code().replace(/(.{4})(?=.)/g, "$1-");
  }

  /** The mailbox id: base32(SHA-256("killjoy/pairing/v1\n" + secret)[0..10]). */
  id(): string {
    return base32(sha256(concat(utf8(`${PAIRING_CONTEXT}\n`), this.#bytes)).subarray(0, 10));
  }

  /** The box key: HKDF-SHA256(secret, info = "killjoy/pairing/v1"). */
  key(): Uint8Array {
    return hkdf32(this.#bytes, PAIRING_CONTEXT);
  }

  /** Encrypts the new client's request, as the base64url `box`. */
  sealRequest(request: PairingRequest, nonce?: Uint8Array): string {
    return this.#seal(PairingRequest.parse(request), nonce);
  }

  openRequest(sealed: string): PairingRequest {
    return this.#open(PairingRequest, sealed);
  }

  /** Encrypts the existing device's response, as the base64url `box`. */
  sealResponse(response: PairingResponse, nonce?: Uint8Array): string {
    return this.#seal(PairingResponse.parse(response), nonce);
  }

  openResponse(sealed: string): PairingResponse {
    return this.#open(PairingResponse, sealed);
  }

  /**
   * A box: a 12-byte nonce, then ChaCha20-Poly1305 of the JSON under the
   * pairing key, with no associated data. A fixed `nonce` is for test
   * vectors only.
   */
  #seal(message: unknown, nonce: Uint8Array = randomBytes(NONCE_LEN)): string {
    if (nonce.length !== NONCE_LEN) throw new KilljoyError("invalid_argument", "a pairing nonce is 12 bytes");
    const ciphertext = chacha20poly1305(this.key(), nonce).encrypt(utf8(JSON.stringify(message)));
    return b64(concat(nonce, ciphertext));
  }

  #open<T>(schema: Schema<T, unknown>, sealed: string): T {
    const bytes = fromB64(sealed);
    let plaintext: Uint8Array;
    try {
      if (bytes.length < NONCE_LEN) throw new Error("too short");
      plaintext = chacha20poly1305(this.key(), bytes.subarray(0, NONCE_LEN)).decrypt(bytes.subarray(NONCE_LEN));
    } catch {
      throw new KilljoyError("decrypt", "could not decrypt");
    }
    let raw: unknown;
    try {
      raw = JSON.parse(fromUtf8(plaintext));
    } catch {
      throw malformed("pairing message", "not JSON");
    }
    return schema.parse(raw, "pairing message");
  }
}
