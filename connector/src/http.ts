// HTTP helpers: security headers, cookies, origin checks, constant-time
// comparison, and safe error redaction (never log query strings or content).

import { equalBytes, utf8 } from "../../sdk/ts/src/encoding.ts";

export const STRICT_CSP =
  "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

export const SECURITY_HEADERS: Record<string, string> = {
  "content-security-policy": STRICT_CSP,
  "x-content-type-options": "nosniff",
  "referrer-policy": "same-origin",
  "x-frame-options": "DENY",
  "cache-control": "no-store",
};

export function withSecurityHeaders(response: Response, extra?: Record<string, string>): Response {
  const out = new Response(response.body, response);
  for (const [k, v] of Object.entries(SECURITY_HEADERS)) {
    if (!out.headers.has(k)) out.headers.set(k, v);
  }
  if (extra) {
    for (const [k, v] of Object.entries(extra)) out.headers.set(k, v);
  }
  return out;
}

export function htmlResponse(html: string, status = 200, headers?: HeadersInit): Response {
  const h = new Headers(headers);
  h.set("content-type", "text/html; charset=utf-8");
  return withSecurityHeaders(new Response(html, { status, headers: h }));
}

export function redirectResponse(location: string, status: 302 | 303 = 302, setCookies?: string[]): Response {
  const h = new Headers({ location });
  for (const c of setCookies ?? []) h.append("set-cookie", c);
  return withSecurityHeaders(new Response(null, { status, headers: h }));
}

export function authCookieName(url: URL): string {
  return url.protocol === "https:" ? "__Host-mast-auth" : "mast-auth";
}

export function makeAuthCookie(url: URL, value: string, maxAgeSeconds: number): string {
  const name = authCookieName(url);
  const parts = [`${name}=${value}`, "Path=/", "HttpOnly", "SameSite=Lax", `Max-Age=${maxAgeSeconds}`];
  if (url.protocol === "https:") parts.push("Secure");
  return parts.join("; ");
}

export function clearAuthCookie(url: URL): string {
  return makeAuthCookie(url, "", 0);
}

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

export function constantTimeEqual(a: string, b: string): boolean {
  return equalBytes(utf8(a), utf8(b));
}

export function checkSameOrigin(request: Request, url: URL): boolean {
  const origin = request.headers.get("origin");
  return Boolean(origin && origin === url.origin);
}

export async function readFormBody(request: Request, maxBytes = 16 * 1024): Promise<URLSearchParams> {
  const text = await request.text();
  if (text.length > maxBytes) {
    throw new Error("request body too large");
  }
  return new URLSearchParams(text);
}

export function acceptsJson(request: Request): boolean {
  const accept = request.headers.get("accept") ?? "";
  return accept.includes("application/json");
}

export function isValidRelayUrl(raw: string): boolean {
  try {
    const u = new URL(raw);
    return u.protocol === "https:" || (u.protocol === "http:" && (u.hostname === "127.0.0.1" || u.hostname === "localhost"));
  } catch {
    return false;
  }
}

export function requestZone(request: Request, explicit?: string): string {
  const trimmed = explicit?.trim();
  if (trimmed && trimmed.length <= 64 && /^[A-Za-z0-9_/+.-]+$/.test(trimmed)) {
    return trimmed;
  }
  const cf = (request as Request & { cf?: { timezone?: unknown } }).cf;
  if (typeof cf?.timezone === "string" && cf.timezone.length > 0 && cf.timezone.length <= 64) {
    return cf.timezone;
  }
  return "Etc/UTC";
}
