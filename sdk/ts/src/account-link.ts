// Account sign-in link crypto, bundle format and accounts service client.
// See docs/accounts.md ("Bundle", "Linking a device", "A new account").

import { b64, base32, concat, fromB64, fromBase32, fromUtf8, randomBytes, sha256, utf8 } from "./encoding.ts";
import { KilljoyError, RelayError, isRelayErrorCode, malformed } from "./errors.ts";
import { hpkeOpen, hpkeSeal } from "./hpke.ts";
import { ACCOUNT_ID, CLIENT_ID, PERSON_ID, STREAM_ID } from "./ids.ts";
import { EncKeyPair } from "./keys.ts";
import { type FetchLike, parseRetryAfterMs } from "./relay.ts";
import { type Infer, array, enumOf, integer, object, optional, pattern, string } from "./schema.ts";

export const DEFAULT_ACCOUNTS_URL = "https://accounts.killjoy.day";
export const ACCOUNT_LINK_CONTEXT = "killjoy/account/link/v1";
export const ACCOUNT_BUNDLE_CONTEXT = "killjoy/account/bundle/v1";
export const SIGNUP_TICKET_CONTEXT = "killjoy/signup/v1";
export const BUNDLE_VERSION = 1;

/** An account link lives for 10 minutes from its first write. */
export const ACCOUNT_LINK_TTL_MS = 10 * 60 * 1000;

const LINK_ID_LEN = 16;

export const LinkPurpose = enumOf("LinkPurpose", ["join", "attach"] as const);
export type LinkPurpose = Infer<typeof LinkPurpose>;

export const LinkClientKind = enumOf("LinkClientKind", ["device", "app"] as const);
export type LinkClientKind = Infer<typeof LinkClientKind>;

export const KeeperBundle = object("KeeperBundle", {
  client: pattern(CLIENT_ID, "a client id"),
  sign_key: string(),
  enc_key: string(),
  grant: string(),
});
export type KeeperBundle = Infer<typeof KeeperBundle>;

export const AccountBundle = object("AccountBundle", {
  v: integer(BUNDLE_VERSION, BUNDLE_VERSION),
  relay: string(),
  account: pattern(ACCOUNT_ID, "an account id"),
  roots: array(string()),
  account_secret: string(),
  person: pattern(PERSON_ID, "a person id"),
  first_v2: optional(integer(Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER)),
  keeper: KeeperBundle,
});
export type AccountBundle = Infer<typeof AccountBundle>;

export const AttachOffer = object("AttachOffer", {
  key: string(),
  signup_ticket: optional(string()),
});
export type AttachOffer = Infer<typeof AttachOffer>;

export const AttachAnswer = object("AttachAnswer", {
  attach: AttachOffer,
});
export type AttachAnswer = Infer<typeof AttachAnswer>;

export const AdmittedRecord = object("AdmittedRecord", {
  relay: string(),
  account: pattern(ACCOUNT_ID, "an account id"),
  person: pattern(PERSON_ID, "a person id"),
  roots: array(string()),
  account_secret: string(),
  ext_stream: pattern(STREAM_ID, "a stream id"),
  first_v2: optional(integer(Number.MIN_SAFE_INTEGER, Number.MAX_SAFE_INTEGER)),
  keepers: array(pattern(CLIENT_ID, "a client id")),
});
export type AdmittedRecord = Infer<typeof AdmittedRecord>;

export const AdmittedAnswer = object("AdmittedAnswer", {
  admitted: AdmittedRecord,
});
export type AdmittedAnswer = Infer<typeof AdmittedAnswer>;

export type LinkAnswer =
  | { kind: "join"; bundle: AccountBundle }
  | { kind: "attach"; attach: AttachOffer }
  | { kind: "admitted"; admitted: AdmittedRecord };

/** Parses a 26-character lower-case base32 link id into its 16 raw bytes. */
export function linkIdBytes(id: string): Uint8Array {
  const bytes = fromBase32(id);
  if (bytes.length !== LINK_ID_LEN) {
    throw malformed("link id", `expected ${LINK_ID_LEN} bytes, got ${bytes.length}`);
  }
  return bytes;
}

/**
 * The check code shown on both the device and the browser page: the first 6
 * characters of `base32(SHA-256("killjoy/account/link/v1\n" + id_bytes + d_pk))`,
 * upper-cased and formatted `ABC-DEF`.
 */
