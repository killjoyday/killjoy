// Browser cryptography for accounts.killjoy.day.
// Reuses sdk/ts/src/hpke.ts, sdk/ts/src/encoding.ts and sdk/ts/src/keys.ts directly
// so there is only one HPKE and encoding implementation in the repository.

import { chacha20poly1305 } from "@noble/ciphers/chacha.js";
import { ed25519 } from "@noble/curves/ed25519.js";
import {
  type AdmitAccess,
  admitWithBundle,
  renewWithBundle,
  revokeWithBundle,
} from "../../sdk/ts/src/client.ts";
import {
  b64,
  concat,
  fromB64,
  fromBase32,
  fromUtf8,
  hkdf32,
  randomBytes,
  sha256B64,
  utf8,
} from "../../sdk/ts/src/encoding.ts";
import { hpkeSeal } from "../../sdk/ts/src/hpke.ts";
import { EncKeyPair } from "../../sdk/ts/src/keys.ts";

export {
  type AdmitAccess,
  admitWithBundle,
  b64,
  fromB64,
  fromBase32,
  randomBytes,
  renewWithBundle,
  revokeWithBundle,
  EncKeyPair,
};

export const LINK_INFO = "killjoy/account/link/v1";
export const BUNDLE_INFO = "killjoy/account/bundle/v1";
export const PASSKEY_INFO = "killjoy/account/passkey/v1";

/** Seals a join bundle or attach reply to the device's X25519 public key. */
export function sealLinkAnswer(devicePkB64: string, linkId: string, plaintextJson: string): string {
  const recipient = fromB64(devicePkB64);
  const aad = fromBase32(linkId);
  const sealed = hpkeSeal(recipient, LINK_INFO, aad, utf8(plaintextJson));
  return b64(sealed);
}

/** Opens the bundle box uploaded by the device during an attach link. */
export function openAttachedBundle(pageKeys: EncKeyPair, linkId: string, boxB64: string): string {
  const aad = fromBase32(linkId);
  const plain = pageKeys.open(BUNDLE_INFO, aad, fromB64(boxB64));
  return fromUtf8(plain);
}

/**
 * Encrypts a bundle JSON string under a WebAuthn PRF output per docs/accounts.md:
 * `nonce (12 bytes) || ChaCha20-Poly1305 ciphertext`,
 * key = HKDF-SHA256(PRF output, info = "killjoy/account/passkey/v1"),
 * associated data = UTF-8 sign-in id.
 */
export function sealPasskeyBox(
  prfOutput: Uint8Array,
  userId: string,
  plaintextJson: string,
  nonce: Uint8Array = randomBytes(12),
): string {
  const key = hkdf32(prfOutput, PASSKEY_INFO);
  const ct = chacha20poly1305(key, nonce, utf8(userId)).encrypt(utf8(plaintextJson));
  return b64(concat(nonce, ct));
}

/** Opens a passkey box encrypted with `sealPasskeyBox`. */
export function openPasskeyBox(prfOutput: Uint8Array, userId: string, boxB64: string): string {
  const raw = fromB64(boxB64);
  if (raw.byteLength < 28) throw new Error("passkey box is too short");
  const nonce = raw.subarray(0, 12);
  const ct = raw.subarray(12);
  const key = hkdf32(prfOutput, PASSKEY_INFO);
  const plain = chacha20poly1305(key, nonce, utf8(userId)).decrypt(ct);
  return fromUtf8(plain);
}

export interface BundleShape {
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

/**
 * Builds and signs a keeper self-revocation in the browser so passkey-mode
 * deletion revokes the keeper without ever sending the bundle to the server.
 */
export function buildSignedKeeperRevocation(bundle: BundleShape, now = Date.now()) {
  const seed = fromB64(bundle.keeper.sign_key);
  const payload = {
    v: 1,
    account: bundle.account,
    client: bundle.keeper.client,
    revoked_at: now,
    issuer: bundle.keeper.client,
  };
  const payloadB64 = b64(utf8(JSON.stringify(payload)));
  const revSig = ed25519.sign(utf8(`killjoy/revoke/v1\n${payloadB64}`), seed);
  const revocation = `${payloadB64}.${b64(revSig)}`;

  const path = `/v1/accounts/${bundle.account}/revocations`;
  const bodyBytes = utf8(JSON.stringify({ revocation }));
  const time = String(now);
  const reqSig = ed25519.sign(
    utf8(`killjoy/request/v1\nPOST\n${path}\n${time}\n${sha256B64(bodyBytes)}`),
    seed,
  );

  return {
    relay: bundle.relay,
    account: bundle.account,
    client: bundle.keeper.client,
    time,
    signature: b64(reqSig),
    revocation,
  };
}
