// One Durable Object per account. It holds the account's roots, grants,
// revocations, stream keys, wrapped keys and events, and serves every
// /v1/accounts/{a}/... route. Appends, seq assignment and slot replacement run
// inside it, so they are serialized.

import { Packed } from "./packed";
import { DurableObject } from "cloudflare:workers";
import { b64decode, b64encode, sha256, utf8 } from "./encoding";
import { HttpError, handleErrors, parseJsonObject, readBody } from "./http";
import { type AccountLimits, ClientAppendLimiter, accountLimits } from "./limits";
import {
  ACCOUNT_ID,
  CLIENT_ID,
  type Envelope,
  type GrantPayload,
  type GrantStore,
  MAX_CLOCK_SKEW_MS,
  MAX_ENVELOPE_BYTES,
  MAX_EPOCH,
  MAX_EVENTS_PER_APPEND,
  MAX_READ_LIMIT,
  STREAM_ID,
  type SignupTicketPayload,
  type StreamOp,
  canIssue,
  extStreamFor,
  grantAllows,
  grantChainValid,
  issuingGrantAt,
  mayIssueFor,
  recasts,
  parseEnvelope,
  parseGrant,
  parsePrune,
  parseRevocation,
  parseSignupTicket,
  parseSignupTicketKeys,
  parseStreamKey,
  requestSigningInput,
  stripAuthQuery,
  validGrantAt,
  verifyEd25519,
  verifyEvent,
} from "./protocol";

const MAX_BODY = 64 * 1024;
const MAX_APPEND_BODY = MAX_EVENTS_PER_APPEND * MAX_ENVELOPE_BYTES + MAX_BODY;
const MAX_WRAPPED_BYTES = 1024;
/** A read response stops adding events past this many bytes and sets `more`. */
const MAX_READ_BYTES = 4 * 1024 * 1024;
/** Events sent over a WebSocket are split into messages of about this size. */
const MAX_MESSAGE_BYTES = 512 * 1024;
/**
 * A subscription's backlog stops after about this many bytes, and the relay
 * closes the socket with `CLOSE_RESUME` so the client comes back for the rest.
 * Everything sent is held in this object's memory until it is flushed, so an
 * unbounded backlog would let a large account take its own object down.
 */
const MAX_BACKLOG_BYTES = 8 * 1024 * 1024;
/** Close code: more backlog remains; subscribe again after the last event received. */
const CLOSE_RESUME = 4008;

const EVENT_SCHEMA = `
CREATE TABLE events (
  seq INTEGER PRIMARY KEY,
  id TEXT NOT NULL UNIQUE,
  stream TEXT NOT NULL,
  sender TEXT NOT NULL,
  slot TEXT,
  received INTEGER NOT NULL,
  envelope TEXT NOT NULL          -- the stored envelope as JSON, including seq and received
);
CREATE INDEX events_by_stream ON events (stream, seq);
CREATE UNIQUE INDEX events_by_slot ON events (stream, sender, slot) WHERE slot IS NOT NULL;
-- Events removed by slot replacement. Kept so that re-sending one returns its
-- original seq instead of bringing it back.
-- Key new tables directly by id to avoid a second write for a unique
-- index. Existing accounts keep their rowid table and use the same queries.
CREATE TABLE replaced (
  id TEXT PRIMARY KEY,
  stream TEXT NOT NULL,
  sender TEXT NOT NULL,
  seq INTEGER NOT NULL,
  received INTEGER NOT NULL
) WITHOUT ROWID;
`;

const SCHEMA = `
CREATE TABLE meta (
  account TEXT NOT NULL,
  created_at INTEGER NOT NULL,
  seq INTEGER NOT NULL,           -- last seq assigned
  last_received INTEGER NOT NULL  -- keeps received from going backwards
);
CREATE TABLE roots (sign_key TEXT PRIMARY KEY);
CREATE TABLE grants (
  value TEXT PRIMARY KEY,         -- payload_b64.sig_b64 as registered
  client TEXT NOT NULL,
  payload TEXT NOT NULL,          -- the checked payload as JSON
  registered_at INTEGER NOT NULL
);
CREATE INDEX grants_by_client ON grants (client, registered_at);
CREATE TABLE revocations (
  value TEXT PRIMARY KEY,
  client TEXT NOT NULL,
  revoked_at INTEGER NOT NULL,
  registered_at INTEGER NOT NULL
);
CREATE INDEX revocations_by_client ON revocations (client);
CREATE TABLE stream_keys (
  stream TEXT NOT NULL,
  epoch INTEGER NOT NULL,
  record TEXT NOT NULL,
  registered_at INTEGER NOT NULL,
  PRIMARY KEY (stream, epoch)
);
CREATE TABLE wrapped_keys (
  stream TEXT NOT NULL,
  epoch INTEGER NOT NULL,
  client TEXT NOT NULL,
  wrapped TEXT NOT NULL,
  registered_at INTEGER NOT NULL,
  PRIMARY KEY (stream, epoch, client)
);
${EVENT_SCHEMA}
`;

// Stored byte counters live in separate tables created lazily so existing
// accounts pick them up without altering any existing table and a rollback to
// earlier code leaves them untouched.
const QUOTA_SCHEMA = `
CREATE TABLE IF NOT EXISTS quota_state (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  seq INTEGER NOT NULL,
  total_bytes INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS client_usage (
  sender TEXT PRIMARY KEY,
  bytes INTEGER NOT NULL,
  events INTEGER NOT NULL
);
`;

// Prune records, the newest for each client and stream (docs/protocol.md,
// "Pruning"). Created lazily, like the quota tables, so existing accounts
// pick it up without altering any existing table.
const PRUNE_SCHEMA = `
CREATE TABLE IF NOT EXISTS prunes (
  client TEXT NOT NULL,
  stream TEXT NOT NULL,
  value TEXT NOT NULL,            -- payload_b64.sig_b64 as registered
  registered_at INTEGER NOT NULL,
  PRIMARY KEY (client, stream)
);
`;

/** An authenticated request's client and the single grant that applies now. */
interface Caller {
  client: string;
  grant: GrantPayload;
}

type Meta = {
  account: string;
  created_at: number;
  seq: number;
  last_received: number;
};

type Accepted = { id: string; seq: number; received: number };
type Rejected = { id: string; code: string };

/** What each hibernating WebSocket remembers. */
interface Attachment {
  client: string;
  requests?: 1;
}

function isDevice(caller: Caller): boolean {
  return caller.grant.kind === "device";
}

function can(caller: Caller, stream: string, op: StreamOp): boolean {
  return grantAllows(caller.grant, stream, op);
}

/** Streams a grant allows reading: every stream, or the listed ones. */
function readableStreams(grant: GrantPayload): "*" | string[] {
  if (grant.streams["*"]?.includes("read")) return "*";
  const streams: string[] = [];
  for (const [stream, ops] of Object.entries(grant.streams)) {
    if (ops.includes("read")) streams.push(stream);
  }
  return streams;
}

function parseUint(value: string | null, name: string, fallback: number, max = Number.MAX_SAFE_INTEGER): number {
  if (value === null) return fallback;
  const n = /^\d{1,16}$/.test(value) ? Number(value) : NaN;
  if (!(n <= max)) throw new HttpError("bad_request", `bad ${name}`);
  return n;
}