export function linkCheckCode(idBytes: Uint8Array, devicePk: Uint8Array): string {
  if (idBytes.length !== LINK_ID_LEN) {
    throw malformed("link id", `expected ${LINK_ID_LEN} bytes, got ${idBytes.length}`);
  }
  if (devicePk.length !== 32) {
    throw malformed("device key", `expected 32 bytes, got ${devicePk.length}`);
  }
  const digest = sha256(concat(utf8(`${ACCOUNT_LINK_CONTEXT}\n`), idBytes, devicePk));
  const code = base32(digest).slice(0, 6).toUpperCase();
  return `${code.slice(0, 3)}-${code.slice(3, 6)}`;
}

/** Seals a link answer (`AccountBundle` for `join`, `AttachAnswer` for `attach`, or `AdmittedAnswer` for an agent link) to `devicePk`. */
export function sealLinkAnswer(
  devicePk: Uint8Array,
  idBytes: Uint8Array,
  answer: AccountBundle | AttachAnswer | AdmittedAnswer,
  ikmE?: Uint8Array,
): string {
  const plaintext = utf8(JSON.stringify(answer));
  return b64(hpkeSeal(devicePk, ACCOUNT_LINK_CONTEXT, idBytes, plaintext, ikmE));
}

/** Opens an answer box returned by `GET /v1/links/{id}/answer`. */
export function openLinkAnswer(deviceSk: Uint8Array, idBytes: Uint8Array, box: string): LinkAnswer {
  const plaintext = hpkeOpen(deviceSk, ACCOUNT_LINK_CONTEXT, idBytes, fromB64(box));
  let parsed: unknown;
  try {
    parsed = JSON.parse(fromUtf8(plaintext));
  } catch {
    throw malformed("link answer", "not JSON");
  }
  if (typeof parsed === "object" && parsed !== null && "attach" in parsed) {
    const attach = AttachAnswer.parse(parsed, "link answer");
    return { kind: "attach", attach: attach.attach };
  }
  if (typeof parsed === "object" && parsed !== null && "admitted" in parsed) {
    const admitted = AdmittedAnswer.parse(parsed, "link answer");
    return { kind: "admitted", admitted: admitted.admitted };
  }
  const bundle = AccountBundle.parse(parsed, "link answer");
  return { kind: "join", bundle };
}

/** Seals an `AccountBundle` from the client to the browser page's ephemeral `pagePk` (`attach` flow). */
export function sealLinkBundle(
  pagePk: Uint8Array,
  idBytes: Uint8Array,
  bundle: AccountBundle,
  ikmE?: Uint8Array,
): string {
  const plaintext = utf8(JSON.stringify(AccountBundle.parse(bundle, "bundle")));
  return b64(hpkeSeal(pagePk, ACCOUNT_BUNDLE_CONTEXT, idBytes, plaintext, ikmE));
}

/** Opens a bundle box uploaded via `PUT /v1/links/{id}/bundle`. */
export function openLinkBundle(pageSk: Uint8Array, idBytes: Uint8Array, box: string): AccountBundle {
  const plaintext = hpkeOpen(pageSk, ACCOUNT_BUNDLE_CONTEXT, idBytes, fromB64(box));
  let parsed: unknown;
  try {
    parsed = JSON.parse(fromUtf8(plaintext));
  } catch {
    throw malformed("link bundle", "not JSON");
  }
  return AccountBundle.parse(parsed, "link bundle");
}

/** Client-side state for one in-flight sign-in link. */
export class AccountLink {
  readonly id: string;
  readonly idBytes: Uint8Array;
  readonly #key: EncKeyPair;
  readonly checkCode: string;

