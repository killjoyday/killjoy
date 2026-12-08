// The parts of docs/protocol.md the relay checks: identifiers, signing inputs,
// signed values (grants, revocations, stream key records) and envelopes.
// The relay never sees an event body in the clear and doesn't try to.

import { b64decode, b64encode, base32encode, decodeUtf8, sha256, utf8 } from "./encoding";
import { HttpError } from "./http";

export const ACCOUNT_ID = /^a_[a-z2-7]{26}$/;
export const CLIENT_ID = /^c_[a-z2-7]{26}$/;
export const PERSON_ID = /^p_[a-z2-7]{26}$/;
export const STREAM_ID = /^s_[a-z2-7]{26}$/;
export const EVENT_ID = /^[0-9A-HJKMNP-TV-Z]{26}$/;
export const PAIRING_ID = /^[a-z2-7]{16}$/;
export const SIGNUP_TICKET_SUB = /^u_[a-z2-7]{26}$/;
export const SIGNUP_TICKET_JTI = /^[A-Za-z0-9_-]{1,64}$/;

export const MAX_ENVELOPE_BYTES = 64 * 1024;
export const MAX_EVENTS_PER_APPEND = 256;
export const MAX_READ_LIMIT = 1000;
/** How far a request's Killjoy-Time may be from the relay's clock. */
export const MAX_CLOCK_SKEW_MS = 5 * 60 * 1000;
/** Longest grant chain, counting the root and the leaf. */
export const MAX_CHAIN = 4;

export type StreamOp = "append" | "read";
export type ClientKind = "device" | "app" | "agent";

/**
 * A grant as the relay reads and stores it. It holds no `name`: version 2
 * grants have none, and the relay drops it from version 1 grants.
 * `person_signed` is the relay's own note that the grant carried a person
 * signature, which `parseGrant` verified; it is not part of the payload.
 * Payloads stored before version 2 lack `person_key` and `person_signed`.
 */
export interface GrantPayload {
  v: 1 | 2;
  account: string;
  client: string;
  sign_key: string;
  enc_key: string;
  kind: ClientKind;
  person: string;
  person_key?: string | null;
  person_signed?: boolean;
  streams: Record<string, StreamOp[]>;
  issue: boolean;
  issued_at: number;
  expires_at: number | null;
  issuer: string;
}

export interface RevocationPayload {
  v: 1;
  account: string;
  client: string;
  revoked_at: number;
  issuer: string;
}

/**
 * A device's request to delete events in one stream below `before`: its own,
 * or, with `issuer`, those of a revoked app or agent in that client's own
 * `ext` stream (docs/protocol.md, "Pruning" and "Clearing a revoked client's
 * stream").
 */
export interface PrunePayload {
  v: 1;
  account: string;
  /** The client whose events go. It signs the record unless `issuer` is given. */
  client: string;
  stream: string;
  before: number;
  issued_at: number;
  /** The device that signs a record clearing another client's `ext` stream. */
  issuer?: string;
}

export interface StreamKeyPayload {
  v: 1;
  account: string;
  stream: string;
  epoch: number;
  enc_key: string;
  issued_at: number;
  issuer: string;
}

export interface SignupTicketPayload {
  v: 1;
  sub: string;
  relay: string;
  exp: number;
  jti: string;
}

export interface Envelope {
  id: string;
  stream: string;
  sender: string;
  epoch: number;
  slot?: string;
  body: string;
  sig: string;
}

export function grantAllows(grant: GrantPayload, stream: string, op: StreamOp): boolean {
  return ["*", stream].some((key) => grant.streams[key]?.includes(op) ?? false);
}

/** `c_` + base32(SHA-256(signing public key)[0..16]). */
export async function clientIdFor(signKey: Uint8Array): Promise<string> {
  return "c_" + base32encode((await sha256(signKey)).slice(0, 16));
}

/**
 * The `ext` stream of an app or agent: `s_` + base32(SHA-256("killjoy/ext/v1\n"
 * + account + "\n" + client)[0..16]). Derived from the client, so the relay
 * can tell the one stream a clearing record may name, without learning the
 * class of any other stream.
 */
