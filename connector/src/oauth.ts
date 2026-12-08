// OAuth 2.1 authorization server + protected resource wiring over
// @cloudflare/workers-oauth-provider, plus the browser-bound /authorize flow.

import {
  AuthorizationError,
  OAuthProvider,
  authorizationErrorRedirect,
  getOAuthApi,
  type AuthRequest,
  type OAuthHelpers,
  type OAuthProviderOptions,
} from "@cloudflare/workers-oauth-provider";
import { b64, base32, randomBytes, sha256, utf8 } from "../../sdk/ts/src/encoding.ts";
import type { AccountsService } from "./accounts-binding.ts";
import {
  acceptsJson,
  authCookieName,
  checkSameOrigin,
  clearAuthCookie,
  constantTimeEqual,
  formTarget,
  htmlResponse,
  isValidRelayUrl,
  makeAuthCookie,
  pageCsp,
  parseCookies,
  readFormBody,
  redirectResponse,
  requestZone,
  withSecurityHeaders,
} from "./http.ts";
import {
  AUTHORIZE_JS,
  PAGE_CSS,
  renderAuthorizePage,
  renderErrorPage,
  renderLandingPage,
  renderPairingPage,
} from "./pages.ts";

const AUTH_TX_PREFIX = "auth_tx:";
const AUTH_TX_TTL_SECONDS = 15 * 60;
const REFRESH_TOKEN_TTL_SECONDS = 90 * 24 * 60 * 60;

export interface ConnectionProps {
  connectionId: string;
}

export interface AuthTx {
  txId: string;
  bindHash: string;
  connectionId: string;
  authRequest: AuthRequest;
  appName: string;
  appHost: string;
  redirectIsLoopback: boolean;
  createdAt: number;
  pairingCode?: string;
  pairingFormatted?: string;
  pairingExpiresAt?: number;
  pairingRelay?: string;
  clientId?: string;
  linkId?: string;
}

export function newConnectionId(): string {
  return `conn_${base32(randomBytes(16))}`;
}

function newTxId(): string {
  return base32(randomBytes(16));
}

function newBindToken(): string {
  return b64(randomBytes(32));
}

function hashBindToken(token: string): string {
  return b64(sha256(utf8(token)));
}

/** A page with the authorize forms, which may redirect to the accounts service or back to the AI app. */
function formPage(env: Env, tx: AuthTx, html: string, status = 200, headers: Record<string, string> = {}): Response {
  const targets = [formTarget(env.ACCOUNTS_URL), formTarget(tx.authRequest.redirectUri)].filter(
    (t): t is string => t !== undefined,
  );
  return htmlResponse(html, status, { ...headers, "content-security-policy": pageCsp(targets) });
}

async function saveTx(kv: KVNamespace, tx: AuthTx): Promise<void> {
  await kv.put(`${AUTH_TX_PREFIX}${tx.txId}`, JSON.stringify(tx), {
    expirationTtl: AUTH_TX_TTL_SECONDS,
  });
}

async function loadBoundTx(request: Request, url: URL, kv: KVNamespace, txId: string): Promise<AuthTx | null> {
  if (!/^[a-z2-7]{26}$/.test(txId)) return null;
  const cookie = parseCookies(request).get(authCookieName(url));
  if (!cookie) return null;
  const raw = await kv.get(`${AUTH_TX_PREFIX}${txId}`);
  if (!raw) return null;
  let tx: AuthTx;
  try {
    tx = JSON.parse(raw) as AuthTx;
  } catch {
    return null;
  }
  if (!constantTimeEqual(hashBindToken(cookie), tx.bindHash)) {
    return null;
  }
  return tx;
}

async function deleteTx(kv: KVNamespace, txId: string): Promise<void> {
  await kv.delete(`${AUTH_TX_PREFIX}${txId}`);
}

export async function revokeAllGrantsForConnection(oauthApi: OAuthHelpers, connectionId: string): Promise<void> {
  let cursor: string | undefined;
  do {
    const listed = await oauthApi.listUserGrants(connectionId, cursor ? { cursor } : undefined);
    for (const grant of listed.items) {
      await oauthApi.revokeGrant(grant.id, connectionId);
    }
    cursor = listed.cursor;
  } while (cursor);
}

