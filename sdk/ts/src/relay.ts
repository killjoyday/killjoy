// The relay client: one typed method per endpoint of "Relay API" in
// docs/protocol.md, over `fetch`, and the subscription over WebSocket. It is
// transport only: it signs requests and checks the shape of responses, and
// knows nothing about keys beyond the identity it signs with.

import { fromUtf8, utf8 } from "./encoding.ts";
import { KilljoyError, RelayError, isRelayErrorCode } from "./errors.ts";
import { Envelope } from "./event.ts";
import { ACCOUNT_ID, EVENT_ID, STREAM_ID } from "./ids.ts";
import type { Identity } from "./keys.ts";
import { authHeaders, signRequest, signWebSocketRequest, type RequestAuth } from "./request.ts";
import { type Infer, type Schema, U32_MAX, array, boolean, integer, object, pattern, string } from "./schema.ts";

const time = () => integer(0, Number.MAX_SAFE_INTEGER);
const seq = () => integer(0, Number.MAX_SAFE_INTEGER);

const TimeResponse = object("TimeResponse", { now: time() });
const Registered = object("Registered", { registered_at: time() });
const Nothing = object("Nothing", {});
const BoxResponse = object("BoxResponse", { box: string() });

export const AccountInfo = object("AccountInfo", {
  account: pattern(ACCOUNT_ID, "an account id"),
  /** base64url Ed25519 public keys of the account's roots. */
  roots: array(string()),
  created_at: time(),
});
export type AccountInfo = Infer<typeof AccountInfo>;

export const GrantsResponse = object("GrantsResponse", {
  grants: array(object("RegisteredGrant", { grant: string(), registered_at: time() })),
  revocations: array(object("RegisteredRevocation", { revocation: string(), registered_at: time() })),
});
export type GrantsResponse = Infer<typeof GrantsResponse>;

export const StreamKeyRecord = object("StreamKeyRecord", {
  stream: pattern(STREAM_ID, "a stream id"),
  epoch: integer(0, U32_MAX),
  record: string(),
});
export type StreamKeyRecord = Infer<typeof StreamKeyRecord>;

const StreamsResponse = object("StreamsResponse", { streams: array(StreamKeyRecord) });
const WrappedKeyResponse = object("WrappedKeyResponse", { wrapped: string() });

export const AppendResponse = object("AppendResponse", {
  accepted: array(object("AcceptedEvent", { id: pattern(EVENT_ID, "an event id"), seq: seq(), received: time() })),
  /** `code` is one of the relay's error codes; see "Relay API" for what each means here. */
  rejected: array(object("RejectedEvent", { id: string(), code: string() })),
});
export type AppendResponse = Infer<typeof AppendResponse>;

export const EventsPage = object("EventsPage", {
  events: array(Envelope),
  /** The `seq` of the last event returned, or `after` if none. */
  next: seq(),
  /** Whether more events follow. */
  more: boolean(),
});
export type EventsPage = Infer<typeof EventsPage>;

/** Estimated difference between the relay's clock and the local clock. */
export interface ClockOffset {
  /** `relay_time - local_time`. Positive means the relay's clock is ahead. */
  offsetMs: number;
  /** Round-trip time of the `GET /v1/time` request. */
  rttMs: number;
  relayNow: number;
}

export type FetchLike = (input: string, init?: RequestInit) => Promise<Response>;

/** The part of a WebSocket the SDK uses. The standard `WebSocket` satisfies it. */
export interface WebSocketLike {
  send(data: string): void;
  close(code?: number, reason?: string): void;
  addEventListener(type: "open" | "message" | "close" | "error", listener: (event: any) => void): void;
}