export async function extStreamFor(account: string, client: string): Promise<string> {
  return "s_" + base32encode((await sha256(utf8.encode(`killjoy/ext/v1\n${account}\n${client}`))).slice(0, 16));
}

/** `p_` + base32(SHA-256(person public key)[0..16]). */
export async function personIdFor(personKey: Uint8Array): Promise<string> {
  return "p_" + base32encode((await sha256(personKey)).slice(0, 16));
}

export async function verifyEd25519(
  publicKey: Uint8Array,
  signature: Uint8Array,
  message: string,
): Promise<boolean> {
  if (publicKey.length !== 32 || signature.length !== 64) return false;
  try {
    const key = await crypto.subtle.importKey("raw", publicKey, { name: "Ed25519" }, false, [
      "verify",
    ]);
    return await crypto.subtle.verify("Ed25519", key, signature, utf8.encode(message));
  } catch {
    return false;
  }
}

// --- Signing inputs -------------------------------------------------------

export function requestSigningInput(
  method: string,
  pathAndQuery: string,
  time: string,
  bodySha256: string,
): string {
  return `killjoy/request/v1\n${method}\n${pathAndQuery}\n${time}\n${bodySha256}`;
}

/**
 * Strips `killjoy_client`, `killjoy_time` and `killjoy_sig` from a WebSocket upgrade
 * `pathAndQuery`, leaving all other query parameters in their original order
 * and encoding (and removing `?` if none remain).
 */
export function stripAuthQuery(pathAndQuery: string): {
  pathAndQuery: string;
  client: string | null;
  time: string | null;
  sig: string | null;
} {
  const q = pathAndQuery.indexOf("?");
  if (q === -1) return { pathAndQuery, client: null, time: null, sig: null };
  const path = pathAndQuery.slice(0, q);
  const query = pathAndQuery.slice(q + 1);
  let client: string | null = null;
  let time: string | null = null;
  let sig: string | null = null;
  const kept: string[] = [];
  for (const part of query.split("&")) {
    if (part === "") continue;
    const eq = part.indexOf("=");
    const key = eq === -1 ? part : part.slice(0, eq);
    const val = eq === -1 ? "" : part.slice(eq + 1);
    if (key === "killjoy_client") client ??= val;
    else if (key === "killjoy_time") time ??= val;
    else if (key === "killjoy_sig") sig ??= val;
    else kept.push(part);
  }
  return {
    pathAndQuery: kept.length > 0 ? `${path}?${kept.join("&")}` : path,
    client,
    time,
    sig,
  };
}

export interface StoredGrant {
  payload: GrantPayload;
  registeredAt: number;
}

export interface GrantStore {
  isRoot(signKey: string): boolean;
  /** Grants for `client` registered at or before `at`, newest registration first. */
  grantsFor(client: string, at: number): StoredGrant[];
  /**
   * When `client` was revoked: the earliest `registered_at` of a revocation
   * naming it (optionally only those registered strictly before
   * `knownBefore`), or null if not revoked. A revocation's own `revoked_at`
   * is the issuer's claim and decides nothing.
   */
  revokedAt(client: string, knownBefore?: number): number | null;
  /**
   * When the account's first version 2 grant was registered, or null. A
   * version 1 grant registered at or after it is not valid.
   */
  firstV2At(): number | null;
  /**
   * The client's first grant: its earliest registered, the first registered
   * among equals, or null if it has none. It fixes the client's kind and
   * person (see `recasts`).
   */
  firstGrant(client: string): GrantPayload | null;
}

/**
 * Whether `grant` gives its client another kind or person than the client's
 * first grant. The relay refuses to register such a grant, and none counts:
 * otherwise another member's device could register an `app` grant for one of
 * this person's devices and have it counted as an app, or move a client to
 * another person (docs/protocol.md, "Grants"; docs/security.md, third review,
 * question B). A grant registered before this rule keeps its place in the
 * list but is never valid, so the first one stands.
 */
export function recasts(store: GrantStore, grant: GrantPayload): boolean {
  const first = store.firstGrant(grant.client);
  return first !== null && (first.kind !== grant.kind || first.person !== grant.person);
}

