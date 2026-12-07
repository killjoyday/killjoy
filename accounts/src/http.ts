// HTTP helpers: errors, security headers, strict CSP, cookies, Origin checks,
// safe redirects, streaming body reads and redacted error logging.

export type ErrorCode =
  | "bad_request"
  | "unauthenticated"
  | "forbidden"
  | "not_found"
  | "conflict"
  | "too_large"
  | "rate_limited"
  | "server_error";

const STATUS: Record<ErrorCode, number> = {
  bad_request: 400,
  unauthenticated: 401,
  forbidden: 403,
  not_found: 404,
  conflict: 409,
  too_large: 413,
  rate_limited: 429,
  server_error: 500,
};

export class HttpError extends Error {
  readonly code: ErrorCode;
  readonly retryAfterSeconds: number | undefined;

  constructor(code: ErrorCode, message: string, retryAfterSeconds?: number) {
    super(message);
    this.code = code;
    this.retryAfterSeconds = retryAfterSeconds;
  }
}

export function buildCsp(extraConnectOrigins?: readonly string[]): string {
  const connect = ["'self'", ...new Set((extraConnectOrigins ?? []).filter(Boolean))];
  return `default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src ${connect.join(" ")}; form-action 'self'; frame-ancestors 'none'; base-uri 'none'`;
}

export const STRICT_CSP = buildCsp();

export const SECURITY_HEADERS: Record<string, string> = {
  "content-security-policy": STRICT_CSP,
  "x-content-type-options": "nosniff",
  // same-origin never leaks Referer to third parties (OAuth providers, privacy link),
  // while keeping browsers sending a real Origin header on same-origin HTML form POSTs.
  "referrer-policy": "same-origin",
  "x-frame-options": "DENY",
  "cache-control": "no-store",
};

/** CORS headers for unauthenticated client link endpoints (cross-origin web app). */
export const LINK_CORS_HEADERS: Record<string, string> = {
  "access-control-allow-origin": "*",
  "access-control-allow-methods": "GET, POST, PUT, OPTIONS",
  "access-control-allow-headers": "content-type",
  "access-control-expose-headers": "retry-after",
  "access-control-max-age": "86400",
};

export function applySecurityHeaders(response: Response, extra?: Record<string, string>): Response {
  const out = new Response(response.body, response);
  for (const [k, v] of Object.entries(SECURITY_HEADERS)) {
    if (!out.headers.has(k)) out.headers.set(k, v);
  }
  if (extra) {
    for (const [k, v] of Object.entries(extra)) out.headers.set(k, v);
  }
  return out;
}

export function jsonResponse(body: unknown, status = 200, headers?: Record<string, string>): Response {
  return applySecurityHeaders(Response.json(body, { status, headers }));
}

export function htmlResponse(html: string, status = 200, headers?: Record<string, string>): Response {
  const h = new Headers(headers);
  h.set("content-type", "text/html; charset=utf-8");
  return applySecurityHeaders(new Response(html, { status, headers: h }));
}

export function redirectResponse(location: string, status: 302 | 303 = 302, setCookies?: string[]): Response {
  const h = new Headers({ location });
  for (const c of setCookies ?? []) h.append("set-cookie", c);
  return applySecurityHeaders(new Response(null, { status, headers: h }));
}

export function errorResponse(code: ErrorCode, message: string, retryAfterSeconds?: number): Response {
  const headers: Record<string, string> = {};
  if (retryAfterSeconds !== undefined) {
    headers["retry-after"] = String(Math.max(1, Math.ceil(retryAfterSeconds)));
  }
  return jsonResponse({ error: { code, message } }, STATUS[code], headers);
}

