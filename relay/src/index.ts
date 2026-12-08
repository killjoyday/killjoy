// The Killjoy relay Worker. It routes /v1 requests: the clock, the pairing
// mailbox and account routes, which go to one Account Durable Object per
// account. See "Relay API" in docs/protocol.md.

import { b64decode } from "./encoding";
import { CORS_HEADERS, HttpError, handleErrors, parseJsonObject, readBody } from "./http";
import { clientAddress, edgeLimitPeriods, enforceRateLimit, limiterKey } from "./limits";
import { MAX_BOX_BYTES, MIN_BOX_BYTES, type Side } from "./pairing";
import { ACCOUNT_ID, PAIRING_ID } from "./protocol";

export { Account } from "./account";
export { Pairing } from "./pairing";

const MAX_SIGNUP_BODY = 64 * 1024;
const MAX_PAIRING_BODY = 8 * 1024;

function hasAuthCredentials(request: Request, url: URL): boolean {
  if (
    request.headers.has("killjoy-client") &&
    request.headers.has("killjoy-time") &&
    request.headers.has("killjoy-signature")
  ) {
    return true;
  }
  if (
    request.headers.get("upgrade")?.toLowerCase() === "websocket" &&
    url.searchParams.has("killjoy_client") &&
    url.searchParams.has("killjoy_time") &&
    url.searchParams.has("killjoy_sig")
  ) {
    return true;
  }
  return false;
}

/**
 * Counts an authentication failure against the per-address failure limiter.
 * Returns the original 401 response while under the limit, or converts it
 * into a 429 with Retry-After once exceeded. Authenticated responses never
 * pass through here.
 */
async function countAuthFailure(response: Response, env: Env, ip: string, periodSeconds: number): Promise<Response> {
  if (response.status !== 401 || !env.RL_AUTH_FAIL) return response;
  const { success } = await env.RL_AUTH_FAIL.limit({ key: limiterKey(ip) });
  if (success) return response;
  await response.body?.cancel();
  throw new HttpError("rate_limited", "too many authentication failures", periodSeconds);
}

async function route(request: Request, env: Env): Promise<Response> {
  const url = new URL(request.url);
  const parts = url.pathname.split("/").slice(1);
  if (parts[0] !== "v1") throw new HttpError("not_found", "no such route");

  if (parts[1] === "time" && parts.length === 2 && request.method === "GET") {
    return Response.json({ now: Date.now() });
  }

  const ip = clientAddress(request);
  const periods = edgeLimitPeriods(env as unknown as Record<string, unknown>);

  if (parts[1] === "pairings") {
    await enforceRateLimit(env.RL_PAIRING, ip, periods.pairingPeriodSeconds, "too many pairing requests");
    if (parts.length === 4) {
      const [, , id, side] = parts as [string, string, string, string];
      if (!PAIRING_ID.test(id) || (side !== "request" && side !== "response")) {
        throw new HttpError("not_found", "no such route");
      }
      return pairing(request, env, id, side);
    }
    throw new HttpError("not_found", "no such route");
  }

  if (parts[1] === "accounts") {
    // Account creation names the account in the body; everything else in the path.
    if (parts.length === 2 && request.method === "POST") {
      await enforceRateLimit(env.RL_SIGNUP, ip, periods.signupPeriodSeconds, "too many account creation requests");
      const body = await readBody(request, MAX_SIGNUP_BODY);
      const account = parseJsonObject(body).account;
      if (typeof account !== "string" || !ACCOUNT_ID.test(account)) {
        throw new HttpError("bad_request", "bad account id");
      }
      const response = await env.ACCOUNT.getByName(account).fetch(
        new Request(request.url, { method: "POST", headers: request.headers, body }),
      );
      return countAuthFailure(response, env, ip, periods.authFailPeriodSeconds);
    }
    const account = parts[2];
    if (account !== undefined && ACCOUNT_ID.test(account)) {
      if (!hasAuthCredentials(request, url)) {
        await enforceRateLimit(env.RL_AUTH_FAIL, ip, periods.authFailPeriodSeconds, "too many authentication failures");
        throw new HttpError("unauthenticated", "missing Killjoy-Client, Killjoy-Time or Killjoy-Signature");
      }
      const response = await env.ACCOUNT.getByName(account).fetch(request);
      return countAuthFailure(response, env, ip, periods.authFailPeriodSeconds);
    }
  }

  throw new HttpError("not_found", "no such route");
}

async function pairing(request: Request, env: Env, id: string, side: Side): Promise<Response> {
  const mailbox = env.PAIRING.getByName(id);
  if (request.method === "GET") {
    const box = await mailbox.get(side);
    if (box === null) throw new HttpError("not_found", "nothing here yet");
    return Response.json({ box });
  }
  if (request.method !== "PUT") throw new HttpError("not_found", "no such route");
  const box = parseJsonObject(await readBody(request, MAX_PAIRING_BODY)).box;
  const bytes = typeof box === "string" ? b64decode(box) : null;
  if (!bytes || bytes.length < MIN_BOX_BYTES) throw new HttpError("bad_request", "box must be base64url");
  if (bytes.length > MAX_BOX_BYTES) throw new HttpError("too_large", `box is larger than ${MAX_BOX_BYTES} bytes`);
  const result = await mailbox.put(side, box as string);
  if (result === "conflict") throw new HttpError("conflict", `the ${side} has already been written`);
  return Response.json({}, { status: result === "stored" ? 201 : 200 });
}

export default {
  async fetch(request, env): Promise<Response> {
    if (request.method === "OPTIONS") return new Response(null, { status: 204, headers: CORS_HEADERS });
    const response = await handleErrors(() => route(request, env));
    if (response.status === 101) return response;
    const withCors = new Response(response.body, response);
    for (const [name, value] of Object.entries(CORS_HEADERS)) withCors.headers.set(name, value);
    return withCors;
  },
} satisfies ExportedHandler<Env>;