export function canIssue(grant: GrantPayload): boolean {
  return grant.issue && grant.kind === "device";
}

/** Whether one grant's expiry and issuer chain are valid at `t` (revocation is checked by the caller). */
export function grantChainValid(
  store: GrantStore,
  grant: GrantPayload,
  registeredAt: number,
  t: number,
  depth = 1,
  knownBefore?: number,
): boolean {
  if (depth > MAX_CHAIN) return false;
  if (grant.expires_at !== null && grant.expires_at <= t) return false;
  if (grant.v === 1) {
    // No version 1 grant counts from the account's first version 2 grant on:
    // it could name any person.
    const first = store.firstV2At();
    if (first !== null && registeredAt >= first) return false;
  }
  if (grant.issuer === grant.client) {
    return store.isRoot(grant.sign_key) && (grant.v === 1 || grant.person_signed === true);
  }
  const issuer = issuingGrantAt(store, grant.issuer, registeredAt, depth + 1, knownBefore);
  return issuer !== null && mayIssueFor(issuer, grant);
}

/**
 * The person rule (docs/protocol.md, "Grants"): a version 2 grant is valid
 * only if its issuer's grant names the same person and person key, or it
 * carries the person's signature and its issuer's grant is a root grant.
 * Version 1 let a root issue for anyone and any other device for its own
 * person.
 */
export function mayIssueFor(issuer: GrantPayload, grant: GrantPayload): boolean {
  const issuerIsRoot = issuer.issuer === issuer.client;
  if (grant.v === 1) return issuerIsRoot || issuer.person === grant.person;
  const samePerson = issuer.person === grant.person && (issuer.person_key ?? null) === (grant.person_key ?? null);
  return samePerson || (issuerIsRoot && grant.person_signed === true);
}

/**
 * The single grant of `client` that applies at time `t`, or null.
 * Per docs/protocol.md, if several grants are valid at `t`, the most recently
 * registered one applies.
 */
export function validGrantAt(
  store: GrantStore,
  client: string,
  t: number,
  depth = 1,
  knownBefore?: number,
): GrantPayload | null {
  if (depth > MAX_CHAIN) return null;
  const cutoff = store.revokedAt(client, knownBefore);
  if (cutoff !== null && cutoff <= t) return null;
  for (const { payload, registeredAt } of store.grantsFor(client, t)) {
    if (recasts(store, payload)) continue;
    if (grantChainValid(store, payload, registeredAt, t, depth, knownBefore)) {
      return payload;
    }
  }
  return null;
}

/** `validGrantAt` when the applying grant is a device grant with `issue: true`. */
export function issuingGrantAt(
  store: GrantStore,
  client: string,
  t: number,
  depth = 1,
  knownBefore?: number,
): GrantPayload | null {
  const grant = validGrantAt(store, client, t, depth, knownBefore);
  return grant !== null && canIssue(grant) ? grant : null;
}

export function eventSigningInput(e: Envelope, bodySha256: string): string {
  return `killjoy/event/v1\n${e.id}\n${e.stream}\n${e.sender}\n${e.epoch}\n${e.slot ?? ""}\n${bodySha256}`;
}

export type SignedContext =
  | "killjoy/grant/v1"
  | "killjoy/grant/v2"
  | "killjoy/revoke/v1"
  | "killjoy/streamkey/v1"
  | "killjoy/prune/v1"
  | "killjoy/signup/v1";

/**
 * The youngest event, by the relay's own `received` stamp, a prune may
 * delete: 90 days, as long as devices keep their own history. See "Pruning"
 * in docs/protocol.md. An operator may raise it (`PRUNE_MIN_AGE_MS`).
 */
export const PRUNE_MIN_AGE_MS = 90 * 24 * 60 * 60 * 1000;

// --- Signed values: payload_b64.sig_b64 ------------------------------------

export interface Signed<T> {
  /** The original `payload_b64.sig_b64` string. */
  value: string;
  payload: T;
  /** Verifies the signature under `signKey` (base64url Ed25519 public key). */
  verify(signKey: string): Promise<boolean>;
}