export interface RelayClientOptions {
  /** Base URL of the relay, such as `https://relay.example`. */
  baseUrl: string;
  /** The client to sign requests as. */
  identity: Identity;
  /** Defaults to the global `fetch`. */
  fetch?: FetchLike | undefined;
  /** Opens a WebSocket for a `ws:` or `wss:` URL. Defaults to the global `WebSocket`. */
  webSocket?: ((url: string) => WebSocketLike) | undefined;
  /** The local clock. Defaults to `Date.now`. */
  now?: (() => number) | undefined;
}

export interface RelaySubscribeOptions {
  /** Deliver events with `seq` greater than this. Defaults to 0: everything readable. */
  after?: number;
  /** Called with each batch, oldest first. A batch is delivered once, also across reconnects. */
  onEvents: (events: Envelope[]) => void;
  /** Called after each (re)connect with the relay's clock and its newest `seq`. */
  onHello?: (hello: { now: number; head: number }) => void;
  /** Called when the connection drops and will be retried after `retryInMs`. */
  onDisconnect?: (error: KilljoyError, retryInMs: number) => void;
  /** How often to ping. The connection is replaced if nothing arrives for two intervals. */
  pingIntervalMs?: number;
  initialBackoffMs?: number;
  maxBackoffMs?: number;
}

/** A subscription that reconnects by itself and resumes after the last event it delivered. */
export interface RelaySubscription {
  /** The `seq` of the last event delivered: where a new subscription should resume. */
  readonly after: number;
  /** Stops the subscription. `ended` then resolves with `undefined`. */
  close(): void;
  /**
   * Resolves when the subscription stops for good: `undefined` after
   * `close()`, or the error that ended it (code `revoked` when the relay no
   * longer accepts this client). Dropped connections don't end it.
   */
  readonly ended: Promise<KilljoyError | undefined>;
}

/** The relay closes a subscription with this code when the client has no valid grant. */
export const CLOSE_NO_GRANT = 4003;

/**
 * The relay closes a subscription with this code after sending a large
 * backlog. The client connects again right away, after the last `seq` it
 * received.
 */
export const CLOSE_RESUME = 4008;

/** How far ahead of the local clock a relay's `received` may be: the relay's own limit on a request's time. */
export const MAX_STAMP_AHEAD_MS = 5 * 60_000;

/** The last `seq` and `received` a client has accepted from the relay. */
export interface Stamps {
  after: number;
  /** The newest `received`, or `undefined` before the first event. */
  newest: number | undefined;
}

/**
 * Checks the relay's stamps on events it delivered, oldest first: each has
 * `seq` and `received`, `seq` rises strictly from `stamps.after`, `received`
 * never falls, and no `received` is more than five minutes ahead of the
 * local clock. Returns the stamps after the last event, or throws
 * `invalid_response`. Without these checks a relay could put a block off by
 * stamping it far ahead, or let an allow skip a block's delay by stamping it
 * in the past.
 */
export function checkStamps(events: readonly Envelope[], stamps: Stamps, localNow: number): Stamps {
  let { after, newest } = stamps;
  for (const event of events) {
    const { seq, received } = event;
    if (seq === undefined || received === undefined) {
      throw new KilljoyError("invalid_response", `event ${event.id} has no seq or received`);
    }
    if (seq <= after) throw new KilljoyError("invalid_response", `event ${event.id} has seq ${seq}, not after ${after}`);
    if (newest !== undefined && received < newest) {
      throw new KilljoyError("invalid_response", `event ${event.id} (seq ${seq}) is stamped earlier than the event before it`);
    }
    checkNotAhead(event.id, received, localNow);
    after = seq;
    newest = received;
  }
  return { after, newest };
}

function checkNotAhead(id: string, received: number, localNow: number): void {
  if (received - localNow > MAX_STAMP_AHEAD_MS) {
    throw new KilljoyError("invalid_response", `event ${id} is stamped ${Math.round((received - localNow) / 1000)} s in the future`);
  }
}

