// An account's grants and revocations, and which grant a client holds at a
// given time. See "Grants" in docs/protocol.md, which states the rules in
// full; this is the same algorithm as `GrantSet` in the Rust core and is
// checked against the same worked example (testdata/vectors/grants.json).

import { MastError } from "./errors.ts";
import { type Envelope, verifyEvent } from "./event.ts";
import { parseSignKey } from "./keys.ts";
import {
  GRANT,
  type GrantPayload,
  REVOCATION,
  type RevocationPayload,
  STREAM_KEY,
  type StreamKeyPayload,
  canIssue,
  grantAllows,
  isRootGrant,
  parseSigned,
  verifySigned,
} from "./signed.ts";
import { b64, equalBytes } from "./encoding.ts";

/** The longest valid chain, counting the client's own grant and the root grant. */
export const MAX_CHAIN = 4;

interface Grant {
  payload: GrantPayload;
  key: Uint8Array;
  registeredAt: number;
}

interface Revocation {
  payload: RevocationPayload;
  registeredAt: number;
}

/**
 * Everything needed to decide whether a client may act: the account's root
 * keys, its registered grants and its revocations, each with the relay's
 * `registered_at` time.
 *
 * - A client's grant at time T is the most recently registered of its grants
 *   that is valid at T. A grant registered after T is not valid at T.
 * - A root grant is valid if its key is one of the roots.
 * - Any other grant is valid if its issuer held a valid device grant with
 *   `issue: true` when the grant was registered, so grants a device issued
 *   stay valid after that device is revoked or expires.
 * - A grant is not valid at or after its `expires_at`, nor once its client
 *   has been revoked.
 * - A revocation takes effect at its `revoked_at` or its `registered_at`,
 *   whichever is earlier. It counts if its issuer held a valid issuing device
 *   grant when it was registered, judged with only the revocations registered
 *   before it.
 * - A chain is at most MAX_CHAIN grants long.
 */
export class GrantSet {
  readonly account: string;
  readonly #roots: Uint8Array[];
  readonly #grants: Grant[] = [];
  readonly #revocations: Revocation[] = [];

  /** `roots` are the account's root signing keys, as base64url or bytes. */
  constructor(account: string, roots: ReadonlyArray<string | Uint8Array>) {
    this.account = account;
    this.#roots = roots.map((root) => (typeof root === "string" ? parseSignKey(root) : root));
  }

  /**
   * Adds a grant as the relay lists it. Add grants in registration order: a
   * grant's issuer must already have one, because the signature is checked
   * here against the issuer's key.
   */
  addGrant(value: string, registeredAt: number): GrantPayload {
    const signed = parseSigned(GRANT, value, this.account);
    // `parseSigned` checked that the key is valid and matches the client id.
    const key = parseSignKey(signed.payload.sign_key);
    const issuerKey = isRootGrant(signed.payload) ? key : this.signKey(signed.payload.issuer);
    if (!issuerKey) {
      throw new MastError("unknown_issuer", `issuer ${signed.payload.issuer} has no registered grant`);
    }
    verifySigned(GRANT, signed, issuerKey);
    this.#grants.push({ payload: signed.payload, key, registeredAt });
    return signed.payload;
  }

  /** Adds a revocation as the relay lists it. Its issuer must already have a grant. */
  addRevocation(value: string, registeredAt: number): RevocationPayload {
    const signed = parseSigned(REVOCATION, value, this.account);
    const issuerKey = this.signKey(signed.payload.issuer);
    if (!issuerKey) {
      throw new MastError("unknown_issuer", `issuer ${signed.payload.issuer} has no registered grant`);
    }
    verifySigned(REVOCATION, signed, issuerKey);
    this.#revocations.push({ payload: signed.payload, registeredAt });
    return signed.payload;
  }

  /**
   * The signing key of a client that has any registered grant, valid or not.
   * Every grant of one client has the same key, because the client id is
   * derived from it.
   */
  signKey(client: string): Uint8Array | undefined {
    return this.#grants.find((grant) => grant.payload.client === client)?.key;
  }