function splitSigned(value: unknown, what: string): { payloadB64: string; sig: Uint8Array; json: unknown } {
  if (typeof value !== "string") throw new HttpError("bad_request", `${what} must be a string`);
  const parts = value.split(".");
  const sig = parts.length === 2 ? b64decode(parts[1]!) : null;
  const payloadBytes = parts.length === 2 && parts[0] ? b64decode(parts[0]) : null;
  const text = payloadBytes && decodeUtf8(payloadBytes);
  if (!sig || text == null) throw new HttpError("bad_request", `${what} must be payload_b64.sig_b64`);
  let json: unknown;
  try {
    json = JSON.parse(text);
  } catch {
    throw new HttpError("bad_request", `${what} payload is not JSON`);
  }
  if (typeof json !== "object" || json === null || Array.isArray(json)) {
    throw new HttpError("bad_request", `${what} payload must be an object`);
  }
  return { payloadB64: parts[0]!, sig, json };
}

function signed<T>(value: string, context: SignedContext, payloadB64: string, sig: Uint8Array, payload: T): Signed<T> {
  return {
    value,
    payload,
    async verify(signKey: string) {
      const key = b64decode(signKey);
      return key !== null && verifyEd25519(key, sig, `${context}\n${payloadB64}`);
    },
  };
}

// Field checks. Each throws bad_request naming the field.

type Obj = Record<string, unknown>;

function bad(what: string, field: string): never {
  throw new HttpError("bad_request", `${what}: bad or missing "${field}"`);
}

function str(o: Obj, field: string, what: string, pattern?: RegExp): string {
  const v = o[field];
  if (typeof v !== "string" || (pattern && !pattern.test(v))) bad(what, field);
  return v;
}

function key32(o: Obj, field: string, what: string): string {
  const v = str(o, field, what);
  if (b64decode(v)?.length !== 32) bad(what, field);
  return v;
}

/** A non-negative integer, as used for times and epochs. */
function uint(o: Obj, field: string, what: string, max = Number.MAX_SAFE_INTEGER): number {
  const v = o[field];
  if (typeof v !== "number" || !Number.isInteger(v) || v < 0 || v > max) bad(what, field);
  return v;
}

export const MAX_EPOCH = 2 ** 32 - 1;

function version(o: Obj, what: string): 1 {
  if (o.v !== 1) bad(what, "v");
  return 1;
}

/**
 * Whether a grant's `rules` hold every rule capability without a cap. The
 * relay reads `rules` for this one check and otherwise leaves it to devices.
 */
function hasEveryRuleCap(rules: unknown): boolean {
  if (typeof rules !== "object" || rules === null) return false;
  const r = rules as Obj;
  const block = r.add_block;
  return (
    r.add_allow === true &&
    r.retire === true &&
    typeof block === "object" &&
    block !== null &&
    ((block as Obj).max_retire_ms ?? null) === null
  );
}

/**
 * Parses a grant (`payload_b64.sig_b64`, or `payload_b64.sig_b64.person_sig_b64`)
 * and checks its form: `client` derived from `sign_key`, only a device grant
 * with every right carries `issue`, and for version 2, `person` derived from
 * `person_key`, a person signature that verifies under it, and no `name`.
 * Does not check the issuer's signature or the chain.
 */
