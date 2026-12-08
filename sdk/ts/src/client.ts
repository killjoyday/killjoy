// KilljoyClient: a connected app or agent. It keeps an identity, joins an
// account by pairing code, and then reads the events its grant allows and
// writes its own. Everything it accepts from the relay is verified here: the
// relay stores and forwards, but is never trusted to say who may do what.

import {
  type AccountBundle,
  AccountBundle as AccountBundleSchema,
  type AdmittedRecord,
  AdmittedRecord as AdmittedRecordSchema,
} from "./account-link.ts";
import { b64, equalBytes, fromB64, fromB64Exact } from "./encoding.ts";
import { KilljoyError, NotAllowedError, RELAY_ERROR_STATUS, RelayError, isRelayErrorCode } from "./errors.ts";
import { type Envelope, openEvent, sealEvent } from "./event.ts";
import { GrantSet } from "./grants.ts";
import {
  ACCOUNT_ID,
  CLIENT_ID,
  EVENT_ID,
  PERSON_ID,
  RULE_ID,
  STREAM_ID,
  extStreamFor,
  newEventId,
  newRuleId,
} from "./ids.ts";
import {
  AccountSecret,
  EncKeyPair,
  Identity,
  type StreamClass,
  checkClient,
  parseEncKey,
  parseSignKey,
} from "./keys.ts";
import {
  APP_EVENT_TYPE,
  CORE_EVENTS,
  Cancel,
  type Condition,
  type CoreEventData,
  type CoreEventType,
  type Exit,
  MAX_UNLOCK_NOTE_CHARS,
  Mapping,
  Place,
  Proposal,
  Retire,
  Rule,
  type RuleInput,
  UNLOCK_ANSWER,
  UNLOCK_REQUEST,
  UnlockAnswer,
  type UnlockDecision,
  isCoreEventType,
  mayHaveSlot,
  requiredRuleVersion,
  validateRule,
} from "./model.ts";
import { PAIRING_TTL_MS, PairingSecret } from "./pairing.ts";
import {
  type FetchLike,
  type GrantsResponse,
  RelayClient,
  type RelaySubscription,
  type StreamKeyRecord,
  type WebSocketLike,
} from "./relay.ts";
import { array, type Infer, number, object, optional, pattern, string } from "./schema.ts";
import {
  ALL_STREAMS,
  type ClientKind,
  GRANT,
  type GrantPayload,
  type GrantPayloadInput,
  REVOCATION,
  type RuleCaps,
  STREAM_KEY,
  type StreamOp,
  grantAllows,
  parseSigned,
  signGrant,
  signPayload,
} from "./signed.ts";
import type { Storage } from "./storage.ts";
import { unwrapStreamKey, wrapStreamKey } from "./stream-key.ts";

// --- What is stored ------------------------------------------------------------

const KEY_IDENTITY = "killjoy/identity";
const KEY_PAIRING = "killjoy/pairing";
const KEY_ACCOUNT = "killjoy/account";

const StoredPairing = object("StoredPairing", {
  code: string(),
  relay: string(),
  name: string(),
  kind: string(),
  started_at: pattern(/^\d+$/, "a time"),
});
type StoredPairing = Infer<typeof StoredPairing>;

const StoredAccount = object("StoredAccount", {
  relay: string(),
  account: pattern(ACCOUNT_ID, "an account id"),
  person: pattern(PERSON_ID, "a person id"),
  roots: array(string()),
  account_secret: string(),
  /** The `ext` stream this client's own events go to, as the pairing answer named it. */
  ext_stream: optional(pattern(STREAM_ID, "a stream id")),
  /** The name this client asked to be admitted as. Grants carry no names. */
  name: optional(string()),
  /**
   * The cut-off for version 1 grants once this client has learned it, pinned
   * on every load so a relay can't move it (docs/protocol.md, "Grant version 1").
   */
  first_v2: optional(number()),
  /**
   * Public client ids of keepers learned out-of-band (for example the keeper
   * that admitted this app from a bundle). Never holds secrets.
   */
  keepers: optional(array(pattern(CLIENT_ID, "a client id"))),
});
type StoredAccount = Infer<typeof StoredAccount>;

// --- Public types --------------------------------------------------------------

export interface KilljoyClientOptions {
  /** Where the identity and the account are kept. See `Storage`. */
  storage: Storage;
  /** Defaults to the global `fetch`. */
  fetch?: FetchLike | undefined;
  /** Opens a WebSocket. Defaults to the global `WebSocket`. */
  webSocket?: ((url: string) => WebSocketLike) | undefined;
  /** The local clock. Defaults to `Date.now`. */
  now?: (() => number) | undefined;
  /**
   * How old the client's view of grants and keys may be before it writes.
   * Older than this, `publish` and its relatives refresh first, so an event
   * is not encrypted to a key that was rotated away. Default one minute.
   */
  freshnessMs?: number | undefined;
}

/** `new`: no account. `pairing`: showing a code, waiting for a device. `joined`: admitted. */
export type ClientState = "new" | "pairing" | "joined";

export interface PairingCode {
  /** The 16 characters to type or scan on a device. */
  code: string;
  /** The same, grouped for reading aloud: `abcd-efgh-ijkl-mnop`. */
  formatted: string;
  /** When the relay discards the mailbox. A new code is needed after this. */
  expiresAt: number;
}

export interface StreamAccess {
  stream: string;
  /** `ext` for every stream that is not one of the account's core streams. */
  class: StreamClass;
  /** For a `detail` stream, the device whose detail it is. */
  device?: string;
  /** Whether this is the stream this client's own events go to. */
  own: boolean;
  read: boolean;
  append: boolean;
  /** The newest epoch whose key record verified: what `publish` encrypts to. */
  epoch: number | null;
  /** The epochs this client holds the key of, and so can decrypt. */
  readableEpochs: number[];
}

/** What this client's grant allows, in a form that can be shown or branched on. */
export interface Access {
  account: string;
  client: string;
  kind: ClientKind;
  /** The person this client acts for. */
  person: string;
  /**
   * The name this client asked to be admitted under. Grants carry no names
   * (they are in devices' encrypted `core/directory`), so this is the
   * client's own word; empty for a client stored before it was kept.
   */
  name: string;
  /** When the grant ends, or `null` if it doesn't. */
  expiresAt: number | null;
  /** Every stream the grant names or the relay lists for this client. */
  streams: StreamAccess[];
  /** The `ext` stream this client's own events go to, if its grant gives it one. */
  ownStream: string | null;
  rules: {
    /** `null`: may not add blocks. Otherwise the cap on their retirement delay (`null` cap: none). */
    addBlock: { maxRetireMs: number | null } | null;
    addAllow: boolean;
    retire: boolean;
  };
  /** Things that looked wrong while loading, such as a key record that did not verify. */
  problems: string[];
  /** A few plain lines saying what the client may and may not do. */
  describe(): string;
}

/**
 * Another client of the account, as its newest grant describes it. Grants
 * carry no names; devices list them in their encrypted `core/directory`.
 */
export interface ClientInfo {
  client: string;
  kind: ClientKind;
  person: string;
  /** Whether it holds a valid grant now. */
  valid: boolean;
}

/** A decrypted event whose signature and sender's grant have been checked. */
export interface KilljoyEvent<T extends string = string, D = unknown> {
  id: string;
  stream: string;
  /**
   * Which kind of stream it came from. Only devices can write to the core
   * streams; anything in an `ext` stream is the word of one app or agent.
   */
  streamClass: StreamClass;
  sender: string;
  senderKind: ClientKind;
  senderPerson: string;
  /** The relay's counter. Pass the last one seen as `after` to resume. */
  seq: number;
  /** The relay's clock when it accepted the event. */
  received: number;
  /**
   * Present when the sender made the event replaceable: a later event from
   * the same sender in the same stream with the same slot replaces it. The
   * relay keeps only the latest, so a reader holding events should too.
   * This is the keyed hash the relay sees, not the name the sender chose.
   */
  slot?: string;
  type: T;
  /** When the thing happened, by the sender's clock. */
  time: number;
  data: D;
}

export type CoreEvent<K extends CoreEventType = CoreEventType> = { [T in K]: KilljoyEvent<T, CoreEventData[T]> }[K];

/** Narrows an event to one core type, so `event.data` is typed. */
export function isEvent<K extends CoreEventType>(event: KilljoyEvent, type: K): event is CoreEvent<K> {
  return event.type === type;
}

export type SkipReason =
  /** The sender held no grant allowing it when the relay received the event. */
  | "not_authorized"
  | "bad_signature"
  /** This client has no key for the event's epoch. */
  | "no_key"
  | "decrypt"
  /** The body is not an event, or not a valid one of its core type. */
  | "malformed";

/** An event the relay delivered that the client refused to pass on. */
export interface SkippedEvent {
  id: string;
  stream: string;
  sender: string;
  seq: number | undefined;
  reason: SkipReason;
  message: string;
}

/**
 * What a client needs to judge the account's events itself, as a device
 * does: the account's roots and secret, and the grants and revocations the
 * relay lists. Every grant and revocation was checked when it was loaded;
 * these are the raw texts, for a second implementation (such as the Rust
 * core in WebAssembly) to check again. Secret: the account secret derives
 * stream ids, so never log or send it.
 */
export interface AccountRecords {
  relay: string;
  account: string;
  person: string;
  /** base64url Ed25519 root keys, from the pairing answer. */
  roots: string[];
  /** base64url. */
  accountSecret: string;
  /** This client's own `ext` stream, if its grant gives it one. */
  ownStream: string | null;
  /** As `GET /accounts/{a}/grants` returned them at the last load. */
  grants: GrantsResponse;
  /**
   * The cut-off for version 1 grants this client saved once it learned it
   * (docs/protocol.md, "Grant version 1"), or null before it has. A second
   * implementation pins it before taking in `grants`, so that it doesn't
   * follow a listing this client refused.
   */
  firstV2: number | null;
  /** Public client ids of keepers learned out-of-band (e.g. from bundle sign-in). */
  keepers: string[];
}

/** A stream id, or a class name meaning every readable stream of that class. `own` is this client's stream. */
export type StreamSelector = string;

export interface ReadOptions<T extends string = string> {
  /** Stream ids or class names (`summary`, `rules`, `state`, `detail`, `ext`, `own`). Default: all readable. */
  streams?: readonly StreamSelector[];
  /** Only events with `seq` greater than this. */
  after?: number;
  /** Only these event types. */
  types?: readonly T[];
  /** Called for each event that was delivered but not accepted. */
  onSkip?: (skipped: SkippedEvent) => void;
}

export interface SubscribeOptions<T extends string = string> extends ReadOptions<T> {
  onEvent: (event: KilljoyEvent) => void | Promise<void>;
  /**
   * Called when the subscription ends for good, with the reason: code
   * `revoked` when this client's grant is gone. Dropped connections are
   * retried and are not reported here.
   */
  onEnd?: (error: KilljoyError | undefined) => void;
  /** Called when the connection drops and is being retried. */
  onDisconnect?: (error: KilljoyError) => void;
  /** How often to reload grants and keys while subscribed. Default five minutes. */
  refreshMs?: number;
}

export interface EventSubscription {
  /** The `seq` to resume after. */
  readonly after: number;
  close(): void;
  readonly ended: Promise<KilljoyError | undefined>;
}

export interface PublishOptions {
  /** When it happened. Defaults to now. */
  time?: number;
  /**
   * A name that makes the event replaceable: a later event from this client
   * with the same `slot` in the same stream replaces it. The relay sees only
   * a keyed hash of the name.
   */
  slot?: string;
  /** The stream to write to. Defaults to the client's own `ext` stream. */
  stream?: string;
}

export interface Published {
  id: string;
  stream: string;
  seq: number;
  received: number;
}

export type UnlockRequestStatus = "open" | "granted" | "declined" | "expired";

export type UnlockApprover = { client: string } | { person: string };

export interface UnlockAnswerSummary {
  event: string;
  by: string;
  decision: UnlockDecision;
  note?: string;
  received: number;
}

export interface UnlockRequestItem {
  event: string;
  rule: string;
  ruleName: string;
  requester: string;
  requesterDevice: string;
  approver: UnlockApprover;
  condition?: string;
  opensMinutes: number;
  cap?: { count: number; per: "day" | "week" };
  note?: string;
  requestedAt: number;
  received: number;
  expiresAt: number;
  status: UnlockRequestStatus;
  answer?: UnlockAnswerSummary;
  canAnswer: boolean;
}

