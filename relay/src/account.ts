// One Durable Object per account. It holds the account's roots, grants,
// revocations, stream keys, wrapped keys and events, and serves every
// /v1/accounts/{a}/... route. Appends, seq assignment and slot replacement run
// inside it, so they are serialized.

import { DurableObject } from "cloudflare:workers";
import { b64decode, b64encode, sha256, utf8 } from "./encoding";
import { HttpError, handleErrors, parseJsonObject, readBody } from "./http";
import {
  ACCOUNT_ID,
  CLIENT_ID,
  type Envelope,
  type GrantPayload,
  MAX_CHAIN,
  MAX_CLOCK_SKEW_MS,
  MAX_ENVELOPE_BYTES,
  MAX_EPOCH,
  MAX_EVENTS_PER_APPEND,
  MAX_READ_LIMIT,
  STREAM_ID,
  type StreamOp,
  grantAllows,
  parseEnvelope,
  parseGrant,
  parseRevocation,
  parseStreamKey,
  requestSigningInput,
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
CREATE TABLE replaced (
  id TEXT PRIMARY KEY,
  stream TEXT NOT NULL,
  sender TEXT NOT NULL,
  seq INTEGER NOT NULL,
  received INTEGER NOT NULL
);
`;

/** An authenticated request's client and its grants that are valid now. */
interface Caller {
  client: string;
  grants: GrantPayload[];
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
}

function isDevice(caller: Caller): boolean {
  return caller.grants.some((g) => g.kind === "device");
}

function can(caller: Caller, stream: string, op: StreamOp): boolean {
  return caller.grants.some((g) => grantAllows(g, stream, op));
}

/** Streams a set of grants allows reading: every stream, or the listed ones. */
function readableStreams(grants: GrantPayload[]): "*" | string[] {
  if (grants.some((g) => g.streams["*"]?.includes("read"))) return "*";
  const streams = new Set<string>();
  for (const g of grants) {
    for (const [stream, ops] of Object.entries(g.streams)) if (ops.includes("read")) streams.add(stream);
  }
  return [...streams];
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

  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    // The schema is only created when an account is, so a request for an
    // unknown account id leaves nothing behind.
    const created = this.sql.exec("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'meta'").toArray();
    this.meta = created.length > 0 ? this.sql.exec<Meta>("SELECT * FROM meta").one() : null;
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
    let client = request.headers.get("mast-client");
    let time = request.headers.get("mast-time");
    let sig = request.headers.get("mast-signature");
    let pathAndQuery = url.pathname + url.search;
    if (request.headers.get("upgrade")?.toLowerCase() === "websocket" && url.searchParams.has("mast_sig")) {
      client = url.searchParams.get("mast_client");
      time = url.searchParams.get("mast_time");
      sig = url.searchParams.get("mast_sig");
      // The three parameters are left out of the signed path; the rest keep
      // their order and encoding.
      const kept = url.search
        .slice(1)
        .split("&")
        .filter((p) => !["mast_client", "mast_time", "mast_sig"].includes(p.split("=")[0]!));
      pathAndQuery = url.pathname + (kept.length > 0 ? `?${kept.join("&")}` : "");
    }
    if (!client || !time || !sig) throw new HttpError("unauthenticated", "missing Mast-Client, Mast-Time or Mast-Signature");
    const now = Date.now();
    if (!/^\d{1,16}$/.test(time) || Math.abs(Number(time) - now) > MAX_CLOCK_SKEW_MS) {
      throw new HttpError("unauthenticated", "Mast-Time is more than 5 minutes from the relay's clock");
    }
    const grants = this.validGrants(client, now);
    if (grants.length === 0) throw new HttpError("unauthenticated", "client has no valid grant");
    const signature = b64decode(sig);
    const input = requestSigningInput(request.method, pathAndQuery, time, b64encode(await sha256(body)));
    if (!signature || !(await verifyEd25519(b64decode(grants[0]!.sign_key)!, signature, input))) {
      throw new HttpError("unauthenticated", "bad request signature");
    }
    return { client, grants };
  }

  // --- Grants and their chains ---------------------------------------------
  //
  // Signatures are checked when a grant, revocation or stream key record is
  // registered, and only checked values are stored. Validity is re-evaluated
  // from stored data on every use, because it changes with time and
  // revocations.

  private roots(): string[] {
    return this.sql.exec<{ sign_key: string }>("SELECT sign_key FROM roots").toArray().map((r) => r.sign_key);
  }

  private isRoot(signKey: string): boolean {
    return this.sql.exec("SELECT 1 FROM roots WHERE sign_key = ?", signKey).toArray().length > 0;
  }

  /**
   * Whether `client` counts as revoked at time `t`. A revocation takes effect
   * at its `revoked_at`, or when the relay registered it if that is earlier,
   * so a revoked device can't backdate one.
   */
  private isRevoked(client: string, t: number): boolean {
    const { cutoff } = this.sql
      .exec<{ cutoff: number | null }>(
        "SELECT MIN(min(revoked_at, registered_at)) AS cutoff FROM revocations WHERE client = ?",
        client,
      )
      .one();
    return cutoff !== null && cutoff <= t;
  }

  /**
   * The grants of `client` that are valid at time `t`. A grant is valid if its
   * client isn't revoked, it hasn't expired, and either it is a root grant
   * whose key is one of the account's roots, or its issuer held a valid
   * issuing device grant at the time this grant was registered. So grants a
   * device registered before it was revoked stay valid.
   */
  private validGrants(client: string, t: number, depth = 1): GrantPayload[] {
    if (depth > MAX_CHAIN || this.isRevoked(client, t)) return [];
    const rows = this.sql
      .exec<{ payload: string; registered_at: number }>(
        "SELECT payload, registered_at FROM grants WHERE client = ? AND registered_at <= ? ORDER BY registered_at",
        client,
        t,
      )
      .toArray();
    return rows
      .map((row) => ({ grant: JSON.parse(row.payload) as GrantPayload, registeredAt: row.registered_at }))
      .filter(({ grant, registeredAt }) => this.chainValid(grant, registeredAt, t, depth))
      .map(({ grant }) => grant);
  }

  /** Validity of one grant (expiry and chain; revocation is checked by the caller). */
  private chainValid(grant: GrantPayload, registeredAt: number, t: number, depth: number): boolean {
    if (grant.expires_at !== null && grant.expires_at <= t) return false;
    if (grant.issuer === grant.client) return this.isRoot(grant.sign_key);
    return this.issuingGrants(grant.issuer, registeredAt, depth + 1).length > 0;
  }

  private issuingGrants(client: string, t: number, depth = 1): GrantPayload[] {
    return this.validGrants(client, t, depth).filter((g) => g.issue && g.kind === "device");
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
    return Response.json({ grants, revocations });
  }

  private async registerGrant(body: Record<string, unknown>): Promise<Response> {
    const grant = await parseGrant(body.grant);
    const p = grant.payload;
    if (p.account !== this.meta!.account) throw new HttpError("bad_request", "grant is for another account");
    const existing = this.registeredAt("grants", grant.value);
    if (existing !== null) return Response.json({ registered_at: existing });

    const now = Date.now();
    const signKey = p.issuer === p.client ? p.sign_key : this.issuingGrants(p.issuer, now, 2)[0]?.sign_key;
    if (signKey === undefined) throw new HttpError("forbidden", "issuer has no valid grant that may issue");
    if (!(await grant.verify(signKey))) throw new HttpError("forbidden", "grant signature does not verify");
    if (this.isRevoked(p.client, now) || !this.chainValid(p, now, now, 1)) {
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
    const issuer = this.validGrants(p.issuer, now).find((g) => g.kind === "device");
    if (!issuer) throw new HttpError("forbidden", "revocations must be issued by a device with a valid grant");
    if (!(await revocation.verify(issuer.sign_key))) throw new HttpError("forbidden", "revocation signature does not verify");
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
    if (required) {
      const given = typeof body.signup_token === "string" ? body.signup_token : "";
      const a = utf8.encode(given);
      const b = utf8.encode(required);
      if (a.byteLength !== b.byteLength || !crypto.subtle.timingSafeEqual(a, b)) {
        throw new HttpError("forbidden", "signup token does not match");
      }
    }

    const root = await parseGrant(body.root_grant);
    const p = root.payload;
    if (p.account !== account) throw new HttpError("bad_request", "root grant is for another account");
    if (p.issuer !== p.client) throw new HttpError("bad_request", "root grant must be self-issued");
    const now = Date.now();
    if (p.expires_at !== null && p.expires_at <= now) throw new HttpError("bad_request", "root grant has expired");
    if (!(await root.verify(p.sign_key))) throw new HttpError("forbidden", "root grant signature does not verify");

    // The request is signed by the root key.
    const client = request.headers.get("mast-client");
    const time = request.headers.get("mast-time") ?? "";
    const sig = b64decode(request.headers.get("mast-signature") ?? "");
    if (client !== p.client) throw new HttpError("unauthenticated", "request must be signed by the root key");
    if (!/^\d{1,16}$/.test(time) || Math.abs(Number(time) - now) > MAX_CLOCK_SKEW_MS) {
      throw new HttpError("unauthenticated", "Mast-Time is more than 5 minutes from the relay's clock");
    }
    const input = requestSigningInput("POST", url.pathname + url.search, time, b64encode(await sha256(bytes)));
    if (!sig || !(await verifyEd25519(b64decode(p.sign_key)!, sig, input))) {
      throw new HttpError("unauthenticated", "bad request signature");
    }
    // Two creations for one id can race across the awaits above.
    if (this.meta) throw new HttpError("conflict", "account exists");

    this.ctx.storage.transactionSync(() => {
      for (const statement of SCHEMA.split(";").map((s) => s.trim()).filter(Boolean)) this.sql.exec(statement);
      this.sql.exec("INSERT INTO meta (account, created_at, seq, last_received) VALUES (?, ?, 0, ?)", account, now, now);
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
    const issuer = this.issuingGrants(p.issuer, now)[0];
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

  private async append(caller: Caller, body: Record<string, unknown>): Promise<Response> {
    const events = body.events;
    if (!Array.isArray(events)) throw new HttpError("bad_request", "events must be an array");
    if (events.length > MAX_EVENTS_PER_APPEND) {
      throw new HttpError("too_large", `at most ${MAX_EVENTS_PER_APPEND} events per append`);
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
      } else if (!(await verifyEvent(envelope, caller.grants[0]!.sign_key))) {
        rejected.push({ id, code: "forbidden" });
      } else {
        checked.push({ index, envelope });
      }
    }

    const accepted: Accepted[] = [];
    const fresh: Array<{ stream: string; json: string }> = [];
    // Work on a copy of meta, so a failed transaction leaves memory and storage in step.
    const meta = { ...this.meta! };
    this.ctx.storage.transactionSync(() => {
      const now = Math.max(Date.now(), meta.last_received);
      for (const { envelope: e } of checked) {
        const prior = this.sql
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
        if (e.slot !== undefined) {
          const old = this.sql
            .exec<{ id: string; seq: number; received: number }>(
              "SELECT id, seq, received FROM events WHERE stream = ? AND sender = ? AND slot = ?",
              e.stream,
              e.sender,
              e.slot,
            )
            .toArray()[0];
          if (old) {
            this.sql.exec("DELETE FROM events WHERE seq = ?", old.seq);
            this.sql.exec(
              "INSERT INTO replaced (id, stream, sender, seq, received) VALUES (?, ?, ?, ?, ?)",
              old.id,
              e.stream,
              e.sender,
              old.seq,
              old.received,
            );
          }
        }
        const seq = ++meta.seq;
        const json = JSON.stringify({ ...e, seq, received: now });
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
        accepted.push({ id: e.id, seq, received: now });
        fresh.push({ stream: e.stream, json });
      }
      meta.last_received = now;
      this.sql.exec("UPDATE meta SET seq = ?, last_received = ?", meta.seq, meta.last_received);
    });
    this.meta = meta;

    this.broadcast(fresh);
    return Response.json({ accepted, rejected });
  }

  /** Selects events after `after` in the given streams (all when "*"), oldest first. */
  private eventsAfter(after: number, streams: "*" | string[], limit: number) {
    return streams === "*"
      ? this.sql.exec<{ seq: number; envelope: string }>(
          "SELECT seq, envelope FROM events WHERE seq > ? ORDER BY seq LIMIT ?",
          after,
          limit,
        )
      : this.sql.exec<{ seq: number; envelope: string }>(
          `SELECT seq, envelope FROM events
           WHERE seq > ? AND stream IN (SELECT value FROM json_each(?)) ORDER BY seq LIMIT ?`,
          after,
          JSON.stringify(streams),
          limit,
        );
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
    const streams = requested.length > 0 ? requested : readableStreams(caller.grants);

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
    server.serializeAttachment({ client: caller.client } satisfies Attachment);
    // Nothing below awaits, so no append can slip between the backlog and live events.
    server.send(JSON.stringify({ t: "hello", now: Date.now(), head: this.meta!.seq }));
    const streams = readableStreams(caller.grants);
    if (streams === "*" || streams.length > 0) {
      const backlog = this.eventsAfter(after, streams, Number.MAX_SAFE_INTEGER);
      let batch: string[] = [];
      for (const row of backlog) {
        batch.push(row.envelope);
        if (batch.length === 1000) {
          sendEvents(server, batch);
          batch = [];
        }
      }
      sendEvents(server, batch);
    }
    return new Response(null, { status: 101, webSocket: client });
  }

  /** Sends newly appended events to every subscriber that may read them. */
  private broadcast(fresh: Array<{ stream: string; json: string }>): void {
    if (fresh.length === 0) return;
    const now = Date.now();
    const grantsByClient = new Map<string, GrantPayload[]>();
    for (const ws of this.ctx.getWebSockets()) {
      const { client } = ws.deserializeAttachment() as Attachment;
      let grants = grantsByClient.get(client);
      if (!grants) {
        grants = this.validGrants(client, now);
        grantsByClient.set(client, grants);
      }
      if (grants.length === 0) {
        ws.close(4003, "client no longer has a valid grant");
        continue;
      }
      const readable = fresh.filter((e) => grants.some((g) => grantAllows(g, e.stream, "read")));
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
      if (this.validGrants(client, now).length === 0) ws.close(4003, "client no longer has a valid grant");
    }
  }

  override async webSocketMessage(ws: WebSocket, message: string | ArrayBuffer): Promise<void> {
    let parsed: unknown;
    try {
      parsed = typeof message === "string" ? JSON.parse(message) : null;
    } catch {
      parsed = null;
    }
    if ((parsed as { t?: unknown } | null)?.t !== "ping") return;
    const { client } = ws.deserializeAttachment() as Attachment;
    if (this.validGrants(client, Date.now()).length === 0) {
      ws.close(4003, "client no longer has a valid grant");
      return;
    }
    ws.send(JSON.stringify({ t: "pong", now: Date.now() }));
  }
}
