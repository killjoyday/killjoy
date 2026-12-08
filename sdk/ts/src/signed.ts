// Signed values carried as `payload_b64 + "." + sig_b64`: grants, revocations
// and stream key records. A grant may carry a third part, the person's
// signature. See "Grants", "Persons" and "Stream keys" in docs/protocol.md.
//
// The signature is always over the context and `payload_b64` exactly as
// received, never over re-serialized JSON.

import { b64, base32, fromB64, fromUtf8, sha256, utf8 } from "./encoding.ts";
import { KilljoyError, malformed } from "./errors.ts";
import { ACCOUNT_ID, CLIENT_ID, PERSON_ID, STREAM_ID } from "./ids.ts";
import { type Identity, checkClient, parseEncKey, parseSignKey, verifySignatureB64 } from "./keys.ts";
import {
  type Infer,
  type InferInput,
  type Schema,
  U32_MAX,
  array,
  boolean,
  enumOf,
  integer,
  nullable,
  object,
  optional,
  pattern,
  record,
  string,
  withDefault,
} from "./schema.ts";

/** What an issuer signs a version 2 grant under. */
export const GRANT_CONTEXT = "killjoy/grant/v2";
/** What an issuer signed a version 1 grant under. */
export const GRANT_V1_CONTEXT = "killjoy/grant/v1";
/** What a person key signs a grant under. */
export const PERSON_CONTEXT = "killjoy/person/v2";
export const REVOKE_CONTEXT = "killjoy/revoke/v1";
export const STREAMKEY_CONTEXT = "killjoy/streamkey/v1";

/** The protocol version of revocations and stream key records. */
export const PAYLOAD_VERSION = 1;
/** The grant format this SDK makes. It reads version 1 too. */
export const GRANT_VERSION = 2;

/** `p_` + base32(SHA-256(person public key)[0..16]): the id of the person whose key this is. */
export function personIdFor(personKey: Uint8Array): string {
  return "p_" + base32(sha256(personKey).subarray(0, 16));
}

/** The key in a grant's `streams` that covers every stream. */
export const ALL_STREAMS = "*";

const time = () => integer(Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER);
const version = () => integer(0, U32_MAX);

export const ClientKind = enumOf("ClientKind", ["device", "app", "agent"]);
export type ClientKind = Infer<typeof ClientKind>;

export const StreamOp = enumOf("StreamOp", ["append", "read"]);
export type StreamOp = Infer<typeof StreamOp>;

export const AddBlockCap = object("AddBlockCap", {
  /**
   * The longest retirement delay a block from this client may carry. `null`
   * means no cap. A block with a fixed end or an approver exceeds any cap.
   */
  max_retire_ms: nullable(integer(0, Number.MAX_SAFE_INTEGER)),
});

/** What a client may do to rules. Devices enforce this; the relay ignores it. */
export const RuleCaps = object("RuleCaps", {
  /** Present if the client may add blocks. */
  add_block: optional(AddBlockCap),
  add_allow: withDefault(boolean(), () => false),
  /** May start retiring rules owned by the grant's person. */
  retire: withDefault(boolean(), () => false),
});
export type RuleCaps = Infer<typeof RuleCaps>;

/**
 * What one client may do, and for whom. Field order is the order the Rust
 * core serializes. A version 1 grant reads into the same shape: its `name` is
 * dropped, and it has no `person_key`.
 */
export const GrantPayload = object("GrantPayload", {
  v: version(),
  account: pattern(ACCOUNT_ID, "an account id"),
  client: pattern(CLIENT_ID, "a client id"),
  /** base64url Ed25519 public key. */
  sign_key: string(),
  /** base64url X25519 public key. */
  enc_key: string(),
  kind: ClientKind,
  /** Whose client this is. */
  person: pattern(PERSON_ID, "a person id"),
  /**
   * base64url Ed25519 public key of the person, from which `person` is
   * derived. Absent for a person from before version 2, who has no key.
   */
  person_key: optional(string()),
  /** Stream id, or `*`, to the operations allowed on it. */
  streams: withDefault(record(array(StreamOp)), () => ({})),
  /** Absent for clients that may not touch rules. */
  rules: optional(RuleCaps),
  /** May issue grants and stream key records. Devices only. */
  issue: withDefault(boolean(), () => false),
  issued_at: time(),
  expires_at: nullable(time()),
  issuer: pattern(CLIENT_ID, "a client id"),
});
export type GrantPayload = Infer<typeof GrantPayload>;
export type GrantPayloadInput = InferInput<typeof GrantPayload>;

export const RevocationPayload = object("RevocationPayload", {
  v: version(),
  account: pattern(ACCOUNT_ID, "an account id"),
  /** The client being revoked. */
  client: pattern(CLIENT_ID, "a client id"),
  revoked_at: time(),
  issuer: pattern(CLIENT_ID, "a client id"),
});
export type RevocationPayload = Infer<typeof RevocationPayload>;