export function extractConnectionIdFromToken(token: string): string | null {
  const firstColon = token.indexOf(":");
  if (firstColon <= 0) return null;
  const userId = token.slice(0, firstColon);
  return /^conn_[a-z2-7]{26}$/.test(userId) ? userId : null;
}

export type McpApiHandler = (request: Request, env: Env, connectionId: string, oauthApi: OAuthHelpers) => Promise<Response>;

const noopHandler = {
  async fetch(): Promise<Response> {
    return new Response(null, { status: 404 });
  },
};

const kvOnlyOptions: OAuthProviderOptions<Env> = {
  apiRoute: "/mcp",
  apiHandler: noopHandler,
  defaultHandler: noopHandler,
  authorizeEndpoint: "/authorize",
  tokenEndpoint: "/token",
  resourceMetadata: {
    resource: "https://mcp.killjoy.day/mcp",
    authorization_servers: ["https://mcp.killjoy.day"],
  },
};

/**
 * Returns OAuthHelpers bound to `env.OAUTH_KV` for out-of-band housekeeping
 * (such as Durable Object alarms checking or revoking OAuth grants).
 */
export function getOAuthHelpers(env: Env): OAuthHelpers {
  return getOAuthApi(kvOnlyOptions, env);
}

const providerCache = new Map<string, { options: OAuthProviderOptions<Env>; provider: OAuthProvider<Env> }>();

export function getOAuthForOrigin(origin: string, handleMcp: McpApiHandler): {
  options: OAuthProviderOptions<Env>;
  provider: OAuthProvider<Env>;
} {
  const cached = providerCache.get(origin);
  if (cached) return cached;

  const options: OAuthProviderOptions<Env> = {
    apiRoute: "/mcp",
    apiHandler: {
      async fetch(request: Request, env: Env, ctx: ExecutionContext<unknown>) {
        const props = ctx.props as Partial<ConnectionProps> | undefined;
        const connectionId = props?.connectionId;
        if (!connectionId) {
          return Response.json(
            { error: "invalid_token", error_description: "missing connection binding" },
            { status: 401 },
          );
        }
        const oauthApi = getOAuthApi(options, env);
        return handleMcp(request, env, connectionId, oauthApi);
      },
    },
    defaultHandler: {
      async fetch(request: Request, env: Env) {
        return handleDefaultRoutes(request, env, getOAuthApi(options, env));
      },
    },
    authorizeEndpoint: "/authorize",
    tokenEndpoint: "/token",
    clientRegistrationEndpoint: "/register",
    accessTokenTTL: 3600,
    refreshTokenTTL: REFRESH_TOKEN_TTL_SECONDS,
    refreshTokenIdleTTL: REFRESH_TOKEN_TTL_SECONDS,
    resourceMetadata: {
      resource: `${origin}/mcp`,
      authorization_servers: [origin],
      resource_name: "Killjoy",
    },
  };

  const entry = { options, provider: new OAuthProvider<Env>(options) };
  providerCache.set(origin, entry);
  return entry;
}