  private constructor(idBytes: Uint8Array, key: EncKeyPair) {
    if (idBytes.length !== LINK_ID_LEN) {
      throw malformed("link id", `expected ${LINK_ID_LEN} bytes, got ${idBytes.length}`);
    }
    this.idBytes = Uint8Array.from(idBytes);
    this.id = base32(this.idBytes);
    this.#key = key;
    this.checkCode = linkCheckCode(this.idBytes, this.#key.publicKey);
  }

  static generate(): AccountLink {
    return new AccountLink(randomBytes(LINK_ID_LEN), EncKeyPair.generate());
  }

  static fromParts(idBytes: Uint8Array, key: EncKeyPair): AccountLink {
    return new AccountLink(idBytes, key);
  }

  get publicKey(): Uint8Array {
    return this.#key.publicKey;
  }

  get publicKeyB64(): string {
    return this.#key.publicKeyB64;
  }

  /** Returns a copy of the link's ephemeral X25519 private key (caller must zeroize). */
  secretKeyBytes(): Uint8Array {
    return this.#key.toBytes();
  }

  openAnswer(box: string): LinkAnswer {
    const secret = this.#key.toBytes();
    try {
      return openLinkAnswer(secret, this.idBytes, box);
    } finally {
      secret.fill(0);
    }
  }

  sealBundle(pagePk: Uint8Array, bundle: AccountBundle, ikmE?: Uint8Array): string {
    return sealLinkBundle(pagePk, this.idBytes, bundle, ikmE);
  }

  /** Overwrites the link's ephemeral X25519 private key in memory. */
  zeroize(): void {
    this.#key.zeroize();
  }
}

export interface AccountsClientOptions {
  /** Base URL of the accounts service. Defaults to `https://accounts.killjoy.day`. */
  baseUrl?: string | undefined;
  /** Defaults to global `fetch`. */
  fetch?: FetchLike | undefined;
  /** Local clock, defaults to `Date.now`. */
  now?: (() => number) | undefined;
}

export interface CreateLinkRequest {
  id: string;
  key: string;
  name: string;
  kind: LinkClientKind;
  purpose: LinkPurpose;
  /** Same-device return destination (URL allowlisted by the accounts service, or `"tab"`). */
  return?: string | undefined;
}

const BoxResponse = object("BoxResponse", { box: string() });

/** HTTP client for the three link endpoints of the accounts service (`docs/accounts.md`). */
export class AccountsClient {
  readonly baseUrl: string;
  readonly #fetch: FetchLike;
  readonly #now: () => number;

  constructor(options: AccountsClientOptions = {}) {
    const raw = options.baseUrl ?? DEFAULT_ACCOUNTS_URL;
    let url: URL;
    try {
      url = new URL(raw);
    } catch {
      throw new KilljoyError("invalid_argument", `not a URL: ${raw}`);
    }
    if (url.protocol !== "http:" && url.protocol !== "https:") {
      throw new KilljoyError("invalid_argument", `accounts URL must be http or https, got ${url.protocol}`);
    }
    this.baseUrl = url.origin + url.pathname.replace(/\/+$/, "");
    this.#fetch = options.fetch ?? ((input, init) => globalThis.fetch(input, init));
    this.#now = options.now ?? Date.now;
  }

  /** The browser URL to open for a link (`{baseUrl}/link/{id}`). */
  linkUrl(id: string): string {
    return `${this.baseUrl}/link/${id}`;
  }

  /** `POST /v1/links` */
  async createLink(request: CreateLinkRequest): Promise<void> {
    await this.#send("POST", "/v1/links", request);
  }

  /** `GET /v1/links/{id}/answer` (throws `RelayError` with `not_found` until written). */
  async getLinkAnswer(id: string, code?: string): Promise<string> {
    const query = code ? `?code=${encodeURIComponent(code)}` : "";
    const data = await this.#send("GET", `/v1/links/${id}/answer${query}`);
    return BoxResponse.parse(data, "link answer response").box;
  }

  /** `PUT /v1/links/{id}/bundle` */
  async putLinkBundle(id: string, box: string): Promise<void> {
    await this.#send("PUT", `/v1/links/${id}/bundle`, { box });
  }

  async #send(method: string, path: string, body?: unknown): Promise<unknown> {
    const headers: Record<string, string> = {};
    const payload = body === undefined ? undefined : utf8(JSON.stringify(body));
    if (payload) headers["Content-Type"] = "application/json";
    let response: Response;
    let bytes: Uint8Array;
    try {
      response = await this.#fetch(`${this.baseUrl}${path}`, {
        method,
        headers,
        ...(payload ? { body: payload as Uint8Array<ArrayBuffer> } : {}),
      });
      bytes = new Uint8Array(await response.arrayBuffer());
    } catch (error) {
      throw new KilljoyError("transport", `${method} ${path} failed: ${error instanceof Error ? error.message : error}`, {
        cause: error,
      });
    }
    let parsed: unknown;
    try {
      parsed = bytes.length === 0 ? {} : JSON.parse(fromUtf8(bytes));
    } catch {
      parsed = undefined;
    }
    if (!response.ok) {
      const retryAfterMs = parseRetryAfterMs(response.headers.get("retry-after"), this.#now());
      const error = (parsed as { error?: { code?: unknown; message?: unknown } } | undefined)?.error;
      if (isRelayErrorCode(error?.code)) {
        throw new RelayError(
          error.code,
          response.status,
          typeof error.message === "string" ? error.message : "",
          retryAfterMs,
        );
      }
      throw new RelayError(null, response.status, `unexpected response to ${method} ${path}`, retryAfterMs);
    }
    return parsed;
  }
}