  /** Every client with a registered grant, valid or not. */
  clients(): string[] {
    return [...new Set(this.#grants.map((grant) => grant.payload.client))];
  }

  /** The newest registered grant of a client, whether or not it is valid. For display. */
  newestGrant(client: string): GrantPayload | undefined {
    return this.#grants.findLast((grant) => grant.payload.client === client)?.payload;
  }

  /** The latest `registered_at` among the grants and revocations added. */
  latestRegistration(): number {
    return Math.max(0, ...this.#grants.map((g) => g.registeredAt), ...this.#revocations.map((r) => r.registeredAt));
  }

  /** The grant `client` holds at time `at`, or `undefined` if it holds none. */
  grantAt(client: string, at: number): GrantPayload | undefined {
    return this.#validAt(client, at, undefined, 1)?.payload;
  }

  /**
   * Checks an envelope as a device does before trusting it: the sender holds
   * a grant at `at` (normally the event's `received` time) that allows
   * appending to the stream, and the signature verifies. Returns that grant.
   */
  verifyEvent(envelope: Envelope, at: number): GrantPayload {
    const grant = this.#validAt(envelope.sender, at, undefined, 1);
    if (!grant || !grantAllows(grant.payload, envelope.stream, "append")) {
      throw new MastError("not_authorized", `${envelope.sender} holds no valid grant that allows this`);
    }
    verifyEvent(envelope, grant.key);
    return grant.payload;
  }

  /**
   * Parses and checks a stream key record: its issuer holds a device grant at
   * `at` that may issue, and the signature verifies.
   */
  verifyStreamKey(record: string, at: number): StreamKeyPayload {
    const signed = parseSigned(STREAM_KEY, record, this.account);
    const grant = this.#validAt(signed.payload.issuer, at, undefined, 1);
    if (!grant || !canIssue(grant.payload)) {
      throw new MastError("not_authorized", `${signed.payload.issuer} holds no valid grant that allows this`);
    }
    verifySigned(STREAM_KEY, signed, grant.key);
    return signed.payload;
  }

  /**
   * The newest grant of `client` valid at `at`. `knownBefore` limits the
   * revocations considered to those registered strictly before it, which is
   * how a revocation's own issuer is judged. `depth` is the position of this
   * grant in the chain, starting at 1.
   */
  #validAt(client: string, at: number, knownBefore: number | undefined, depth: number): Grant | undefined {
    if (depth > MAX_CHAIN) return undefined;
    const revoked = this.#revokedFrom(client, knownBefore);
    if (revoked !== undefined && revoked <= at) return undefined;
    let best: Grant | undefined;
    for (const grant of this.#grants) {
      const { payload, registeredAt } = grant;
      if (payload.client !== client || registeredAt > at) continue;
      if (payload.expires_at !== null && at >= payload.expires_at) continue;
      const chainValid = isRootGrant(payload)
        ? this.#roots.some((root) => equalBytes(root, grant.key))
        : this.#issuerCouldIssue(payload.issuer, registeredAt, knownBefore, depth + 1);
      if (!chainValid) continue;
      // Of equal registration times the later one in the list wins, as the
      // relay lists grants in registration order.
      if (!best || registeredAt >= best.registeredAt) best = grant;
    }
    return best;
  }

  #issuerCouldIssue(issuer: string, at: number, knownBefore: number | undefined, depth: number): boolean {
    const grant = this.#validAt(issuer, at, knownBefore, depth);
    return grant !== undefined && canIssue(grant.payload);
  }

  /**
   * When `client` was revoked, if a valid revocation registered before
   * `knownBefore` (or at any time, if absent) says so.
   */
  #revokedFrom(client: string, knownBefore: number | undefined): number | undefined {
    let earliest: number | undefined;
    for (const { payload, registeredAt } of this.#revocations) {
      if (payload.client !== client) continue;
      if (knownBefore !== undefined && registeredAt >= knownBefore) continue;
      // Judging the issuer only by earlier revocations ends the recursion,
      // and stops two devices from revoking each other into a loop.
      if (!this.#issuerCouldIssue(payload.issuer, registeredAt, registeredAt, 1)) continue;
      const from = Math.min(payload.revoked_at, registeredAt);
      if (earliest === undefined || from < earliest) earliest = from;
    }
    return earliest;
  }

  /** The root signing keys, base64url. */
  roots(): string[] {
    return this.#roots.map((root) => b64(root));
  }
}