/** Announces the public key of one stream epoch. */
export const StreamKeyPayload = object("StreamKeyPayload", {
  v: version(),
  account: pattern(ACCOUNT_ID, "an account id"),
  stream: pattern(STREAM_ID, "a stream id"),
  epoch: integer(0, U32_MAX),
  /** base64url X25519 public key. */
  enc_key: string(),
  issued_at: time(),
  issuer: pattern(CLIENT_ID, "a client id"),
});
export type StreamKeyPayload = Infer<typeof StreamKeyPayload>;

/** Whether a grant allows `op` on `stream`, by name or through `*`. */
export function grantAllows(grant: GrantPayload, stream: string, op: StreamOp): boolean {
  return [ALL_STREAMS, stream].some((key) => grant.streams[key]?.includes(op) ?? false);
}

export function isRootGrant(grant: GrantPayload): boolean {
  return grant.issuer === grant.client;
}

/** Only a device grant with `issue: true` may issue grants, revocations and stream key records. */
export function canIssue(grant: GrantPayload): boolean {
  return grant.issue && grant.kind === "device";
}

/**
 * Whether this is a device grant with every right: both operations on every
 * stream and every rule capability without a cap. Only such a grant may
 * carry `issue`, so a grant can never be wider than the grant of the device
 * that issued it.
 */
export function hasEveryRight(grant: GrantPayload): boolean {
  const all = grant.streams[ALL_STREAMS] ?? [];
  const rules = grant.rules;
  return (
    grant.kind === "device" &&
    all.includes("append") &&
    all.includes("read") &&
    rules !== undefined &&
    rules.add_allow &&
    rules.retire &&
    rules.add_block !== undefined &&
    rules.add_block.max_retire_ms === null
  );
}

interface Common {
  v: number;
  account: string;
  issuer: string;
}

/** One kind of signed value: its domain separator, its shape, and the checks that need no other key. */
export interface SignedKind<T extends Common, In = T> {
  /** The domain separator of the issuer's signature over this payload. */
  context(payload: T): string;
  readonly schema: Schema<T, In>;
  /** Whether this SDK reads `version`. */
  readsVersion(version: number): boolean;
  /** Checks on the payload as JSON, before it is read into the schema. */
  checkJson?(raw: unknown): void;
  /** Checks that need no other key, given the person signature if the value has one. */
  check(payload: T, payloadB64: string, personSig: string | undefined): void;
}

function noPersonSig(what: string, personSig: string | undefined): void {
  if (personSig !== undefined) throw malformed(what, "expected payload.signature");
}

export const GRANT: SignedKind<GrantPayload, GrantPayloadInput> = {
  context: (payload) => (payload.v === 1 ? GRANT_V1_CONTEXT : GRANT_CONTEXT),
  schema: GrantPayload,
  readsVersion: (version) => version === 1 || version === GRANT_VERSION,
  /** A version 2 grant has no `name`: names are in the encrypted directory. */
  checkJson(raw) {
    if (typeof raw === "object" && raw !== null && (raw as Record<string, unknown>).v === GRANT_VERSION && "name" in raw) {
      throw malformed("grant", "a version 2 grant has no name");
    }
  },
  /**
   * The client id must be derived from `sign_key`, `enc_key` must be 32
   * bytes, and only a device grant with every right may carry `issue`. For
   * version 2, `person` must be derived from `person_key` if there is one,
   * and a person signature needs a `person_key` and must verify under it.
   * Version 1 has neither.
   */
  check(payload, payloadB64, personSig) {
    checkClient(parseSignKey(payload.sign_key), payload.client);
    parseEncKey(payload.enc_key);
    if (payload.issue && !hasEveryRight(payload)) {
      throw malformed("grant", "only a device grant with every right may have issue");
    }
    for (const stream of Object.keys(payload.streams)) {
      if (stream !== ALL_STREAMS && !STREAM_ID.test(stream)) {
        throw malformed("grant", `"${stream}" is not a stream id or *`);
      }
    }
    if (payload.v === 1) {
      if (payload.person_key !== undefined || personSig !== undefined) {
        throw malformed("grant", "a version 1 grant has no person key");
      }
      return;
    }
    if (payload.person_key === undefined) {
      if (personSig !== undefined) throw malformed("grant", "a person signature needs a person_key");
      return;
    }
    const key = parseSignKey(payload.person_key);
    if (personIdFor(key) !== payload.person) throw malformed("grant", "person is not derived from person_key");
    if (personSig !== undefined && !verifySignatureB64(key, utf8(signedInput(PERSON_CONTEXT, payloadB64)), personSig)) {
      throw malformed("grant", "the person signature does not verify");
    }
  },
};

