// Every error the SDK throws is a KilljoyError with a stable `code`, so callers
// can branch on what went wrong without parsing messages.

export type KilljoyErrorCode =
  /** A value from outside doesn't have the form the protocol gives it. */
  | "malformed"
  /** A signed payload has a version this SDK doesn't know. */
  | "unsupported_version"
  | "bad_signature"
  /** A client id is not the one derived from the signing key next to it. */
  | "client_mismatch"
  /** A signed value belongs to another account. */
  | "wrong_account"
  /** A grant or revocation names an issuer that has no registered grant. */
  | "unknown_issuer"
  /** Some other client holds no valid grant for what it did. */
  | "not_authorized"
  | "encrypt"
  | "decrypt"
  /** This client's own grant does not allow what was asked. See NotAllowedError. */
  | "not_allowed"
  /** No verified key is known for the stream, so nothing can be encrypted to it. */
  | "no_stream_key"
  /** The client has not joined an account yet. */
  | "not_joined"
  /** The relay no longer accepts this client: its grant was revoked or expired. */
  | "revoked"
  /** The pairing mailbox expired before a device answered. */
  | "pairing_expired"
  /**
   * The relay's grant listing contradicts the cut-off for version 1 grants
   * that the admitting device handed over in the pairing answer, so the
   * client didn't join. One of the two isn't telling the truth.
   */
  | "cut_off_disputed"
  /** The caller passed something the SDK can't use. */
  | "invalid_argument"
  /** The relay answered with an error. See RelayError. */
  | "relay"
  /** The network failed. Safe to retry. */
  | "transport"
  /** The relay answered with something that isn't the protocol. */
  | "invalid_response"
  | "aborted";

export class KilljoyError extends Error {
  readonly code: KilljoyErrorCode;

  constructor(code: KilljoyErrorCode, message: string, options?: { cause?: unknown }) {
    super(message, options);
    this.name = "KilljoyError";
    this.code = code;
  }
}

/** The error codes of the relay API, as `docs/protocol.md` lists them. */
export type RelayErrorCode =
  | "bad_request"
  | "unauthenticated"
  | "forbidden"
  | "not_found"
  | "conflict"
  | "too_large"
  | "rate_limited"
  | "quota_exceeded";

export const RELAY_ERROR_STATUS: Readonly<Record<RelayErrorCode, number>> = {
  bad_request: 400,
  unauthenticated: 401,
  forbidden: 403,
  not_found: 404,
  conflict: 409,
  too_large: 413,
  rate_limited: 429,
  quota_exceeded: 507,
};

export function isRelayErrorCode(value: unknown): value is RelayErrorCode {
  return typeof value === "string" && Object.hasOwn(RELAY_ERROR_STATUS, value);
}

/** An error response from the relay: `{ "error": { "code", "message" } }`. */
/**
 * Which stored-bytes limit a `quota_exceeded` answer is about: this client's
 * own, the share the account's apps and agents hold together, or the share
 * its devices hold. A relay from before shares doesn't say.
 */
export type QuotaScope = "client" | "limited" | "devices";

const QUOTA_MESSAGES: Record<QuotaScope, string> = {
  client: "this client has used all the storage the relay gives it",
  limited:
    "the account's apps and agents have used their share of its storage on the relay; " +
    "revoking apps and agents that are no longer used, on a device, frees it. Devices are not affected",
  devices: "the account's devices have used their share of its storage on the relay",
};

export class RelayError extends KilljoyError {
  /** `null` when the response wasn't in the protocol's error shape. */
  readonly relayCode: RelayErrorCode | null;
  readonly status: number;
  /** Parsed `Retry-After` wait in milliseconds, when the relay sent one. */
  readonly retryAfterMs: number | undefined;
  /**
   * For `quota_exceeded`, which limit was reached. Storage running out is
   * never a revocation: this client keeps its grant and can read as before.
   */
  readonly quota: QuotaScope | undefined;

  constructor(
    relayCode: RelayErrorCode | null,
    status: number,
    message: string,
    retryAfterMs?: number,
    quota?: QuotaScope,
  ) {
    super(
      "relay",
      quota !== undefined && relayCode === "quota_exceeded"
        ? `relay answered quota_exceeded: ${QUOTA_MESSAGES[quota]}`
        : `relay answered ${relayCode ?? `HTTP ${status}`}: ${message}`,
    );
    this.name = "RelayError";
    this.relayCode = relayCode;
    this.status = status;
    this.retryAfterMs = retryAfterMs;
    this.quota = quota;
  }

  /** Whether trying again later could work. */
  get retryable(): boolean {
    return this.relayCode === "rate_limited" || (this.relayCode === null && this.status >= 500);
  }
}

/**
 * This client's grant does not allow an operation. `needs` says what would
 * have been required and `has` what the grant allows instead, so the message
 * can be shown to the person who admitted the client.
 */
export class NotAllowedError extends KilljoyError {
  readonly needs: string;
  readonly has: string;

  constructor(needs: string, has: string) {
    super("not_allowed", `this client's grant does not allow it: needs ${needs}; the grant allows ${has}`);
    this.name = "NotAllowedError";
    this.needs = needs;
    this.has = has;
  }
}

export function malformed(what: string, detail: string): KilljoyError {
  return new KilljoyError("malformed", `malformed ${what}: ${detail}`);
}
