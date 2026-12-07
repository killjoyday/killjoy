// mast-connector Cloudflare Worker.
// Step (a) entry: landing page, static CSS, and Streamable HTTP /mcp routed to
// a Connection Durable Object. OAuth wraps this in the next commit.

import { Connection } from "./connection.ts";
import { PAGE_CSS, renderLandingPage } from "./pages.ts";

export { Connection };

const SECURITY_HEADERS: Record<string, string> = {
  "content-security-policy":
    "default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'",
  "x-content-type-options": "nosniff",
  "referrer-policy": "same-origin",
  "x-frame-options": "DENY",
  "cache-control": "no-store",
};

function withSecurityHeaders(response: Response): Response {
  const out = new Response(response.body, response);
  for (const [k, v] of Object.entries(SECURITY_HEADERS)) {
    if (!out.headers.has(k)) out.headers.set(k, v);
  }
  return out;
}

export async function handleMcpHttp(
  request: Request,
  env: Env,
  connectionId: string,
): Promise<Response> {
  if (request.method === "GET") {
    return new Response("Method Not Allowed", {
      status: 405,
      headers: { allow: "POST, DELETE" },
    });
  }
  if (request.method === "DELETE") {
    return new Response(null, { status: 204 });
  }
  if (request.method !== "POST") {
    return new Response("Method Not Allowed", {
      status: 405,
      headers: { allow: "POST, DELETE" },
    });
  }

  let body: unknown;
  try {
    body = await request.json();
  } catch {
    return Response.json(
      { jsonrpc: "2.0", id: null, error: { code: -32700, message: "parse error" } },
      { status: 400 },
    );
  }

  const stub = env.CONNECTION.getByName(connectionId);
  const items = Array.isArray(body) ? body : [body];
  if (items.length === 0) {
    return Response.json(
      { jsonrpc: "2.0", id: null, error: { code: -32600, message: "invalid request" } },
      { status: 400 },
    );
  }

  const responses: string[] = [];
  for (const item of items) {
    if (
      !item ||
      typeof item !== "object" ||
      (item as Record<string, unknown>).jsonrpc !== "2.0" ||
      typeof (item as Record<string, unknown>).method !== "string"
    ) {
      responses.push(
        JSON.stringify({
          jsonrpc: "2.0",
          id: null,
          error: { code: -32600, message: "invalid request" },
        }),
      );
      continue;
    }
    const dispatched = await stub.handleMcp(connectionId, JSON.stringify(item));
    if (dispatched.kind === "revoked") {
      return Response.json(
        { error: "invalid_token", error_description: "connection was revoked" },
        { status: 401 },
      );
    }
    if (dispatched.kind === "response") {
      responses.push(dispatched.bodyJson);
    }
  }

  if (responses.length === 0) {
    return new Response(null, { status: 202 });
  }
  const jsonText = Array.isArray(body) ? `[${responses.join(",")}]` : responses[0]!;
  return new Response(jsonText, {
    status: 200,
    headers: { "content-type": "application/json; charset=utf-8" },
  });
}

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const url = new URL(request.url);
    if (request.method === "GET" && url.pathname === "/") {
      return withSecurityHeaders(
        new Response(renderLandingPage(), {
          headers: { "content-type": "text/html; charset=utf-8" },
        }),
      );
    }
    if (request.method === "GET" && url.pathname === "/assets/app.css") {
      return withSecurityHeaders(
        new Response(PAGE_CSS, {
          headers: {
            "content-type": "text/css; charset=utf-8",
            "cache-control": "public, max-age=300",
          },
        }),
      );
    }
    if (url.pathname === "/mcp") {
      const connectionId = request.headers.get("x-mast-connection");
      if (!connectionId) {
        return new Response("Unauthorized", { status: 401 });
      }
      return handleMcpHttp(request, env, connectionId);
    }
    return new Response("Not Found", { status: 404 });
  },
} satisfies ExportedHandler<Env>;