export const REVOCATION: SignedKind<RevocationPayload> = {
  context: () => REVOKE_CONTEXT,
  schema: RevocationPayload,
  readsVersion: (version) => version === PAYLOAD_VERSION,
  check(_payload, _payloadB64, personSig) {
    noPersonSig("revocation", personSig);
  },
};

export const STREAM_KEY: SignedKind<StreamKeyPayload> = {
  context: () => STREAMKEY_CONTEXT,
  schema: StreamKeyPayload,
  readsVersion: (version) => version === PAYLOAD_VERSION,
  check(payload, _payloadB64, personSig) {
    noPersonSig("record", personSig);
    parseEncKey(payload.enc_key);
  },
};

/** The string signed for a `payload_b64.sig_b64` value. */
export function signedInput(context: string, payloadB64: string): string {
  return `${context}\n${payloadB64}`;
}

/**
 * Signs `payload` as `payload_b64.sig_b64`. The payload is serialized with
 * its fields in the Rust core's order and its defaults filled in, so both
 * implementations produce the same bytes for the same payload.
 */
export function signPayload<T extends Common, In>(issuer: Identity, kind: SignedKind<T, In>, payload: In): string {
  const checked = kind.schema.parse(payload);
  if (checked.issuer !== issuer.client) {
    throw new KilljoyError("invalid_argument", "a payload must name its signer as issuer");
  }
  const payloadB64 = b64(utf8(JSON.stringify(checked)));
  kind.check(checked, payloadB64, undefined);
  return `${payloadB64}.${issuer.signB64(signedInput(kind.context(checked), payloadB64))}`;
}

/**
 * Signs a grant as its issuer and, when `person` is given, as its person:
 * `payload_b64.sig_b64.person_sig_b64`. `person` is a person key, an
 * `Identity` used for nothing but this one signature.
 */
export function signGrant(issuer: Identity, payload: GrantPayloadInput, person?: Identity): string {
  const grant = signPayload(issuer, GRANT, payload);
  if (person === undefined) return grant;
  const payloadB64 = grant.slice(0, grant.indexOf("."));
  const signed = `${grant}.${person.signB64(signedInput(PERSON_CONTEXT, payloadB64))}`;
  // Checks that the payload's person and key are the signer's.
  parseSigned(GRANT, signed, GrantPayload.parse(payload).account);
  return signed;
}

/** A parsed signed value whose issuer signature has not been checked yet. A grant's person signature, if any, has been. */
export interface Signed<T> {
  readonly payload: T;
  readonly payloadB64: string;
  readonly sigB64: string;
  /** Whether it carries a person signature, which parsing verified. */
  readonly personSigned: boolean;
  /** The value as it goes over the wire. */
  readonly wire: string;
}

/**
 * Parses `payload_b64.sig_b64` and checks the payload's shape, version and
 * account, and anything else that needs no other key. The signature is
 * checked by `verifySigned`.
 */
export function parseSigned<T extends Common, In>(kind: SignedKind<T, In>, value: string, account: string): Signed<T> {
  const parts = typeof value === "string" ? value.split(".") : [];
  const [payloadB64, sigB64, personSig] = parts;
  if (parts.length < 2 || parts.length > 3 || !payloadB64 || !sigB64 || personSig === "") {
    throw malformed("signed value", "expected payload.signature");
  }
  let raw: unknown;
  try {
    raw = JSON.parse(fromUtf8(fromB64(payloadB64)));
  } catch (error) {
    throw malformed("signed payload", error instanceof Error ? error.message : "not JSON");
  }
  kind.checkJson?.(raw);
  const payload = kind.schema.parse(raw, "signed payload");
  if (!kind.readsVersion(payload.v)) {
    throw new KilljoyError("unsupported_version", `unsupported version ${payload.v}`);
  }
  if (payload.account !== account) {
    throw new KilljoyError("wrong_account", `belongs to account ${payload.account}, expected ${account}`);
  }
  kind.check(payload, payloadB64, personSig);
  return { payload, payloadB64, sigB64, personSigned: personSig !== undefined, wire: value };
}

/**
 * Checks the signature under the issuer's key, and that the payload's
 * `issuer` is that key's client id. Throws `client_mismatch` or
 * `bad_signature`.
 */
export function verifySigned<T extends Common, In>(
  kind: SignedKind<T, In>,
  signed: Signed<T>,
  issuerKey: Uint8Array,
): void {
  checkClient(issuerKey, signed.payload.issuer);
  if (!verifySignatureB64(issuerKey, utf8(signedInput(kind.context(signed.payload), signed.payloadB64)), signed.sigB64)) {
    throw new KilljoyError("bad_signature", "signature does not verify");
  }
}
