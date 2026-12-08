// Per-address edge rate limiting helpers, matching relay/src/limits.ts.

import { HttpError } from "./http";

const DEFAULT_PERIOD_S = 60;

export interface LimitPeriods {
  signinStart: number;
  codeCheck: number;
  linkWrite: number;
  ticket: number;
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
    signinStart: parsePositiveInt(e.RL_SIGNIN_START_PERIOD_S, DEFAULT_PERIOD_S),
    codeCheck: parsePositiveInt(e.RL_CODE_CHECK_PERIOD_S, DEFAULT_PERIOD_S),
    linkWrite: parsePositiveInt(e.RL_LINK_WRITE_PERIOD_S, DEFAULT_PERIOD_S),
    ticket: parsePositiveInt(e.RL_TICKET_PERIOD_S, DEFAULT_PERIOD_S),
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

export async function enforceRateLimit(
  limiter: RateLimit | undefined,
  scope: string,
  address: string,
  periodSeconds: number,
  message: string,
): Promise<void> {
  if (!limiter) return;
  const { success } = await limiter.limit({ key: `killjoy-accounts:${scope}:${address}` });
  if (!success) throw new HttpError("rate_limited", message, periodSeconds);
}
