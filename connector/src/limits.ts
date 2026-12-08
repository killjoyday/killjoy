// Cloudflare Workers rate limiting helpers (per address, grant or connection),
// matching relay/src/limits.ts and accounts/src/limits.ts.

import { acceptsJson, htmlResponse } from "./http.ts";
import { renderErrorPage } from "./pages.ts";

const DEFAULT_PERIOD_S = 60;

export interface LimitPeriods {
  register: number;
  authorize: number;
  token: number;
  mcp: number;
}

function parsePositiveInt(raw: unknown, fallback: number): number {
  if (typeof raw !== "string") return fallback;
  const trimmed = raw.trim();
  if (!/^\d{1,16}$/.test(trimmed)) return fallback;
  const n = Number(trimmed);
  return Number.isSafeInteger(n) && n > 0 ? n : fallback;
}

export function limitPeriods(env: Env): LimitPeriods {
  const e = env as unknown as Record<string, unknown>;
  return {
    register: parsePositiveInt(e.RL_REGISTER_PERIOD_S, DEFAULT_PERIOD_S),
    authorize: parsePositiveInt(e.RL_AUTHORIZE_PERIOD_S, DEFAULT_PERIOD_S),
    token: parsePositiveInt(e.RL_TOKEN_PERIOD_S, DEFAULT_PERIOD_S),
    mcp: parsePositiveInt(e.RL_MCP_PERIOD_S, DEFAULT_PERIOD_S),
  };
}

/**
 * Extracts client IP from Cloudflare's CF-Connecting-IP header only.
 * X-Forwarded-For is ignored because callers can spoof it.
 */
export function clientAddress(request: Request): string {
  const ip = request.headers.get("cf-connecting-ip")?.trim();
  return ip && ip.length > 0 ? ip : "unknown";
}

export interface RateLimitCheckOptions {
  limiter: RateLimit | undefined;
  scope: string;
  key: string;
  periodSeconds: number;
  message: string;
  request?: Request;
  htmlWhenBrowser?: boolean;
}

/**
 * Checks a Workers rate limit binding. Returns null when allowed, or a 429
 * Response with Retry-After when exceeded.
 */
export async function checkRateLimit(opts: RateLimitCheckOptions): Promise<Response | null> {
  if (!opts.limiter) return null;
  const { success } = await opts.limiter.limit({ key: `killjoy-connector:${opts.scope}:${opts.key}` });
  if (success) return null;

  const retryAfter = String(opts.periodSeconds);
  if (opts.htmlWhenBrowser && opts.request && !acceptsJson(opts.request)) {
    return htmlResponse(renderErrorPage("Too many requests", opts.message), 429, {
      "retry-after": retryAfter,
    });
  }
  return Response.json(
    { error: "rate_limited", error_description: opts.message },
    {
      status: 429,
      headers: {
        "retry-after": retryAfter,
        "cache-control": "no-store",
      },
    },
  );
}

const MAX_TOKEN_FORM_BYTES = 8 * 1024;

/**
 * The rate limit key for POST /token and /revoke. Claude, ChatGPT and other
 * hosted apps call these from a few shared addresses on behalf of all their
 * users, so a per-address limit would let one busy app lock everyone out.
 * Codes, refresh tokens and access tokens issued by the OAuth provider all
 * read `userId:grantId:secret`, so the key is the grant they name; failing
 * that the client id (form field or basic auth), and failing that the
 * address. A made-up grant or client gets nowhere: the provider rejects it
 * after a single KV read. The key is never logged.
 */
export async function tokenLimitKey(request: Request): Promise<string> {
  const form = await readSmallForm(request);
  const token = form?.get("refresh_token") ?? form?.get("code") ?? form?.get("token");
  if (token) {
    const m = /^([^:\s]{1,128}):([^:\s]{1,128}):/.exec(token);
    if (m) return `grant:${m[1]}:${m[2]}`;
  }
  const clientId = form?.get("client_id") ?? basicAuthUser(request);
  if (clientId && clientId.length <= 256) {
    return `client:${clientId}`;
  }
  return `address:${clientAddress(request)}`;
}

async function readSmallForm(request: Request): Promise<URLSearchParams | null> {
  const type = request.headers.get("content-type") ?? "";
  if (!type.toLowerCase().startsWith("application/x-www-form-urlencoded")) return null;
  const length = Number(request.headers.get("content-length") ?? "0");
  if (!Number.isFinite(length) || length > MAX_TOKEN_FORM_BYTES) return null;
  try {
    const text = await request.clone().text();
    if (text.length > MAX_TOKEN_FORM_BYTES) return null;
    return new URLSearchParams(text);
  } catch {
    return null;
  }
}

function basicAuthUser(request: Request): string | null {
  const header = request.headers.get("authorization") ?? "";
  if (!/^basic /i.test(header)) return null;
  try {
    const decoded = atob(header.slice(6).trim());
    const colon = decoded.indexOf(":");
    return decodeURIComponent(colon >= 0 ? decoded.slice(0, colon) : decoded);
  } catch {
    return null;
  }
}