async function handleDefaultRoutes(request: Request, env: Env, oauthApi: OAuthHelpers): Promise<Response> {
  const url = new URL(request.url);
  const { pathname } = url;

  if (request.method === "GET" && pathname === "/") {
    return htmlResponse(renderLandingPage());
  }
  if (request.method === "GET" && pathname === "/assets/app.css") {
    return withSecurityHeaders(
      new Response(PAGE_CSS, {
        headers: {
          "content-type": "text/css; charset=utf-8",
          "cache-control": "public, max-age=300",
        },
      }),
    );
  }
  if (request.method === "GET" && pathname === "/assets/authorize.js") {
    return withSecurityHeaders(
      new Response(AUTHORIZE_JS, {
        headers: {
          "content-type": "application/javascript; charset=utf-8",
          "cache-control": "public, max-age=300",
        },
      }),
    );
  }

  if (request.method === "GET" && pathname === "/authorize") {
    let authRequest: AuthRequest;
    try {
      authRequest = await oauthApi.parseAuthRequest(request);
    } catch (error) {
      if (error instanceof AuthorizationError) {
        if (error.redirectTo) return redirectResponse(error.redirectTo);
        return htmlResponse(renderErrorPage("Invalid authorization request", error.description), 400);
      }
      return htmlResponse(renderErrorPage("Invalid authorization request", "Could not parse the authorization request."), 400);
    }

    const consent = await oauthApi.describeConsent(authRequest);
    const txId = newTxId();
    const bindToken = newBindToken();
    const tx: AuthTx = {
      txId,
      bindHash: hashBindToken(bindToken),
      connectionId: newConnectionId(),
      authRequest,
      appName: consent.clientName || authRequest.clientId,
      appHost: consent.redirectHost,
      redirectIsLoopback: consent.redirectIsLoopback,
      createdAt: Date.now(),
    };
    await saveTx(env.OAUTH_KV, tx);

    return formPage(env, tx,
      renderAuthorizePage({
        txId,
        appName: tx.appName,
        appHost: tx.appHost,
        redirectIsLoopback: tx.redirectIsLoopback,
        defaultRelayUrl: env.DEFAULT_RELAY_URL,
        signInAvailable: Boolean(env.ACCOUNTS),
      }),
      200,
      { "set-cookie": makeAuthCookie(url, bindToken, AUTH_TX_TTL_SECONDS) },
    );
  }

  if (request.method === "POST" && pathname === "/authorize/signin") {
    if (!checkSameOrigin(request, url)) {
      return htmlResponse(renderErrorPage("Origin check failed", "Reload and try again from the Killjoy connector page."), 403);
    }
    const form = await readFormBody(request);
    const txId = form.get("tx") ?? "";
    const tx = await loadBoundTx(request, url, env.OAUTH_KV, txId);
    if (!tx) {
      return htmlResponse(
        renderErrorPage("Session expired", "This authorization request expired or belongs to another browser. Start again from your AI app."),
        400,
      );
    }
    if (!env.ACCOUNTS) {
      return formPage(env, tx,
        renderAuthorizePage({
          txId: tx.txId,
          appName: tx.appName,
          appHost: tx.appHost,
          redirectIsLoopback: tx.redirectIsLoopback,
          defaultRelayUrl: env.DEFAULT_RELAY_URL,
          signInAvailable: false,
          error: "Sign-in is not configured here. Approve on a device instead.",
        }),
        503,
      );
    }

    const zone = requestZone(request, form.get("zone") ?? undefined);
    const stub = env.CONNECTION.getByName(tx.connectionId);
    const started = await stub.startSignIn(tx.connectionId, { name: tx.appName, zone });
    const returnTo = `${url.origin}/authorize/callback/${tx.txId}`;
    const accounts = env.ACCOUNTS as AccountsService;
    try {
      await accounts.createAgentLink({
        id: started.id,
        key: started.key,
        client: started.client,
        sign_key: started.sign_key,
        enc_key: started.enc_key,
        app: { name: tx.appName, host: tx.appHost },
        return_to: returnTo,
      });
    } catch {
      await stub.destroy();
      return htmlResponse(
        renderErrorPage("Sign-in unavailable", "Could not reach the Killjoy accounts service. Try again or approve on a device instead."),
        502,
      );
    }

    tx.linkId = started.id;
    tx.clientId = started.client;
    await saveTx(env.OAUTH_KV, tx);

    const accountsBase = env.ACCOUNTS_URL.replace(/\/+$/, "");
    return redirectResponse(`${accountsBase}/link/${started.id}`, 302);
  }

  if (
    request.method === "GET" &&
    (pathname === "/authorize/callback" || pathname.startsWith("/authorize/callback/"))
  ) {
    const pathTx = pathname.startsWith("/authorize/callback/")
      ? pathname.slice("/authorize/callback/".length)
      : "";
    const txId = pathTx || (url.searchParams.get("tx") ?? "");
    const tx = await loadBoundTx(request, url, env.OAUTH_KV, txId);
    if (!tx) {
      return htmlResponse(
        renderErrorPage("Session expired", "This authorization request expired or belongs to another browser. Start again from your AI app."),
        400,
      );
    }

    const clearCookie = clearAuthCookie(url);
    const stub = env.CONNECTION.getByName(tx.connectionId);

    if (url.searchParams.get("result") === "denied") {
      await deleteTx(env.OAUTH_KV, tx.txId);
      await stub.destroy();
      const redirectTo = authorizationErrorRedirect(tx.authRequest, "access_denied", "user denied");
      return redirectResponse(redirectTo, 302, [clearCookie]);
    }

    if (!tx.linkId || !env.ACCOUNTS) {
      await deleteTx(env.OAUTH_KV, tx.txId);
      await stub.destroy();
      return htmlResponse(
        renderErrorPage("Could not finish sign-in", "No sign-in link was started for this request."),
        400,
        { "set-cookie": clearCookie },
      );
    }

    const accountsBase = env.ACCOUNTS_URL.replace(/\/+$/, "");
    let box: string;
    try {
      const answerRes = await env.ACCOUNTS.fetch(
        new Request(`${accountsBase}/v1/links/${tx.linkId}/answer`, { method: "GET" }),
      );
      if (!answerRes.ok) {
        await deleteTx(env.OAUTH_KV, tx.txId);
        await stub.destroy();
        return htmlResponse(
          renderErrorPage("Sign-in incomplete", "No approval was found for this link. Start again from your AI app."),
          400,
          { "set-cookie": clearCookie },
        );
      }
      const parsed = (await answerRes.json()) as { box?: unknown };
      if (typeof parsed.box !== "string" || !parsed.box) {
        throw new Error("missing answer box");
      }
      box = parsed.box;
    } catch {
      await deleteTx(env.OAUTH_KV, tx.txId);
      await stub.destroy();
      return htmlResponse(
        renderErrorPage("Sign-in failed", "Could not collect the approval from the accounts service."),
        502,
        { "set-cookie": clearCookie },
      );
    }

    const result = await stub.completeSignIn(tx.connectionId, tx.linkId, box);
    await deleteTx(env.OAUTH_KV, tx.txId);

    if (result.status !== "joined") {
      await stub.destroy();
      return htmlResponse(renderErrorPage("Could not connect", result.message), 400, {
        "set-cookie": clearCookie,
      });
    }

    const { redirectTo } = await oauthApi.completeAuthorization({
      request: tx.authRequest,
      userId: tx.connectionId,
      metadata: {
        appName: tx.appName,
        appHost: tx.appHost,
        clientId: result.clientId,
      },
      scope: tx.authRequest.scope,
      props: { connectionId: tx.connectionId } satisfies ConnectionProps,
    });
    return redirectResponse(redirectTo, 302, [clearCookie]);
  }

  if (request.method === "POST" && pathname === "/authorize/pair") {
    if (!checkSameOrigin(request, url)) {
      return htmlResponse(renderErrorPage("Origin check failed", "Reload and try again from the Killjoy connector page."), 403);
    }
    const form = await readFormBody(request);
    const txId = form.get("tx") ?? "";
    const tx = await loadBoundTx(request, url, env.OAUTH_KV, txId);
    if (!tx) {
      return htmlResponse(renderErrorPage("Session expired", "This authorization request expired or belongs to another browser. Start again from your AI app."), 400);
    }

    const relay = (form.get("relay") ?? env.DEFAULT_RELAY_URL).trim();
    if (!isValidRelayUrl(relay)) {
      return formPage(env, tx,
        renderAuthorizePage({
          txId: tx.txId,
          appName: tx.appName,
          appHost: tx.appHost,
          redirectIsLoopback: tx.redirectIsLoopback,
          defaultRelayUrl: relay || env.DEFAULT_RELAY_URL,
          signInAvailable: Boolean(env.ACCOUNTS),
          error: "Enter a valid https:// relay address.",
        }),
        400,
      );
    }

    const zone = requestZone(request, form.get("zone") ?? undefined);
    const stub = env.CONNECTION.getByName(tx.connectionId);
    const pairing = await stub.startPairing(tx.connectionId, {
      relay,
      name: tx.appName,
      zone,
    });
    tx.pairingCode = pairing.code;
    tx.pairingFormatted = pairing.formatted;
    tx.pairingExpiresAt = pairing.expiresAt;
    tx.pairingRelay = relay;
    tx.clientId = pairing.clientId;
    await saveTx(env.OAUTH_KV, tx);

    return formPage(env, tx,
      renderPairingPage({
        txId: tx.txId,
        appName: tx.appName,
        appHost: tx.appHost,
        formattedCode: pairing.formatted,
        rawCode: pairing.code,
        relay,
        clientId: pairing.clientId,
      }),
    );
  }

  if (request.method === "POST" && pathname === "/authorize/pair/check") {
    if (!checkSameOrigin(request, url)) {
      return Response.json({ status: "failed", message: "origin check failed" }, { status: 403 });
    }
    const form = await readFormBody(request);
    const txId = form.get("tx") ?? "";
    const tx = await loadBoundTx(request, url, env.OAUTH_KV, txId);
    const wantsJson = acceptsJson(request);
    if (!tx) {
      if (wantsJson) return Response.json({ status: "expired" }, { status: 400 });
      return htmlResponse(renderErrorPage("Session expired", "This authorization request expired. Start again from your AI app."), 400);
    }

    const stub = env.CONNECTION.getByName(tx.connectionId);
    const check = await stub.checkPairing(tx.connectionId);

    if (check.status === "joined") {
      await deleteTx(env.OAUTH_KV, tx.txId);
      const { redirectTo } = await oauthApi.completeAuthorization({
        request: tx.authRequest,
        userId: tx.connectionId,
        metadata: {
          appName: tx.appName,
          appHost: tx.appHost,
          clientId: check.clientId,
        },
        scope: tx.authRequest.scope,
        props: { connectionId: tx.connectionId } satisfies ConnectionProps,
      });
      const clearCookie = clearAuthCookie(url);
      if (wantsJson) {
        return withSecurityHeaders(
          Response.json({ status: "joined", redirectTo }, { headers: { "set-cookie": clearCookie } }),
        );
      }
      return redirectResponse(redirectTo, 302, [clearCookie]);
    }

    if (check.status === "expired") {
      await deleteTx(env.OAUTH_KV, tx.txId);
      await stub.destroy();
      const clearCookie = clearAuthCookie(url);
      if (wantsJson) {
        return withSecurityHeaders(
          Response.json({ status: "expired" }, { headers: { "set-cookie": clearCookie } }),
        );
      }
      return htmlResponse(
        renderErrorPage("Pairing code expired", "No device approved the code before it expired. Start again from your AI app."),
        400,
        { "set-cookie": clearCookie },
      );
    }

    if (check.status === "failed") {
      await deleteTx(env.OAUTH_KV, tx.txId);
      await stub.destroy();
      const clearCookie = clearAuthCookie(url);
      if (wantsJson) {
        return withSecurityHeaders(
          Response.json({ status: "failed", message: check.message }, { headers: { "set-cookie": clearCookie } }),
        );
      }
      return htmlResponse(renderErrorPage("Could not connect", check.message), 400, {
        "set-cookie": clearCookie,
      });
    }

    // Still waiting.
    if (wantsJson) {
      return withSecurityHeaders(Response.json({ status: "waiting" }));
    }
    return formPage(env, tx,
      renderPairingPage({
        txId: tx.txId,
        appName: tx.appName,
        appHost: tx.appHost,
        formattedCode: tx.pairingFormatted ?? "",
        rawCode: tx.pairingCode ?? "",
        relay: tx.pairingRelay ?? env.DEFAULT_RELAY_URL,
        clientId: tx.clientId ?? "",
      }),
    );
  }

  if (request.method === "POST" && pathname === "/authorize/cancel") {
    if (!checkSameOrigin(request, url)) {
      return htmlResponse(renderErrorPage("Origin check failed", "Reload and try again."), 403);
    }
    const form = await readFormBody(request);
    const txId = form.get("tx") ?? "";
    const tx = await loadBoundTx(request, url, env.OAUTH_KV, txId);
    const clearCookie = clearAuthCookie(url);
    if (!tx) {
      return htmlResponse(renderErrorPage("Cancelled", "The connection was cancelled."), 200, {
        "set-cookie": clearCookie,
      });
    }
    await deleteTx(env.OAUTH_KV, tx.txId);
    await env.CONNECTION.getByName(tx.connectionId).destroy();
    const redirectTo = authorizationErrorRedirect(tx.authRequest, "access_denied", "user cancelled");
    return redirectResponse(redirectTo, 302, [clearCookie]);
  }

  return new Response("Not Found", { status: 404 });
}