export async function parseGrant(value: unknown): Promise<Signed<GrantPayload>> {
  const what = "grant";
  let personSig: Uint8Array | null = null;
  let issuerValue = value;
  if (typeof value === "string") {
    const parts = value.split(".");
    if (parts.length === 3) {
      personSig = parts[2] ? b64decode(parts[2]) : null;
      if (!personSig) throw new HttpError("bad_request", "grant must be payload_b64.sig_b64[.person_sig_b64]");
      issuerValue = `${parts[0]}.${parts[1]}`;
    }
  }
  const { payloadB64, sig, json } = splitSigned(issuerValue, what);
  const o = json as Obj;
  const streams: Record<string, StreamOp[]> = {};
  const rawStreams = o.streams ?? {};
  if (typeof rawStreams !== "object" || rawStreams === null || Array.isArray(rawStreams)) bad(what, "streams");
  for (const [stream, ops] of Object.entries(rawStreams)) {
    if (stream !== "*" && !STREAM_ID.test(stream)) bad(what, "streams");
    if (!Array.isArray(ops) || !ops.every((op) => op === "append" || op === "read")) bad(what, "streams");
    streams[stream] = ops as StreamOp[];
  }
  const kind = o.kind;
  if (kind !== "device" && kind !== "app" && kind !== "agent") bad(what, "kind");
  if (o.issue !== undefined && typeof o.issue !== "boolean") bad(what, "issue");
  const v = o.v;
  if (v !== 1 && v !== 2) bad(what, "v");
  if (v === 1 && o.name !== undefined && typeof o.name !== "string") bad(what, "name");
  if (v === 2 && o.name !== undefined) {
    throw new HttpError("bad_request", "grant: a version 2 grant has no name");
  }
  const rawPersonKey = o.person_key ?? null;
  if (v === 1 && (rawPersonKey !== null || personSig !== null)) {
    throw new HttpError("bad_request", "grant: a version 1 grant has no person key");
  }
  const personKey = rawPersonKey === null ? null : key32(o, "person_key", what);
  const expires = o.expires_at ?? null;
  if (expires !== null) uint(o, "expires_at", what);
  const payload: GrantPayload = {
    v,
    account: str(o, "account", what, ACCOUNT_ID),
    client: str(o, "client", what, CLIENT_ID),
    sign_key: key32(o, "sign_key", what),
    enc_key: key32(o, "enc_key", what),
    kind,
    person: str(o, "person", what, PERSON_ID),
    person_key: personKey,
    person_signed: false,
    streams,
    issue: o.issue === true,
    issued_at: uint(o, "issued_at", what),
    expires_at: expires as number | null,
    issuer: str(o, "issuer", what, CLIENT_ID),
  };
  if ((await clientIdFor(b64decode(payload.sign_key)!)) !== payload.client) {
    throw new HttpError("bad_request", "grant: client is not derived from sign_key");
  }
  if (personKey !== null) {
    const keyBytes = b64decode(personKey)!;
    if ((await personIdFor(keyBytes)) !== payload.person) {
      throw new HttpError("bad_request", "grant: person is not derived from person_key");
    }
    if (personSig !== null) {
      if (!(await verifyEd25519(keyBytes, personSig, `killjoy/person/v2\n${payloadB64}`))) {
        throw new HttpError("bad_request", "grant: the person signature does not verify");
      }
      payload.person_signed = true;
    }
  } else if (personSig !== null) {
    throw new HttpError("bad_request", "grant: a person signature needs a person_key");
  }
  // A grant that may issue must hold every right itself, so no grant can be
  // wider than the grant of the device that issued it.
  const all = streams["*"] ?? [];
  if (
    payload.issue &&
    !(kind === "device" && all.includes("append") && all.includes("read") && hasEveryRuleCap(o.rules))
  ) {
    throw new HttpError("bad_request", "grant: only a device grant with every right may have issue");
  }
  const context = v === 1 ? "killjoy/grant/v1" : "killjoy/grant/v2";
  return signed(value as string, context, payloadB64, sig, payload);
}

export function parseRevocation(value: unknown): Signed<RevocationPayload> {
  const what = "revocation";
  const { payloadB64, sig, json } = splitSigned(value, what);
  const o = json as Obj;
  const payload: RevocationPayload = {
    v: version(o, what),
    account: str(o, "account", what, ACCOUNT_ID),
    client: str(o, "client", what, CLIENT_ID),
    revoked_at: uint(o, "revoked_at", what),
    issuer: str(o, "issuer", what, CLIENT_ID),
  };
  return signed(value as string, "killjoy/revoke/v1", payloadB64, sig, payload);
}

export function parsePrune(value: unknown): Signed<PrunePayload> {
  const what = "prune";
  const { payloadB64, sig, json } = splitSigned(value, what);
  const o = json as Obj;
  const payload: PrunePayload = {
    v: version(o, what),
    account: str(o, "account", what, ACCOUNT_ID),
    client: str(o, "client", what, CLIENT_ID),
    stream: str(o, "stream", what, STREAM_ID),
    before: uint(o, "before", what),
    issued_at: uint(o, "issued_at", what),
  };
  if (o.issuer !== undefined) {
    payload.issuer = str(o, "issuer", what, CLIENT_ID);
    // A record for one's own events has no issuer, so each has one form.
    if (payload.issuer === payload.client) bad(what, "issuer");
  }
  return signed(value as string, "killjoy/prune/v1", payloadB64, sig, payload);
}

