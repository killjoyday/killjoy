// Responses, errors and body reading shared by the Worker and the Durable Objects.

export type ErrorCode =
  | "bad_request"
  | "unauthenticated"
  | "forbidden"
  | "not_found"
  | "conflict"
  | "too_large"
  | "rate_limited"
  | "quota_exceeded";

const STATUS: Record<ErrorCode, number> = {
  bad_request: 400,
  unauthenticated: 401,
  forbidden: 403,
  not_found: 404,
  conflict: 409,
  too_large: 413,
  rate_limited: 429,
  quota_exceeded: 507,
};

/**
 * Which stored-bytes limit a `quota_exceeded` answer is about
 * (docs/relay.md, "Limits and defaults"): the client's own, the share the
 * account's apps and agents hold together, or the share its devices hold.
 */
export type QuotaScope = "client" | "limited" | "devices";

/** Thrown anywhere in request handling; turned into the protocol's error shape. */
export class HttpError extends Error {
  readonly code: ErrorCode;
  readonly retryAfterSeconds: number | undefined;
  readonly quota: QuotaScope | undefined;

  constructor(code: ErrorCode, message: string, retryAfterSeconds?: number, quota?: QuotaScope) {
    super(message);
    this.code = code;
    this.retryAfterSeconds = retryAfterSeconds;
    this.quota = quota;
  }
}

export function errorResponse(
  code: ErrorCode,
  message: string,
  retryAfterSeconds?: number,
  quota?: QuotaScope,
): Response {
  const headers: Record<string, string> = {};
  if (retryAfterSeconds !== undefined) {
    headers["retry-after"] = String(Math.max(1, Math.ceil(retryAfterSeconds)));
  }
  const error = quota === undefined ? { code, message } : { code, message, quota };
  return Response.json({ error }, { status: STATUS[code], headers });
}

/**
 * Formats an unexpected error for logging without leaking URL query strings
 * (WebSocket request signatures travel in the query; see decision J).
 */
export function redactErrorForLog(err: unknown): string {
  const text = err instanceof Error ? `${err.name}: ${err.message}` : String(err);
  return text.replace(/\?[^\s"'<>)]+/g, "?[redacted]");
}

/** Runs a handler and converts an HttpError into its response. */
export async function handleErrors(fn: () => Promise<Response>): Promise<Response> {
  try {
    return await fn();
  } catch (err) {
    if (err instanceof HttpError) return errorResponse(err.code, err.message, err.retryAfterSeconds, err.quota);
    console.error(JSON.stringify({ msg: "unhandled error", error: redactErrorForLog(err) }));
    throw err;
  }
}

/**
 * Reads a request body, failing with `too_large` past `max` bytes without
 * buffering more than that.
 */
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

/** Parses a JSON object from body bytes, or fails with `bad_request`. */
export function parseJsonObject(bytes: Uint8Array): Record<string, unknown> {
  let value: unknown;
  try {
    value = JSON.parse(new TextDecoder().decode(bytes));
  } catch {
    throw new HttpError("bad_request", "body is not valid JSON");
  }
  if (typeof value !== "object" || value === null || Array.isArray(value)) {
    throw new HttpError("bad_request", "body must be a JSON object");
  }
  return value as Record<string, unknown>;
}

export const CORS_HEADERS: Record<string, string> = {
  "access-control-allow-origin": "*",
  "access-control-allow-methods": "GET, POST, PUT, OPTIONS",
  "access-control-allow-headers": "content-type, killjoy-client, killjoy-time, killjoy-signature",
  "access-control-expose-headers": "retry-after",
  "access-control-max-age": "86400",
};