/** Upper bound on a parsed `Retry-After` header so a misbehaving server can't stall callers. */
const MAX_RETRY_AFTER_MS = 5 * 60_000;
/** Automatic retries on HTTP 429 inside `RelayClient.#send`. */
const MAX_RATE_LIMIT_RETRIES = 2;
const DEFAULT_RATE_LIMIT_WAIT_MS = 1_000;
const MAX_AUTO_RETRY_WAIT_MS = 60_000;

/** Parses an HTTP `Retry-After` header (delta-seconds or HTTP-date) to milliseconds. */
export function parseRetryAfterMs(header: string | null, nowMs: number): number | undefined {
  if (!header) return undefined;
  const trimmed = header.trim();
  if (trimmed === "") return undefined;
  if (/^\d{1,12}$/.test(trimmed)) {
    return Math.min(Number(trimmed) * 1_000, MAX_RETRY_AFTER_MS);
  }
  const dateMs = Date.parse(trimmed);
  if (!Number.isFinite(dateMs)) return undefined;
  return Math.min(Math.max(0, dateMs - nowMs), MAX_RETRY_AFTER_MS);
}

function delayMs(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

interface SendOptions {
  body?: unknown;
  /** Sign the request. False only for the clock and the pairing mailbox. */
  auth?: boolean;
  /** Automatically wait and retry on HTTP 429. Defaults to true. */
  retryRateLimit?: boolean;
}

// Owned by a RelayClient, shared with its subscription. One in-flight
// request keeps the queue bounded. A busy or old peer uses HTTP.
class SocketRequests {
  #active: { prefix: string; socket: WebSocketLike } | undefined;
  #id = 0;
  #pending: { socket: WebSocketLike; id: number; finish: (r?: Response) => void } | undefined;

  offer(account: string, socket: WebSocketLike): void {
    this.#active = { prefix: `/v1/accounts/${account}/`, socket };
  }

  drop(socket: WebSocketLike | undefined): void {
    if (this.#active?.socket === socket) this.#active = undefined;
    if (this.#pending && this.#pending.socket === socket) this.#pending.finish();
  }

  result(socket: WebSocketLike, frame: Record<string, unknown>): void {
    const pending = this.#pending;
    if (!pending || socket !== pending.socket || frame.id !== pending.id) return;
    const { status, body, retry_after } = frame;
    if (typeof status !== "number" || !Number.isInteger(status) || status < 200 || status > 599 ||
        status === 204 || status === 205 || status === 304 ||
        typeof body !== "string") {
      pending.finish();
      return;
    }
    const headers = new Headers();
    if (typeof retry_after === "string" && /^\d+$/.test(retry_after)) headers.set("retry-after", retry_after);
    pending.finish(new Response(body, { status, headers }));
  }

  call(method: string, path: string, auth: RequestAuth, bytes?: Uint8Array): Promise<Response | undefined> | undefined {
    if (!this.#active || this.#pending || this.#id >= 0xffffffff || (bytes?.length ?? 0) > 512 * 1024) return;
    const { prefix, socket } = this.#active;
    if (!path.startsWith(prefix)) return;
    const op = path.slice(prefix.length);
    if (!(method === "POST" && op === "events") && !(method === "GET" && (op === "grants" || op === "streams"))) return;
    const id = ++this.#id;
    const frame = JSON.stringify({
      t: "request", id, op, time: auth.time, signature: auth.signature, body: bytes ? fromUtf8(bytes) : "",
    });
    if (utf8(frame).length > 512 * 1024) return;
    return new Promise(resolve => {
      const finish = (response?: Response) => {
        clearTimeout(timer);
        this.#pending = undefined;
        resolve(response);
      };
      const timer = setTimeout(() => finish(), 3000);
      this.#pending = { socket, id, finish };
      try {
        socket.send(frame);
      } catch {
        finish();
      }
    });
  }
}

export class RelayClient {
  readonly baseUrl: string;
  readonly identity: Identity;
  readonly #requests = new SocketRequests();
  readonly #origin: string;
  readonly #basePath: string;
  readonly #fetch: FetchLike;
  readonly #webSocket: (url: string) => WebSocketLike;
  readonly #localNow: () => number;
  /** `relay_time - local_time`, as last measured. */
  offsetMs = 0;

  constructor(options: RelayClientOptions) {
    let url: URL;
    try {
      url = new URL(options.baseUrl);
    } catch {
      throw new KilljoyError("invalid_argument", `not a URL: ${options.baseUrl}`);
    }
    if (url.protocol !== "http:" && url.protocol !== "https:") {
      throw new KilljoyError("invalid_argument", `relay base URL must be http or https, got ${url.protocol}`);
    }
    this.#origin = url.origin;
    this.#basePath = url.pathname.replace(/\/+$/, "");
    this.baseUrl = this.#origin + this.#basePath;
    this.identity = options.identity;
    // Bound late, so a test or a platform can replace the globals.
    this.#fetch = options.fetch ?? ((input, init) => globalThis.fetch(input, init));
    this.#webSocket = options.webSocket ?? ((target) => new globalThis.WebSocket(target));
    this.#localNow = options.now ?? Date.now;
  }

  /** The current time on the relay's clock, as far as this client knows it. */
  now(): number {
    return this.#localNow() + this.offsetMs;
  }

  // --- The clock and the pairing mailbox: not signed ---------------------------

  /** `GET /time`. */
  async time(): Promise<number> {
    return (await this.#send("GET", "/v1/time", TimeResponse, { auth: false })).now;
  }

  /** Measures the relay's clock against the local one and remembers the difference. */
  async syncClock(): Promise<ClockOffset> {
    const before = this.#localNow();
    const relayNow = await this.time();
    const rttMs = this.#localNow() - before;
    this.offsetMs = Math.round(relayNow - (before + rttMs / 2));
    return { offsetMs: this.offsetMs, rttMs, relayNow };
  }

  /** `PUT /pairings/{id}/request`. */
  async putPairingRequest(pairingId: string, box: string): Promise<void> {
    await this.#send("PUT", `/v1/pairings/${pairingId}/request`, Nothing, { auth: false, body: { box } });
  }

  /** `GET /pairings/{id}/request`. Fails with `not_found` until it is written. */
  async getPairingRequest(pairingId: string): Promise<string> {
    return (await this.#send("GET", `/v1/pairings/${pairingId}/request`, BoxResponse, { auth: false })).box;
  }

  /** `PUT /pairings/{id}/response`. */
  async putPairingResponse(pairingId: string, box: string): Promise<void> {
    await this.#send("PUT", `/v1/pairings/${pairingId}/response`, Nothing, { auth: false, body: { box } });
  }

  /** `GET /pairings/{id}/response`. Fails with `not_found` until it is written. */
  async getPairingResponse(pairingId: string): Promise<string> {
    return (await this.#send("GET", `/v1/pairings/${pairingId}/response`, BoxResponse, { auth: false })).box;
  }

  // --- Accounts, grants and revocations ----------------------------------------

  /** `POST /accounts`. Signed by the root key, whose self-issued grant is `rootGrant`. */
  async createAccount(account: string, rootGrant: string, signupToken?: string, signupTicket?: string): Promise<AccountInfo> {
    const body = {
      account,
      root_grant: rootGrant,
      ...(signupToken === undefined ? {} : { signup_token: signupToken }),
      ...(signupTicket === undefined ? {} : { signup_ticket: signupTicket }),
    };
    return this.#send("POST", "/v1/accounts", AccountInfo, { body });
  }

  /** `GET /accounts/{a}`. */
  async getAccount(account: string): Promise<AccountInfo> {
    return this.#send("GET", `/v1/accounts/${account}`, AccountInfo);
  }

  /** Single-shot `GET /accounts/{a}` used by `Subscription` to probe why a socket failed. */
  probeAccount(account: string): Promise<AccountInfo> {
    return this.#send("GET", `/v1/accounts/${account}`, AccountInfo, { retryRateLimit: false });
  }

  /** `POST /accounts/{a}/grants`. Returns the relay's `registered_at`. */
  async registerGrant(account: string, grant: string): Promise<number> {
    return (await this.#send("POST", `/v1/accounts/${account}/grants`, Registered, { body: { grant } })).registered_at;
  }

  /** `GET /accounts/{a}/grants`: every grant and revocation, in registration order. */
  async listGrants(account: string): Promise<GrantsResponse> {
    return this.#send("GET", `/v1/accounts/${account}/grants`, GrantsResponse);
  }

  /** `POST /accounts/{a}/revocations`. Returns the relay's `registered_at`. */
  async registerRevocation(account: string, revocation: string): Promise<number> {
    const path = `/v1/accounts/${account}/revocations`;
    return (await this.#send("POST", path, Registered, { body: { revocation } })).registered_at;
  }

  // --- Stream keys -------------------------------------------------------------

  /** `PUT /accounts/{a}/streams/{s}/keys/{epoch}`. Devices only. */
  async putStreamKey(account: string, stream: string, epoch: number, record: string): Promise<number> {
    const path = `/v1/accounts/${account}/streams/${stream}/keys/${epoch}`;
    return (await this.#send("PUT", path, Registered, { body: { record } })).registered_at;
  }

  /** `GET /accounts/{a}/streams`: every epoch of every stream the caller may append to or read. */
  async listStreams(account: string): Promise<StreamKeyRecord[]> {
    return (await this.#send("GET", `/v1/accounts/${account}/streams`, StreamsResponse)).streams;
  }

  /** `PUT /accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}`. Devices only. */
  async putWrappedKey(account: string, stream: string, epoch: number, client: string, wrapped: string): Promise<number> {
    const path = `/v1/accounts/${account}/streams/${stream}/keys/${epoch}/wrapped/${client}`;
    return (await this.#send("PUT", path, Registered, { body: { wrapped } })).registered_at;
  }

  /** `GET /accounts/{a}/streams/{s}/keys/{epoch}/wrapped/{client}`. `client` defaults to the caller. */
  async getWrappedKey(account: string, stream: string, epoch: number, client = this.identity.client): Promise<string> {
    const path = `/v1/accounts/${account}/streams/${stream}/keys/${epoch}/wrapped/${client}`;
    return (await this.#send("GET", path, WrappedKeyResponse)).wrapped;
  }

  // --- Events --------------------------------------------------------------------

  /** `POST /accounts/{a}/events`: appends up to 256 events. Check `rejected`. */
  async appendEvents(account: string, events: Envelope[]): Promise<AppendResponse> {
    const response = await this.#send("POST", `/v1/accounts/${account}/events`, AppendResponse, { body: { events } });
    // A relay that stamps an event ahead could keep it from counting, on the
    // client that made it too.
    const now = this.#localNow();
    for (const { id, received } of response.accepted) checkNotAhead(id, received, now);
    return response;
  }

  /**
   * `GET /accounts/{a}/events`: events with `seq > after` in streams the
   * caller may read, oldest first. Naming a stream the caller may not read
   * is `forbidden`.
   */
  async fetchEvents(
    account: string,
    params: { after?: number; limit?: number; streams?: string[] } = {},
  ): Promise<EventsPage> {
    const query = [`after=${params.after ?? 0}`];
    if (params.limit !== undefined) query.push(`limit=${params.limit}`);
    for (const stream of params.streams ?? []) query.push(`stream=${encodeURIComponent(stream)}`);
    const page = await this.#send("GET", `/v1/accounts/${account}/events?${query.join("&")}`, EventsPage);
    checkStamps(page.events, { after: params.after ?? 0, newest: undefined }, this.#localNow());
    return page;
  }

  /**
   * `GET /accounts/{a}/subscribe`: the backlog after `after`, then live
   * events. The subscription reconnects with backoff when the connection
   * drops and resumes after the last event it delivered.
   */
  subscribe(account: string, options: RelaySubscribeOptions): RelaySubscription {
    return new Subscription(this, account, options, this.#webSocket, this.#requests);
  }

  /** The local clock, which the relay's stamps are checked against. */
  localNow(): number {
    return this.#localNow();
  }

  /** The `ws:` or `wss:` URL of a signed subscribe request. */
  subscribeUrl(account: string, after: number): string {
    const path = `${this.#basePath}/v1/accounts/${account}/subscribe?after=${after}`;
    return this.#origin.replace(/^http/, "ws") + signWebSocketRequest(this.identity, path, this.now());
  }

  // --- Transport -----------------------------------------------------------------

  async #send<T>(method: string, path: string, schema: Schema<T, any>, options: SendOptions = {}): Promise<T> {
    let clockSynced = false;
    for (let attempt = 0; ; ) {
      try {
        return await this.#sendOnce(method, path, schema, options);
      } catch (error) {
        if (!(error instanceof RelayError)) throw error;
        // Honour HTTP 429 + Retry-After with bounded automatic retries.
        if (
          options.retryRateLimit !== false &&
          (error.relayCode === "rate_limited" || error.status === 429) &&
          attempt < MAX_RATE_LIMIT_RETRIES
        ) {
          const waitMs = error.retryAfterMs ?? DEFAULT_RATE_LIMIT_WAIT_MS * (attempt + 1);
          if (waitMs <= MAX_AUTO_RETRY_WAIT_MS) {
            attempt += 1;
            await delayMs(waitMs);
            continue;
          }
        }
        // A refused signature can mean this clock is far from the relay's.
        // Measure the difference once and try again if that was it.
        if (clockSynced || options.auth === false || error.relayCode !== "unauthenticated") throw error;
        clockSynced = true;
        const before = this.offsetMs;
        try {
          await this.syncClock();
        } catch {
          throw error;
        }
        if (Math.abs(this.offsetMs - before) < 1_000) throw error;
      }
    }
  }

  async #sendOnce<T>(method: string, path: string, schema: Schema<T, any>, options: SendOptions): Promise<T> {
    const pathAndQuery = this.#basePath + path;
    const body = options.body === undefined ? undefined : utf8(JSON.stringify(options.body));
    const headers: Record<string, string> = {};
    if (body) headers["Content-Type"] = "application/json";
    let socket: Promise<Response | undefined> | undefined;
    if (options.auth !== false) {
      const auth = signRequest(this.identity, method, pathAndQuery, this.now(), body);
      Object.assign(headers, authHeaders(auth));
      socket = this.#requests.call(method, pathAndQuery, auth, body);
    }
    let response: Response;
    let bytes: Uint8Array;
    try {
      response = (socket && await socket) ?? await this.#fetch(this.#origin + pathAndQuery, {
        method,
        headers,
        ...(body ? { body: body as Uint8Array<ArrayBuffer> } : {}),
      });
      bytes = new Uint8Array(await response.arrayBuffer());
    } catch (error) {
      throw new KilljoyError("transport", `${method} ${path} failed: ${error instanceof Error ? error.message : error}`, {
        cause: error,
      });
    }
    let parsed: unknown;
    try {
      parsed = JSON.parse(fromUtf8(bytes));
    } catch {
      parsed = undefined;
    }
    if (!response.ok) {
      const retryAfterMs = parseRetryAfterMs(response.headers.get("retry-after"), this.#localNow());
      const error = (parsed as { error?: { code?: unknown; message?: unknown; quota?: unknown } } | undefined)?.error;
      if (isRelayErrorCode(error?.code)) {
        const quota = error.quota === "client" || error.quota === "limited" || error.quota === "devices" ? error.quota : undefined;
        throw new RelayError(
          error.code,
          response.status,
          typeof error.message === "string" ? error.message : "",
          retryAfterMs,
          quota,
        );
      }
      throw new RelayError(null, response.status, `unexpected response to ${method} ${path}`, retryAfterMs);
    }
    try {
      return schema.parse(parsed, "response");
    } catch (error) {
      throw new KilljoyError("invalid_response", `${method} ${path}: ${error instanceof Error ? error.message : error}`);
    }
  }
}

const HelloMessage = object("Hello", { now: time(), head: seq() });

class Subscription implements RelaySubscription {
  readonly #relay: RelayClient;
  readonly #requests: SocketRequests;
  readonly #account: string;
  readonly #options: RelaySubscribeOptions;
  readonly #open: (url: string) => WebSocketLike;
  readonly #pingMs: number;
  readonly #initialBackoffMs: number;
  readonly #maxBackoffMs: number;
  #stamps: Stamps;
  #backoffMs: number;
  #socket: WebSocketLike | undefined;
  #timers = new Set<ReturnType<typeof setTimeout>>();
  #stopped = false;
  #end!: (error: KilljoyError | undefined) => void;
  readonly ended: Promise<KilljoyError | undefined>;

  constructor(relay: RelayClient, account: string, options: RelaySubscribeOptions, open: (url: string) => WebSocketLike, requests: SocketRequests) {
    this.#requests = requests;
    this.#relay = relay;
    this.#account = account;
    this.#options = options;
    this.#open = open;
    this.#stamps = { after: options.after ?? 0, newest: undefined };
    this.#pingMs = Math.max(options.pingIntervalMs ?? 30_000, 10);
    this.#initialBackoffMs = options.initialBackoffMs ?? 500;
    this.#maxBackoffMs = options.maxBackoffMs ?? 60_000;
    this.#backoffMs = this.#initialBackoffMs;
    this.ended = new Promise((resolve) => (this.#end = resolve));
    this.#connect();
  }

  get after(): number {
    return this.#stamps.after;
  }

  close(): void {
    this.#stop(undefined);
  }

  #stop(error: KilljoyError | undefined): void {
    if (this.#stopped) return;
    this.#stopped = true;
    this.#requests.drop(this.#socket);
    for (const timer of this.#timers) clearTimeout(timer);
    this.#timers.clear();
    try {
      this.#socket?.close(1000, "done");
    } catch {
      // Already closed.
    }
    this.#end(error);
  }

  #later(ms: number, run: () => void): ReturnType<typeof setTimeout> {
    const timer = setTimeout(() => {
      this.#timers.delete(timer);
      if (!this.#stopped) run();
    }, ms);
    this.#timers.add(timer);
    return timer;
  }

  #connect(): void {
    let socket: WebSocketLike;
    try {
      socket = this.#open(this.#relay.subscribeUrl(this.#account, this.#stamps.after));
    } catch (error) {
      this.#dropped(undefined, new KilljoyError("transport", `could not open a WebSocket: ${error}`), false);
      return;
    }
    this.#socket = socket;
    let greeted = false;
    let lastHeard = Date.now();
    let ping: ReturnType<typeof setTimeout> | undefined;
    const schedulePing = () => {
      ping = this.#later(this.#pingMs, () => {
        if (Date.now() - lastHeard > 2 * this.#pingMs) {
          this.#dropped(socket, new KilljoyError("transport", "the relay stopped answering"), greeted);
          return;
        }
        try {
          socket.send('{"t":"ping"}');
        } catch {
          // The close event follows.
        }
        schedulePing();
      });
    };
    socket.addEventListener("open", () => {
      lastHeard = Date.now();
      schedulePing();
    });
    socket.addEventListener("message", (event: { data: unknown }) => {
      if (socket !== this.#socket || this.#stopped) return;
      lastHeard = Date.now();
      let message: Record<string, unknown>;
      try {
        message = JSON.parse(String(event.data));
      } catch {
        return;
      }
      if (!message || typeof message !== "object") return;
      if (message.t === "result") {
        this.#requests.result(socket, message);
      } else if (message.t === "hello") {
        try {
          const hello = HelloMessage.parse(message);
          if (message.requests === 1) this.#requests.offer(this.#account, socket);
          greeted = true;
          this.#backoffMs = this.#initialBackoffMs;
          this.#options.onHello?.(hello);
        } catch {
          // Not a hello this client understands; events still count.
        }
      } else if (message.t === "events" && Array.isArray(message.events)) {
        const events: Envelope[] = [];
        for (const raw of message.events) {
          try {
            events.push(Envelope.parse(raw));
          } catch {
            // One malformed envelope doesn't cost the rest of the batch.
          }
        }
        try {
          // Resuming must never deliver an event twice or go backwards, and
          // the relay's clock must be plausible. The stamps carry over
          // reconnects, so `received` can't fall across them either.
          this.#stamps = checkStamps(events, this.#stamps, this.#relay.localNow());
        } catch (error) {
          // Nothing of a batch that fails is delivered. The connection is
          // replaced and resumes after the last event that passed.
          this.#dropped(socket, error as KilljoyError, greeted);
          return;
        }
        if (events.length > 0) this.#options.onEvents(events);
      }
    });
    const closed = (event: { code?: number; reason?: string }) => {
      this.#requests.drop(socket);
      if (ping) {
        clearTimeout(ping);
        this.#timers.delete(ping);
      }
      if (event.code === CLOSE_NO_GRANT) {
        this.#stop(new KilljoyError("revoked", "the relay closed the subscription: this client no longer has a valid grant"));
        return;
      }
      if (event.code === CLOSE_RESUME && socket === this.#socket && !this.#stopped) {
        // More backlog remains: connect again at once, after the last event.
        this.#socket = undefined;
        this.#later(0, () => this.#connect());
        return;
      }
      const detail = event.code === undefined ? "connection failed" : `closed with code ${event.code}`;
      this.#dropped(socket, new KilljoyError("transport", `subscription ${detail}`), greeted);
    };
    socket.addEventListener("close", closed);
    socket.addEventListener("error", () => closed({}));
  }

  /** Handles a lost connection: finds out whether it is worth retrying, then schedules it. */
  #dropped(socket: WebSocketLike | undefined, error: KilljoyError, greeted: boolean): void {
    if (this.#stopped || socket !== this.#socket) return;
    this.#requests.drop(socket);
    this.#socket = undefined;
    try {
      socket?.close();
    } catch {
      // Already closed.
    }
    const retry = (minWaitMs = 0) => {
      // Full jitter, so many clients don't reconnect in step.
      const wait = Math.max(Math.round(this.#backoffMs * (0.5 + Math.random() / 2)), minWaitMs);
      this.#backoffMs = Math.min(this.#backoffMs * 2, this.#maxBackoffMs);
      this.#options.onDisconnect?.(error, wait);
      this.#later(wait, () => this.#connect());
    };
    if (greeted) {
      retry();
      return;
    }
    // A WebSocket that never opened says nothing about why. Ask over HTTP:
    // if the relay refuses this client there too, retrying is pointless.
    this.#relay.probeAccount(this.#account).then(
      () => retry(),
      (probe: unknown) => {
        if (probe instanceof RelayError && probe.relayCode !== null && !probe.retryable) {
          const code = probe.relayCode === "unauthenticated" || probe.relayCode === "forbidden" ? "revoked" : "relay";
          this.#stop(code === "revoked" ? new KilljoyError("revoked", `the relay refuses this client: ${probe.message}`) : probe);
        } else {
          retry(probe instanceof RelayError ? (probe.retryAfterMs ?? 0) : 0);
        }
      },
    );
  }
}
