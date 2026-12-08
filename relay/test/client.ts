// A small reference client for the Killjoy relay: it makes keys and signs
// requests, events, grants, revocations and stream key records exactly as
// docs/protocol.md describes. It shares no code with the relay, so tests
// cross-check the relay's reading of the protocol. It runs in workerd (tests)
// and Node 22+ (scripts/smoke.ts).
//
// Event bodies here are random bytes: the relay never decrypts them, so the
// client doesn't need HPKE.

export type Fetch = (request: Request) => Promise<Response>;
type Bytes = Uint8Array<ArrayBuffer>;

// --- Encodings ---------------------------------------------------------------

export function b64(bytes: Uint8Array): string {
  let s = "";
  for (const b of bytes) s += String.fromCharCode(b);
  return btoa(s).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

export function unb64(text: string): Uint8Array {
  const s = atob(text.replace(/-/g, "+").replace(/_/g, "/"));
  return Uint8Array.from(s, (c) => c.charCodeAt(0));
}

export function base32(bytes: Uint8Array): string {
  const alphabet = "abcdefghijklmnopqrstuvwxyz234567";
  let bits = "";
  for (const b of bytes) bits += b.toString(2).padStart(8, "0");
  let out = "";
  for (let i = 0; i < bits.length; i += 5) out += alphabet[parseInt(bits.slice(i, i + 5).padEnd(5, "0"), 2)];
  return out;
}

const encoder = new TextEncoder();

export async function sha256b64(bytes: Uint8Array): Promise<string> {
  return b64(new Uint8Array(await crypto.subtle.digest("SHA-256", new Uint8Array(bytes))));
}

export function randomBytes(n: number): Bytes {
  return crypto.getRandomValues(new Uint8Array(n));
}

/** `prefix` + base32(16 random bytes): account, person and ext stream ids. */
export function randomId(prefix: "a_" | "p_" | "s_"): string {
  return prefix + base32(randomBytes(16));
}

/** A ULID: 48-bit millisecond time and 80 random bits, Crockford base32. */
export function ulid(time = Date.now()): string {
  const alphabet = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
  let out = "";
  let t = time;
  for (let i = 0; i < 10; i++) {
    out = alphabet[t % 32] + out;
    t = Math.floor(t / 32);
  }
  for (const b of randomBytes(16)) out += alphabet[b % 32];
  return out;
}

// --- Identities ----------------------------------------------------------------

export class Identity {
  readonly client: string;
  /** base64url Ed25519 public key. */
  readonly signKey: string;
  /** base64url X25519 public key. Random bytes here: the relay only stores it. */
  readonly encKey: string;
  private readonly privateKey: CryptoKey;

  private constructor(client: string, signKey: string, encKey: string, privateKey: CryptoKey) {
    this.client = client;
    this.signKey = signKey;
    this.encKey = encKey;
    this.privateKey = privateKey;
  }

  static async generate(): Promise<Identity> {
    const pair = (await crypto.subtle.generateKey({ name: "Ed25519" }, true, ["sign", "verify"])) as CryptoKeyPair;
    const publicKey = new Uint8Array((await crypto.subtle.exportKey("raw", pair.publicKey)) as ArrayBuffer);
    const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", publicKey));
    return new Identity("c_" + base32(hash.slice(0, 16)), b64(publicKey), b64(randomBytes(32)), pair.privateKey);
  }

  async sign(message: string): Promise<string> {
    return b64(new Uint8Array(await crypto.subtle.sign("Ed25519", this.privateKey, encoder.encode(message))));
  }

  /** Signs `payload` as `payload_b64.sig_b64` under `context`. */
  async signValue(context: string, payload: object): Promise<string> {
    const payloadB64 = b64(encoder.encode(JSON.stringify(payload)));
    return `${payloadB64}.${await this.sign(`${context}\n${payloadB64}`)}`;
  }
}

// --- Signed values -------------------------------------------------------------

export type StreamOp = "append" | "read";

export interface GrantFields {
  account: string;
  person: string;
  /** The person's public key; null or absent for a person without one. */
  person_key?: string | null;
  /** Signs the grant as the person (the person key's `Identity`). */
  personSigner?: Identity;
  /** Grant version: 2 by default. Version 1 grants carry a name and no person key. */
  v?: 1 | 2;
  kind: "device" | "app" | "agent";
  streams: Record<string, StreamOp[]>;
  issue?: boolean;
  issued_at?: number;
  expires_at?: number | null;
  rules?: unknown;
}

/** A grant for `subject`, issued and signed by `issuer` (the same identity for a root grant). */
export async function signGrant(issuer: Identity, subject: Identity, fields: GrantFields): Promise<string> {
  const v = fields.v ?? 2;
  const value = await issuer.signValue(`killjoy/grant/v${v}`, {
    v,
    account: fields.account,
    client: subject.client,
    sign_key: subject.signKey,
    enc_key: subject.encKey,
    kind: fields.kind,
    person: fields.person,
    ...(v === 1 ? { name: "" } : fields.person_key ? { person_key: fields.person_key } : {}),
    streams: fields.streams,
    // A grant that may issue has to hold every rule capability.
    ...(fields.rules !== undefined
      ? { rules: fields.rules }
      : fields.issue
        ? { rules: { add_block: { max_retire_ms: null }, add_allow: true, retire: true } }
        : {}),
    issue: fields.issue ?? false,
    issued_at: fields.issued_at ?? Date.now(),
    expires_at: fields.expires_at ?? null,
    issuer: issuer.client,
  });
  if (!fields.personSigner) return value;
  return `${value}.${await fields.personSigner.sign(`killjoy/person/v2\n${value.split(".")[0]}`)}`;
}

/** A person: a key pair whose public half the person id is derived from. */
export interface Person {
  person: string;
  person_key: string;
  signer: Identity;
}

export async function newPerson(): Promise<Person> {
  const signer = await Identity.generate();
  // The person id is derived from the key as the client id is.
  return { person: "p_" + signer.client.slice(2), person_key: signer.signKey, signer };
}

export function signRevocation(issuer: Identity, account: string, client: string, revokedAt = Date.now()): Promise<string> {
  return issuer.signValue("killjoy/revoke/v1", { v: 1, account, client, revoked_at: revokedAt, issuer: issuer.client });
}

export function signPrune(
  client: Identity,
  account: string,
  stream: string,
  before: number,
  issuedAt = Date.now(),
): Promise<string> {
  return client.signValue("killjoy/prune/v1", { v: 1, account, client: client.client, stream, before, issued_at: issuedAt });
}

export function signStreamKey(
  issuer: Identity,
  account: string,
  stream: string,
  epoch: number,
  encKey = b64(randomBytes(32)),
): Promise<string> {
  return issuer.signValue("killjoy/streamkey/v1", {
    v: 1,
    account,
    stream,
    epoch,
    enc_key: encKey,
    issued_at: Date.now(),
    issuer: issuer.client,
  });
}

export interface Envelope {
  id: string;
  stream: string;
  sender: string;
  epoch: number;
  slot?: string;
  body: string;
  sig: string;
  seq?: number;
  received?: number;
}

export async function signEvent(
  sender: Identity,
  e: { stream: string; epoch?: number; slot?: string; body?: Bytes; id?: string },
): Promise<Envelope> {
  const id = e.id ?? ulid();
  const epoch = e.epoch ?? 1;
  const body = e.body ?? randomBytes(48);
  const input = `killjoy/event/v1\n${id}\n${e.stream}\n${sender.client}\n${epoch}\n${e.slot ?? ""}\n${await sha256b64(body)}`;
  return {
    id,
    stream: e.stream,
    sender: sender.client,
    epoch,
    ...(e.slot === undefined ? {} : { slot: e.slot }),
    body: b64(body),
    sig: await sender.sign(input),
  };
}

// --- Requests ------------------------------------------------------------------

export interface Reply<T = any> {
  status: number;
  body: T;
}

export class RelayClient {
  /** Base URL, such as https://killjoy-relay.example.workers.dev */
  readonly base: string;
  readonly identity: Identity;
  readonly fetchFn: Fetch;

  constructor(base: string, identity: Identity, fetchFn: Fetch = (r) => fetch(r)) {
    this.base = base;
    this.identity = identity;
    this.fetchFn = fetchFn;
  }

  /** Headers that authenticate one request. */
  async authHeaders(method: string, pathAndQuery: string, body: Uint8Array, time = Date.now()): Promise<Record<string, string>> {
    const input = `killjoy/request/v1\n${method}\n${pathAndQuery}\n${time}\n${await sha256b64(body)}`;
    return {
      "killjoy-client": this.identity.client,
      "killjoy-time": String(time),
      "killjoy-signature": await this.identity.sign(input),
    };
  }

  /** Sends a signed request. `pathAndQuery` starts with /v1. */
  async send(method: string, pathAndQuery: string, json?: unknown, opts: { time?: number } = {}): Promise<Response> {
    const body = json === undefined ? new Uint8Array() : new Uint8Array(encoder.encode(JSON.stringify(json)));
    const headers = await this.authHeaders(method, pathAndQuery, body, opts.time);
    if (json !== undefined) headers["content-type"] = "application/json";
    return this.fetchFn(
      new Request(this.base + pathAndQuery, { method, headers, body: json === undefined ? undefined : body }),
    );
  }

  async call<T = any>(method: string, pathAndQuery: string, json?: unknown, opts?: { time?: number }): Promise<Reply<T>> {
    const response = await this.send(method, pathAndQuery, json, opts);
    return { status: response.status, body: (await response.json()) as T };
  }

  /**
   * A subscribe path authenticated with query parameters, as browsers can't set
   * headers on a WebSocket. Append it to the base URL (with ws:// or wss://).
   */
  async subscribePath(account: string, after = 0): Promise<string> {
    const path = `/v1/accounts/${account}/subscribe?after=${after}`;
    const h = await this.authHeaders("GET", path, new Uint8Array());
    const q = `killjoy_client=${h["killjoy-client"]}&killjoy_time=${h["killjoy-time"]}&killjoy_sig=${h["killjoy-signature"]}`;
    return `${path}&${q}`;
  }

  // Convenience wrappers for each endpoint.

  createAccount(account: string, rootGrant: string, signupToken?: string) {
    return this.call("POST", "/v1/accounts", { account, root_grant: rootGrant, signup_token: signupToken });
  }
  createAccountWithTicket(account: string, rootGrant: string, signupTicket: string) {
    return this.call("POST", "/v1/accounts", { account, root_grant: rootGrant, signup_ticket: signupTicket });
  }
  getAccount(account: string) {
    return this.call("GET", `/v1/accounts/${account}`);
  }
  registerGrant(account: string, grant: string) {
    return this.call("POST", `/v1/accounts/${account}/grants`, { grant });
  }
  listGrants(account: string) {
    return this.call("GET", `/v1/accounts/${account}/grants`);
  }
  revoke(account: string, revocation: string) {
    return this.call("POST", `/v1/accounts/${account}/revocations`, { revocation });
  }
  announceKey(account: string, stream: string, epoch: number, record: string) {
    return this.call("PUT", `/v1/accounts/${account}/streams/${stream}/keys/${epoch}`, { record });
  }
  listStreams(account: string) {
    return this.call("GET", `/v1/accounts/${account}/streams`);
  }
  putWrapped(account: string, stream: string, epoch: number, client: string, wrapped: string) {
    return this.call("PUT", `/v1/accounts/${account}/streams/${stream}/keys/${epoch}/wrapped/${client}`, { wrapped });
  }
  getWrapped(account: string, stream: string, epoch: number, client: string) {
    return this.call("GET", `/v1/accounts/${account}/streams/${stream}/keys/${epoch}/wrapped/${client}`);
  }
  prune(account: string, prune: string) {
    return this.call("POST", `/v1/accounts/${account}/prunes`, { prune });
  }
  append(account: string, events: unknown[]) {
    return this.call("POST", `/v1/accounts/${account}/events`, { events });
  }
  read(account: string, query: { after?: number; limit?: number; stream?: string[] } = {}) {
    const params = new URLSearchParams();
    if (query.after !== undefined) params.set("after", String(query.after));
    if (query.limit !== undefined) params.set("limit", String(query.limit));
    for (const s of query.stream ?? []) params.append("stream", s);
    const q = params.toString();
    return this.call("GET", `/v1/accounts/${account}/events${q ? `?${q}` : ""}`);
  }
}

/** A new account with a root device that may do everything. */
export async function createTestAccount(base: string, fetchFn?: Fetch, signupToken?: string) {
  const account = randomId("a_");
  const me = await newPerson();
  const person = me.person;
  const root = await Identity.generate();
  const rootGrant = await signGrant(root, root, {
    account,
    person,
    person_key: me.person_key,
    personSigner: me.signer,
    kind: "device",
    streams: { "*": ["append", "read"] },
    issue: true,
  });
  const client = new RelayClient(base, root, fetchFn);
  const created = await client.createAccount(account, rootGrant, signupToken);
  /** The root's person, to spread into grant fields. */
  const who = { person, person_key: me.person_key };
  return { account, person, personKey: me.person_key, me, who, root, rootGrant, client, created };
}
