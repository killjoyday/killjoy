// Identifiers, as "Identifiers" in docs/protocol.md defines them. Client ids
// come from the signing key (see keys.ts) and core stream ids from the
// account secret.

import { base32, randomBytes, sha256, utf8 } from "./encoding.ts";
import { malformed } from "./errors.ts";

export const ACCOUNT_ID = /^a_[a-z2-7]{26}$/;
export const CLIENT_ID = /^c_[a-z2-7]{26}$/;
export const PERSON_ID = /^p_[a-z2-7]{26}$/;
export const STREAM_ID = /^s_[a-z2-7]{26}$/;
export const RULE_ID = /^r_[a-z2-7]{26}$/;
/**
 * What a receipt may name: a rule, or the block a device makes for itself
 * standing for the rules it is missing from another device (`m_`), which
 * no rule event may carry.
 */
export const ENFORCED_RULE_ID = /^[rm]_[a-z2-7]{26}$/;
/** A ULID: 26 Crockford base32 characters, upper case. */
export const EVENT_ID = /^[0-9A-HJKMNP-TV-Z]{26}$/;
export const PAIRING_ID = /^[a-z2-7]{16}$/;

function randomId(prefix: string): string {
  return prefix + base32(randomBytes(16));
}

export function newAccountId(): string {
  return randomId("a_");
}

export function newRuleId(): string {
  return randomId("r_");
}

/** A random id for an `ext` stream. */
export function newExtStreamId(): string {
  return randomId("s_");
}

/**
 * The derived `ext` stream id for an app or agent (`docs/protocol.md`, "Streams"):
 * `s_` + base32(SHA-256("killjoy/ext/v1\n" + account + "\n" + client)[0..16]).
 */
export function extStreamFor(account: string, client: string): string {
  return "s_" + base32(sha256(utf8(`killjoy/ext/v1\n${account}\n${client}`)).subarray(0, 16));
}

const CROCKFORD = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const MAX_ULID_TIME = 2 ** 48 - 1;

/**
 * A ULID: 48 bits of milliseconds then 80 random bits. Times outside the
 * 48-bit range are clamped to it.
 */
export function ulid(time: number, randomness: Uint8Array): string {
  if (randomness.length !== 10) throw malformed("ULID randomness", "expected 10 bytes");
  let value = BigInt(Math.min(Math.max(Math.trunc(time), 0), MAX_ULID_TIME));
  for (const byte of randomness) value = (value << 8n) | BigInt(byte);
  let text = "";
  for (let i = 0; i < 26; i++) {
    text = CROCKFORD[Number(value & 31n)]! + text;
    value >>= 5n;
  }
  return text;
}

/** A new event id whose timestamp is `time`. */
export function newEventId(time: number): string {
  return ulid(time, randomBytes(10));
}

/** The millisecond timestamp inside a ULID. */
export function eventIdTime(id: string): number {
  if (!EVENT_ID.test(id)) throw malformed("event id", "not a ULID");
  let value = 0;
  for (const char of id.slice(0, 10)) value = value * 32 + CROCKFORD.indexOf(char);
  return value;
}
