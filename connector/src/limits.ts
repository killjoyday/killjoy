// Per-address and per-connection Cloudflare Workers rate limiting helpers,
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