export function parseStreamKey(value: unknown): Signed<StreamKeyPayload> {
  const what = "record";
  const { payloadB64, sig, json } = splitSigned(value, what);
  const o = json as Obj;
  const payload: StreamKeyPayload = {
    v: version(o, what),
    account: str(o, "account", what, ACCOUNT_ID),
    stream: str(o, "stream", what, STREAM_ID),
    epoch: uint(o, "epoch", what, MAX_EPOCH),
    enc_key: key32(o, "enc_key", what),
    issued_at: uint(o, "issued_at", what),
    issuer: str(o, "issuer", what, CLIENT_ID),
  };
  return signed(value as string, "killjoy/streamkey/v1", payloadB64, sig, payload);
}

/**
 * Parses a signup ticket issued by the accounts service (`docs/accounts.md`,
 * "A new account"): `payload_b64.sig_b64` signed over `"killjoy/signup/v1\n" + payload_b64`.
 */
export function parseSignupTicket(value: unknown): Signed<SignupTicketPayload> {
  const what = "signup_ticket";
  const { payloadB64, sig, json } = splitSigned(value, what);
  const o = json as Obj;
  const relay = str(o, "relay", what);
  if (relay.length === 0) bad(what, "relay");
  const payload: SignupTicketPayload = {
    v: version(o, what),
    sub: str(o, "sub", what, SIGNUP_TICKET_SUB),
    relay,
    exp: uint(o, "exp", what),
    jti: str(o, "jti", what, SIGNUP_TICKET_JTI),
  };
  return signed(value as string, "killjoy/signup/v1", payloadB64, sig, payload);
}

/**
 * Splits comma-separated base64url Ed25519 public keys from `SIGNUP_TICKET_KEYS`,
 * ignoring empty entries and any malformed value.
 */
export function parseSignupTicketKeys(raw: string | undefined): string[] {
  if (!raw) return [];
  const keys: string[] = [];
  for (const part of raw.split(",")) {
    const key = part.trim();
    if (key.length > 0 && b64decode(key)?.length === 32) {
      keys.push(key);
    }
  }
  return keys;
}

/**
 * Checks an envelope's form and returns it with only the fields the relay
 * stores (anything else, including a client-supplied seq or received, is
 * dropped). Throws HttpError("bad_request") when malformed.
 */
export function parseEnvelope(value: unknown): Envelope {
  const what = "envelope";
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new HttpError("bad_request", "envelope must be an object");
  }
  const o = value as Obj;
  const envelope: Envelope = {
    id: str(o, "id", what, EVENT_ID),
    stream: str(o, "stream", what, STREAM_ID),
    sender: str(o, "sender", what, CLIENT_ID),
    epoch: uint(o, "epoch", what, MAX_EPOCH),
    body: str(o, "body", what),
    sig: str(o, "sig", what),
  };
  if (b64decode(envelope.body) === null) bad(what, "body");
  if (b64decode(envelope.sig)?.length !== 64) bad(what, "sig");
  if (o.slot !== undefined && o.slot !== null) {
    const slot = str(o, "slot", what);
    // An empty slot is refused: it would sign the same as no slot at all.
    if (slot.length === 0 || slot.length > 64 || b64decode(slot) === null) bad(what, "slot");
    envelope.slot = slot;
  }
  return envelope;
}

/** Verifies an event's signature under the sender's signing key. */
export async function verifyEvent(e: Envelope, signKey: string): Promise<boolean> {
  const body = b64decode(e.body);
  const sig = b64decode(e.sig);
  const key = b64decode(signKey);
  if (!body || !sig || !key) return false;
  const input = eventSigningInput(e, b64encode(await sha256(body)));
  return verifyEd25519(key, sig, input);
}