/** Strips query strings and email-like strings before writing unexpected errors. */
export function redactErrorForLog(err: unknown): string {
  const text = err instanceof Error ? `${err.name}: ${err.message}` : String(err);
  return text
    .replace(/\?[^\s"'<>)]+/g, "?[redacted]")
    .replace(/[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}/g, "[redacted-email]");
}

export async function handleErrors(fn: () => Promise<Response>): Promise<Response> {
  try {
    return await fn();
  } catch (err) {
    if (err instanceof HttpError) return errorResponse(err.code, err.message, err.retryAfterSeconds);
    console.error(JSON.stringify({ msg: "unhandled error", error: redactErrorForLog(err) }));
    return errorResponse("server_error", "unexpected server error");
  }
}

/** Reads a request body up to `max` bytes, rejecting larger bodies with 413. */
export async function readBody(request: Request, max: number): Promise<Uint8Array> {
  const declared = Number(request.headers.get("content-length") ?? "0");
  if (declared > max) throw new HttpError("too_large", `body is larger than ${max} bytes`);
  if (!request.body) return new Uint8Array();
  const chunks: Uint8Array[] = [];
  let size = 0;
  const reader = request.body.getReader();
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > max) {
      await reader.cancel();
      throw new HttpError("too_large", `body is larger than ${max} bytes`);
    }
    chunks.push(value);
  }
  const body = new Uint8Array(size);
  let offset = 0;
  for (const chunk of chunks) {
    body.set(chunk, offset);
    offset += chunk.byteLength;
  }
  return body;
}

export async function readJsonObject(request: Request, max = 64 * 1024): Promise<Record<string, unknown>> {
  const bytes = await readBody(request, max);
  let value: unknown;
  try {
    value = JSON.parse(new TextDecoder("utf-8", { fatal: true, ignoreBOM: false }).decode(bytes));
  } catch {
    throw new HttpError("bad_request", "body is not valid JSON");
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new HttpError("bad_request", "body must be a JSON object");
  }
  return value as Record<string, unknown>;
}

export async function readFormOrJson(request: Request, max = 16 * 1024): Promise<Record<string, string>> {
  const ct = request.headers.get("content-type")?.toLowerCase() ?? "";
  if (ct.includes("application/json")) {
    const obj = await readJsonObject(request, max);
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(obj)) {
      if (typeof v === "string") out[k] = v;
    }
    return out;
  }
  const bytes = await readBody(request, max);
  const text = new TextDecoder("utf-8", { fatal: false, ignoreBOM: false }).decode(bytes);
  const params = new URLSearchParams(text);
  const out: Record<string, string> = {};
  for (const [k, v] of params.entries()) out[k] = v;
  return out;
}

/**
 * Checks that state-changing cookie-authenticated requests come from our own origin.
 * Browsers always send Origin on POST/PUT/DELETE and fetch().
 */
export function requireSameOrigin(request: Request, url: URL): void {
  const origin = request.headers.get("origin");
  if (!origin || origin !== url.origin) {
    throw new HttpError("forbidden", "origin check failed");
  }
}

/** Parses Cookie header into a map of cookie name -> raw value. */
export function parseCookies(request: Request): Map<string, string> {
  const out = new Map<string, string>();
  const header = request.headers.get("cookie");
  if (!header) return out;
  for (const part of header.split(";")) {
    const idx = part.indexOf("=");
    if (idx <= 0) continue;
    const name = part.slice(0, idx).trim();
    const val = part.slice(idx + 1).trim();
    if (name && !out.has(name)) out.set(name, val);
  }
  return out;
}

/**
 * Prevents open redirects by allowing only known in-app relative paths:
 * `/` or `/account` or `/link/<26-char base32>`. Anything else becomes `/account`.
 */
export function sanitizeNextUrl(raw: string | null | undefined, fallback = "/account"): string {
  if (!raw || typeof raw !== "string") return fallback;
  const trimmed = raw.trim();
  if (/^\/(?:account|link\/[a-z2-7]{26})?$/.test(trimmed)) {
    return trimmed === "" ? fallback : trimmed;
  }
  return fallback;
}

export function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#39;");
}

/** Short, non-sensitive summary of User-Agent for the sessions list. */
export function summarizeUserAgent(ua: string | null): string {
  if (!ua) return "Browser";
  let browser = "Browser";
  if (/Firefox\//i.test(ua)) browser = "Firefox";
  else if (/Edg\//i.test(ua)) browser = "Edge";
  else if (/Chrome\//i.test(ua) && !/Chromium\//i.test(ua)) browser = "Chrome";
  else if (/Safari\//i.test(ua) && !/Chrome\//i.test(ua)) browser = "Safari";

  let os = "";
  if (/Android/i.test(ua)) os = "Android";
  else if (/iPhone|iPad|iOS/i.test(ua)) os = "iOS";
  else if (/Windows/i.test(ua)) os = "Windows";
  else if (/Mac OS X|Macintosh/i.test(ua)) os = "macOS";
  else if (/Linux/i.test(ua)) os = "Linux";

  return os ? `${browser} on ${os}` : browser;
}