function pathParam(value: string | undefined, pattern: RegExp, name: string): string {
  if (value === undefined || !pattern.test(value)) throw new HttpError("not_found", `bad ${name}`);
  return value;
}

function sendEvents(ws: WebSocket, envelopes: string[]): void {
  let batch: string[] = [];
  let size = 0;
  const flush = () => {
    if (batch.length > 0) ws.send(`{"t":"events","events":[${batch.join(",")}]}`);
    batch = [];
    size = 0;
  };
  for (const envelope of envelopes) {
    if (size + envelope.length > MAX_MESSAGE_BYTES) flush();
    batch.push(envelope);
    size += envelope.length + 1;
  }
  flush();
}

export class Account extends DurableObject<Env> {
  private sql = this.ctx.storage.sql;
  private meta: Meta | null;
  private packed = false;
  private readonly appendLimiter = new ClientAppendLimiter();
  /** `MAX_BACKLOG_BYTES`, as a field so a test can make it small. */
  maxBacklogBytes = MAX_BACKLOG_BYTES;
  /** Per-account limit overrides for tests (via `runInDurableObject`). */
  limitsOverride: Partial<AccountLimits> | null = null;

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    // The schema is only created when an account is, so a request for an
    // unknown account id leaves nothing behind.
    const created = this.sql.exec<{ name: string }>(
      "SELECT name FROM sqlite_master WHERE type = 'table' AND name IN ('meta','packed_v1')",
    ).toArray();
    this.meta = created.length > 0 ? this.sql.exec<Meta>("SELECT * FROM meta").one() : null;
    if (created.some(r => r.name === "packed_v1")) {
      const { seq, last_received } = new Packed(this.sql).head;
      this.meta = { ...this.meta!, seq, last_received };
      this.packed = true;
    }
  }

  // Operator-only binding RPC. Never routed by the public Worker. The account
  // must be named explicitly, including on rollback. The schema is the
  // durable switch, so removing a name never discards packed history.
  changeEventStore(account: string, packed: boolean): void {
    if (!this.meta || this.meta.account !== account ||
        !this.env.PACKED_ACCOUNTS.split(",").includes(account)) {
      throw new Error("account not selected");
    }
    this.convertStore(packed);
  }

  private convertStore(packed: boolean) {
    if (this.packed === packed) return;
    this.ctx.storage.transactionSync(() => {
      if (packed) {
        Packed.migrate(this.sql, this.meta!);
      } else {
        for (const stmt of EVENT_SCHEMA.split(";").map(s => s.trim()).filter(Boolean)) this.sql.exec(stmt);
        new Packed(this.sql).restoreLegacy();
        this.ensureQuotaCounters(this.meta!.seq);
      }
    });
    this.packed = packed;
  }

  override async fetch(request: Request): Promise<Response> {
    return handleErrors(() => this.route(request));
  }

  private async route(request: Request): Promise<Response> {
    const url = new URL(request.url);
    // ["v1", "accounts", account?, ...rest]
    const [, , account, ...rest] = url.pathname.split("/").slice(1);
    const method = request.method;
    const route = `${method} ${rest.map((p, i) => (i % 2 === 1 ? "_" : p)).join("/")}`;

    if (account === undefined) {
      if (method !== "POST") throw new HttpError("not_found", "no such route");
      return this.createAccount(request, url);
    }
    if (!this.meta || this.meta.account !== account) throw new HttpError("not_found", "no such account");

    const body = await readBody(request, route === "POST events" ? MAX_APPEND_BODY : MAX_BODY);
    const caller = await this.authenticate(request, url, body);

    switch (route) {
      case "GET ":
        return Response.json({ account: this.meta.account, roots: this.roots(), created_at: this.meta.created_at });
      case "GET grants":
        return this.listGrants();
      case "POST grants":
        return this.registerGrant(parseJsonObject(body));
      case "POST revocations":
        return this.registerRevocation(parseJsonObject(body));
      case "POST prunes":
        return this.registerPrune(caller, parseJsonObject(body));
      case "GET streams":
        return this.listStreams(caller);
      case "PUT streams/_/keys/_":
        return this.putStreamKey(caller, rest, parseJsonObject(body));
      case "PUT streams/_/keys/_/wrapped/_":
        return this.putWrapped(caller, rest, parseJsonObject(body));
      case "GET streams/_/keys/_/wrapped/_":
        return this.getWrapped(caller, rest);
      case "POST events":
        return this.append(caller, parseJsonObject(body));
      case "GET events":
        return this.read(caller, url);
      case "GET subscribe":
        return this.subscribe(request, caller, url);
    }
    throw new HttpError("not_found", "no such route");
  }

  // --- Authentication ------------------------------------------------------

  /**
   * Checks the request signature and returns the caller with its valid grants.
   * See "Request authentication" in docs/protocol.md.
   */
  private async authenticate(request: Request, url: URL, body: Uint8Array): Promise<Caller> {
    let client = request.headers.get("killjoy-client");
    let time = request.headers.get("killjoy-time");
    let sig = request.headers.get("killjoy-signature");
    let pathAndQuery = url.pathname + url.search;
    if (request.headers.get("upgrade")?.toLowerCase() === "websocket" && url.searchParams.has("killjoy_sig")) {
      const parsed = stripAuthQuery(url.pathname + url.search);
      client = parsed.client;
      time = parsed.time;
      sig = parsed.sig;
      pathAndQuery = parsed.pathAndQuery;
    }
    if (!client || !time || !sig) throw new HttpError("unauthenticated", "missing Killjoy-Client, Killjoy-Time or Killjoy-Signature");
    const now = Date.now();
    if (!/^\d{1,16}$/.test(time) || Math.abs(Number(time) - now) > MAX_CLOCK_SKEW_MS) {
      throw new HttpError("unauthenticated", "Killjoy-Time is more than 5 minutes from the relay's clock");
    }
    const grant = this.validGrant(client, now);
    if (!grant) throw new HttpError("unauthenticated", "client has no valid grant");
    const signature = b64decode(sig);
    const input = requestSigningInput(request.method, pathAndQuery, time, b64encode(await sha256(body)));
    if (!signature || !(await verifyEd25519(b64decode(grant.sign_key)!, signature, input))) {
      throw new HttpError("unauthenticated", "bad request signature");
    }
    // A grant may expire or be revoked during signature verification.
    const current = this.validGrant(client, Date.now());
    if (!current || current.sign_key !== grant.sign_key) throw new HttpError("unauthenticated", "grant changed");
    return { client, grant: current };
  }

  // --- Grants and their chains ---------------------------------------------
  //
  // Signatures are checked when a grant, revocation or stream key record is
  // registered, and only checked values are stored. Validity is re-evaluated
  // from stored data on every use, because it changes with time and
  // revocations.

  private readonly grantStore: GrantStore = {
    isRoot: (signKey) => this.isRoot(signKey),
    grantsFor: (client, at) =>
      this.sql
        .exec<{ payload: string; registered_at: number }>(
          "SELECT payload, registered_at FROM grants WHERE client = ? AND registered_at <= ? ORDER BY registered_at DESC, rowid DESC",
          client,
          at,
        )
        .toArray()
        .map((row) => ({ payload: JSON.parse(row.payload) as GrantPayload, registeredAt: row.registered_at })),
    revokedAt: (client, knownBefore) => {
      const row =
        knownBefore === undefined
          ? this.sql
              .exec<{ cutoff: number | null }>(
                "SELECT MIN(registered_at) AS cutoff FROM revocations WHERE client = ?",
                client,
              )
              .one()
          : this.sql
              .exec<{ cutoff: number | null }>(
                "SELECT MIN(registered_at) AS cutoff FROM revocations WHERE client = ? AND registered_at < ?",
                client,
                knownBefore,
              )
              .one();
      return row.cutoff;
    },
    firstV2At: () =>
      this.sql
        .exec<{ first: number | null }>(
          "SELECT MIN(registered_at) AS first FROM grants WHERE json_extract(payload, '$.v') = 2",
        )
        .one().first,
    firstGrant: (client) => {
      const row = this.sql
        .exec<{ payload: string }>(
          "SELECT payload FROM grants WHERE client = ? ORDER BY registered_at, rowid LIMIT 1",
          client,
        )
        .toArray()[0];
      return row === undefined ? null : (JSON.parse(row.payload) as GrantPayload);
    },
  };

  private roots(): string[] {
    return this.sql.exec<{ sign_key: string }>("SELECT sign_key FROM roots").toArray().map((r) => r.sign_key);
  }

  private isRoot(signKey: string): boolean {
    return this.sql.exec("SELECT 1 FROM roots WHERE sign_key = ?", signKey).toArray().length > 0;
  }

  /** Whether `client` is one of the account's roots. A root has only its root grant. */
  private isRootClient(client: string): boolean {
    return (
      this.sql
        .exec("SELECT 1 FROM grants g JOIN roots r ON r.sign_key = json_extract(g.payload, '$.sign_key') WHERE g.client = ? LIMIT 1", client)
        .toArray().length > 0
    );
  }

  /**
   * Whether `client` counts as revoked at time `t`. A revocation takes effect
   * when the relay registered it, whatever its `revoked_at` says: if it could
   * reach back, revoking the device that added a block would unmake the block.
   */
  private isRevoked(client: string, t: number): boolean {
    const cutoff = this.grantStore.revokedAt(client);
    return cutoff !== null && cutoff <= t;
  }

  /**
   * The single grant of `client` that applies at time `t`, or null.
   * Per docs/protocol.md, if several grants are valid at `t`, the most
   * recently registered one applies.
   */
  private validGrant(client: string, t: number, depth = 1): GrantPayload | null {
    return validGrantAt(this.grantStore, client, t, depth);
  }

  private issuingGrant(client: string, t: number, depth = 1): GrantPayload | null {
    return issuingGrantAt(this.grantStore, client, t, depth);
  }

  private listGrants(): Response {
    const grants = this.sql
      .exec<{ grant: string; registered_at: number }>(
        "SELECT value AS grant, registered_at FROM grants ORDER BY registered_at, rowid",
      )
      .toArray();
    const revocations = this.sql
      .exec<{ revocation: string; registered_at: number }>(
        "SELECT value AS revocation, registered_at FROM revocations ORDER BY registered_at, rowid",
      )
      .toArray();
    this.ensurePruneSchema();
    const prunes = this.sql
      .exec<{ prune: string; registered_at: number }>(
        "SELECT value AS prune, registered_at FROM prunes ORDER BY registered_at, rowid",
      )
      .toArray();
    return Response.json({ grants, revocations, prunes });
  }

  private async registerGrant(body: Record<string, unknown>): Promise<Response> {
    const grant = await parseGrant(body.grant);
    const p = grant.payload;
    if (p.v !== 2) throw new HttpError("bad_request", "version 1 grants are no longer registered");
    if (p.account !== this.meta!.account) throw new HttpError("bad_request", "grant is for another account");
    const existing = this.registeredAt("grants", grant.value);
    if (existing !== null) return Response.json({ registered_at: existing });

    const now = Date.now();
    const issuer = p.issuer === p.client ? p : this.issuingGrant(p.issuer, now, 2);
    if (!issuer) throw new HttpError("forbidden", "issuer has no valid grant that may issue");
    if (!(await grant.verify(issuer.sign_key))) throw new HttpError("forbidden", "grant signature does not verify");
    if (p.issuer !== p.client && this.isRoot(p.sign_key)) {
      throw new HttpError("forbidden", "a root holds its root grant and no other");
    }
    if (recasts(this.grantStore, p)) {
      throw new HttpError(
        "forbidden",
        "a client keeps the kind and person of its first grant; this grant gives it another",
      );
    }
    if (!mayIssueFor(issuer, p)) {
      throw new HttpError(
        "forbidden",
        "only a device of the same person, or a root with the person's signature, may issue this grant",
      );
    }
    if (this.isRevoked(p.client, now) || !grantChainValid(this.grantStore, p, now, now, 1)) {
      throw new HttpError("forbidden", "grant is expired, revoked, not a root, or its chain is too long");
    }
    this.sql.exec(
      "INSERT INTO grants (value, client, payload, registered_at) VALUES (?, ?, ?, ?)",
      grant.value,
      p.client,
      JSON.stringify(p),
      now,
    );
    return Response.json({ registered_at: now }, { status: 201 });
  }

  private async registerRevocation(body: Record<string, unknown>): Promise<Response> {
    const revocation = parseRevocation(body.revocation);
    const p = revocation.payload;
    if (p.account !== this.meta!.account) throw new HttpError("bad_request", "revocation is for another account");
    const existing = this.registeredAt("revocations", revocation.value);
    if (existing !== null) return Response.json({ registered_at: existing });

    const now = Date.now();
    const issuer = this.issuingGrant(p.issuer, now);
    if (!issuer) throw new HttpError("forbidden", "revocations must be issued by a device with a valid issuing grant");
    if (!(await revocation.verify(issuer.sign_key))) throw new HttpError("forbidden", "revocation signature does not verify");
    if (this.isRootClient(p.client) && !this.isRoot(issuer.sign_key)) {
      throw new HttpError("forbidden", "only a root may revoke a root");
    }
    this.sql.exec(
      "INSERT INTO revocations (value, client, revoked_at, registered_at) VALUES (?, ?, ?, ?)",
      revocation.value,
      p.client,
      p.revoked_at,
      now,
    );
    this.closeUnauthorizedSockets();
    return Response.json({ registered_at: now }, { status: 201 });
  }

  private registeredAt(table: "grants" | "revocations", value: string): number | null {
    const rows = this.sql
      .exec<{ registered_at: number }>(`SELECT registered_at FROM ${table} WHERE value = ?`, value)
      .toArray();
    return rows[0]?.registered_at ?? null;
  }

  // --- Accounts ------------------------------------------------------------

  private async createAccount(request: Request, url: URL): Promise<Response> {
    const bytes = await readBody(request, MAX_BODY);
    const body = parseJsonObject(bytes);
    const account = body.account;
    if (typeof account !== "string" || !ACCOUNT_ID.test(account)) throw new HttpError("bad_request", "bad account id");
    if (this.meta) throw new HttpError("conflict", "account exists");

    const required = this.env.SIGNUP_TOKEN;
    const ticketKeys = parseSignupTicketKeys(this.env.SIGNUP_TICKET_KEYS);
    let verifiedTicket: SignupTicketPayload | null = null;
    if (required || ticketKeys.length > 0) {
      let tokenMatches = false;
      if (required && typeof body.signup_token === "string") {
        const a = utf8.encode(body.signup_token);
        const b = utf8.encode(required);
        tokenMatches = a.byteLength === b.byteLength && crypto.subtle.timingSafeEqual(a, b);
      }
      if (!tokenMatches) {
        if (body.signup_ticket !== undefined && ticketKeys.length > 0) {
          const ticket = parseSignupTicket(body.signup_ticket);
          const ticketNow = Date.now();
          if (ticket.payload.relay !== url.origin) {
            throw new HttpError("forbidden", "signup ticket is for another relay");
          }
          if (ticket.payload.exp <= ticketNow) {
            throw new HttpError("forbidden", "signup ticket has expired");
          }
          let sigOk = false;
          for (const key of ticketKeys) {
            if (await ticket.verify(key)) {
              sigOk = true;
              break;
            }
          }
          if (!sigOk) {
            throw new HttpError("forbidden", "signup ticket signature does not verify");
          }
          verifiedTicket = ticket.payload;
        } else {
          throw new HttpError("forbidden", "signup token does not match");
        }
      }
    }

    const root = await parseGrant(body.root_grant);
    const p = root.payload;
    if (p.v !== 2) throw new HttpError("bad_request", "version 1 grants are no longer registered");
    if (p.account !== account) throw new HttpError("bad_request", "root grant is for another account");
    if (p.issuer !== p.client) throw new HttpError("bad_request", "root grant must be self-issued");
    if (!p.person_signed) throw new HttpError("bad_request", "root grant must carry its person's signature");
    const now = Date.now();
    if (p.expires_at !== null && p.expires_at <= now) throw new HttpError("bad_request", "root grant has expired");
    if (!(await root.verify(p.sign_key))) throw new HttpError("forbidden", "root grant signature does not verify");

    // The request is signed by the root key.
    const client = request.headers.get("killjoy-client");
    const time = request.headers.get("killjoy-time") ?? "";
    const sig = b64decode(request.headers.get("killjoy-signature") ?? "");
    if (client !== p.client) throw new HttpError("unauthenticated", "request must be signed by the root key");
    if (!/^\d{1,16}$/.test(time) || Math.abs(Number(time) - now) > MAX_CLOCK_SKEW_MS) {
      throw new HttpError("unauthenticated", "Killjoy-Time is more than 5 minutes from the relay's clock");
    }
    const input = requestSigningInput("POST", url.pathname + url.search, time, b64encode(await sha256(bytes)));
    if (!sig || !(await verifyEd25519(b64decode(p.sign_key)!, sig, input))) {
      throw new HttpError("unauthenticated", "bad request signature");
    }
    // Two creations for one id can race across the awaits above.
    if (this.meta) throw new HttpError("conflict", "account exists");

    // Mark the signup ticket spent only after the request and grant passed,
    // so a malformed request or existing account id does not burn it.
    if (verifiedTicket) {
      const fresh = await this.env.PAIRING.getByName(`ticket:${verifiedTicket.jti}`).consumeTicket(verifiedTicket.exp);
      if (!fresh) throw new HttpError("forbidden", "signup ticket has already been used");
      if (this.meta) throw new HttpError("conflict", "account exists");
    }

    this.ctx.storage.transactionSync(() => {
      for (const statement of SCHEMA.split(";").map((s) => s.trim()).filter(Boolean)) this.sql.exec(statement);
      for (const statement of QUOTA_SCHEMA.split(";").map((s) => s.trim()).filter(Boolean)) this.sql.exec(statement);
      this.sql.exec("INSERT INTO meta (account, created_at, seq, last_received) VALUES (?, ?, 0, ?)", account, now, now);
      this.sql.exec("INSERT INTO quota_state (id, seq, total_bytes) VALUES (1, 0, 0)");
      this.sql.exec("INSERT INTO roots (sign_key) VALUES (?)", p.sign_key);
      this.sql.exec(
        "INSERT INTO grants (value, client, payload, registered_at) VALUES (?, ?, ?, ?)",
        root.value,
        p.client,
        JSON.stringify(p),
        now,
      );
    });
    this.meta = { account, created_at: now, seq: 0, last_received: now };
    if (this.env.PACKED_ACCOUNTS.split(",").includes(account)) this.convertStore(true);
    return Response.json({ account, roots: [p.sign_key], created_at: now }, { status: 201 });
  }

  // --- Stream keys -----------------------------------------------------------

  private streamPath(rest: string[]): { stream: string; epoch: number } {
    const stream = pathParam(rest[1], STREAM_ID, "stream id");
    const epoch = parseUint(rest[3] ?? null, "epoch", NaN, MAX_EPOCH);
    return { stream, epoch };
  }

  private announced(stream: string, epoch: number): boolean {
    return this.sql.exec("SELECT 1 FROM stream_keys WHERE stream = ? AND epoch = ?", stream, epoch).toArray().length > 0;
  }

  private async putStreamKey(caller: Caller, rest: string[], body: Record<string, unknown>): Promise<Response> {
    if (!isDevice(caller)) throw new HttpError("forbidden", "only devices may announce stream keys");
    const { stream, epoch } = this.streamPath(rest);
    const record = parseStreamKey(body.record);
    const p = record.payload;
    if (p.account !== this.meta!.account || p.stream !== stream || p.epoch !== epoch) {
      throw new HttpError("bad_request", "record does not match the account, stream or epoch in the path");
    }
    const existing = this.sql
      .exec<{ record: string; registered_at: number }>(
        "SELECT record, registered_at FROM stream_keys WHERE stream = ? AND epoch = ?",
        stream,
        epoch,
      )
      .toArray()[0];
    if (existing) {
      if (existing.record !== record.value) throw new HttpError("conflict", "this epoch already has a different key");
      return Response.json({ registered_at: existing.registered_at });
    }
    const now = Date.now();
    const issuer = this.issuingGrant(p.issuer, now);
    if (!issuer) throw new HttpError("forbidden", "record issuer has no valid grant that may issue");
    if (!(await record.verify(issuer.sign_key))) throw new HttpError("forbidden", "record signature does not verify");
    if (this.announced(stream, epoch)) throw new HttpError("conflict", "this epoch already has a key");
    this.sql.exec(
      "INSERT INTO stream_keys (stream, epoch, record, registered_at) VALUES (?, ?, ?, ?)",
      stream,
      epoch,
      record.value,
      now,
    );
    return Response.json({ registered_at: now }, { status: 201 });
  }

  private listStreams(caller: Caller): Response {
    const streams = this.sql
      .exec<{ stream: string; epoch: number; record: string }>(
        "SELECT stream, epoch, record FROM stream_keys ORDER BY stream, epoch",
      )
      .toArray()
      .filter((s) => can(caller, s.stream, "read") || can(caller, s.stream, "append"));
    return Response.json({ streams });
  }

  private putWrapped(caller: Caller, rest: string[], body: Record<string, unknown>): Response {
    if (!isDevice(caller)) throw new HttpError("forbidden", "only devices may store wrapped keys");
    const { stream, epoch } = this.streamPath(rest);
    const client = pathParam(rest[5], CLIENT_ID, "client id");
    const wrapped = body.wrapped;
    const bytes = typeof wrapped === "string" ? b64decode(wrapped) : null;
    if (!bytes || bytes.length === 0) throw new HttpError("bad_request", "wrapped must be base64url");
    if (bytes.length > MAX_WRAPPED_BYTES) throw new HttpError("too_large", "wrapped key is too large");
    if (!this.announced(stream, epoch)) throw new HttpError("not_found", "stream epoch has not been announced");
    const now = Date.now();
    this.sql.exec(
      `INSERT INTO wrapped_keys (stream, epoch, client, wrapped, registered_at) VALUES (?, ?, ?, ?, ?)
       ON CONFLICT (stream, epoch, client) DO UPDATE SET wrapped = excluded.wrapped, registered_at = excluded.registered_at`,
      stream,
      epoch,
      client,
      wrapped as string,
      now,
    );
    return Response.json({ registered_at: now });
  }

  private getWrapped(caller: Caller, rest: string[]): Response {
    const { stream, epoch } = this.streamPath(rest);
    const client = pathParam(rest[5], CLIENT_ID, "client id");
    if (caller.client !== client && !isDevice(caller)) {
      throw new HttpError("forbidden", "only the reader or a device may fetch a wrapped key");
    }
    const row = this.sql
      .exec<{ wrapped: string }>(
        "SELECT wrapped FROM wrapped_keys WHERE stream = ? AND epoch = ? AND client = ?",
        stream,
        epoch,
        client,
      )
      .toArray()[0];
    if (!row) throw new HttpError("not_found", "no wrapped key");
    return Response.json({ wrapped: row.wrapped });
  }

  // --- Events ----------------------------------------------------------------

  private limits(): AccountLimits {
    const base = accountLimits(this.env as unknown as Record<string, unknown>);
    return this.limitsOverride ? { ...base, ...this.limitsOverride } : base;
  }

  /**
   * Ensures `quota_state` and `client_usage` exist and match `metaSeq`.
   * Backfills from `events` on first use for an existing account or after a
   * rollback where earlier code appended without updating the counters.
   */
  private ensureQuotaCounters(metaSeq: number): number {
    for (const statement of QUOTA_SCHEMA.split(";").map((s) => s.trim()).filter(Boolean)) {
      this.sql.exec(statement);
    }
    const state = this.sql
      .exec<{ seq: number; total_bytes: number }>("SELECT seq, total_bytes FROM quota_state WHERE id = 1")
      .toArray()[0];
    if (state && state.seq === metaSeq) return state.total_bytes;

    this.sql.exec("DELETE FROM client_usage");
    this.sql.exec(
      `INSERT INTO client_usage (sender, bytes, events)
       SELECT sender, COALESCE(SUM(LENGTH(CAST(envelope AS BLOB))), 0), COUNT(*)
       FROM events
       GROUP BY sender`,
    );
    const total = this.sql
      .exec<{ total: number }>("SELECT COALESCE(SUM(bytes), 0) AS total FROM client_usage")
      .one().total;
    this.sql.exec(
      `INSERT INTO quota_state (id, seq, total_bytes) VALUES (1, ?, ?)
       ON CONFLICT (id) DO UPDATE SET seq = excluded.seq, total_bytes = excluded.total_bytes`,
      metaSeq,
      total,
    );
    return total;
  }

  // --- Pruning ---------------------------------------------------------------

  private ensurePruneSchema(): void {
    this.sql.exec(PRUNE_SCHEMA.trim());
  }

  /**
   * Whether `client` counts towards the share of apps and agents: its first
   * grant, which fixes its kind (`recasts`), is of another kind than
   * `device`. A later grant of another kind, registered before the relay
   * refused them, changes nothing: counting it would let another member's
   * device move one of this person's devices into the apps' share.
   */
  private isLimited(client: string): boolean {
    const first = this.grantStore.firstGrant(client);
    return first !== null && first.kind !== "device";
  }

  /** What the account's apps and agents store together. Call after `ensureQuotaCounters`. */
  private limitedBytes(): number {
    return this.sql
      .exec<{ bytes: number }>(
        `SELECT COALESCE(SUM(bytes), 0) AS bytes FROM client_usage WHERE sender IN
           (SELECT g.client FROM grants g
              WHERE json_extract(g.payload, '$.kind') != 'device'
                AND g.rowid = (SELECT f.rowid FROM grants f WHERE f.client = g.client
                                 ORDER BY f.registered_at, f.rowid LIMIT 1))`,
      )
      .one().bytes;
  }

  /** What the client and the account have stored, as the quotas count it. */
  private storedBytes(client: string): { client_bytes: number; account_bytes: number } {
    if (this.packed) {
      const store = new Packed(this.sql);
      return { client_bytes: store.head.usage[client]?.bytes ?? 0, account_bytes: store.total() };
    }
    const account_bytes = this.ensureQuotaCounters(this.meta!.seq);
    const row = this.sql
      .exec<{ bytes: number }>("SELECT bytes FROM client_usage WHERE sender = ?", client)
      .toArray()[0];
    return { client_bytes: row?.bytes ?? 0, account_bytes };
  }

  /**
   * Registers a prune record and deletes what it asks for (docs/protocol.md,
   * "Pruning"). Without `issuer`, the caller's own events in one stream below
   * `before`, among those received at least `pruneMinAgeMs` ago, and the
   * caller's `replaced` rows as old: the relay can't tell which stream is
   * which, so devices check the stream named against the account secret.
   * With `issuer`, a revoked app's or agent's events in its own `ext` stream,
   * whatever their age: that stream's id is derived from the client, so the
   * relay checks it itself.
   */
  private async registerPrune(caller: Caller, body: Record<string, unknown>): Promise<Response> {
    const prune = parsePrune(body.prune);
    const p = prune.payload;
    const clearing = p.issuer !== undefined;
    if (p.account !== this.meta!.account) throw new HttpError("bad_request", "prune is for another account");
    if ((p.issuer ?? p.client) !== caller.client) {
      throw new HttpError("forbidden", "a client may prune only its own events, or clear as the record's issuer");
    }
    if (!canIssue(caller.grant)) throw new HttpError("forbidden", "only a device that may issue may prune");
    if (clearing) {
      if (!this.isRevoked(p.client, Date.now())) {
        throw new HttpError("forbidden", "only a revoked client's stream may be cleared");
      }
      if (!this.onlyLimited(p.client)) {
        throw new HttpError("forbidden", "only an app's or agent's stream may be cleared");
      }
      if (p.stream !== (await extStreamFor(p.account, p.client))) {
        throw new HttpError("forbidden", "a clearing record may name only the client's own ext stream");
      }
    }
    this.ensurePruneSchema();
    const existing = this.sql
      .exec<{ registered_at: number }>("SELECT registered_at FROM prunes WHERE value = ?", prune.value)
      .toArray()[0];
    if (existing) {
      return Response.json({
        registered_at: existing.registered_at,
        events: 0,
        bytes: 0,
        tombstones: 0,
        ...this.storedBytes(caller.client),
      });
    }
    if (Math.abs(p.issued_at - Date.now()) > MAX_CLOCK_SKEW_MS) {
      throw new HttpError("bad_request", "prune issued_at is more than 5 minutes from the relay's clock");
    }
    if (!(await prune.verify(caller.grant.sign_key))) throw new HttpError("forbidden", "prune signature does not verify");

    const limits = this.limits();
    let answer!: Record<string, number>;
    this.ctx.storage.transactionSync(() => {
      const meta = this.meta!;
      // A clearing record may reach past the head: its client is revoked
      // and can't add more, so a device can ask for everything without
      // knowing the head.
      if (p.before < 1 || (!clearing && p.before > meta.seq + 1)) {
        throw new HttpError("bad_request", "prune before must be between 1 and one past the newest seq");
      }
      const now = Date.now();
      // Nothing a block depends on lives in a revoked client's own `ext`
      // stream, so clearing it has no age floor.
      const cutoff = clearing ? Number.MAX_SAFE_INTEGER : now - limits.pruneMinAgeMs;
      if (this.packed) {
        answer = { registered_at: now, ...new Packed(this.sql).prune(p.client, p.stream, p.before, cutoff, clearing) };
      } else {
        let accountBytes = this.ensureQuotaCounters(meta.seq);
        const gone = this.sql
          .exec<{ events: number; bytes: number }>(
            `SELECT COUNT(*) AS events, COALESCE(SUM(LENGTH(CAST(envelope AS BLOB))), 0) AS bytes
             FROM events WHERE stream = ? AND sender = ? AND seq < ? AND received <= ?`,
            p.stream,
            p.client,
            p.before,
            cutoff,
          )
          .one();
        if (gone.events > 0) {
          this.sql.exec(
            "DELETE FROM events WHERE stream = ? AND sender = ? AND seq < ? AND received <= ?",
            p.stream,
            p.client,
            p.before,
            cutoff,
          );
          this.sql.exec(
            "UPDATE client_usage SET bytes = bytes - ?, events = events - ? WHERE sender = ?",
            gone.bytes,
            gone.events,
            p.client,
          );
          accountBytes -= gone.bytes;
          this.sql.exec("UPDATE quota_state SET total_bytes = ? WHERE id = 1", accountBytes);
        }
        const tombstones = clearing
          ? this.sql.exec("DELETE FROM replaced WHERE sender = ? AND stream = ?", p.client, p.stream).rowsWritten
          : this.sql.exec("DELETE FROM replaced WHERE sender = ? AND received <= ?", p.client, cutoff).rowsWritten;
        const client = this.sql
          .exec<{ bytes: number }>("SELECT bytes FROM client_usage WHERE sender = ?", p.client)
          .toArray()[0];
        answer = {
          registered_at: now,
          events: gone.events,
          bytes: gone.bytes,
          tombstones,
          client_bytes: client?.bytes ?? 0,
          account_bytes: accountBytes,
        };
      }
      this.sql.exec(
        `INSERT INTO prunes (client, stream, value, registered_at) VALUES (?, ?, ?, ?)
         ON CONFLICT (client, stream) DO UPDATE SET value = excluded.value, registered_at = excluded.registered_at`,
        p.client,
        p.stream,
        prune.value,
        now,
      );
    });
    return Response.json(answer, { status: 201 });
  }

  /** Whether `client` has grants and every one of them is an app's or an agent's. */
  private onlyLimited(client: string): boolean {
    const row = this.sql
      .exec<{ grants: number; devices: number }>(
        `SELECT COUNT(*) AS grants, COALESCE(SUM(json_extract(payload, '$.kind') = 'device'), 0) AS devices
         FROM grants WHERE client = ?`,
        client,
      )
      .one();
    return row.grants > 0 && row.devices === 0;
  }

  private async append(caller: Caller, body: Record<string, unknown>): Promise<Response> {
    const events = body.events;
    if (!Array.isArray(events)) throw new HttpError("bad_request", "events must be an array");
    if (events.length > MAX_EVENTS_PER_APPEND) {
      throw new HttpError("too_large", `at most ${MAX_EVENTS_PER_APPEND} events per append`);
    }

    const limits = this.limits();
    const retryAfter = this.appendLimiter.take(
      caller.client,
      events.length,
      Date.now(),
      limits.appendRateEvents,
      limits.appendRateWindowMs,
    );
    if (retryAfter !== null) {
      throw new HttpError("rate_limited", "client append rate limit exceeded", retryAfter);
    }

    // Check each event. Signature checks are async, so they all happen before
    // the synchronous write below.
    const rejected: Rejected[] = [];
    const checked: Array<{ index: number; envelope: Envelope }> = [];
    for (const [index, raw] of events.entries()) {
      const id = typeof raw?.id === "string" ? raw.id : "";
      let envelope: Envelope;
      try {
        envelope = parseEnvelope(raw);
      } catch {
        rejected.push({ id, code: "bad_request" });
        continue;
      }
      if (utf8.encode(JSON.stringify(envelope)).byteLength > MAX_ENVELOPE_BYTES) {
        rejected.push({ id, code: "too_large" });
      } else if (envelope.sender !== caller.client || !can(caller, envelope.stream, "append")) {
        rejected.push({ id, code: "forbidden" });
      } else if (!(await verifyEvent(envelope, caller.grant.sign_key))) {
        rejected.push({ id, code: "forbidden" });
      } else {
        checked.push({ index, envelope });
      }
    }

    const current = this.validGrant(caller.client, Date.now());
    if (!current || current.sign_key !== caller.grant.sign_key) {
      throw new HttpError("unauthenticated", "grant changed");
    }
    for (const { envelope } of checked) {
      if (!grantAllows(current, envelope.stream, "append")) throw new HttpError("forbidden", "grant changed");
    }
    const accepted: Accepted[] = [];
    const fresh: Array<{ stream: string; json: string }> = [];
    // Work on a copy of meta, so a failed transaction leaves memory and storage in step.
    const meta = { ...this.meta! };
    // Apps and agents hold one share of the account and devices the rest, so
    // nothing an app or agent stores can stop a device sending
    // (docs/relay.md, "Limits and defaults").
    const limited = this.isLimited(caller.client);
    const maxClient = limited ? limits.maxLimitedClientBytes : limits.maxClientBytes;
    const limitedShare = Math.min(limits.maxLimitedBytes, limits.maxAccountBytes);
    const deviceShare = limits.maxAccountBytes - limitedShare;
    this.ctx.storage.transactionSync(() => {
      const now = Math.max(Date.now(), meta.last_received);
      const store = this.packed ? new Packed(this.sql) : null;
      store?.prepare(checked.map(item => item.envelope));
      let accountBytes = store ? store.total() : this.ensureQuotaCounters(meta.seq);
      let limitedBytes = store ? store.total(client => this.isLimited(client)) : this.limitedBytes();
      const clientRow = store ? store.head.usage[caller.client] : this.sql
        .exec<{ bytes: number; events: number }>(
          "SELECT bytes, events FROM client_usage WHERE sender = ?",
          caller.client,
        )
        .toArray()[0];
      let clientBytes = clientRow?.bytes ?? 0;
      let clientEvents = clientRow?.events ?? 0;

      for (const { envelope: e } of checked) {
        const prior = store ? store.prior(e.id) : this.sql
          .exec<{ stream: string; sender: string; seq: number; received: number }>(
            `SELECT stream, sender, seq, received FROM events WHERE id = ?
             UNION ALL SELECT stream, sender, seq, received FROM replaced WHERE id = ?`,
            e.id,
            e.id,
          )
          .toArray()[0];
        if (prior) {
          if (prior.stream === e.stream && prior.sender === e.sender) {
            accepted.push({ id: e.id, seq: prior.seq, received: prior.received });
          } else {
            rejected.push({ id: e.id, code: "conflict" });
          }
          continue;
        }
        if (!this.announced(e.stream, e.epoch)) {
          rejected.push({ id: e.id, code: "not_found" });
          continue;
        }
        let old: { id: string; seq: number; received: number; bytes: number; replace?: () => void } | undefined;
        if (e.slot !== undefined) {
          old = store ? store.slot(e) : this.sql
            .exec<{ id: string; seq: number; received: number; bytes: number }>(
              `SELECT id, seq, received, LENGTH(CAST(envelope AS BLOB)) AS bytes
               FROM events WHERE stream = ? AND sender = ? AND slot = ?`,
              e.stream,
              e.sender,
              e.slot,
            )
            .toArray()[0];
        }
        const seq = meta.seq + 1;
        const json = JSON.stringify({ ...e, seq, received: now });
        const newBytes = utf8.encode(json).byteLength;
        const delta = newBytes - (old?.bytes ?? 0);
        // Only net growth is checked against quotas, so slot replacements that
        // don't grow storage (heartbeats, contributions) still work when full.
        if (delta > 0) {
          if (clientBytes + delta > maxClient) {
            throw new HttpError(
              "quota_exceeded",
              limited
                ? `this app or agent has used its storage on the relay (${maxClient} bytes)`
                : `this device has used its storage on the relay (${maxClient} bytes)`,
              undefined,
              "client",
            );
          }
          if (limited && limitedBytes + delta > limitedShare) {
            throw new HttpError(
              "quota_exceeded",
              `the account's apps and agents have used their share of its storage (${limitedShare} bytes); ` +
                "revoking apps and agents that are no longer used frees it, and devices are not affected",
              undefined,
              "limited",
            );
          }
          if (!limited && accountBytes - limitedBytes + delta > deviceShare) {
            throw new HttpError(
              "quota_exceeded",
              `the account's devices have used their share of its storage (${deviceShare} bytes)`,
              undefined,
              "devices",
            );
          }
        }
        if (store) {
          old?.replace?.();
          store.add({ ...e, seq, received: now });
        } else if (old) {
          // The slot lookup fixed stream, sender and slot. Move that row to
          // the new sequence without a separate delete, retaining the old
          // receipt for retries, including retries later in this batch.
          this.sql.exec(
            "UPDATE events SET seq = ?, id = ?, received = ?, envelope = ? WHERE seq = ?",
            seq,
            e.id,
            now,
            json,
            old.seq,
          );
          this.sql.exec(
            "INSERT INTO replaced (id, stream, sender, seq, received) VALUES (?, ?, ?, ?, ?)",
            old.id,
            e.stream,
            e.sender,
            old.seq,
            old.received,
          );
        } else {
          this.sql.exec(
            "INSERT INTO events (seq, id, stream, sender, slot, received, envelope) VALUES (?, ?, ?, ?, ?, ?, ?)",
            seq,
            e.id,
            e.stream,
            e.sender,
            e.slot ?? null,
            now,
            json,
          );
        }
        if (!old) clientEvents += 1;
        meta.seq = seq;
        clientBytes += delta;
        accountBytes += delta;
        if (limited) limitedBytes += delta;
        accepted.push({ id: e.id, seq, received: now });
        fresh.push({ stream: e.stream, json });
      }
      if (fresh.length === 0) return;
      meta.last_received = now;
      if (store) {
        store.head.seq = meta.seq;
        store.head.last_received = now;
        store.head.usage[caller.client] = { bytes: clientBytes, events: clientEvents };
        store.save();
        return;
      }
      this.sql.exec("UPDATE meta SET seq = ?, last_received = ?", meta.seq, meta.last_received);
      // Equal-size replacements still advance both sequence watermarks.
      if (clientBytes !== clientRow?.bytes || clientEvents !== clientRow?.events) {
        this.sql.exec(
          `INSERT INTO client_usage (sender, bytes, events) VALUES (?, ?, ?)
           ON CONFLICT (sender) DO UPDATE SET bytes = excluded.bytes, events = excluded.events`,
          caller.client,
          clientBytes,
          clientEvents,
        );
      }
      this.sql.exec("UPDATE quota_state SET seq = ?, total_bytes = ? WHERE id = 1", meta.seq, accountBytes);
    });
    this.meta = meta;

    this.broadcast(fresh);
    return Response.json({ accepted, rejected });
  }

  /** Selects events after `after` in the given streams (all when "*"), oldest first. */
  private *eventsAfter(after: number, streams: "*" | string[], limit: number) {
    if (this.packed) {
      yield* new Packed(this.sql).after(after, streams, limit);
      return;
    }
    // A capped backlog or read can stop early. Drain bounded chunks before
    // yielding so an unfinished statement cannot lock a later conversion.
    const filter = streams === "*" ? "" : "AND stream IN (SELECT value FROM json_each(?))";
    const args = streams === "*" ? [] : [JSON.stringify(streams)];
    while (limit > 0) {
      const count = Math.min(limit, 64);
      const rows = this.sql.exec<{ seq: number; envelope: string }>(
        `SELECT seq, envelope FROM events WHERE seq > ? ${filter} ORDER BY seq LIMIT ?`,
        after, ...args, count,
      ).toArray();
      yield* rows;
      if (rows.length < count) break;
      after = rows.at(-1)!.seq;
      limit -= count;
    }
  }

  private read(caller: Caller, url: URL): Response {
    const after = parseUint(url.searchParams.get("after"), "after", 0);
    const limit = Math.min(parseUint(url.searchParams.get("limit"), "limit", MAX_READ_LIMIT), MAX_READ_LIMIT);
    if (limit === 0) throw new HttpError("bad_request", "limit must be at least 1");
    const requested = url.searchParams.getAll("stream");
    for (const stream of requested) {
      if (!STREAM_ID.test(stream)) throw new HttpError("bad_request", "bad stream id");
      if (!can(caller, stream, "read")) throw new HttpError("forbidden", `may not read ${stream}`);
    }
    const streams = requested.length > 0 ? requested : readableStreams(caller.grant);

    const events: string[] = [];
    let next = after;
    let size = 0;
    let more = false;
    if (streams === "*" || streams.length > 0) {
      for (const row of this.eventsAfter(after, streams, limit + 1)) {
        if (events.length === limit || (events.length > 0 && size + row.envelope.length > MAX_READ_BYTES)) {
          more = true;
          break;
        }
        events.push(row.envelope);
        size += row.envelope.length;
        next = row.seq;
      }
    }
    return new Response(`{"events":[${events.join(",")}],"next":${next},"more":${more}}`, {
      headers: { "content-type": "application/json" },
    });
  }

  // --- Subscribe -------------------------------------------------------------

  private subscribe(request: Request, caller: Caller, url: URL): Response {
    if (request.headers.get("upgrade")?.toLowerCase() !== "websocket") {
      throw new HttpError("bad_request", "expected a WebSocket upgrade");
    }
    const after = parseUint(url.searchParams.get("after"), "after", 0);
    const [client, server] = Object.values(new WebSocketPair()) as [WebSocket, WebSocket];
    this.ctx.acceptWebSocket(server, [caller.client]);
    const requests = this.socketRequestsEnabled() ? 1 : undefined;
    server.serializeAttachment({ client: caller.client, requests } satisfies Attachment);
    // Nothing below awaits, so no append can slip between the backlog and live events.
    server.send(JSON.stringify({ t: "hello", now: Date.now(), head: this.meta!.seq, requests }));
    const streams = readableStreams(caller.grant);
    if (streams === "*" || streams.length > 0) {
      const backlog = this.eventsAfter(after, streams, Number.MAX_SAFE_INTEGER);
      let batch: string[] = [];
      let size = 0;
      let more = false;
      for (const row of backlog) {
        if (size > 0 && size + row.envelope.length > this.maxBacklogBytes) {
          more = true;
          break;
        }
        size += row.envelope.length;
        batch.push(row.envelope);
        if (batch.length === 1000) {
          sendEvents(server, batch);
          batch = [];
        }
      }
      sendEvents(server, batch);
      if (more) server.close(CLOSE_RESUME, "more backlog: subscribe again after the last event");
    }
    return new Response(null, { status: 101, webSocket: client });
  }

  /** Sends newly appended events to every subscriber that may read them. */
  private broadcast(fresh: Array<{ stream: string; json: string }>): void {
    if (fresh.length === 0) return;
    const now = Date.now();
    const grantsByClient = new Map<string, GrantPayload | null>();
    for (const ws of this.ctx.getWebSockets()) {
      const { client } = ws.deserializeAttachment() as Attachment;
      let grant = grantsByClient.get(client);
      if (grant === undefined) {
        grant = this.validGrant(client, now);
        grantsByClient.set(client, grant);
      }
      if (grant === null) {
        ws.close(4003, "client no longer has a valid grant");
        continue;
      }
      const readable = fresh.filter((e) => grantAllows(grant, e.stream, "read"));
      sendEvents(
        ws,
        readable.map((e) => e.json),
      );
    }
  }

  private closeUnauthorizedSockets(): void {
    const now = Date.now();
    for (const ws of this.ctx.getWebSockets()) {
      const { client } = ws.deserializeAttachment() as Attachment;
      if (this.validGrant(client, now) === null) ws.close(4003, "client no longer has a valid grant");
    }
  }

  private socketRequestsEnabled() {
    return !!this.meta && this.env.SOCKET_ACCOUNTS.split(",").includes(this.meta.account);
  }

  private readonly busy = new WeakSet<WebSocket>();

  private async socketRequest(ws: WebSocket, frame: Record<string, unknown>) {
    const { id, op, time, signature, body } = frame;
    const { client, requests } = ws.deserializeAttachment() as Attachment;
    if (typeof id !== "number" || !Number.isInteger(id) || id < 1 || id > 0xffffffff ||
        (op !== "events" && op !== "grants" && op !== "streams") ||
        typeof body !== "string" || (op !== "events" && body !== "") ||
        typeof time !== "number" || !Number.isSafeInteger(time) ||
        typeof signature !== "string" || !/^[a-zA-Z0-9_-]{86}$/.test(signature)) {
      ws.close(1008, "invalid request frame");
      return;
    }
    const fallback = JSON.stringify({ t: "result", id, status: 0, body: "" });
    if (!requests || !this.socketRequestsEnabled() || this.busy.has(ws)) {
      ws.send(fallback);
      return;
    }
    this.busy.add(ws);
    try {
      // Neither caller, account, method nor URL is supplied by the frame.
      // Reuse the exact HTTP signing inputs, route checks and response bodies.
      const request = new Request(`https://relay.invalid/v1/accounts/${this.meta!.account}/${op}`, {
        method: op === "events" ? "POST" : "GET",
        headers: { "killjoy-client": client, "killjoy-time": String(time), "killjoy-signature": signature },
        body: op === "events" ? body : undefined,
      });
      const response = await this.fetch(request);
      const text = await response.text();
      if (ws.readyState !== WebSocket.OPEN) return;
      if (response.ok && !this.validGrant(client, Date.now())) {
        ws.close(4003, "client no longer has a valid grant");
        return;
      }
      const result = JSON.stringify({
        t: "result", id, status: response.status, body: text,
        retry_after: response.headers.get("retry-after") ?? undefined,
      });
      ws.send(utf8.encode(result).length > MAX_MESSAGE_BYTES ? fallback : result);
      // Only one failed signature per authenticated connection. Reconnects
      // go through the Worker's normal per-address authentication limiter.
      if (response.status === 401) ws.close(1008, "request authentication failed");
    } finally {
      this.busy.delete(ws);
    }
  }

  override async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    if (typeof message === "string" && (message.length > MAX_MESSAGE_BYTES ||
        utf8.encode(message).length > MAX_MESSAGE_BYTES)) {
      ws.close(1009, "frame too large");
      return;
    }
    let parsed: unknown;
    try {
      parsed = typeof message === "string" ? JSON.parse(message) : null;
    } catch {
      parsed = null;
    }
    if ((parsed as { t?: unknown } | null)?.t === "request") {
      return this.socketRequest(ws, parsed as Record<string, unknown>);
    }
    if ((parsed as { t?: unknown } | null)?.t !== "ping") return;
    const { client } = ws.deserializeAttachment() as Attachment;
    if (this.validGrant(client, Date.now()) === null) {
      ws.close(4003, "client no longer has a valid grant");
      return;
    }
    ws.send(JSON.stringify({ t: "pong", now: Date.now() }));
  }

  /**
   * Answers the client's close frame with one of its own, which completes the
   * closing handshake. Without it a client sees its own close as an abnormal
   * 1006 once its runtime gives up waiting, about 12 seconds later in Node.
   */
  override async webSocketClose(ws: WebSocket, code: number, reason: string): Promise<void> {
    // Only 1000 and 3000–4999 may be sent; 1005 ("no code given") and the
    // like are answered with a plain 1000.
    const reply = code === 1000 || (code >= 3000 && code <= 4999) ? code : 1000;
    try {
      ws.close(reply, reply === code ? reason : "");
    } catch {
      // Already closed, for example by the runtime's own reply.
    }
  }

  override async webSocketError(ws: WebSocket): Promise<void> {
    try {
      ws.close(1011, "websocket error");
    } catch {
      // Already closed.
    }
  }
}
