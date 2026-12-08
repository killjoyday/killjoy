// Rate limit and storage quota configuration and helpers.
//
// Per-address edge limits use Cloudflare's Workers Rate Limiting bindings
// (RL_PAIRING, RL_SIGNUP, RL_AUTH_FAIL), configured in wrangler.jsonc.
// Per-client append rate and storage byte quotas run inside the Account
// Durable Object, where requests for one account are already serialized.

import { HttpError } from "./http";
import { PRUNE_MIN_AGE_MS } from "./protocol";

/** Defaults used when a configuration variable is absent or unparseable. */
export const DEFAULT_LIMITS = {
  pairingPeriodSeconds: 60,
  signupPeriodSeconds: 60,
  authFailPeriodSeconds: 60,
  appendRateEvents: 1_000,
  appendRateWindowMs: 60_000,
  maxClientBytes: 64 * 1024 * 1024,
  maxAccountBytes: 256 * 1024 * 1024,
  maxLimitedClientBytes: 8 * 1024 * 1024,
  maxLimitedBytes: 32 * 1024 * 1024,
  pruneMinAgeMs: PRUNE_MIN_AGE_MS,
} as const;

export interface EdgeLimitPeriods {
  pairingPeriodSeconds: number;
  signupPeriodSeconds: number;
  authFailPeriodSeconds: number;
}

export interface AccountLimits {
  appendRateEvents: number;
  appendRateWindowMs: number;
  /** What one device may store. */
  maxClientBytes: number;
  /** What the account may store: its devices' share plus its apps' and agents' share. */
  maxAccountBytes: number;
  /** What one app or agent may store. */
  maxLimitedClientBytes: number;
  /**
   * What the account's apps and agents may store together. Devices share the
   * rest of `maxAccountBytes`, which nothing an app or agent does can fill.
   */
  maxLimitedBytes: number;
  /** The youngest event, by `received`, a prune may delete. */
  pruneMinAgeMs: number;
}

function parsePositiveInt(raw: unknown, fallback: number): number {
  if (typeof raw !== "string") return fallback;
  const trimmed = raw.trim();
  if (!/^\d{1,16}$/.test(trimmed)) return fallback;
  const n = Number(trimmed);
  return Number.isSafeInteger(n) && n > 0 ? n : fallback;
}

export function edgeLimitPeriods(env: Partial<Record<string, unknown>>): EdgeLimitPeriods {
  return {
    pairingPeriodSeconds: parsePositiveInt(env.RL_PAIRING_PERIOD_S, DEFAULT_LIMITS.pairingPeriodSeconds),
    signupPeriodSeconds: parsePositiveInt(env.RL_SIGNUP_PERIOD_S, DEFAULT_LIMITS.signupPeriodSeconds),
    authFailPeriodSeconds: parsePositiveInt(env.RL_AUTH_FAIL_PERIOD_S, DEFAULT_LIMITS.authFailPeriodSeconds),
  };
}

export function accountLimits(env: Partial<Record<string, unknown>>): AccountLimits {
  return {
    appendRateEvents: parsePositiveInt(env.APPEND_RATE_EVENTS, DEFAULT_LIMITS.appendRateEvents),
    appendRateWindowMs: parsePositiveInt(env.APPEND_RATE_WINDOW_MS, DEFAULT_LIMITS.appendRateWindowMs),
    maxClientBytes: parsePositiveInt(env.MAX_CLIENT_BYTES, DEFAULT_LIMITS.maxClientBytes),
    maxAccountBytes: parsePositiveInt(env.MAX_ACCOUNT_BYTES, DEFAULT_LIMITS.maxAccountBytes),
    maxLimitedClientBytes: parsePositiveInt(env.MAX_LIMITED_CLIENT_BYTES, DEFAULT_LIMITS.maxLimitedClientBytes),
    maxLimitedBytes: parsePositiveInt(env.MAX_LIMITED_BYTES, DEFAULT_LIMITS.maxLimitedBytes),
    pruneMinAgeMs: parsePositiveInt(env.PRUNE_MIN_AGE_MS, DEFAULT_LIMITS.pruneMinAgeMs),
  };
}

/**
 * Extracts the client address for per-address rate limiting.
 * Cloudflare sets CF-Connecting-IP at the edge; X-Forwarded-For is ignored
 * because callers can spoof it.
 */
export function clientAddress(request: Request): string {
  const ip = request.headers.get("cf-connecting-ip")?.trim();
  return ip && ip.length > 0 ? ip : "unknown";
}

/**
 * The key a per-address limit counts under. Prefixed, so a namespace id
 * another Worker on the account also uses would still not share a counter.
 */
export function limiterKey(address: string): string {
  return `killjoy-relay:${address}`;
}

/**
 * Checks a Workers Rate Limiting binding and throws a 429 HttpError with
 * Retry-After when the caller is over the limit.
 */
export async function enforceRateLimit(
  limiter: RateLimit | undefined,
  key: string,
  periodSeconds: number,
  message: string,
): Promise<void> {
  if (!limiter) return;
  const { success } = await limiter.limit({ key: limiterKey(key) });
  if (!success) throw new HttpError("rate_limited", message, periodSeconds);
}

/**
 * Fixed-window per-client event counter used inside an Account Durable Object.
 * Counts events appended per client over `windowMs` without writing to SQLite
 * on every request.
 */
export class ClientAppendLimiter {
  private readonly windows = new Map<string, { start: number; count: number }>();

  /**
   * Checks whether `client` may append `events` more events at `now`.
   * Returns `null` if allowed (and records them), or the Retry-After duration
   * in seconds if over the limit.
   */
  take(client: string, events: number, now: number, limit: number, windowMs: number): number | null {
    if (events <= 0) return null;
    let entry = this.windows.get(client);
    if (!entry || now >= entry.start + windowMs) {
      entry = { start: now, count: 0 };
    }
    if (entry.count + events > limit) {
      const remainingMs = Math.max(1, entry.start + windowMs - now);
      return Math.max(1, Math.ceil(remainingMs / 1000));
    }
    entry.count += events;
    this.windows.set(client, entry);
    if (this.windows.size > 64) {
      for (const [k, v] of this.windows) {
        if (now >= v.start + windowMs) this.windows.delete(k);
      }
    }
    return null;
  }
}