export interface ListUnlockRequestsOptions {
  /** Filter by status (`open`, `granted`, `declined`, `expired`). Omit for all. */
  status?: UnlockRequestStatus;
  /** Only return requests this client is allowed to answer. Defaults to true. */
  forMe?: boolean;
  /** Filter to one rule id (`r_…`). */
  rule?: string;
}

export interface AnswerUnlockRequestInput {
  decision: UnlockDecision;
  note?: string;
}

/** A rule to add. `id` is generated, and `owner` and `subject` default to the client's person. */
export type NewRule = Omit<RuleInput, "id" | "owner" | "subject"> & { id?: string; owner?: string; subject?: string };
/** A block to add: a `NewRule` whose kind is always `block`. */
export type NewBlock = Omit<NewRule, "kind">;
/** An allow to add: a `NewRule` whose kind is always `allow`. */
export type NewAllow = Omit<NewRule, "kind">;

export interface ProposalInput {
  /** A rule the person could add. */
  add?: NewRule;
  /** The id of a rule the person could retire. */
  retire?: string;
  /** Something the person could put under a category or service, or take out of one. */
  mapping?: Mapping;
  /** A place zone to add or remove. */
  place?: Place;
  /** Why, in words the person will read when deciding. */
  reason?: string;
}

interface StreamState {
  /** Verified public keys by epoch: safe to encrypt to. */
  verified: Map<number, Uint8Array>;
  /** Private keys by epoch. */
  keys: Map<number, EncKeyPair>;
}

interface Joined {
  stored: StoredAccount;
  secret: AccountSecret;
  relay: RelayClient;
  grants: GrantSet;
  grant: GrantPayload;
  streams: Map<string, StreamState>;
  /** Core stream ids to what they are. */
  core: Map<string, { class: StreamClass; device?: string }>;
  /** The relay's clock at the last load. */
  loadedAt: number;
  problems: string[];
  /** The relay's list of grants and revocations at the last load. */
  listed: GrantsResponse;
}

const CLASSES: readonly string[] = ["summary", "rules", "state", "detail", "ext"];
const PAGE = 500;

function duration(ms: number): string {
  const units: [number, string][] = [
    [86_400_000, "day"],
    [3_600_000, "hour"],
    [60_000, "minute"],
    [1_000, "second"],
  ];
  for (const [size, name] of units) {
    if (ms >= size && ms % size === 0) return `${ms / size} ${name}${ms === size ? "" : "s"}`;
  }
  return `${ms} ms`;
}

export class KilljoyClient {
  /** This client's keys. Its `client` id is what a device sees when admitting it. */
  readonly identity: Identity;
  readonly #options: KilljoyClientOptions;
  readonly #storage: Storage;
  readonly #now: () => number;
  #pairing: StoredPairing | undefined;
  #joined: Joined | undefined;
  #loading: Promise<Access> | undefined;
  readonly #subscriptions = new Set<EventSubscription>();

  private constructor(options: KilljoyClientOptions, identity: Identity) {
    this.#options = options;
    this.#storage = options.storage;
    this.#now = options.now ?? Date.now;
    this.identity = identity;
  }

  /**
   * Opens the client kept in `storage`, creating its identity on first use.
   * If the client has joined an account, its grants and keys are loaded from
   * the relay before this returns; a client whose grant is gone fails here
   * with code `revoked`.
   */
  static async open(options: KilljoyClientOptions): Promise<KilljoyClient> {
    const { storage } = options;
    let identity: Identity;
    const saved = await storage.get(KEY_IDENTITY);
    if (saved === undefined) {
      identity = Identity.generate();
      await storage.set(KEY_IDENTITY, b64(identity.toBytes()));
    } else {
      identity = Identity.fromBytes(fromB64(saved));
    }
    const client = new KilljoyClient(options, identity);
    const account = await storage.get(KEY_ACCOUNT);
    if (account !== undefined) {
      client.#attach(StoredAccount.parse(JSON.parse(account), "stored account"));
      await client.refresh();
    } else {
      const pairing = await storage.get(KEY_PAIRING);
      if (pairing !== undefined) client.#pairing = StoredPairing.parse(JSON.parse(pairing), "stored pairing");
    }
    return client;
  }

  get clientId(): string {
    return this.identity.client;
  }

  get state(): ClientState {
    return this.#joined ? "joined" : this.#pairing ? "pairing" : "new";
  }

