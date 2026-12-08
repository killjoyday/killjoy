// An account's grants and revocations, and which grant a client holds at a
// given time. See "Grants" in docs/protocol.md, which states the rules in
// full; this is the same algorithm as `GrantSet` in the Rust core and is
// checked against the same worked example (testdata/vectors/grants.json).

import { KilljoyError } from "./errors.ts";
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
  /** Whether it carries a person signature, which parsing verified. */
  personSigned: boolean;
}

/** The person rule: whether `issuer`'s grant may issue `grant`, as far as whose client it is goes. */
function mayIssueFor(issuer: Grant, grant: Grant): boolean {
  const [i, g] = [issuer.payload, grant.payload];
  // Version 1: a root could issue for anyone.
  if (g.v === 1) return isRootGrant(i) || i.person === g.person;
  const samePerson = i.person === g.person && i.person_key === g.person_key;
  return samePerson || (isRootGrant(i) && grant.personSigned);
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
 * - A root grant is valid if its key is one of the roots. A root holds its
 *   root grant and no other.
 * - Any other grant is valid if its issuer held a valid device grant with
 *   `issue: true` when the grant was registered, so grants a device issued
 *   stay valid after that device is revoked or expires.
 * - The person rule: a grant is valid only if its issuer's grant names the
 *   same person and person key, or it carries the person's signature and is a
 *   root grant or issued by one. A root grant always needs the person's
 *   signature. Version 1 grants follow the version 1 rule instead (the
 *   issuer's person, unless the issuer is a root), and only if registered
 *   before the account's first version 2 grant.
 * - A grant is not valid at or after its `expires_at`, nor once its client
 *   has been revoked.
 * - A revocation takes effect when the relay registered it and never
 *   earlier, whatever its `revoked_at` says: what a client sent while its
 *   grant was valid stays valid. It counts if its issuer held a valid issuing
 *   device grant when it was registered, judged with only the revocations
 *   registered before it. Only a root may revoke a root.
 * - A chain is at most MAX_CHAIN grants long.
 * - A client's first grant fixes its kind and person: a grant that gives it
 *   another is taken in, but is never valid (`recasts`).
 */
export class GrantSet {
  readonly account: string;
  readonly #roots: Uint8Array[];
  readonly #grants: Grant[] = [];
  readonly #revocations: Revocation[] = [];
  /**
   * When the account's first version 2 grant was registered. Version 1 grants
   * registered from then on are not valid. Once known it never moves: see
   * `addGrant`.
   */
  #firstV2: number | undefined;
  /** Listings that contradicted the registration order this set already held. */
  #disputes: string[] = [];

  /** `roots` are the account's root signing keys, as base64url or bytes. */
  constructor(account: string, roots: ReadonlyArray<string | Uint8Array>) {
    this.account = account;
    this.#roots = roots.map((root) => (typeof root === "string" ? parseSignKey(root) : root));
  }

  /**
   * Starts from a cut-off learned before (`firstV2`), so that a relay listing
   * the grants again can move it neither earlier nor later. Call it before
   * adding any grant.
   */
  pinFirstV2(firstV2: number): void {
    this.#firstV2 = firstV2;
  }

  /** The cut-off for version 1 grants, once known. */
  firstV2(): number | undefined {
    return this.#firstV2;
  }

  /**
   * When the earliest version 2 grant this set took in was registered, as the
   * relay listed it. A client joining with the cut-off handed over in the
   * pairing answer checks that the listing puts the account's first version 2
   * grant exactly there (docs/protocol.md, "Pairing mailbox").
   */
  earliestVersion2(): number | undefined {
    let earliest: number | undefined;
    for (const grant of this.#grants) {
      if (grant.payload.v !== 1 && (earliest === undefined || grant.registeredAt < earliest)) earliest = grant.registeredAt;
    }
    return earliest;
  }

  /** What listings contradicted the order this set held since the last call; none was followed. */
  takeDisputes(): string[] {
    const disputes = this.#disputes;
    this.#disputes = [];
    return disputes;
  }

  /**
   * Adds a grant as the relay lists it. Add grants in registration order: a
   * grant's issuer must already have one, because the signature is checked
   * here against the issuer's key.
   *
   * The account's first version 2 grant sets the cut-off for version 1 grants
   * once, and later listings don't move it: what this set has once accepted
   * stays accepted. A first version 2 grant listed before a version 1 grant
   * already held as valid sets it just after that grant instead, so a relay
   * can't make version 1 grants invalid by backdating it; one listed when the
   * cut-off is known leaves it where it is (docs/protocol.md, "Grant version
   * 1"). Both are recorded as disputes.
   */
  addGrant(value: string, registeredAt: number): GrantPayload {
    const signed = parseSigned(GRANT, value, this.account);
    // `parseSigned` checked that the key is valid and matches the client id.
    const key = parseSignKey(signed.payload.sign_key);
    const issuerKey = isRootGrant(signed.payload) ? key : this.signKey(signed.payload.issuer);
    if (!issuerKey) {
      throw new KilljoyError("unknown_issuer", `issuer ${signed.payload.issuer} has no registered grant`);
    }
    verifySigned(GRANT, signed, issuerKey);
    const client = signed.payload.client;
    if (signed.payload.v !== 1) {
      if (this.#firstV2 === undefined) {
        const floor = this.#newestValidV1();
        const cutOff = floor === undefined ? registeredAt : Math.max(floor + 1, registeredAt);
        if (cutOff !== registeredAt) {
          this.#disputes.push(
            `the relay listed ${client}'s version 2 grant as registered at ${registeredAt}, before version 1 grants already held; cut-off kept at ${cutOff}`,
          );
        }
        this.#firstV2 = cutOff;
      } else if (registeredAt < this.#firstV2) {
        this.#disputes.push(
          `the relay listed ${client}'s version 2 grant as registered at ${registeredAt}, before the cut-off ${this.#firstV2}; not followed`,
        );
      }
    } else if (this.#firstV2 !== undefined && registeredAt >= this.#firstV2) {
      this.#disputes.push(
        `the relay listed ${client}'s version 1 grant as registered at ${registeredAt}, after the first version 2 grant (${this.#firstV2}); it doesn't count`,
      );
    }
    this.#grants.push({ payload: signed.payload, key, registeredAt, personSigned: signed.personSigned });
    return signed.payload;
  }

  /** When the newest version 1 grant this set holds as valid was registered. */
  #newestValidV1(): number | undefined {
    let newest: number | undefined;
    for (const grant of this.#grants) {
      if (grant.payload.v !== 1) continue;
      if (this.#validAt(grant.payload.client, grant.registeredAt, undefined, 1)?.registeredAt !== grant.registeredAt) continue;
      newest = newest === undefined ? grant.registeredAt : Math.max(newest, grant.registeredAt);
    }
    return newest;
  }

  /** Adds a revocation as the relay lists it. Its issuer must already have a grant. */
  addRevocation(value: string, registeredAt: number): RevocationPayload {
    const signed = parseSigned(REVOCATION, value, this.account);
    const issuerKey = this.signKey(signed.payload.issuer);
    if (!issuerKey) {
      throw new KilljoyError("unknown_issuer", `issuer ${signed.payload.issuer} has no registered grant`);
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

  /**
   * The newest registered grant of a client, whether or not it is valid,
   * leaving out any that recasts it. For display.
   */
  newestGrant(client: string): GrantPayload | undefined {
    return this.#grants.findLast((grant) => grant.payload.client === client && !this.recasts(grant.payload))?.payload;
  }

  /**
   * Whether `grant` gives its client another kind or person than the client's
   * first grant: the earliest registered of its grants this set holds, the
   * first added among equals, whether or not that one is valid. Such a grant
   * is never valid (docs/protocol.md, "Grants"; docs/security.md, third
   * review, question B). The relay refuses to register one; a relay that
   * lists one anyway changes nothing.
   */
  recasts(grant: GrantPayload): boolean {
    let first: Grant | undefined;
    for (const candidate of this.#grants) {
      if (candidate.payload.client !== grant.client) continue;
      if (first === undefined || candidate.registeredAt < first.registeredAt) first = candidate;
    }
    return first !== undefined && (first.payload.kind !== grant.kind || first.payload.person !== grant.person);
  }

  /**
   * The latest `registered_at` among the grants and revocations added. The
   * relay's clock has passed it, so a client judges "now" no earlier than this.
   */
  latestRegistration(): number {
    return Math.max(
      0,
      ...this.#grants.map((g) => g.registeredAt),
      ...this.#revocations.map((r) => r.registeredAt),
    );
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
      throw new KilljoyError("not_authorized", `${envelope.sender} holds no valid grant that allows this`);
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
      throw new KilljoyError("not_authorized", `${signed.payload.issuer} holds no valid grant that allows this`);
    }
    verifySigned(STREAM_KEY, signed, grant.key);
    return signed.payload;
  }

  /**
   * Parses and checks a stream key record for reading what was sealed to it:
   * its issuer held a device grant that may issue when one of its grants was
   * registered, and the signature verifies. Unlike `verifyStreamKey`, which
   * says whether to encrypt to the key now, this holds after the issuer is
   * revoked or expires: what was sealed to the key while it was valid stays
   * readable (`docs/protocol.md`, "Stream keys").
   */
  verifyStreamKeyToRead(record: string): StreamKeyPayload {
    const signed = parseSigned(STREAM_KEY, record, this.account);
    const issuer = signed.payload.issuer;
    const grant = this.#grants
      .filter((g) => g.payload.client === issuer)
      .map((g) => this.#validAt(issuer, g.registeredAt, undefined, 1))
      .find((g) => g !== undefined && canIssue(g.payload));
    if (!grant) throw new KilljoyError("not_authorized", `${issuer} never held a grant that may announce stream keys`);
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
      if (this.recasts(payload)) continue;
      // No version 1 grant counts from the account's first version 2 grant
      // on: it could name any person.
      if (payload.v === 1 && this.#firstV2 !== undefined && registeredAt >= this.#firstV2) continue;
      let chainValid: boolean;
      if (isRootGrant(payload)) {
        chainValid = this.#isRootKey(grant.key) && (payload.v === 1 || grant.personSigned);
      } else if (this.#isRootKey(grant.key)) {
        // A root holds its root grant and no other. Otherwise any device
        // could register a narrower grant for the root, and as the newest
        // it would apply.
        chainValid = false;
      } else {
        const issuer = this.#validAt(payload.issuer, registeredAt, knownBefore, depth + 1);
        chainValid = issuer !== undefined && canIssue(issuer.payload) && mayIssueFor(issuer, grant);
      }
      if (!chainValid) continue;
      // Of equal registration times the later one in the list wins, as the
      // relay lists grants in registration order.
      if (!best || registeredAt >= best.registeredAt) best = grant;
    }
    return best;
  }

  #isRootKey(key: Uint8Array): boolean {
    return this.#roots.some((root) => equalBytes(root, key));
  }

  #isRootClient(client: string): boolean {
    const key = this.signKey(client);
    return key !== undefined && this.#isRootKey(key);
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
      const issuer = this.#validAt(payload.issuer, registeredAt, registeredAt, 1);
      if (!issuer || !canIssue(issuer.payload)) continue;
      // Only a root may revoke a root, so a stolen device can't take the
      // account from its owner.
      if (this.#isRootClient(client) && !this.#isRootKey(issuer.key)) continue;
      // `revoked_at` is the issuer's claim and decides nothing. If it could
      // move the cut-off back, revoking the device that made a block would
      // unmake the block.
      if (earliest === undefined || registeredAt < earliest) earliest = registeredAt;
    }
    return earliest;
  }

  /** The root signing keys, base64url. */
  roots(): string[] {
    return this.#roots.map((root) => b64(root));
  }
}
