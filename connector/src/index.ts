// killjoy-connector Cloudflare Worker.
// OAuth 2.1 authorization server + protected MCP Streamable HTTP resource at /mcp.

import type { OAuthHelpers } from "@cloudflare/workers-oauth-provider";
import { getOAuthApi } from "@cloudflare/workers-oauth-provider";
import { Connection } from "./connection.ts";
import { checkRateLimit, clientAddress, limitPeriods, tokenLimitKey } from "./limits.ts";
import {
  extractConnectionIdFromToken,
  getOAuthForOrigin,
  revokeAllGrantsForConnection,
} from "./oauth.ts";

export { Connection };

async function handleMcpHttp(
  request: Request,
  env: Env,
  connectionId: string,
  oauthApi: OAuthHelpers,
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

  const periods = limitPeriods(env);
  const limited = await checkRateLimit({
    limiter: env.RL_MCP,
    scope: "mcp",
    key: connectionId,
    periodSeconds: periods.mcp,
    message: "Too many MCP requests for this connection. Wait a moment and try again.",
  });
  if (limited) return limited;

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
      await revokeAllGrantsForConnection(oauthApi, connectionId);
      return Response.json(
        { error: "invalid_token", error_description: "connection was revoked" },
        {
          status: 401,
          headers: {
            "www-authenticate": 'Bearer error="invalid_token", error_description="connection was revoked"',
          },
        },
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

async function handleRevocation(
  request: Request,
  url: URL,
  env: Env,
  ctx: ExecutionContext,
): Promise<Response> {
  const { options, provider } = getOAuthForOrigin(url.origin, handleMcpHttp);
  const cloned = request.clone();
  let candidateConnectionId: string | null = null;
  try {
    const contentType = request.headers.get("content-type")?.toLowerCase() ?? "";
    if (contentType.includes("application/x-www-form-urlencoded")) {
      const form = new URLSearchParams(await cloned.text());
      const token = form.get("token");
      if (token && !form.has("grant_type")) {
        candidateConnectionId = extractConnectionIdFromToken(token);
      }
    }
  } catch {
    // Let the OAuth provider handle malformed bodies.
  }

  // @cloudflare/workers-oauth-provider handles RFC 7009 revocation at tokenEndpoint.
  const forwarded =
    url.pathname === "/revoke"
      ? new Request(new URL("/token", url.origin), request)
      : request;
  const response = await provider.fetch(forwarded, env, ctx);

  // Only destroy the connection DO if the provider actually revoked the grant
  // (so an unauthenticated or invalid token cannot delete someone else's DO).
  if (response.ok && candidateConnectionId) {
    const oauthApi = getOAuthApi(options, env);
    const remaining = await oauthApi.listUserGrants(candidateConnectionId);
    if (remaining.items.length === 0) {
      await env.CONNECTION.getByName(candidateConnectionId).destroy();
    }
  }
  return response;
}

export default {
  async fetch(request: Request, env: Env, ctx: ExecutionContext): Promise<Response> {
    const url = new URL(request.url);
    const periods = limitPeriods(env);
    const address = clientAddress(request);

    if (request.method === "POST" && url.pathname === "/register") {
      const limited = await checkRateLimit({
        limiter: env.RL_REGISTER,
        scope: "register",
        key: address,
        periodSeconds: periods.register,
        message: "Too many client registrations. Try again shortly.",
      });
      if (limited) return limited;
    } else if (url.pathname === "/authorize" || url.pathname.startsWith("/authorize/")) {
      const limited = await checkRateLimit({
        limiter: env.RL_AUTHORIZE,
        scope: "authorize",
        key: address,
        periodSeconds: periods.authorize,
        message: "Too many authorization attempts. Wait a moment and try again.",
        request,
        htmlWhenBrowser: true,
      });
      if (limited) return limited;
    } else if (request.method === "POST" && (url.pathname === "/token" || url.pathname === "/revoke")) {
      const limited = await checkRateLimit({
        limiter: env.RL_TOKEN,
        scope: "token",
        key: await tokenLimitKey(request),
        periodSeconds: periods.token,
        message: "Too many token requests. Try again shortly.",
      });
      if (limited) return limited;
    }

    // OpenAI's plugin directory checks that we serve the MCP host by fetching a
    // token it shows in its portal from here, as plain text. The token is the
    // Worker secret OPENAI_APPS_CHALLENGE (`wrangler secret put`), so it can be
    // set or changed without a deploy; with none set, there is nothing here.
    if ((request.method === "GET" || request.method === "HEAD") && url.pathname === "/.well-known/openai-apps-challenge") {
      const token = (env as Env & { OPENAI_APPS_CHALLENGE?: string }).OPENAI_APPS_CHALLENGE?.trim();
      if (!token) return new Response("Not Found", { status: 404 });
      return new Response(token, {
        headers: { "content-type": "text/plain; charset=utf-8", "cache-control": "no-store" },
      });
    }

    const { provider } = getOAuthForOrigin(url.origin, handleMcpHttp);

    if (
      (request.method === "GET" || request.method === "HEAD" || request.method === "OPTIONS") &&
      url.pathname === "/.well-known/oauth-protected-resource"
    ) {
      const forwarded = new Request(
        new URL("/.well-known/oauth-protected-resource/mcp", url.origin),
        request,
      );
      return provider.fetch(forwarded, env, ctx);
    }

    if (request.method === "GET" && url.pathname === "/.well-known/oauth-authorization-server") {
      const res = await provider.fetch(request, env, ctx);
      if (res.ok) {
        const meta = (await res.json()) as Record<string, unknown>;
        meta.revocation_endpoint = `${url.origin}/revoke`;
        const headers = new Headers(res.headers);
        headers.delete("content-length");
        return new Response(JSON.stringify(meta), { status: res.status, headers });
      }
      return res;
    }

    if (request.method === "POST" && (url.pathname === "/revoke" || url.pathname === "/token")) {
      return handleRevocation(request, url, env, ctx);
    }

    return provider.fetch(request, env, ctx);
  },
} satisfies ExportedHandler<Env>;
