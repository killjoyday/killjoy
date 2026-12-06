// Signed values carried as `payload_b64 + "." + sig_b64`: grants, revocations
// and stream key records. See "Grants" and "Stream keys" in docs/protocol.md.
//
// The signature is always over the context and `payload_b64` exactly as
// received, never over re-serialized JSON.

import { b64, fromB64, fromUtf8, utf8 } from "./encoding.ts";
import { MastError, malformed } from "./errors.ts";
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

export const GRANT_CONTEXT = "mast/grant/v1";
export const REVOKE_CONTEXT = "mast/revoke/v1";
export const STREAMKEY_CONTEXT = "mast/streamkey/v1";

/** The protocol version of every signed payload. */
export const PAYLOAD_VERSION = 1;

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

/** What one client may do. Field order is the order the Rust core serializes. */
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
  name: withDefault(string(), () => ""),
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
  readonly context: string;
  readonly schema: Schema<T, In>;
  check(payload: T): void;
}

export const GRANT: SignedKind<GrantPayload, GrantPayloadInput> = {
  context: GRANT_CONTEXT,
  schema: GrantPayload,
  /**
   * The client id must be derived from `sign_key`, `enc_key` must be 32
   * bytes, and only a device grant with every right may carry `issue`.
   */
  check(payload) {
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
  },
};

export const REVOCATION: SignedKind<RevocationPayload> = {
  context: REVOKE_CONTEXT,
  schema: RevocationPayload,
  check() {},
};

export const STREAM_KEY: SignedKind<StreamKeyPayload> = {
  context: STREAMKEY_CONTEXT,
  schema: StreamKeyPayload,
  check(payload) {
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
    throw new MastError("invalid_argument", "a payload must name its signer as issuer");
  }
  kind.check(checked);
  const payloadB64 = b64(utf8(JSON.stringify(checked)));
  return `${payloadB64}.${issuer.signB64(signedInput(kind.context, payloadB64))}`;
}

/** A parsed signed value whose signature has not been checked yet. */
export interface Signed<T> {
  readonly payload: T;
  readonly payloadB64: string;
  readonly sigB64: string;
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
  const [payloadB64, sigB64] = parts;
  if (parts.length !== 2 || !payloadB64 || !sigB64) {
    throw malformed("signed value", "expected payload.signature");
  }
  let raw: unknown;
  try {
    raw = JSON.parse(fromUtf8(fromB64(payloadB64)));
  } catch (error) {
    throw malformed("signed payload", error instanceof Error ? error.message : "not JSON");
  }
  const payload = kind.schema.parse(raw, "signed payload");
  if (payload.v !== PAYLOAD_VERSION) {
    throw new MastError("unsupported_version", `unsupported version ${payload.v}`);
  }
  if (payload.account !== account) {
    throw new MastError("wrong_account", `belongs to account ${payload.account}, expected ${account}`);
  }
  kind.check(payload);
  return { payload, payloadB64, sigB64, wire: value };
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
  if (!verifySignatureB64(issuerKey, utf8(signedInput(kind.context, signed.payloadB64)), signed.sigB64)) {
    throw new MastError("bad_signature", "signature does not verify");
  }
}