  #relayFor(baseUrl: string): RelayClient {
    return new RelayClient({
      baseUrl,
      identity: this.identity,
      fetch: this.#options.fetch,
      webSocket: this.#options.webSocket,
      now: this.#options.now,
    });
  }

  #attach(stored: StoredAccount): Joined {
    const secret = AccountSecret.fromB64(stored.account_secret);
    this.#joined = {
      stored,
      secret,
      relay: this.#relayFor(stored.relay),
      grants: new GrantSet(stored.account, stored.roots),
      // Replaced by the first load; until then the client can do nothing.
      grant: undefined as unknown as GrantPayload,
      streams: new Map(),
      core: new Map(),
      loadedAt: 0,
      problems: [],
      listed: { grants: [], revocations: [] },
    };
    return this.#joined;
  }

  #need(): Joined {
    if (!this.#joined || this.#joined.loadedAt === 0) {
      throw new KilljoyError("not_joined", "this client has not joined an account: pair it first");
    }
    return this.#joined;
  }

  // --- Joining -------------------------------------------------------------------

  /**
   * Starts joining an account: puts this client's public keys in a pairing
   * mailbox on `relay` and returns the code that opens it. Show the code to
   * the person; they enter it on one of their devices, which decides what to
   * grant. Then call `waitForAdmission`.
   */
  async startPairing(options: { relay: string; name: string; kind?: "app" | "agent" }): Promise<PairingCode> {
    if (this.#joined) throw new KilljoyError("invalid_argument", "this client has already joined an account");
    const kind = options.kind ?? "app";
    const relay = this.#relayFor(options.relay);
    const secret = PairingSecret.generate();
    const box = secret.sealRequest({
      sign_key: this.identity.signKeyB64,
      enc_key: this.identity.encKeyB64,
      name: options.name,
      kind,
    });
    await relay.putPairingRequest(secret.id(), box);
    const pairing: StoredPairing = {
      code: secret.code(),
      relay: relay.baseUrl,
      name: options.name,
      kind,
      started_at: String(this.#now()),
    };
    await this.#storage.set(KEY_PAIRING, JSON.stringify(pairing));
    this.#pairing = pairing;
    return this.pendingPairing()!;
  }

  /** The code of a pairing that was started and not finished, also after a restart. */
  pendingPairing(): PairingCode | undefined {
    if (!this.#pairing) return undefined;
    const secret = PairingSecret.fromCode(this.#pairing.code);
    return {
      code: secret.code(),
      formatted: secret.formattedCode(),
      expiresAt: Number(this.#pairing.started_at) + PAIRING_TTL_MS,
    };
  }

  /** Gives up on a pairing that was started. The mailbox expires on the relay by itself. */
  async cancelPairing(): Promise<void> {
    this.#pairing = undefined;
    await this.#storage.remove(KEY_PAIRING);
  }

  /**
   * Checks once whether a device has answered the pending pairing. Returns
   * `null` if no answer has arrived yet, or the new `Access` once admitted
   * and stored. Throws `pairing_expired` once the mailbox has expired.
   */
  async checkAdmission(): Promise<Access | null> {
    const pairing = this.#pairing;
    if (!pairing) throw new KilljoyError("invalid_argument", "no pairing was started");
    const secret = PairingSecret.fromCode(pairing.code);
    const relay = this.#relayFor(pairing.relay);
    const expiresAt = Number(pairing.started_at) + PAIRING_TTL_MS;
    let box: string;
    try {
      box = await relay.getPairingResponse(secret.id());
    } catch (error) {
      if (error instanceof RelayError && error.relayCode === "not_found") {
        if (this.#now() >= expiresAt) {
          await this.cancelPairing();
          throw new KilljoyError("pairing_expired", "no device answered before the pairing code expired");
        }
        return null;
      }
      throw error;
    }
    return this.#completePairing(pairing, secret, relay, box);
  }

  /**
   * Waits for a device to answer the pairing, then checks and stores what it
   * sent and loads the account. Fails with code `pairing_expired` if no
   * device answers before the mailbox expires, and `aborted` on `signal`.
   */
  async waitForAdmission(options: { signal?: AbortSignal; pollMs?: number } = {}): Promise<Access> {
    const pairing = this.#pairing;
    if (!pairing) throw new KilljoyError("invalid_argument", "no pairing was started");
    const secret = PairingSecret.fromCode(pairing.code);
    const relay = this.#relayFor(pairing.relay);
    const expiresAt = Number(pairing.started_at) + PAIRING_TTL_MS;
    const pollMs = options.pollMs ?? 2_000;
    let box: string | undefined;
    while (box === undefined) {
      if (options.signal?.aborted) throw new KilljoyError("aborted", "stopped waiting for admission");
      try {
        box = await relay.getPairingResponse(secret.id());
      } catch (error) {
        const waiting = error instanceof RelayError ? error.relayCode === "not_found" || error.retryable : true;
        if (!waiting || !(error instanceof KilljoyError)) throw error;
        if (this.#now() >= expiresAt) {
          await this.cancelPairing();
          throw new KilljoyError("pairing_expired", "no device answered before the pairing code expired");
        }
        const retryAfterMs = error instanceof RelayError ? (error.retryAfterMs ?? 0) : 0;
        const waitMs = Math.min(Math.max(pollMs, retryAfterMs), Math.max(0, expiresAt - this.#now()));
        await sleep(waitMs, options.signal);
      }
    }
    return this.#completePairing(pairing, secret, relay, box);
  }

  async #completePairing(pairing: StoredPairing, secret: PairingSecret, relay: RelayClient, box: string): Promise<Access> {
    // Only someone who knows the code could have sealed this, so what it
    // says about the account (above all, the root keys) is the person's word.
    const response = secret.openResponse(box);
    const grant = parseSigned(GRANT, response.grant, response.account).payload;
    if (
      grant.client !== this.identity.client ||
      grant.sign_key !== this.identity.signKeyB64 ||
      grant.enc_key !== this.identity.encKeyB64
    ) {
      throw new KilljoyError("client_mismatch", "the pairing response carries a grant for another client");
    }
    if (response.roots.length === 0) throw new KilljoyError("malformed", "the pairing response names no root keys");
    if (response.ext_stream !== undefined && !grantAllows(grant, response.ext_stream, "append")) {
      throw new KilljoyError("malformed", "the pairing response names a stream of its own that the grant can't append to");
    }
    const stored: StoredAccount = {
      // The relay this client reached the mailbox on is the one it keeps using.
      relay: relay.baseUrl,
      account: response.account,
      person: response.person,
      roots: response.roots,
      account_secret: response.account_secret,
      ...(response.ext_stream === undefined ? {} : { ext_stream: response.ext_stream }),
      name: pairing.name,
      // The admitting device's cut-off, pinned before the first listing, so
      // a relay withholding the account's first version 2 grant can't move
      // it (docs/security.md, question F). An older device sends none, and
      // the first listing sets it, as before.
      ...(response.first_v2 === undefined ? {} : { first_v2: response.first_v2 }),
    };
    const joined = this.#attach(stored);
    try {
      const access = await this.#load({ joining: true });
      // Saved only once joined, with the cut-off the first load learned.
      await this.#storage.set(KEY_ACCOUNT, JSON.stringify(joined.stored));
      await this.cancelPairing();
      return access;
    } catch (error) {
      if (this.#joined === joined) this.#joined = undefined;
      throw error;
    }
  }

  /**
   * Admits this client as an `app` client using an `AccountBundle` obtained
   * from the accounts service (`docs/accounts.md`), then erases the keeper's
   * keys from memory. The bundle itself is never stored.
   *
   * Grants the recommended web-app rights: read `summary`, `rules`, `state`,
   * and `detail` of every valid non-keeper device of this person, append to
   * its own `ext` stream and `rules` (`add_block` up to 24h, `retire: true`,
   * no `add_allow`), expiring in 30 days by default.
   */
  async joinFromBundle(
    rawBundle: AccountBundle,
    options: { name: string; expiresInMs?: number },
  ): Promise<Access> {
    if (this.#joined) throw new KilljoyError("invalid_argument", "this client has already joined an account");
    const admitted = await admitWithBundle(rawBundle, {
      target: {
        client: this.identity.client,
        sign_key: this.identity.signKeyB64,
        enc_key: this.identity.encKeyB64,
        kind: "app",
        name: options.name,
      },
      access: {
        read: ["summary", "rules", "state", "detail"],
        rules: {
          add_block: { max_retire_ms: 24 * 60 * 60 * 1000 },
          add_allow: false,
          retire: true,
        },
        expiresInMs: options.expiresInMs ?? 30 * 24 * 60 * 60 * 1000,
      },
      fetch: this.#options.fetch,
      webSocket: this.#options.webSocket,
      now: this.#options.now,
    });
    return this.joinFromAdmission(admitted, { name: options.name });
  }

  /**
   * Joins an account from an opened `admitted` link answer (`docs/connector.md`,
   * "Connecting / By signing in"). Checks it as a pairing answer is checked:
   * the relay must list a valid grant for this client's keys allowing `append`
   * on `ext_stream`, and `first_v2` must agree with the relay's listing or this
   * fails with `cut_off_disputed` and stays unjoined.
   */
  async joinFromAdmission(
    rawAdmitted: AdmittedRecord,
    options: { name?: string } = {},
  ): Promise<Access> {
    if (this.#joined) throw new KilljoyError("invalid_argument", "this client has already joined an account");
    const admitted = AdmittedRecordSchema.parse(rawAdmitted, "admitted");
    if (admitted.roots.length === 0) throw new KilljoyError("malformed", "the admission record names no root keys");
    // Validate the account secret before attaching.
    AccountSecret.fromB64(admitted.account_secret);

    const stored: StoredAccount = {
      relay: admitted.relay,
      account: admitted.account,
      person: admitted.person,
      roots: [...admitted.roots],
      account_secret: admitted.account_secret,
      ext_stream: admitted.ext_stream,
      ...(options.name === undefined ? {} : { name: options.name }),
      ...(admitted.first_v2 === undefined ? {} : { first_v2: admitted.first_v2 }),
      ...(admitted.keepers.length === 0 ? {} : { keepers: [...admitted.keepers] }),
    };
    const joined = this.#attach(stored);
    try {
      const access = await this.#load({ joining: true });
      if (
        joined.grant.client !== this.identity.client ||
        joined.grant.sign_key !== this.identity.signKeyB64 ||
        joined.grant.enc_key !== this.identity.encKeyB64
      ) {
        throw new KilljoyError("client_mismatch", "the relay's grant does not match this client's keys");
      }
      if (joined.grant.person !== admitted.person) {
        throw new KilljoyError("malformed", "the admission record's person does not match the registered grant");
      }
      if (!grantAllows(joined.grant, admitted.ext_stream, "append")) {
        throw new KilljoyError("malformed", "the admission record names a stream that the grant can't append to");
      }
      await this.#storage.set(KEY_ACCOUNT, JSON.stringify(joined.stored));
      await this.cancelPairing();
      return access;
    } catch (error) {
      if (this.#joined === joined) this.#joined = undefined;
      throw error;
    }
  }

  /** Forgets the account and the identity. The grant stays valid until a device revokes it. */
  async forget(): Promise<void> {
    this.close();
    this.#joined = undefined;
    this.#pairing = undefined;
    await this.#storage.remove(KEY_ACCOUNT);
    await this.#storage.remove(KEY_PAIRING);
    await this.#storage.remove(KEY_IDENTITY);
  }

  /** Stops every subscription this client opened. */
  close(): void {
    for (const subscription of [...this.#subscriptions]) subscription.close();
  }

  // --- Grants and keys -------------------------------------------------------------

  /**
   * Reloads grants, revocations and stream keys from the relay and verifies
   * them. Call it to pick up a changed grant; reading and writing do it by
   * themselves when they meet something newer than what they know.
   */
  refresh(): Promise<Access> {
    // Concurrent callers share one load.
    this.#loading ??= this.#load().finally(() => (this.#loading = undefined));
    return this.#loading;
  }

  async #load(options: { joining?: boolean } = {}): Promise<Access> {
    const joined = this.#joined;
    if (!joined) throw new KilljoyError("not_joined", "this client has not joined an account: pair it first");
    const { relay, stored } = joined;
    const problems: string[] = [];
    let listed;
    let records;
    try {
      await relay.syncClock();
      listed = await relay.listGrants(stored.account);
      records = await relay.listStreams(stored.account);
    } catch (error) {
      throw this.#refused(error);
    }
    // Grants first, in registration order, so each issuer is known before
    // what it issued. One that fails to verify is left out, which can only
    // make this client accept less.
    const grants = new GrantSet(stored.account, stored.roots);
    if (stored.first_v2 !== undefined) grants.pinFirstV2(stored.first_v2);
    for (const { grant, registered_at } of listed.grants) {
      try {
        grants.addGrant(grant, registered_at);
      } catch (error) {
        problems.push(`a grant was ignored: ${message(error)}`);
      }
    }
    const disputes = grants.takeDisputes();
    const earliest = grants.earliestVersion2();
    if (options.joining && stored.first_v2 !== undefined && (disputes.length > 0 || earliest !== stored.first_v2)) {
      // Joining with the admitting device's cut-off: the listing must put the
      // account's first version 2 grant exactly there. An honest relay and an
      // honest device always agree; when they don't, this client can't tell
      // which one isn't telling the truth (a relay withholding that grant
      // looks the same as a device handing over too early a cut-off), and it
      // loses nothing by staying out.
      const problems =
        disputes.length > 0
          ? disputes
          : [earliest === undefined ? "it lists no version 2 grant" : `the earliest version 2 grant it lists was registered at ${earliest}`];
      throw new KilljoyError(
        "cut_off_disputed",
        `the relay's grant listing contradicts the cut-off ${stored.first_v2} the admitting device handed over, so this client didn't join: ${problems.join("; ")}`,
      );
    }
    problems.push(...disputes);
    const firstV2 = grants.firstV2();
    if (stored.first_v2 === undefined && firstV2 !== undefined) {
      joined.stored = { ...stored, first_v2: firstV2 };
      if (!options.joining) await this.#storage.set(KEY_ACCOUNT, JSON.stringify(joined.stored));
    }
    for (const { revocation, registered_at } of listed.revocations) {
      try {
        grants.addRevocation(revocation, registered_at);
      } catch (error) {
        problems.push(`a revocation was ignored: ${message(error)}`);
      }
    }
    // The relay's clock has at least reached its newest registration. This
    // client's estimate of that clock can be a few milliseconds behind, which
    // must not make a grant registered a moment ago look like it isn't yet.
    const now = Math.max(relay.now(), grants.latestRegistration());
    const grant = grants.grantAt(this.identity.client, now);
    if (!grant) throw new KilljoyError("revoked", "this client holds no valid grant: it was revoked, or it expired");

    const core = new Map<string, { class: StreamClass; device?: string }>();
    for (const streamClass of ["summary", "rules", "state"] as const) {
      core.set(joined.secret.streamId(streamClass), { class: streamClass });
    }
    for (const client of grants.clients()) {
      if (grants.newestGrant(client)?.kind === "device") {
        core.set(joined.secret.streamId("detail", client), { class: "detail", device: client });
      }
    }

    const streams = new Map<string, StreamState>();
    const state = (stream: string): StreamState => {
      let entry = streams.get(stream);
      if (!entry) streams.set(stream, (entry = { verified: new Map(), keys: new Map() }));
      return entry;
    };
    const wanted: { stream: string; epoch: number; encKey: Uint8Array }[] = [];
    for (const { stream, epoch, record } of records) {
      const entry = state(stream);
      let encKey: Uint8Array;
      try {
        // Judged now, as devices do: the issuer must still be a device that
        // may issue. Only such a key is safe to encrypt to.
        const payload = grants.verifyStreamKey(record, now);
        if (payload.stream !== stream || payload.epoch !== epoch) throw new KilljoyError("malformed", "record is for another stream or epoch");
        encKey = parseEncKey(payload.enc_key);
        entry.verified.set(epoch, encKey);
      } catch (error) {
        // Not to encrypt to. An epoch announced by a device revoked since
        // still holds what was sent to it while the device was valid, so a
        // reader keeps using it if the record is the signed word of a device
        // that could announce keys. A wrong key could only stop it reading:
        // every event is checked against its sender's grant anyway.
        const signedBy = grantAllows(grant, stream, "read") ? this.#signedRecord(grants, record, stream, epoch) : undefined;
        if (!signedBy) {
          problems.push(`key record of ${stream} epoch ${epoch} did not verify: ${message(error)}`);
          continue;
        }
        encKey = signedBy;
      }
      if (!grantAllows(grant, stream, "read")) continue;
      const known = joined.streams.get(stream)?.keys.get(epoch);
      if (known && equalBytes(known.publicKey, encKey)) entry.keys.set(epoch, known);
      else wanted.push({ stream, epoch, encKey });
    }
    // Fetch the missing private keys, a few at a time.
    for (let i = 0; i < wanted.length; i += 8) {
      await Promise.all(
        wanted.slice(i, i + 8).map(async ({ stream, epoch, encKey }) => {
          try {
            const wrapped = await relay.getWrappedKey(stored.account, stream, epoch);
            const key = unwrapStreamKey(this.identity, wrapped, stream, epoch);
            // The wrap is not signed, so anyone could have made it. It is
            // only the stream's key if it matches the signed record.
            if (!equalBytes(key.publicKey, encKey)) throw new KilljoyError("decrypt", "wrapped key is not the announced one");
            state(stream).keys.set(epoch, key);
          } catch (error) {
            if (error instanceof RelayError && error.relayCode === "not_found") {
              problems.push(`no key of ${stream} epoch ${epoch} has been wrapped to this client`);
            } else if (
              (error instanceof KilljoyError && error.code === "transport") ||
              (error instanceof RelayError && error.retryable)
            ) {
              throw error;
            } else {
              problems.push(`key of ${stream} epoch ${epoch} could not be used: ${message(error)}`);
            }
          }
        }),
      );
    }

    joined.grants = grants;
    joined.grant = grant;
    joined.streams = streams;
    joined.core = core;
    joined.problems = problems;
    joined.loadedAt = now;
    joined.listed = listed;
    return this.access();
  }

  /** The public key in a stream key record to read under (`GrantSet.verifyStreamKeyToRead`), or `undefined`. */
  #signedRecord(grants: GrantSet, record: string, stream: string, epoch: number): Uint8Array | undefined {
    try {
      const payload = grants.verifyStreamKeyToRead(record);
      if (payload.stream !== stream || payload.epoch !== epoch) return undefined;
      return parseEncKey(payload.enc_key);
    } catch {
      return undefined;
    }
  }

  /** Turns the relay's refusal of this client into the `revoked` error. */
  #refused(error: unknown): unknown {
    if (error instanceof RelayError && error.relayCode === "unauthenticated") {
      return new KilljoyError("revoked", `the relay no longer accepts this client: ${error.message}`, { cause: error });
    }
    return error;
  }

  #classOf(joined: Joined, stream: string): { class: StreamClass; device?: string } {
    return joined.core.get(stream) ?? { class: "ext" };
  }

  #ownStream(joined: Joined): string | null {
    // The stream the pairing answer named, while the grant still lets this
    // client append to it.
    const own = joined.stored.ext_stream;
    return own !== undefined && grantAllows(joined.grant, own, "append") ? own : null;
  }

  /** What this client's grant allows, as of the last load. */
  access(): Access {
    const joined = this.#need();
    const { grant } = joined;
    const own = this.#ownStream(joined);
    const ids = new Set([...Object.keys(grant.streams).filter((s) => STREAM_ID.test(s)), ...joined.streams.keys()]);
    const streams: StreamAccess[] = [...ids].sort().map((stream) => {
      const entry = joined.streams.get(stream);
      const verified = [...(entry?.verified.keys() ?? [])];
      return {
        stream,
        ...this.#classOf(joined, stream),
        own: stream === own,
        read: grantAllows(grant, stream, "read"),
        append: grantAllows(grant, stream, "append"),
        epoch: verified.length > 0 ? Math.max(...verified) : null,
        readableEpochs: [...(entry?.keys.keys() ?? [])].sort((a, b) => a - b),
      };
    });
    const access: Omit<Access, "describe"> = {
      account: joined.stored.account,
      client: this.identity.client,
      kind: grant.kind,
      person: grant.person,
      name: joined.stored.name ?? "",
      expiresAt: grant.expires_at,
      streams,
      ownStream: own,
      rules: {
        addBlock: grant.rules?.add_block ? { maxRetireMs: grant.rules.add_block.max_retire_ms } : null,
        addAllow: grant.rules?.add_allow ?? false,
        retire: grant.rules?.retire ?? false,
      },
      problems: [...joined.problems],
    };
    return { ...access, describe: () => describeAccess(access) };
  }

  /** The account's clients, as their newest grants describe them. */
  clients(): ClientInfo[] {
    const joined = this.#need();
    return joined.grants.clients().flatMap((client) => {
      const grant = joined.grants.newestGrant(client);
      if (!grant) return [];
      const valid = joined.grants.grantAt(client, joined.loadedAt) !== undefined;
      return [{ client, kind: grant.kind, person: grant.person, valid }];
    });
  }

  /** What a second implementation needs to judge the account's events; see `AccountRecords`. */
  accountRecords(): AccountRecords {
    const joined = this.#need();
    return {
      relay: joined.stored.relay,
      account: joined.stored.account,
      person: joined.stored.person,
      roots: [...joined.stored.roots],
      accountSecret: joined.stored.account_secret,
      ownStream: this.#ownStream(joined),
      grants: joined.listed,
      firstV2: joined.stored.first_v2 ?? null,
      keepers: [...(joined.stored.keepers ?? [])],
    };
  }

  /** The relay's clock as this client estimates it, in milliseconds. */
  relayNow(): number {
    return this.#need().relay.now();
  }

  /** The id of one of the account's core streams. `detail` needs the device's client id. */
  streamId(streamClass: "summary" | "rules" | "state"): string;
  streamId(streamClass: "detail", device: string): string;
  streamId(streamClass: Exclude<StreamClass, "ext">, device?: string): string {
    return this.#need().secret.streamId(streamClass, device);
  }

  // --- Reading -------------------------------------------------------------------

  #select(joined: Joined, selectors: readonly StreamSelector[] | undefined, op: StreamOp): Set<string> | undefined {
    if (selectors === undefined) return undefined;
    const access = this.access();
    const chosen = new Set<string>();
    for (const selector of selectors) {
      let matches: StreamAccess[];
      if (selector === "own") {
        if (!access.ownStream) throw new NotAllowedError("a stream of its own", this.#has(joined));
        matches = access.streams.filter((s) => s.own);
      } else if (CLASSES.includes(selector)) {
        matches = access.streams.filter((s) => s.class === selector && s[op]);
        if (matches.length === 0) throw new NotAllowedError(`${op} on a ${selector} stream`, this.#has(joined));
      } else if (STREAM_ID.test(selector)) {
        matches = [{ stream: selector } as StreamAccess];
      } else {
        throw new KilljoyError("invalid_argument", `not a stream id or class: ${selector}`);
      }
      for (const { stream } of matches) {
        if (!grantAllows(joined.grant, stream, op)) {
          const kind = this.#classOf(joined, stream).class;
          throw new NotAllowedError(`${op} on ${kind} stream ${stream}`, this.#has(joined));
        }
        chosen.add(stream);
      }
    }
    return chosen;
  }

  /** One line saying what the grant allows, for NotAllowedError. */
  #has(joined: Joined): string {
    return describeGrant(this.access(), joined.grant);
  }

  /** Verifies and decrypts one envelope, or says why not. */
  #decode(joined: Joined, envelope: Envelope): KilljoyEvent | SkippedEvent {
    const skip = (reason: SkipReason, text: string): SkippedEvent => ({
      id: envelope.id,
      stream: envelope.stream,
      sender: envelope.sender,
      seq: envelope.seq,
      reason,
      message: text,
    });
    if (envelope.seq === undefined || envelope.received === undefined) {
      return skip("malformed", "the relay sent an event without seq or received");
    }
    let grant: GrantPayload;
    try {
      // The sender's grant is judged at the time the relay received the event.
      grant = joined.grants.verifyEvent(envelope, envelope.received);
    } catch (error) {
      const reason = error instanceof KilljoyError && error.code === "not_authorized" ? "not_authorized" : "bad_signature";
      return skip(reason, message(error));
    }
    const key = joined.streams.get(envelope.stream)?.keys.get(envelope.epoch);
    if (!key) return skip("no_key", `this client has no key for epoch ${envelope.epoch} of ${envelope.stream}`);
    let body;
    try {
      body = openEvent(envelope, key);
    } catch (error) {
      const reason = error instanceof KilljoyError && error.code === "malformed" ? "malformed" : "decrypt";
      return skip(reason, message(error));
    }
    if (envelope.slot !== undefined && !mayHaveSlot(body.type)) {
      // Whoever sent it could delete it again by reusing the slot.
      return skip("malformed", `a ${body.type} event may not carry a slot`);
    }
    let data = body.data;
    if (isCoreEventType(body.type)) {
      try {
        data = CORE_EVENTS[body.type].parse(body.data, body.type);
      } catch (error) {
        return skip("malformed", message(error));
      }
    }
    return {
      id: envelope.id,
      stream: envelope.stream,
      streamClass: this.#classOf(joined, envelope.stream).class,
      sender: envelope.sender,
      senderKind: grant.kind,
      senderPerson: grant.person,
      seq: envelope.seq,
      received: envelope.received,
      ...(envelope.slot === undefined ? {} : { slot: envelope.slot }),
      type: body.type,
      time: body.time,
      data,
    };
  }

  /**
   * Decodes a batch. An event from a sender or an epoch this client doesn't
   * know may only mean its view is old, so it reloads and tries again before
   * giving up on the event.
   */
  async #decodeAll(envelopes: Envelope[], options: ReadOptions, streams: Set<string> | undefined): Promise<KilljoyEvent[]> {
    const joined = this.#need();
    let results = envelopes.map((envelope) => this.#decode(joined, envelope));
    for (const wait of [0, 400, 1_500]) {
      const stale = (result: KilljoyEvent | SkippedEvent, index: number): boolean => {
        if (!("reason" in result) || (result.reason !== "not_authorized" && result.reason !== "no_key")) return false;
        const received = envelopes[index]!.received ?? 0;
        // Newer than the last load: the grant or key may simply not be
        // loaded. A key can also arrive a moment after the event that uses
        // it, because a device announces an epoch before wrapping it.
        return received >= joined.loadedAt || (result.reason === "no_key" && joined.relay.now() - received < 60_000);
      };
      if (!results.some(stale)) break;
      if (wait > 0) await sleep(wait);
      await this.refresh();
      results = results.map((result, index) => (stale(result, index) ? this.#decode(joined, envelopes[index]!) : result));
    }
    const events: KilljoyEvent[] = [];
    for (const result of results) {
      if ("reason" in result) options.onSkip?.(result);
      else if (streams && !streams.has(result.stream)) continue;
      else if (options.types && !options.types.includes(result.type)) continue;
      else events.push(result);
    }
    return events;
  }

  /**
   * Reads the events this client may read, oldest first, up to the newest
   * the relay has. Each one's signature and its sender's grant have been
   * checked; an event that fails is left out and reported to `onSkip`.
   *
   * Naming core types narrows the result: `events({ types: ["core/total"] })`
   * yields events whose `data` is a `Total`.
   */
  events<K extends CoreEventType>(options: ReadOptions<K> & { types: readonly K[] }): AsyncGenerator<CoreEvent<K>, void, void>;
  events(options?: ReadOptions): AsyncGenerator<KilljoyEvent, void, void>;
  async *events(options: ReadOptions = {}): AsyncGenerator<KilljoyEvent, void, void> {
    const joined = this.#need();
    const streams = this.#select(joined, options.streams, "read");
    let after = options.after ?? 0;
    for (;;) {
      let page;
      try {
        page = await joined.relay.fetchEvents(joined.stored.account, {
          after,
          limit: PAGE,
          ...(streams ? { streams: [...streams] } : {}),
        });
      } catch (error) {
        throw this.#refused(error);
      }
      yield* await this.#decodeAll(page.events, options, streams);
      after = page.next;
      if (!page.more) return;
    }
  }

  /**
   * Follows the account: first everything after `after`, then events as
   * they arrive. The connection is kept up and resumed by itself. Events are
   * handed to `onEvent` one at a time, in order.
   */
  subscribe(options: SubscribeOptions): EventSubscription {
    const joined = this.#need();
    const streams = this.#select(joined, options.streams, "read");
    // Batches are decoded one after another, so events stay in order even
    // when decoding has to wait for a reload.
    let queue: Promise<void> = Promise.resolve();
    let closed = false;
    let connectedBefore = false;
    const inner: RelaySubscription = joined.relay.subscribe(joined.stored.account, {
      after: options.after ?? 0,
      onEvents: (envelopes) => {
        queue = queue.then(async () => {
          if (closed) return;
          try {
            for (const event of await this.#decodeAll(envelopes, options, streams)) {
              if (closed) return;
              await options.onEvent(event);
            }
          } catch (error) {
            finish(error instanceof KilljoyError ? error : new KilljoyError("transport", message(error), { cause: error }));
          }
        });
      },
      onHello: () => {
        // Grants may have changed while the connection was down.
        if (connectedBefore) reload();
        connectedBefore = true;
      },
      onDisconnect: (error) => options.onDisconnect?.(error),
    });
    const reload = () => {
      this.refresh().catch((error: unknown) => {
        if (error instanceof KilljoyError && error.code === "revoked") finish(error);
      });
    };
    const timer = setInterval(reload, options.refreshMs ?? 5 * 60_000);
    let resolveEnded!: (error: KilljoyError | undefined) => void;
    const ended = new Promise<KilljoyError | undefined>((resolve) => (resolveEnded = resolve));
    const finish = (error: KilljoyError | undefined) => {
      if (closed) return;
      closed = true;
      clearInterval(timer);
      inner.close();
      this.#subscriptions.delete(subscription);
      options.onEnd?.(error);
      resolveEnded(error);
    };
    // The relay ending it (this client was revoked) waits for what was
    // already delivered to be handed on.
    void inner.ended.then((error) => queue.then(() => finish(error)));
    const subscription: EventSubscription = {
      get after() {
        return inner.after;
      },
      close: () => finish(undefined),
      ended,
    };
    this.#subscriptions.add(subscription);
    return subscription;
  }

  /**
   * The same as `subscribe`, as an async iterator that never finishes by
   * itself: `for await (const event of client.live()) { … }`. Leaving the
   * loop closes the subscription. It throws when the client is revoked.
   */
  live<K extends CoreEventType>(options: ReadOptions<K> & { types: readonly K[] }): AsyncGenerator<CoreEvent<K>, void, void>;
  live(options?: ReadOptions & { signal?: AbortSignal }): AsyncGenerator<KilljoyEvent, void, void>;
  async *live(options: ReadOptions & { signal?: AbortSignal } = {}): AsyncGenerator<KilljoyEvent, void, void> {
    const pending: KilljoyEvent[] = [];
    let wake: (() => void) | undefined;
    let done = false;
    let failure: KilljoyError | undefined;
    const subscription = this.subscribe({
      ...options,
      onEvent: (event) => {
        pending.push(event);
        wake?.();
      },
      onEnd: (error) => {
        done = true;
        failure = error;
        wake?.();
      },
    });
    const abort = () => subscription.close();
    options.signal?.addEventListener("abort", abort);
    try {
      for (;;) {
        while (pending.length > 0) yield pending.shift()!;
        if (done) break;
        await new Promise<void>((resolve) => (wake = resolve));
      }
      if (failure) throw failure;
    } finally {
      options.signal?.removeEventListener("abort", abort);
      subscription.close();
    }
  }

  // --- Writing -------------------------------------------------------------------

  async #fresh(): Promise<Joined> {
    const joined = this.#need();
    if (joined.relay.now() - joined.loadedAt > (this.#options.freshnessMs ?? 60_000)) await this.refresh();
    return joined;
  }

  async #append(joined: Joined, stream: string, type: string, data: unknown, options: PublishOptions): Promise<Published> {
    const kind = this.#classOf(joined, stream).class;
    if (!grantAllows(joined.grant, stream, "append")) {
      throw new NotAllowedError(`append on ${kind} stream ${stream}`, this.#has(joined));
    }
    if (options.slot !== undefined && !mayHaveSlot(type)) {
      throw new KilljoyError("invalid_argument", `a ${type} event may not carry a slot: devices would refuse it`);
    }
    const verified = joined.streams.get(stream)?.verified;
    if (!verified || verified.size === 0) {
      throw new KilljoyError("no_stream_key", `no verified key is known for stream ${stream}, so nothing can be encrypted to it`);
    }
    const epoch = Math.max(...verified.keys());
    const envelope = sealEvent({
      sender: this.identity,
      stream,
      epoch,
      streamKey: verified.get(epoch)!,
      id: newEventId(joined.relay.now()),
      slotKey: options.slot,
      body: { type, time: options.time ?? this.#now(), data },
    });
    let response;
    try {
      response = await joined.relay.appendEvents(joined.stored.account, [envelope]);
    } catch (error) {
      throw this.#refused(error);
    }
    const accepted = response.accepted.find((entry) => entry.id === envelope.id);
    if (!accepted) {
      const code = response.rejected.find((entry) => entry.id === envelope.id)?.code;
      if (isRelayErrorCode(code)) throw new RelayError(code, RELAY_ERROR_STATUS[code], `the relay rejected the event`);
      throw new KilljoyError("invalid_response", "the relay neither accepted nor rejected the event");
    }
    return { id: envelope.id, stream, seq: accepted.seq, received: accepted.received };
  }

  /**
   * Publishes one of this client's own events. `type` is `app.<name>/<event>`,
   * such as `app.workout/finished`; `data` is any JSON. It goes to the
   * client's own stream, where every device can read it and a rule can count
   * it.
   */
  async publish(type: string, data: unknown = null, options: PublishOptions = {}): Promise<Published> {
    if (!APP_EVENT_TYPE.test(type)) {
      throw new KilljoyError(
        "invalid_argument",
        `"${type}" is not an app event type: use app.<name>/<event> in lower case. Core events have their own methods.`,
      );
    }
    const joined = await this.#fresh();
    return this.#append(joined, this.#target(joined, options), type, data, options);
  }

  #target(joined: Joined, options: PublishOptions): string {
    if (options.stream !== undefined) return options.stream;
    const own = this.#ownStream(joined);
    if (!own) throw new NotAllowedError("a stream of its own to append to", this.#has(joined));
    return own;
  }

  #rule(joined: Joined, rule: NewRule): Rule {
    const { person } = joined.grant;
    const explicitVersion = rule.min_version !== undefined;
    let parsed: Rule;
    try {
      parsed = Rule.parse({ ...rule, id: rule.id ?? newRuleId(), owner: rule.owner ?? person, subject: rule.subject ?? person }, "rule");
    } catch (error) {
      // The caller's rule is wrong, not something received.
      throw new KilljoyError("invalid_argument", `invalid rule: ${message(error)}`, { cause: error });
    }
    if (!explicitVersion) {
      parsed.min_version = Math.max(parsed.min_version, requiredRuleVersion(parsed));
    }
    validateRule(parsed);
    return parsed;
  }

  /**
   * Files a `core/proposal`: a rule the person could add, one they could
   * retire, or something they could put under a category or service or take
   * out of one, with a reason. It changes nothing by itself. A device shows
   * it to the person, and if they confirm, the device makes the change with
   * its own authority: an accepted mapping is the device's own, and counts
   * against every block from then on. This is how a client asks for anything
   * its grant doesn't allow.
   */
  async propose(proposal: ProposalInput, options: PublishOptions = {}): Promise<Published> {
    if (
      proposal.add === undefined &&
      proposal.retire === undefined &&
      proposal.mapping === undefined &&
      proposal.place === undefined
    ) {
      throw new KilljoyError("invalid_argument", "a proposal needs a rule to add, the id of one to retire, a mapping, or a place");
    }
    const mapping = proposal.mapping === undefined ? undefined : parseMapping(proposal.mapping);
    const place = proposal.place === undefined ? undefined : parsePlace(proposal.place);
    const joined = await this.#fresh();
    const data = Proposal.parse(
      {
        ...(proposal.add === undefined ? {} : { add: this.#rule(joined, proposal.add) }),
        ...(proposal.retire === undefined ? {} : { retire: proposal.retire }),
        ...(mapping === undefined ? {} : { mapping }),
        ...(place === undefined ? {} : { place }),
        ...(proposal.reason === undefined ? {} : { reason: proposal.reason }),
      },
      "proposal",
    );
    return this.#append(joined, this.#target(joined, options), "core/proposal", data, options);
  }

  /**
   * Adds a block, if the grant allows it. Devices count the rule only when
   * the grant has `rules.add_block`, the rule's owner is the grant's person,
   * and, where the grant sets a cap, the rule can be retired within it: a
   * `retire.delay_ms` no longer than the cap, and no `not_before` or
   * `approver`. Anything else is refused here, with what the grant allows,
   * instead of being sent and silently ignored. Use `propose` for those.
   */
  async addBlock(block: NewBlock, options: Omit<PublishOptions, "stream" | "slot"> = {}): Promise<{ rule: Rule; event: Published }> {
    return this.#addRule({ ...block, kind: "block" }, options);
  }

  /**
   * Adds an allow, if the grant has `rules.add_allow`. Devices count it only
   * when its owner is the grant's person, and only from the moment the relay
   * stamped it: an allow loosens a block on that block's own terms, so its
   * wait is measured from the allow's `received`. Without the right this
   * refuses with `NotAllowedError`; `propose` asks the person instead.
   */
  async addAllow(allow: NewAllow, options: Omit<PublishOptions, "stream" | "slot"> = {}): Promise<{ rule: Rule; event: Published }> {
    return this.#addRule({ ...allow, kind: "allow" }, options);
  }

  async #addRule(input: NewRule, options: Omit<PublishOptions, "stream" | "slot">): Promise<{ rule: Rule; event: Published }> {
    const joined = await this.#fresh();
    const { grant } = joined;
    const has = this.#has(joined);
    const cap = grant.rules?.add_block;
    if (input.kind === "block" && !cap) throw new NotAllowedError("the rule capability add_block", has);
    if (input.kind === "allow" && !grant.rules?.add_allow) throw new NotAllowedError("the rule capability add_allow", has);
    const stream = this.#rulesStream(joined, has);
    const rule = this.#rule(joined, input);
    if (rule.owner !== grant.person) {
      throw new NotAllowedError(`to add a rule owned by ${rule.owner}`, `rules owned by its own person, ${grant.person}`);
    }
    if (rule.kind === "block" && cap && cap.max_retire_ms !== null) {
      const { delay_ms, not_before, approver } = rule.retire;
      const limit = `blocks that can be retired within ${duration(cap.max_retire_ms)}`;
      if (delay_ms > cap.max_retire_ms) throw new NotAllowedError(`a block with a retirement delay of ${duration(delay_ms)}`, limit);
      if (not_before !== undefined) throw new NotAllowedError("a block that can't be retired before a fixed time", limit);
      if (approver !== undefined) throw new NotAllowedError("a block that needs someone's approval to retire", limit);
    }
    const event = await this.#append(joined, stream, "core/rule", rule, options);
    return { rule, event };
  }

  /**
   * Starts retiring a rule, if the grant has `rules.retire`. This files a
   * `core/retire`; the rule ends only on its own terms, such as after its
   * delay counted from when the relay received this event. Devices act on
   * it only when the rule's owner is this client's person. Without the
   * right this refuses with `NotAllowedError`; `propose({ retire })` asks
   * the person instead.
   */
  async retire(ruleId: string, options: Omit<PublishOptions, "stream" | "slot"> = {}): Promise<Published> {
    if (!RULE_ID.test(ruleId)) throw new KilljoyError("invalid_argument", `not a rule id: ${ruleId}`);
    const joined = await this.#fresh();
    const has = this.#has(joined);
    if (!joined.grant.rules?.retire) throw new NotAllowedError("the rule capability retire", has);
    const stream = this.#rulesStream(joined, has);
    return this.#append(joined, stream, "core/retire", Retire.parse({ rule: ruleId }, "retire"), options);
  }

  /**
   * Cancels a pending retirement, named by its `core/retire` event, if the
   * grant has `rules.retire`. Cancelling only ever keeps a rule in force, so
   * it takes effect at once.
   */
  async cancelRetirement(retireEventId: string, options: Omit<PublishOptions, "stream" | "slot"> = {}): Promise<Published> {
    if (!EVENT_ID.test(retireEventId)) throw new KilljoyError("invalid_argument", `not an event id: ${retireEventId}`);
    const joined = await this.#fresh();
    const has = this.#has(joined);
    if (!joined.grant.rules?.retire) throw new NotAllowedError("the rule capability retire", has);
    const stream = this.#rulesStream(joined, has);
    return this.#append(joined, stream, "core/cancel", Cancel.parse({ retire: retireEventId }, "cancel"), options);
  }

  /**
   * Adds an app, domain or service to a category or service, or takes it out.
   * Devices show an addition from a client that may add blocks, and a
   * removal from one that may add allows, as for rules: taking something out
   * of a category loosens every block on it. Anything less is refused here.
   * A capped client's addition is shown, and rules count it only against
   * blocks within the cap (blocks it could have added itself). To ask for
   * more, `propose({ mapping })`.
   */
  async changeMapping(mapping: Mapping, options: Omit<PublishOptions, "stream" | "slot"> = {}): Promise<Published> {
    const parsed = parseMapping(mapping);
    const joined = await this.#fresh();
    const has = this.#has(joined);
    const rules = joined.grant.rules;
    if (joined.grant.kind !== "device") {
      if (parsed.op === "add" && !rules?.add_block) {
        throw new NotAllowedError("the rule capability add_block, to add to a category or service", has);
      }
      if (parsed.op === "remove" && !rules?.add_allow) {
        throw new NotAllowedError("the rule capability add_allow, to take something out of a category or service", has);
      }
    }
    const stream = this.#rulesStream(joined, has);
    return this.#append(joined, stream, "core/mapping", parsed, options);
  }

  /**
   * Adds or removes a geographic circle or Wi-Fi network from a named place.
   * Mirrors `changeMapping` capability rules.
   */
  async changePlace(place: Place, options: Omit<PublishOptions, "stream" | "slot"> = {}): Promise<Published> {
    const parsed = parsePlace(place);
    const joined = await this.#fresh();
    const has = this.#has(joined);
    const rules = joined.grant.rules;
    if (joined.grant.kind !== "device") {
      if (parsed.op === "add" && !rules?.add_block) {
        throw new NotAllowedError("the rule capability add_block, to add a place zone", has);
      }
      if (parsed.op === "remove" && !rules?.add_allow) {
        throw new NotAllowedError("the rule capability add_allow, to remove a place zone", has);
      }
    }
    const stream = this.#rulesStream(joined, has);
    return this.#append(joined, stream, "core/place", parsed, options);
  }

  /**
   * Lists `core/unlock_request` events on live approval-gated blocks using only
   * the `rules` stream and readable `ext` streams (such as this client's own
   * `ext` stream). Requires `read` on `rules`.
   */
  async listUnlockRequests(options: ListUnlockRequestsOptions = {}): Promise<UnlockRequestItem[]> {
    const joined = await this.#fresh();
    const forMe = options.forMe ?? true;
    const now = joined.relay.now();
    const rulesStream = joined.secret.streamId("rules");
    if (!grantAllows(joined.grant, rulesStream, "read")) {
      throw new NotAllowedError(`read on rules stream ${rulesStream}`, this.#has(joined));
    }

    const readableStreams: string[] = [rulesStream];
    for (const stream of this.access().streams) {
      if (stream.class === "ext" && stream.read && stream.readableEpochs.length > 0 && !readableStreams.includes(stream.stream)) {
        readableStreams.push(stream.stream);
      }
    }

    const rulesById = new Map<string, { rule: Rule; received: number }>();
    const retires: Array<{ rule: string; sender: string; senderPerson: string; received: number; id: string }> = [];
    const cancelled = new Set<string>();
    const rawRequests: Array<CoreEvent<"core/unlock_request">> = [];
    const rawAnswers: Array<CoreEvent<"core/unlock_answer">> = [];

    for await (const ev of this.events({
      streams: readableStreams,
      types: ["core/rule", "core/retire", "core/cancel", UNLOCK_REQUEST, UNLOCK_ANSWER],
    })) {
      if (ev.stream === rulesStream) {
        if (ev.type === "core/rule") {
          const rule = ev.data as Rule;
          if (!rulesById.has(rule.id)) rulesById.set(rule.id, { rule, received: ev.received });
        } else if (ev.type === "core/retire") {
          const r = ev.data as Retire;
          retires.push({ rule: r.rule, sender: ev.sender, senderPerson: ev.senderPerson, received: ev.received, id: ev.id });
        } else if (ev.type === "core/cancel") {
          const c = ev.data as Cancel;
          cancelled.add(c.retire);
        } else if (ev.type === UNLOCK_REQUEST) {
          rawRequests.push(ev as CoreEvent<"core/unlock_request">);
        }
      } else if (ev.streamClass === "ext" && ev.type === UNLOCK_ANSWER) {
        rawAnswers.push(ev as CoreEvent<"core/unlock_answer">);
      }
    }

    const retiredRules = new Set<string>();
    for (const r of retires) {
      if (cancelled.has(r.id)) continue;
      const entry = rulesById.get(r.rule);
      if (!entry || entry.rule.owner !== r.senderPerson) continue;
      if (entry.rule.retire.approver !== undefined) continue;
      const at = Math.max(r.received + entry.rule.retire.delay_ms, entry.rule.retire.not_before ?? 0);
      if (at <= now) retiredRules.add(r.rule);
    }

    const me = this.identity.client;
    const myKind = joined.grant.kind;
    const myPerson = joined.grant.person;
    const matchesApprover = (approver: UnlockApprover, sender: string, senderKind: ClientKind, senderPerson: string): boolean =>
      "client" in approver ? sender === approver.client : senderKind === "device" && senderPerson === approver.person;

    const results: UnlockRequestItem[] = [];
    for (const { rule } of rulesById.values()) {
      if (retiredRules.has(rule.id)) continue;
      if (options.rule !== undefined && options.rule !== rule.id) continue;
      if (rule.kind !== "block" || !rule.unless) continue;
      const parsed = parseApprovalExit(rule.unless, rule.id);
      if (!parsed) continue;
      const canAnswerRule = matchesApprover(parsed.approver, me, myKind, myPerson);
      if (forMe && !canAnswerRule) continue;

      const reqs = new Map<string, CoreEvent<"core/unlock_request">>();
      for (const req of rawRequests) {
        if (req.senderKind === "device" && req.senderPerson === rule.subject && req.data.rule === rule.id) {
          reqs.set(req.id, req);
        }
      }

      const earliest = new Map<string, CoreEvent<"core/unlock_answer">>();
      for (const ans of rawAnswers) {
        if (ans.data.rule !== rule.id || !ans.data.request) continue;
        if (!matchesApprover(parsed.approver, ans.sender, ans.senderKind, ans.senderPerson)) continue;
        const req = reqs.get(ans.data.request);
        if (!req) continue;
        if (ans.received < req.received || ans.received > req.data.expires_at) continue;
        const cur = earliest.get(req.id);
        if (!cur || ans.received < cur.received || (ans.received === cur.received && ans.id < cur.id)) {
          earliest.set(req.id, ans);
        }
      }

      for (const req of reqs.values()) {
        const ans = earliest.get(req.id);
        const status: UnlockRequestStatus = ans
          ? ans.data.decision === "grant"
            ? "granted"
            : "declined"
          : now > req.data.expires_at
            ? "expired"
            : "open";
        if (options.status !== undefined && options.status !== status) continue;
        results.push({
          event: req.id,
          rule: rule.id,
          ruleName: rule.name ?? "",
          requester: rule.subject,
          requesterDevice: req.sender,
          approver: parsed.approver,
          ...(parsed.condition === undefined ? {} : { condition: parsed.condition }),
          opensMinutes: parsed.opensMinutes,
          ...(parsed.cap === undefined ? {} : { cap: parsed.cap }),
          ...(req.data.note === undefined ? {} : { note: req.data.note }),
          requestedAt: req.time,
          received: req.received,
          expiresAt: req.data.expires_at,
          status,
          ...(ans === undefined
            ? {}
            : {
                answer: {
                  event: ans.id,
                  by: ans.sender,
                  decision: ans.data.decision,
                  ...(ans.data.note === undefined ? {} : { note: ans.data.note }),
                  received: ans.received,
                },
              }),
          canAnswer: canAnswerRule && status === "open",
        });
      }
    }

    results.sort((a, b) => b.requestedAt - a.requestedAt || b.event.localeCompare(a.event));
    return results;
  }

  /**
   * Answers an open `core/unlock_request` by appending a `core/unlock_answer`
   * to this client's own `ext` stream.
   */
  async answerUnlockRequest(
    requestEventId: string,
    answer: AnswerUnlockRequestInput,
    options: Omit<PublishOptions, "stream" | "slot"> = {},
  ): Promise<Published> {
    if (!EVENT_ID.test(requestEventId)) {
      throw new KilljoyError("invalid_argument", `not an event id: ${requestEventId}`);
    }
    const note = answer.note?.trim() || undefined;
    if (note !== undefined && [...note].length > MAX_UNLOCK_NOTE_CHARS) {
      throw new KilljoyError("invalid_argument", `note must be at most ${MAX_UNLOCK_NOTE_CHARS} characters`);
    }
    const requests = await this.listUnlockRequests({ forMe: false });
    const req = requests.find((r) => r.event === requestEventId);
    if (!req) {
      throw new KilljoyError("invalid_argument", `no unlock request ${requestEventId}`);
    }
    if (!req.canAnswer) {
      if (req.status !== "open") {
        throw new KilljoyError("invalid_argument", `unlock request ${requestEventId} is ${req.status}`);
      }
      throw new NotAllowedError(`answer unlock request for rule ${req.rule}`, this.#has(this.#need()));
    }
    const joined = await this.#fresh();
    const data = UnlockAnswer.parse(
      {
        rule: req.rule,
        request: requestEventId,
        decision: answer.decision,
        ...(note === undefined ? {} : { note }),
      },
      "unlock_answer",
    );
    return this.#append(joined, this.#target(joined, options), UNLOCK_ANSWER, data, options);
  }

  /**
   * Grants a temporary unlock directly (with no prior `core/unlock_request`)
   * on an approval-gated block rule naming this client, by appending a
   * `core/unlock_answer` (`decision: "grant"`, no `request`) to this client's
   * own `ext` stream. Devices count it only when this client is the rule's
   * named approver and the rule's cap has room (`docs/protocol.md`, "Unlock grants").
   */
  async grantUnlock(
    ruleId: string,
    options: Omit<PublishOptions, "stream" | "slot"> & { note?: string } = {},
  ): Promise<Published> {
    if (!RULE_ID.test(ruleId)) {
      throw new KilljoyError("invalid_argument", `not a rule id: ${ruleId}`);
    }
    const note = options.note?.trim() || undefined;
    if (note !== undefined && [...note].length > MAX_UNLOCK_NOTE_CHARS) {
      throw new KilljoyError("invalid_argument", `note must be at most ${MAX_UNLOCK_NOTE_CHARS} characters`);
    }
    const joined = await this.#fresh();
    const data = UnlockAnswer.parse(
      {
        rule: ruleId,
        decision: "grant",
        ...(note === undefined ? {} : { note }),
      },
      "unlock_answer",
    );
    return this.#append(joined, this.#target(joined, options), UNLOCK_ANSWER, data, options);
  }

  /** The rules stream, which adding or retiring a rule needs append on. */
  #rulesStream(joined: Joined, has: string): string {
    const stream = joined.secret.streamId("rules");
    if (!grantAllows(joined.grant, stream, "append")) throw new NotAllowedError(`append on rules stream ${stream}`, has);
    return stream;
  }
}

function parseApprovalExit(
  exit: Exit,
  ruleId: string,
): { approver: UnlockApprover; opensMinutes: number; cap?: { count: number; per: "day" | "week" }; condition?: string } | null {
  if (exit.grants_ms !== undefined || exit.url !== undefined) return null;
  const parts: Condition[] = typeof exit.when === "object" && "all" in exit.when ? exit.when.all : [exit.when];
  let approver: UnlockApprover | undefined;
  let opensMinutes: number | undefined;
  let cap: { count: number; per: "day" | "week" } | undefined;
  for (const part of parts) {
    if (typeof part !== "object" || !("aggregate" in part)) return null;
    const agg = part.aggregate;
    if (agg.target !== undefined || agg.scope !== "local" || typeof agg.source !== "object") return null;
    const ev = agg.source.events;
    if (ev.type !== UNLOCK_ANSWER || ev.field !== undefined) return null;
    if (!ev.matching || ev.matching.rule !== ruleId || ev.matching.decision !== "grant" || Object.keys(ev.matching).length !== 2) {
      return null;
    }
    let partApprover: UnlockApprover;
    if (ev.from !== undefined && ev.from_person === undefined) partApprover = { client: ev.from };
    else if (ev.from === undefined && ev.from_person !== undefined) partApprover = { person: ev.from_person };
    else return null;
    if (approver) {
      if ("client" in approver !== "client" in partApprover) return null;
      if ("client" in approver && "client" in partApprover && approver.client !== partApprover.client) return null;
      if ("person" in approver && "person" in partApprover && approver.person !== partApprover.person) return null;
    } else {
      approver = partApprover;
    }
    if (typeof agg.window === "object" && "rolling_ms" in agg.window && agg.cmp === "at_least" && agg.value === 1) {
      if (agg.window.rolling_ms <= 0 || agg.window.rolling_ms % 60_000 !== 0) return null;
      opensMinutes = agg.window.rolling_ms / 60_000;
    } else if ((agg.window === "day" || agg.window === "week") && agg.cmp === "under") {
      cap = { count: Math.round(agg.value - 1), per: agg.window };
    } else {
      return null;
    }
  }
  if (!approver || opensMinutes === undefined) return null;
  return {
    approver,
    opensMinutes,
    ...(cap === undefined ? {} : { cap }),
    ...(exit.label === undefined ? {} : { condition: exit.label }),
  };
}

/**
 * A mapping as devices take it: its member is an app, a domain, a service or
 * a section of one, and no name is empty. Anything else names nothing.
 */
function parseMapping(mapping: Mapping): Mapping {
  let parsed: Mapping;
  try {
    parsed = Mapping.parse(mapping, "mapping");
  } catch (error) {
    throw new KilljoyError("invalid_argument", `invalid mapping: ${message(error)}`, { cause: error });
  }
  const m = parsed.member;
  const names =
    "app" in m ? [m.app] : "domain" in m ? [m.domain] : "service" in m ? [m.service] : "section" in m ? [m.section.service, m.section.section] : null;
  if (names === null) {
    throw new KilljoyError("invalid_argument", "invalid mapping: the member must be an app, a domain, a service or a section");
  }
  const label = "category" in parsed.label ? parsed.label.category : parsed.label.service;
  if ([...names, label].some((n) => n.trim() === "")) {
    throw new KilljoyError("invalid_argument", "invalid mapping: a name is empty");
  }
  return parsed;
}

function parsePlace(place: Place): Place {
  let parsed: Place;
  try {
    parsed = Place.parse(place, "place");
  } catch (error) {
    throw new KilljoyError("invalid_argument", `invalid place: ${message(error)}`, { cause: error });
  }
  if (!parsed.name.trim() || parsed.name !== parsed.name.trim()) {
    throw new KilljoyError("invalid_argument", "place name must be non-empty with no surrounding whitespace");
  }
  if (parsed.zone.kind === "circle") {
    const { lat, lon, radius_m } = parsed.zone;
    if (!Number.isFinite(lat) || lat < -90 || lat > 90 || !Number.isFinite(lon) || lon < -180 || lon > 180) {
      throw new KilljoyError("invalid_argument", "circle latitude/longitude out of range");
    }
    if (!Number.isFinite(radius_m) || radius_m <= 0 || radius_m > 100_000) {
      throw new KilljoyError("invalid_argument", "circle radius_m must be between 0 and 100000");
    }
  } else if (!parsed.zone.ssid.trim()) {
    throw new KilljoyError("invalid_argument", "Wi-Fi SSID must not be empty");
  }
  return parsed;
}

function message(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sleep(ms: number, signal?: AbortSignal): Promise<void> {
  return new Promise((resolve) => {
    const done = () => {
      clearTimeout(timer);
      signal?.removeEventListener("abort", done);
      resolve();
    };
    const timer = setTimeout(done, ms);
    signal?.addEventListener("abort", done);
  });
}

function describeRules(rules: Access["rules"]): string {
  const parts: string[] = [];
  if (rules.addBlock) {
    const cap = rules.addBlock.maxRetireMs;
    parts.push(cap === null ? "add blocks" : `add blocks that can be retired within ${duration(cap)}`);
  }
  if (rules.addAllow) parts.push("add allows");
  if (rules.retire) parts.push("start retiring rules");
  return parts.length > 0 ? parts.join(", ") : "no rule changes (it can file proposals)";
}

function describeStreams(access: Omit<Access, "describe">, op: StreamOp, all: boolean): string {
  if (all) return "every stream";
  // Core streams first, in a fixed order, so the text doesn't depend on ids.
  const names = access.streams
    .filter((stream) => stream[op])
    .sort((a, b) => CLASSES.indexOf(a.class) - CLASSES.indexOf(b.class) || Number(b.own) - Number(a.own))
    .map((stream) => (stream.own ? "its own stream" : stream.class === "ext" ? `ext stream ${stream.stream}` : stream.class));
  // Several detail streams read as one word.
  const unique = [...new Set(names)];
  return unique.length > 0 ? unique.join(", ") : "nothing";
}

function describeGrant(access: Omit<Access, "describe">, grant: GrantPayload): string {
  const all = (op: StreamOp) => grant.streams["*"]?.includes(op) ?? false;
  return `read: ${describeStreams(access, "read", all("read"))}; append: ${describeStreams(access, "append", all("append"))}; rules: ${describeRules(access.rules)}`;
}

function describeAccess(access: Omit<Access, "describe">): string {
  const lines = [
    `${access.kind} "${access.name}" (${access.client}) acting for ${access.person}`,
    `may read: ${describeStreams(access, "read", false)}`,
    `may append to: ${describeStreams(access, "append", false)}`,
    `rules: ${describeRules(access.rules)}`,
    access.expiresAt === null ? "the grant does not expire" : `the grant expires at ${new Date(access.expiresAt).toISOString()}`,
  ];
  for (const stream of access.streams) {
    if (stream.read && stream.readableEpochs.length === 0) {
      lines.push(`note: no key of ${stream.class} stream ${stream.stream} has been wrapped to this client yet`);
    }
  }
  return lines.join("\n");
}

// --- Keeper bundle admission, renewal and revocation ----------------------------

/** The target client being admitted with a keeper bundle (`admitWithBundle`). */
export interface AdmitTarget {
  client: string;
  sign_key: string;
  enc_key: string;
  kind: "app" | "agent";
  /** Optional display name published in the keeper's `core/directory` in `state`. */
  name?: string | undefined;
}

/** Stream and rule rights to grant in `admitWithBundle`. */
export interface AdmitAccess {
  /**
   * Stream classes the client may read:
   * - `"summary"`, `"rules"`, `"state"`: the account's core streams
   * - `"detail"`: every valid non-keeper device of the bundle's person
   * - `"ext"`: every non-core `ext` stream currently on the account
   */
  read: readonly ("summary" | "rules" | "state" | "detail" | "ext")[];
  /**
   * Additional streams the client may append to. Its own `ext` stream always
   * has `append` and `read`, and `rules` gets `append` automatically whenever
   * `rules` grants any rule capability.
   */
  append?: readonly "rules"[] | undefined;
  /** Rule capabilities; omitted from the grant when no rule right is given. */
  rules?:
    | {
        add_block?: { max_retire_ms: number | null } | undefined;
        add_allow?: boolean | undefined;
        retire?: boolean | undefined;
      }
    | undefined;
  /** Grant expiry duration in ms from admission time. Omit or pass `null` for no expiry. */
  expiresInMs?: number | null | undefined;
  /** Explicit grant expiry timestamp (ms). Ignored if `expiresInMs` is set. */
  expiresAt?: number | null | undefined;
}

export interface BundleNetworkOptions {
  fetch?: FetchLike | undefined;
  webSocket?: ((url: string) => WebSocketLike) | undefined;
  now?: (() => number) | undefined;
}

export interface AdmitWithBundleOptions extends BundleNetworkOptions {
  target: AdmitTarget;
  access: AdmitAccess;
}

export interface RenewWithBundleOptions extends BundleNetworkOptions {
  /** Optional display name to publish/refresh in `core/directory`. */
  name?: string | undefined;
  /** Also include any new `ext` streams on the account (used for connector renewals). */
  includeExt?: boolean | undefined;
}

interface KeeperContext {
  bundle: AccountBundle;
  secret: AccountSecret;
  keeperIdentity: Identity;
  keeperRelay: RelayClient;
  grants: GrantSet;
  records: StreamKeyRecord[];
  keeperGrant: GrantPayload;
  now: number;
}

function refusedError(error: unknown): unknown {
  if (error instanceof RelayError && error.relayCode === "unauthenticated") {
    return new KilljoyError("revoked", `the relay no longer accepts this client: ${error.message}`, { cause: error });
  }
  return error;
}

function readableRecordKey(grants: GrantSet, record: string, stream: string, epoch: number, now: number): Uint8Array | undefined {
  try {
    const verified = grants.verifyStreamKey(record, now);
    if (verified.stream === stream && verified.epoch === epoch) return parseEncKey(verified.enc_key);
  } catch {
    try {
      const payload = grants.verifyStreamKeyToRead(record);
      if (payload.stream === stream && payload.epoch === epoch) return parseEncKey(payload.enc_key);
    } catch {
      return undefined;
    }
  }
  return undefined;
}

async function withKeeperContext<T>(
  rawBundle: AccountBundle,
  options: BundleNetworkOptions,
  fn: (ctx: KeeperContext) => Promise<T>,
): Promise<T> {
  const bundle = AccountBundleSchema.parse(rawBundle, "bundle");
  if (bundle.roots.length === 0) throw new KilljoyError("malformed", "the bundle names no root keys");
  const secret = AccountSecret.fromB64(bundle.account_secret);

  const keeperSignSeed = fromB64Exact("keeper sign_key", bundle.keeper.sign_key, 32);
  const keeperEncSecret = fromB64Exact("keeper enc_key", bundle.keeper.enc_key, 32);
  let keeperIdentity: Identity | undefined;
  try {
    keeperIdentity = Identity.fromSeeds(keeperSignSeed, keeperEncSecret);
    if (keeperIdentity.client !== bundle.keeper.client) {
      throw new KilljoyError("client_mismatch", "bundle keeper key does not match keeper client id");
    }
    const bundleGrant = parseSigned(GRANT, bundle.keeper.grant, bundle.account).payload;
    if (
      bundleGrant.client !== keeperIdentity.client ||
      bundleGrant.sign_key !== keeperIdentity.signKeyB64 ||
      bundleGrant.enc_key !== keeperIdentity.encKeyB64 ||
      bundleGrant.person !== bundle.person ||
      bundleGrant.kind !== "device" ||
      !bundleGrant.issue
    ) {
      throw new KilljoyError("malformed", "bundle carries an invalid keeper grant");
    }

    const keeperRelay = new RelayClient({
      baseUrl: bundle.relay,
      identity: keeperIdentity,
      fetch: options.fetch,
      webSocket: options.webSocket,
      now: options.now,
    });
    await keeperRelay.syncClock();
    let listed: GrantsResponse;
    let records: StreamKeyRecord[];
    try {
      listed = await keeperRelay.listGrants(bundle.account);
      records = await keeperRelay.listStreams(bundle.account);
    } catch (error) {
      throw refusedError(error);
    }

    const grants = new GrantSet(bundle.account, bundle.roots);
    if (bundle.first_v2 !== undefined) grants.pinFirstV2(bundle.first_v2);
    for (const { grant, registered_at } of listed.grants) {
      try {
        grants.addGrant(grant, registered_at);
      } catch {
        // Invalid grants are ignored, same as `KilljoyClient.#load`.
      }
    }
    const disputes = grants.takeDisputes();
    const earliest = grants.earliestVersion2();
    if (bundle.first_v2 !== undefined && (disputes.length > 0 || earliest !== bundle.first_v2)) {
      const detail =
        disputes.length > 0
          ? disputes
          : [earliest === undefined ? "it lists no version 2 grant" : `the earliest version 2 grant it lists was registered at ${earliest}`];
      throw new KilljoyError(
        "cut_off_disputed",
        `the relay's grant listing contradicts the cut-off ${bundle.first_v2} in the bundle, so this client didn't join: ${detail.join("; ")}`,
      );
    }
    for (const { revocation, registered_at } of listed.revocations) {
      try {
        grants.addRevocation(revocation, registered_at);
      } catch {
        // Ignore unverifiable revocations.
      }
    }

    const now = Math.max(keeperRelay.now(), grants.latestRegistration());
    const keeperGrant = grants.grantAt(keeperIdentity.client, now);
    if (!keeperGrant || keeperGrant.kind !== "device" || !keeperGrant.issue || keeperGrant.person !== bundle.person) {
      throw new KilljoyError("revoked", "the sign-in keeper is no longer valid on this account");
    }

    return await fn({ bundle, secret, keeperIdentity, keeperRelay, grants, records, keeperGrant, now });
  } finally {
    keeperSignSeed.fill(0);
    keeperEncSecret.fill(0);
    keeperIdentity?.zeroize();
  }
}

function coreStreamSet(secret: AccountSecret, grants: GrantSet): Set<string> {
  const core = new Set<string>([
    secret.streamId("summary"),
    secret.streamId("rules"),
    secret.streamId("state"),
  ]);
  for (const client of grants.clients()) {
    if (grants.newestGrant(client)?.kind === "device") {
      core.add(secret.streamId("detail", client));
    }
  }
  return core;
}

function collectExtStreams(records: readonly StreamKeyRecord[], grants: GrantSet, now: number, core: ReadonlySet<string>): string[] {
  const ext = new Set<string>();
  for (const rec of records) {
    if (!core.has(rec.stream)) ext.add(rec.stream);
  }
  for (const client of grants.clients()) {
    const g = grants.grantAt(client, now);
    if (!g || g.kind === "device") continue;
    for (const [stream, ops] of Object.entries(g.streams)) {
      if (stream !== ALL_STREAMS && ops.includes("append") && !core.has(stream)) {
        ext.add(stream);
      }
    }
  }
  return [...ext];
}

function addStreamOp(streams: Record<string, StreamOp[]>, stream: string, op: StreamOp): void {
  const ops = (streams[stream] ??= []);
  if (!ops.includes(op)) ops.push(op);
  // Keep canonical order: append before read (matches Killjoy core and existing grants).
  if (ops.length === 2 && ops[0] === "read" && ops[1] === "append") {
    ops[0] = "append";
    ops[1] = "read";
  }
}

async function rewrapReadableEpochs(
  ctx: KeeperContext,
  targetClient: string,
  targetEncKey: Uint8Array,
  grantPayload: GrantPayloadInput,
  afterReg: number,
  skipStream?: string,
): Promise<void> {
  const toRewrap: { stream: string; epoch: number; encKey: Uint8Array }[] = [];
  for (const rec of ctx.records) {
    if (skipStream !== undefined && rec.stream === skipStream) continue;
    if (!grantAllows(grantPayload as GrantPayload, rec.stream, "read")) continue;
    const encKey = readableRecordKey(ctx.grants, rec.record, rec.stream, rec.epoch, afterReg);
    if (encKey) toRewrap.push({ stream: rec.stream, epoch: rec.epoch, encKey });
  }
  for (let i = 0; i < toRewrap.length; i += 8) {
    await Promise.all(
      toRewrap.slice(i, i + 8).map(async ({ stream, epoch, encKey }) => {
        let wrappedForKeeper: string;
        try {
          wrappedForKeeper = await ctx.keeperRelay.getWrappedKey(ctx.bundle.account, stream, epoch, ctx.keeperIdentity.client);
        } catch (error) {
          if (error instanceof RelayError && error.relayCode === "not_found") return;
          throw error;
        }
        const epochKey = unwrapStreamKey(ctx.keeperIdentity, wrappedForKeeper, stream, epoch);
        try {
          if (!equalBytes(epochKey.publicKey, encKey)) return;
          const wrappedForTarget = wrapStreamKey(epochKey, stream, epoch, targetClient, targetEncKey);
          await ctx.keeperRelay.putWrappedKey(ctx.bundle.account, stream, epoch, targetClient, wrappedForTarget);
        } finally {
          epochKey.zeroize();
        }
      }),
    );
  }
}

async function publishKeeperDirectory(
  ctx: KeeperContext,
  targetClient: string,
  extStream: string,
  rawName: string | undefined,
  afterReg: number,
): Promise<void> {
  const name = rawName?.trim();
  if (!name) return;
  const stateStream = ctx.secret.streamId("state");
  let newest: { epoch: number; encKey: Uint8Array } | undefined;
  for (const rec of ctx.records) {
    if (rec.stream !== stateStream) continue;
    try {
      const verified = ctx.grants.verifyStreamKey(rec.record, afterReg);
      if (verified.stream === stateStream && verified.epoch === rec.epoch) {
        if (!newest || rec.epoch > newest.epoch) {
          newest = { epoch: rec.epoch, encKey: parseEncKey(verified.enc_key) };
        }
      }
    } catch {
      // Skip non-encryptable epochs.
    }
  }
  if (!newest) return;
  const envelope = sealEvent({
    sender: ctx.keeperIdentity,
    stream: stateStream,
    epoch: newest.epoch,
    streamKey: newest.encKey,
    id: newEventId(afterReg),
    slotKey: `directory:${targetClient}`,
    body: {
      type: "core/directory",
      time: afterReg,
      data: {
        streams: [
          {
            stream: extStream,
            class: "ext",
            owner: targetClient,
            name,
          },
        ],
      },
    },
  });
  await ctx.keeperRelay.appendEvents(ctx.bundle.account, [envelope]);
}

/**
 * Admits an `app` or `agent` client (either this client or a remote client such
 * as the hosted connector) using a keeper bundle (`docs/connector.md`,
 * "Connecting / By signing in").
 *
 * Checks the keeper grant and `first_v2` cut-off on the relay, signs and
 * registers the target's grant, announces its derived `ext` stream (if not
 * already announced) and wraps it to the target and valid readers, wraps every
 * readable stream epoch from the keeper to the target, publishes a
 * `core/directory` entry in `state` naming the target when `target.name` is
 * given, and zeroizes all keeper key material before returning.
 */
export async function admitWithBundle(rawBundle: AccountBundle, options: AdmitWithBundleOptions): Promise<AdmittedRecord> {
  const { target, access } = options;
  if (!CLIENT_ID.test(target.client)) throw new KilljoyError("malformed", `invalid target client id: ${target.client}`);
  if (target.kind !== "app" && target.kind !== "agent") {
    throw new KilljoyError("invalid_argument", 'target.kind must be "app" or "agent"');
  }
  const targetSignKey = parseSignKey(target.sign_key);
  checkClient(targetSignKey, target.client);
  const targetEncKey = parseEncKey(target.enc_key);

  return withKeeperContext(rawBundle, options, async (ctx) => {
    const { bundle, secret, keeperIdentity, keeperRelay, grants, records, keeperGrant, now } = ctx;
    const extStream = extStreamFor(bundle.account, target.client);
    const core = coreStreamSet(secret, grants);

    const streams: Record<string, StreamOp[]> = {};
    addStreamOp(streams, extStream, "append");
    addStreamOp(streams, extStream, "read");

    for (const cls of access.read) {
      if (cls === "summary" || cls === "rules" || cls === "state") {
        addStreamOp(streams, secret.streamId(cls), "read");
      } else if (cls === "detail") {
        for (const client of grants.clients()) {
          if (client === keeperIdentity.client) continue;
          const g = grants.grantAt(client, now);
          if (g && g.kind === "device" && g.person === bundle.person) {
            addStreamOp(streams, secret.streamId("detail", client), "read");
          }
        }
      } else if (cls === "ext") {
        for (const s of collectExtStreams(records, grants, now, core)) {
          addStreamOp(streams, s, "read");
        }
      }
    }

    let rulesPayload: RuleCaps | undefined;
    if (access.rules) {
      const hasBlock = access.rules.add_block !== undefined;
      const addAllow = Boolean(access.rules.add_allow);
      const retire = Boolean(access.rules.retire);
      if (hasBlock || addAllow || retire) {
        rulesPayload = {
          ...(hasBlock ? { add_block: { max_retire_ms: access.rules.add_block!.max_retire_ms } } : {}),
          add_allow: addAllow,
          retire,
        };
        addStreamOp(streams, secret.streamId("rules"), "append");
      }
    }
    if (access.append?.includes("rules")) {
      addStreamOp(streams, secret.streamId("rules"), "append");
    }

    const expiresAt =
      access.expiresInMs !== undefined && access.expiresInMs !== null
        ? now + access.expiresInMs
        : access.expiresAt !== undefined
          ? access.expiresAt
          : null;

    const grantPayload: GrantPayloadInput = {
      v: 2,
      account: bundle.account,
      client: target.client,
      sign_key: target.sign_key,
      enc_key: target.enc_key,
      kind: target.kind,
      person: bundle.person,
      ...(keeperGrant.person_key === undefined ? {} : { person_key: keeperGrant.person_key }),
      streams,
      ...(rulesPayload === undefined ? {} : { rules: rulesPayload }),
      issue: false,
      issued_at: now,
      expires_at: expiresAt,
      issuer: keeperIdentity.client,
    };

    const signedGrant = signGrant(keeperIdentity, grantPayload);
    const regAt = await keeperRelay.registerGrant(bundle.account, signedGrant);
    grants.addGrant(signedGrant, regAt);
    const afterReg = Math.max(now, regAt);

    // Announce epoch 1 of the target's own `ext` stream if none exists yet, and
    // wrap it to the target, the keeper, and every valid reader (`*` read).
    const extAlreadyAnnounced = records.some((rec) => rec.stream === extStream);
    if (!extAlreadyAnnounced) {
      const extKey = EncKeyPair.generate();
      try {
        const extRecord = signPayload(keeperIdentity, STREAM_KEY, {
          v: 1,
          account: bundle.account,
          stream: extStream,
          epoch: 1,
          enc_key: extKey.publicKeyB64,
          issued_at: afterReg,
          issuer: keeperIdentity.client,
        });
        await keeperRelay.putStreamKey(bundle.account, extStream, 1, extRecord);
        const recipients = new Map<string, Uint8Array>();
        recipients.set(target.client, targetEncKey);
        recipients.set(keeperIdentity.client, keeperIdentity.encKey);
        for (const client of grants.clients()) {
          const g = grants.grantAt(client, afterReg);
          if (g && grantAllows(g, extStream, "read")) {
            recipients.set(client, parseEncKey(g.enc_key));
          }
        }
        for (const [readerId, readerKey] of recipients) {
          const wrapped = wrapStreamKey(extKey, extStream, 1, readerId, readerKey);
          await keeperRelay.putWrappedKey(bundle.account, extStream, 1, readerId, wrapped);
        }
      } finally {
        extKey.zeroize();
      }
    }

    await rewrapReadableEpochs(ctx, target.client, targetEncKey, grantPayload, afterReg, extAlreadyAnnounced ? undefined : extStream);
    await publishKeeperDirectory(ctx, target.client, extStream, target.name, afterReg);

    const firstV2 = bundle.first_v2 ?? grants.firstV2();
    return {
      relay: keeperRelay.baseUrl,
      account: bundle.account,
      person: bundle.person,
      roots: [...bundle.roots],
      account_secret: bundle.account_secret,
      ext_stream: extStream,
      ...(firstV2 === undefined ? {} : { first_v2: firstV2 }),
      keepers: [keeperIdentity.client],
    };
  });
}

/**
 * Renews an existing `app` or `agent` connection using the keeper bundle:
 * issues a new grant for the same client with the same rule rights and stream
 * classes, updated to include every currently valid non-keeper device's
 * `detail` stream (and any new `ext` streams when `includeExt` is set or the
 * prior grant read other `ext` streams), and wraps all readable stream epochs.
 */
export async function renewWithBundle(
  rawBundle: AccountBundle,
  targetClient: string,
  options: RenewWithBundleOptions = {},
): Promise<AdmittedRecord> {
  if (!CLIENT_ID.test(targetClient)) throw new KilljoyError("malformed", `invalid target client id: ${targetClient}`);

  return withKeeperContext(rawBundle, options, async (ctx) => {
    const { bundle, secret, keeperIdentity, keeperRelay, grants, records, keeperGrant, now } = ctx;
    const current = grants.grantAt(targetClient, now);
    if (!current) {
      throw new KilljoyError("revoked", "this connection is no longer valid on this account");
    }
    if (current.kind === "device") {
      throw new KilljoyError("invalid_argument", "only app or agent connections can be renewed");
    }
    const targetEncKey = parseEncKey(current.enc_key);
    const core = coreStreamSet(secret, grants);

    const ownExt =
      Object.entries(current.streams).find(
        ([s, ops]) => s !== ALL_STREAMS && ops.includes("append") && !core.has(s),
      )?.[0] ?? extStreamFor(bundle.account, targetClient);

    const detailStreams = new Set<string>();
    for (const client of grants.clients()) {
      if (grants.newestGrant(client)?.kind === "device") {
        detailStreams.add(secret.streamId("detail", client));
      }
    }

    const streams: Record<string, StreamOp[]> = {};
    let readOtherExt = false;
    for (const [stream, ops] of Object.entries(current.streams)) {
      if (detailStreams.has(stream)) continue;
      for (const op of ops) addStreamOp(streams, stream, op);
      if (stream !== ownExt && !core.has(stream) && ops.includes("read")) readOtherExt = true;
    }
    addStreamOp(streams, ownExt, "append");
    addStreamOp(streams, ownExt, "read");

    // Name every currently valid non-keeper device of this person.
    for (const client of grants.clients()) {
      if (client === keeperIdentity.client) continue;
      const g = grants.grantAt(client, now);
      if (g && g.kind === "device" && g.person === bundle.person) {
        addStreamOp(streams, secret.streamId("detail", client), "read");
      }
    }

    if (options.includeExt || readOtherExt) {
      for (const s of collectExtStreams(records, grants, now, core)) {
        addStreamOp(streams, s, "read");
      }
    }

    const grantPayload: GrantPayloadInput = {
      v: 2,
      account: bundle.account,
      client: current.client,
      sign_key: current.sign_key,
      enc_key: current.enc_key,
      kind: current.kind,
      person: bundle.person,
      ...(keeperGrant.person_key === undefined ? {} : { person_key: keeperGrant.person_key }),
      streams,
      ...(current.rules === undefined ? {} : { rules: current.rules }),
      issue: false,
      issued_at: now,
      expires_at: current.expires_at,
      issuer: keeperIdentity.client,
    };

    const signedGrant = signGrant(keeperIdentity, grantPayload);
    const regAt = await keeperRelay.registerGrant(bundle.account, signedGrant);
    grants.addGrant(signedGrant, regAt);
    const afterReg = Math.max(now, regAt);

    await rewrapReadableEpochs(ctx, targetClient, targetEncKey, grantPayload, afterReg);
    await publishKeeperDirectory(ctx, targetClient, ownExt, options.name, afterReg);

    const firstV2 = bundle.first_v2 ?? grants.firstV2();
    return {
      relay: keeperRelay.baseUrl,
      account: bundle.account,
      person: bundle.person,
      roots: [...bundle.roots],
      account_secret: bundle.account_secret,
      ext_stream: ownExt,
      ...(firstV2 === undefined ? {} : { first_v2: firstV2 }),
      keepers: [keeperIdentity.client],
    };
  });
}

/**
 * Signs and registers a revocation for `targetClient` using the keeper in
 * `rawBundle`, then zeroizes the keeper's keys.
 */
export async function revokeWithBundle(
  rawBundle: AccountBundle,
  targetClient: string,
  options: BundleNetworkOptions = {},
): Promise<void> {
  if (!CLIENT_ID.test(targetClient)) throw new KilljoyError("malformed", `invalid target client id: ${targetClient}`);
  await withKeeperContext(rawBundle, options, async (ctx) => {
    const revocation = signPayload(ctx.keeperIdentity, REVOCATION, {
      v: 1,
      account: ctx.bundle.account,
      client: targetClient,
      revoked_at: ctx.now,
      issuer: ctx.keeperIdentity.client,
    });
    await ctx.keeperRelay.registerRevocation(ctx.bundle.account, revocation);
  });
}
