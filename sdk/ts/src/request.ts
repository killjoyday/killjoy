// Relay request authentication. See "Request authentication" in
// docs/protocol.md.

import { b64, sha256B64, utf8 } from "./encoding.ts";
import { KilljoyError, malformed } from "./errors.ts";
import { CLIENT_ID } from "./ids.ts";
import { type Identity, checkClient, verifySignatureB64 } from "./keys.ts";

export const REQUEST_CONTEXT = "killjoy/request/v1";

export const CLIENT_HEADER = "Killjoy-Client";
export const TIME_HEADER = "Killjoy-Time";
export const SIGNATURE_HEADER = "Killjoy-Signature";

export const CLIENT_QUERY = "killjoy_client";
export const TIME_QUERY = "killjoy_time";
export const SIGNATURE_QUERY = "killjoy_sig";

/** How far a request's time may be from the relay's clock. */
export const MAX_REQUEST_SKEW_MS = 5 * 60 * 1000;

/** The three `Killjoy-*` values that authenticate one request. */
export interface RequestAuth {
  client: string;
  time: number;
  /** base64url Ed25519 signature. */
  signature: string;
}

/**
 * The string a client signs to authenticate one relay request.
 * `bodySha256B64` is base64url(SHA-256(body bytes)), of no bytes when there
 * is no body.
 */
export function requestSigningInput(method: string, pathAndQuery: string, time: number, bodySha256B64: string): string {
  return `${REQUEST_CONTEXT}\n${method}\n${pathAndQuery}\n${time}\n${bodySha256B64}`;
}

/**
 * Signs a request. `pathAndQuery` is exactly as sent, for example
 * `/v1/accounts/a_…/events?after=10`. `body` is empty when there is none.
 */
export function signRequest(
  signer: Identity,
  method: string,
  pathAndQuery: string,
  time: number,
  body: Uint8Array = new Uint8Array(),
): RequestAuth {
  const input = requestSigningInput(method, pathAndQuery, time, sha256B64(body));
  return { client: signer.client, time, signature: b64(signer.sign(utf8(input))) };
}

/** Header names and values, in the order the protocol lists them. */
export function authHeaders(auth: RequestAuth): Record<string, string> {
  return {
    [CLIENT_HEADER]: auth.client,
    [TIME_HEADER]: String(auth.time),
    [SIGNATURE_HEADER]: auth.signature,
  };
}

/**
 * Appends `killjoy_client`, `killjoy_time` and `killjoy_sig` to `pathAndQuery`. The
 * existing parameters keep their order and encoding.
 */
export function appendAuthQuery(auth: RequestAuth, pathAndQuery: string): string {
  const sep = !pathAndQuery.includes("?") ? "?" : /[?&]$/.test(pathAndQuery) ? "" : "&";
  return `${pathAndQuery}${sep}${CLIENT_QUERY}=${auth.client}&${TIME_QUERY}=${auth.time}&${SIGNATURE_QUERY}=${auth.signature}`;
}

/**
 * Signs a WebSocket upgrade `GET` (no body) and returns `pathAndQuery` with
 * the three auth parameters appended. Browsers can't set headers on a
 * WebSocket, so this form is what the SDK always uses to subscribe.
 */
export function signWebSocketRequest(signer: Identity, pathAndQuery: string, time: number): string {
  return appendAuthQuery(signRequest(signer, "GET", pathAndQuery, time), pathAndQuery);
}

/**
 * Splits a WebSocket upgrade path into the signed path (with the three auth
 * parameters removed, the others kept in their order and encoding, and the
 * `?` dropped if none remain) and the auth values.
 */
export function stripAuthQuery(pathAndQuery: string): { pathAndQuery: string; auth: RequestAuth } {
  const q = pathAndQuery.indexOf("?");
  if (q < 0) throw malformed("websocket auth", "missing query string");
  const path = pathAndQuery.slice(0, q);
  const found: Record<string, string | undefined> = {};
  const kept: string[] = [];
  for (const part of pathAndQuery.slice(q + 1).split("&")) {
    if (part === "") continue;
    const eq = part.indexOf("=");
    const key = eq < 0 ? part : part.slice(0, eq);
    if (key === CLIENT_QUERY || key === TIME_QUERY || key === SIGNATURE_QUERY) {
      // The first occurrence counts. A parameter without `=` has no value.
      if (!Object.hasOwn(found, key)) found[key] = eq < 0 ? undefined : part.slice(eq + 1);
    } else {
      kept.push(part);
    }
  }
  const client = found[CLIENT_QUERY];
  const time = found[TIME_QUERY];
  const signature = found[SIGNATURE_QUERY];
  if (client === undefined) throw malformed("websocket auth", "missing killjoy_client");
  if (time === undefined) throw malformed("websocket auth", "missing killjoy_time");
  if (signature === undefined) throw malformed("websocket auth", "missing killjoy_sig");
  if (!CLIENT_ID.test(client)) throw malformed("websocket auth", "bad killjoy_client");
  if (!/^\d{1,16}$/.test(time)) throw malformed("websocket auth", "bad killjoy_time");
  return {
    pathAndQuery: kept.length > 0 ? `${path}?${kept.join("&")}` : path,
    auth: { client, time: Number(time), signature },
  };
}

/**
 * Checks a request as the relay does: `signKey` belongs to the named client,
 * the time is within MAX_REQUEST_SKEW_MS of `now`, and the signature
 * verifies. Clients don't need this; it is here so the SDK can be tested
 * against the shared vectors and used to build test relays.
 */
export function verifyRequest(
  auth: RequestAuth,
  signKey: Uint8Array,
  method: string,
  pathAndQuery: string,
  body: Uint8Array,
  now: number,
): void {
  checkClient(signKey, auth.client);
  if (Math.abs(auth.time - now) > MAX_REQUEST_SKEW_MS) {
    throw new KilljoyError("not_authorized", `request time is ${auth.time - now} ms away from the verifier's clock`);
  }
  const input = requestSigningInput(method, pathAndQuery, auth.time, sha256B64(body));
  if (!verifySignatureB64(signKey, utf8(input), auth.signature)) {
    throw new KilljoyError("bad_signature", "signature does not verify");
  }
}
