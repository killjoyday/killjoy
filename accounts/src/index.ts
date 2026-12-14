// killjoy-accounts Cloudflare Worker.
// Serves sign-in (Google, GitHub, email code, passkey), account management,
// device linking (/v1/links, /link/{id}), bundle storage and signup tickets.

import { WorkerEntrypoint } from "cloudflare:workers";
import { deleteSignIn, readUserBundle, storeUserBundle } from "./bundles";
import { CLIENT_JS } from "./client-bundle.gen";
import { CLIENT_ID_RE } from "./crypto";
import {
  type BundleRow,
  countSignInMethods,
  deleteConnection,
  getBundle,
  getLink,
  getUserById,
  listConnections,
  listIdentities,
  listPasskeys,
} from "./db";
import { clearDevOutbox, listDevOutbox } from "./email";
import {
  confirmEmailLinkToken,
  emailBrowserToken,
  inspectEmailLinkToken,
  startEmailChange,
  startEmailSignIn,
  verifyEmailChangeCode,
  verifyEmailSignInCode,
} from "./email-auth";
import { type AccountsConfig, getConfig, getConnectorOrigins } from "./env";
import {
  HttpError,
  LINK_CORS_HEADERS,
  applySecurityHeaders,
  buildCsp,
  handleErrors,
  htmlResponse,
  jsonResponse,
  parseCookies,
  readFormOrJson,
  readJsonObject,
  redirectResponse,
  requireSameOrigin,
  sanitizeNextUrl,
} from "./http";
import { clientAddress, enforceRateLimit, limitPeriods } from "./limits";
import { purgeExpired } from "./purge";
import {
  type CreateAgentLinkInput,
  checkCodeForLink,
  createAgentLink,
  createLink,
  getLinkAnswer,
  getLinkBundle,
  putLinkAnswer,
  putLinkBundle,
  validateLinkId,
} from "./links";
import { handleOAuthCallback, startOAuth, type OAuthProvider } from "./oauth";
import {
  renderAccountPage,
  renderAppReturnPage,
  renderEmailConfirmPage,
  renderLinkDonePage,
  renderLinkPage,
  renderSignInPage,
} from "./pages";
import {
  attachRefreshedCookie,
  clearSessionCookie,
  createSession,
  deleteOtherSessions,
  deleteSessionById,
  listUserSessions,
  loadSession,
  requireSession,
} from "./session";
import { APP_CSS } from "./styles";
import { issueSignupTicket } from "./tickets";
import {
  createAuthenticationOptions,
  createRegistrationOptions,
  verifyAuthentication,
  verifyRegistration,
} from "./webauthn";

function withCors(response: Response): Response {
  const out = new Response(response.body, response);
  for (const [k, v] of Object.entries(LINK_CORS_HEADERS)) out.headers.set(k, v);
  return out;
}

// This preference records only the method and whether this browser has signed
// in before. It never identifies a person or authorizes a link.
const METHOD_COOKIE = "__Host-killjoy_method";

function rememberMethod(request: Request, response: Response, method: "email" | "passkey" | OAuthProvider): Response {
  const returning = parseCookies(request).has(METHOD_COOKIE) ? ".returning" : "";
  response.headers.append("set-cookie", `${METHOD_COOKIE}=${method}${returning}; Path=/; HttpOnly; Secure; SameSite=Lax; Max-Age=15552000`);
  return response;
}

function acceptsHtml(request: Request): boolean {
  const accept = request.headers.get("accept") ?? "";
  return accept.includes("text/html") && !accept.includes("application/json");
}

function isPublicLinkEndpoint(method: string, parts: string[]): boolean {
  if (parts[0] !== "v1" || parts[1] !== "links") return false;
  if (parts.length === 2 && (method === "POST" || method === "OPTIONS")) return true;
  if (parts.length === 4 && parts[3] === "answer" && (method === "GET" || method === "OPTIONS")) return true;
  if (parts.length === 4 && parts[3] === "bundle" && (method === "PUT" || method === "OPTIONS")) return true;
  return false;
}

/**
 * Origins the browser script may connect to for relay calls (admitting,
 * renewing or disconnecting an agent connection in the browser).
 */
async function relayConnectOrigins(
  env: Env,
  config: AccountsConfig,
  userId: string,
  bundle: BundleRow | null,
): Promise<string[]> {
  const origins: string[] = [];
  const add = (raw: string) => {
    try {
      const parsed = new URL(raw);
      if ((parsed.protocol === "http:" || parsed.protocol === "https:") && !origins.includes(parsed.origin)) {
        origins.push(parsed.origin);
      }
    } catch {
      // Ignore malformed URL.
    }
  };
  add(config.relayUrl);
  if (bundle?.mode === "service") {
    try {
      const view = await readUserBundle(env, userId);
      if (view?.mode === "service") add(view.bundle.relay);
    } catch {
      // Fall back to configured relay origin if bundle cannot be read.
    }
  }
  return origins;
}

async function route(request: Request, env: Env): Promise<Response> {
  const url = new URL(request.url);
  const method = request.method;
  const parts = url.pathname.split("/").filter(Boolean);
  const config = getConfig(env, url);
  const ip = clientAddress(request);
  const periods = limitPeriods(env);

  // --- Static assets --------------------------------------------------------

  if (method === "GET" && url.pathname === "/assets/app.css") {
    return applySecurityHeaders(
      new Response(APP_CSS, {
        headers: {
          "content-type": "text/css; charset=utf-8",
          "cache-control": "public, max-age=300",
        },
      }),
    );
  }
  if (method === "GET" && url.pathname === "/assets/app.js") {
    return applySecurityHeaders(
      new Response(CLIENT_JS, {
        headers: {
          "content-type": "application/javascript; charset=utf-8",
          "cache-control": "public, max-age=300",
        },
      }),
    );
  }
  if (method === "GET" && url.pathname === "/.well-known/assetlinks.json") {
    const statements =
      config.androidApp.sha256CertFingerprints.length > 0
        ? [
            {
              relation: ["delegate_permission/common.handle_all_urls"],
              target: {
                namespace: "android_app",
                package_name: config.androidApp.packageName,
                sha256_cert_fingerprints: config.androidApp.sha256CertFingerprints,
              },
            },
          ]
        : [];
    return applySecurityHeaders(
      new Response(JSON.stringify(statements, null, 2), {
        headers: {
          "content-type": "application/json; charset=utf-8",
          "cache-control": "public, max-age=300",
        },
      }),
    );
  }

  // --- Dev/test-only email outbox -------------------------------------------

  if (url.pathname === "/__dev/outbox") {
    if (!config.devEmailOutbox) throw new HttpError("not_found", "no such route");
    if (method === "GET") {
      return jsonResponse({ messages: await listDevOutbox(env.DB) });
    }
    if (method === "DELETE") {
      await clearDevOutbox(env.DB);
      return jsonResponse({ ok: true });
    }
    throw new HttpError("not_found", "no such route");
  }

  // Dev/test-only HTTP bridge for creating agent links in browser E2E tests
  // (in production agent links are created only via WorkerEntrypoint RPC).
  if (url.pathname === "/__dev/agent-links") {
    if (!config.devEmailOutbox) throw new HttpError("not_found", "no such route");
    if (method === "POST") {
      const body = await readJsonObject(request, 8 * 1024);
      const created = await createAgentLink(env.DB, body, config.connectorOrigins);
      return jsonResponse(
        { id: created.id, url: `${url.origin}/link/${created.id}`, expires_at: created.expires_at },
        created.status,
      );
    }
    throw new HttpError("not_found", "no such route");
  }

  // --- CORS preflight for public /v1/links endpoints ------------------------

  if (method === "OPTIONS" && isPublicLinkEndpoint("OPTIONS", parts)) {
    return new Response(null, { status: 204, headers: LINK_CORS_HEADERS });
  }

  // --- Public /v1/links endpoints (unauthenticated, CORS *) -----------------

  if (parts[0] === "v1" && parts[1] === "links") {
    if (parts.length === 2 && method === "POST") {
      await enforceRateLimit(env.RL_LINK_WRITE, "link", ip, periods.linkWrite, "too many link requests");
      const body = await readJsonObject(request, 8 * 1024);
      const created = await createLink(env.DB, body, {
        requestOrigin: url.origin,
        allowRequestOriginAppReturn: config.devEmailOutbox,
      });
      return withCors(
        jsonResponse(
          { id: created.id, url: `${url.origin}/link/${created.id}`, expires_at: created.expiresAt },
          created.status,
        ),
      );
    }

    if (parts.length === 4 && parts[3] === "answer" && method === "GET") {
      const box = await getLinkAnswer(env.DB, parts[2]!, url.searchParams.get("code"));
      return withCors(jsonResponse({ box }));
    }

    if (parts.length === 4 && parts[3] === "bundle" && method === "PUT") {
      await enforceRateLimit(env.RL_LINK_WRITE, "link", ip, periods.linkWrite, "too many link requests");
      const body = await readJsonObject(request, 32 * 1024);
      const status = await putLinkBundle(env, parts[2]!, body);
      return withCors(jsonResponse({}, status));
    }

    // Authenticated browser-side link endpoints (require session + Origin on write)
    if (parts.length === 4 && parts[3] === "answer" && method === "PUT") {
      requireSameOrigin(request, url);
      await enforceRateLimit(env.RL_LINK_WRITE, "link", ip, periods.linkWrite, "too many link requests");
      const active = await requireSession(request, env.DB);
      const body = await readJsonObject(request, 32 * 1024);
      const result = await putLinkAnswer(env, parts[2]!, active.session.user_id, body);
      return attachRefreshedCookie(
        jsonResponse(result.code ? { code: result.code } : {}, result.status),
        active.refreshedCookie,
      );
    }

    if (parts.length === 4 && parts[3] === "bundle" && method === "GET") {
      const active = await requireSession(request, env.DB);
      const box = await getLinkBundle(env.DB, parts[2]!, active.session.user_id);
      return attachRefreshedCookie(jsonResponse({ box }), active.refreshedCookie);
    }

    throw new HttpError("not_found", "no such route");
  }

  // --- Pages ----------------------------------------------------------------

  if (method === "GET" && url.pathname === "/") {
    const nextUrl = sanitizeNextUrl(url.searchParams.get("next"), "/account");
    const active = await loadSession(request, env.DB);
    if (active) {
      return attachRefreshedCookie(redirectResponse(nextUrl), active.refreshedCookie);
    }
    const link = nextUrl.startsWith("/link/") ? await getLink(env.DB, nextUrl.slice(6)) : null;
    return htmlResponse(renderSignInPage({
      config, nextUrl,
      destination: link?.kind === "agent" ? undefined : link?.name,
      lastMethod: parseCookies(request).get(METHOD_COOKIE)?.split(".")[0],
    }));
  }

  if (method === "GET" && url.pathname === "/account") {
    const active = await loadSession(request, env.DB);
    if (!active) return redirectResponse("/");
    const user = await getUserById(env.DB, active.session.user_id);
    if (!user) return redirectResponse("/", 302, [clearSessionCookie()]);
    const [identities, passkeys, sessions, bundle, connections] = await Promise.all([
      listIdentities(env.DB, user.id),
      listPasskeys(env.DB, user.id),
      listUserSessions(env.DB, user.id),
      getBundle(env.DB, user.id),
      listConnections(env.DB, user.id),
    ]);
    const connectOrigins =
      connections.length > 0 ? await relayConnectOrigins(env, config, user.id, bundle) : [];
    const cspHeader =
      connectOrigins.length > 0 ? { "content-security-policy": buildCsp(connectOrigins) } : undefined;
    return attachRefreshedCookie(
      htmlResponse(
        renderAccountPage({
          config,
          user,
          identities,
          passkeys,
          sessions,
          currentSessionId: active.session.id,
          bundle,
          connections,
        }),
        200,
        cspHeader,
      ),
      active.refreshedCookie,
    );
  }

  if (method === "GET" && url.pathname === "/app/return") {
    // Fallback page when Android does not intercept the App Link (e.g., app not installed).
    // Never read or echo query parameters so the one-time return code never appears in HTML.
    return htmlResponse(renderAppReturnPage(), 200, { "referrer-policy": "no-referrer" });
  }

  if (method === "GET" && parts.length === 3 && parts[0] === "link" && parts[2] === "done") {
    // Landing page for browser-extension `return: "tab"` links (code is in the URL fragment).
    return htmlResponse(renderLinkDonePage());
  }

  if (method === "GET" && parts.length === 2 && parts[0] === "link") {
    let validId: string | null = null;
    try {
      validId = validateLinkId(parts[1]).id;
    } catch {
      validId = null;
    }

    const active = await loadSession(request, env.DB);
    if (!active) {
      const nextParam = validId ? `?next=${encodeURIComponent(`/link/${validId}`)}` : "";
      return redirectResponse(`/${nextParam}`);
    }
    const user = await getUserById(env.DB, active.session.user_id);
    if (!user) return redirectResponse("/", 302, [clearSessionCookie()]);

    const link = validId ? await getLink(env.DB, validId) : null;
    const bundle = await getBundle(env.DB, user.id);
    const cspHeader =
      link?.kind === "agent"
        ? { "content-security-policy": buildCsp(await relayConnectOrigins(env, config, user.id, bundle)) }
        : undefined;
    const isOtherDevice = link !== null && link.kind !== "agent" && link.return_to === null;

    return attachRefreshedCookie(
      htmlResponse(
        renderLinkPage({
          link,
          checkCode: isOtherDevice ? checkCodeForLink(link) : null,
          user,
          bundle,
          sessionCreatedAt: active.session.created_at,
          returning: parseCookies(request).get(METHOD_COOKIE)?.endsWith(".returning") ?? false,
        }),
        link ? 200 : 404,
        cspHeader,
      ),
      active.refreshedCookie,
    );
  }

  // --- Email authentication -------------------------------------------------

  if (method === "POST" && url.pathname === "/auth/email/start") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_SIGNIN_START, "signin", ip, periods.signinStart, "too many sign-in attempts");
    const fields = await readFormOrJson(request);
    const nextUrl = sanitizeNextUrl(fields.next, "/account");
    // The emailed link will work only in this browser.
    const browser = emailBrowserToken(request);
    try {
      await startEmailSignIn(env, config, url.origin, fields.email ?? "", nextUrl, browser.token);
    } catch (err) {
      if (acceptsHtml(request) && err instanceof HttpError && err.code !== "server_error") {
        return htmlResponse(
          renderSignInPage({ config, nextUrl, error: err.message }),
          err.code === "rate_limited" ? 429 : 400,
        );
      }
      throw err;
    }
    if (acceptsHtml(request)) {
      return htmlResponse(
        renderSignInPage({ config, nextUrl, emailSentTo: (fields.email ?? "").trim().toLowerCase() }),
        200,
        { "set-cookie": browser.setCookie },
      );
    }
    return jsonResponse(
      {
        sent: true,
        message: "We sent a 6-digit sign-in code to your email address. It expires in 10 minutes.",
      },
      200,
      { "set-cookie": browser.setCookie },
    );
  }

  if (method === "POST" && url.pathname === "/auth/email/verify") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_CODE_CHECK, "code", ip, periods.codeCheck, "too many code attempts");
    const fields = await readFormOrJson(request);
    try {
      const result = await verifyEmailSignInCode(env.DB, request, fields.email ?? "", fields.code ?? "");
      if (acceptsHtml(request)) {
        return rememberMethod(request, redirectResponse(result.nextUrl, 303, [result.setCookie]), "email");
      }
      return rememberMethod(request, jsonResponse(
        { ok: true, redirect: result.nextUrl },
        200,
        { "set-cookie": result.setCookie },
      ), "email");
    } catch (err) {
      if (acceptsHtml(request) && err instanceof HttpError) {
        return htmlResponse(
          renderSignInPage({
            config,
            nextUrl: sanitizeNextUrl(fields.next),
            emailSentTo: (fields.email ?? "").trim().toLowerCase(),
            error: err.message,
          }),
          400,
        );
      }
      throw err;
    }
  }

  if (method === "GET" && url.pathname === "/auth/email") {
    const token = url.searchParams.get("token") ?? "";
    const active = await loadSession(request, env.DB);
    const info = await inspectEmailLinkToken(env.DB, request, token);
    return attachRefreshedCookie(
      htmlResponse(
        renderEmailConfirmPage({
          token,
          purpose: info?.purpose ?? null,
          usableHere: info?.usableHere ?? false,
          signedIn: active !== null,
        }),
        info ? 200 : 400,
      ),
      active?.refreshedCookie ?? null,
    );
  }

  if (method === "POST" && url.pathname === "/auth/email/confirm") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_CODE_CHECK, "code", ip, periods.codeCheck, "too many code attempts");
    const active = await loadSession(request, env.DB);
    const fields = await readFormOrJson(request);
    const result = await confirmEmailLinkToken(
      env.DB,
      request,
      fields.token ?? "",
      active?.session.user_id ?? null,
    );
    const cookies: string[] = [];
    if (result.setCookie) cookies.push(result.setCookie);
    else if (active?.refreshedCookie) cookies.push(active.refreshedCookie);
    const response = redirectResponse(result.nextUrl, 303, cookies);
    return result.setCookie ? rememberMethod(request, response, "email") : response;
  }

  // --- OAuth (Google & GitHub) ----------------------------------------------

  if (parts[0] === "auth" && (parts[1] === "google" || parts[1] === "github")) {
    const provider: OAuthProvider = parts[1];

    if (parts.length === 3 && parts[2] === "start" && method === "GET") {
      await enforceRateLimit(env.RL_SIGNIN_START, "signin", ip, periods.signinStart, "too many sign-in attempts");
      const { redirectUrl, setCookie } = await startOAuth(env.DB, config, url.origin, provider, {
        mode: "sign_in",
        userId: null,
        nextUrl: url.searchParams.get("next") ?? undefined,
      });
      return redirectResponse(redirectUrl, 302, [setCookie]);
    }

    if (parts.length === 3 && parts[2] === "connect" && method === "POST") {
      requireSameOrigin(request, url);
      await enforceRateLimit(env.RL_SIGNIN_START, "signin", ip, periods.signinStart, "too many sign-in attempts");
      const active = await requireSession(request, env.DB);
      const { redirectUrl, setCookie } = await startOAuth(env.DB, config, url.origin, provider, {
        mode: "connect",
        userId: active.session.user_id,
      });
      const res = jsonResponse({ url: redirectUrl }, 200, { "set-cookie": setCookie });
      return attachRefreshedCookie(res, active.refreshedCookie);
    }

    if (parts.length === 3 && parts[2] === "callback" && method === "GET") {
      await enforceRateLimit(env.RL_CODE_CHECK, "code", ip, periods.codeCheck, "too many sign-in attempts");
      const active = await loadSession(request, env.DB);
      const result = await handleOAuthCallback(
        env.DB,
        config,
        request,
        url,
        provider,
        active?.session.user_id ?? null,
      );
      const response = redirectResponse(result.redirectUrl, 302, result.setCookies);
      return result.mode === "sign_in" ? rememberMethod(request, response, provider) : response;
    }
  }

  // --- Sign out -------------------------------------------------------------

  if (method === "POST" && url.pathname === "/auth/sign-out") {
    requireSameOrigin(request, url);
    const active = await loadSession(request, env.DB);
    if (active) {
      await deleteSessionById(env.DB, active.session.user_id, active.session.id);
    }
    if (acceptsHtml(request)) {
      const next = sanitizeNextUrl(url.searchParams.get("next"), "/");
      return redirectResponse(next === "/" ? "/" : `/?next=${encodeURIComponent(next)}`, 303, [clearSessionCookie()]);
    }
    return jsonResponse({ ok: true }, 200, { "set-cookie": clearSessionCookie() });
  }

  // --- Passkey APIs ---------------------------------------------------------

  if (method === "POST" && url.pathname === "/api/passkeys/auth/options") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_SIGNIN_START, "signin", ip, periods.signinStart, "too many sign-in attempts");
    const options = await createAuthenticationOptions(env.DB, config.webauthnRpId);
    return jsonResponse(options);
  }

  if (method === "POST" && url.pathname === "/api/passkeys/auth/verify") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_CODE_CHECK, "code", ip, periods.codeCheck, "too many sign-in attempts");
    const body = await readJsonObject(request, 16 * 1024);
    const cred = await verifyAuthentication(env.DB, {
      rpId: config.webauthnRpId,
      origin: url.origin,
      challengeId: typeof body.challenge_id === "string" ? body.challenge_id : "",
      credentialId: typeof body.credential_id === "string" ? body.credential_id : "",
      clientDataJSON: typeof body.clientDataJSON === "string" ? body.clientDataJSON : "",
      authenticatorData: typeof body.authenticatorData === "string" ? body.authenticatorData : "",
      signature: typeof body.signature === "string" ? body.signature : "",
      prfObserved: body.prf_supported === true,
    });
    const { setCookie } = await createSession(env.DB, cred.user_id, request);
    const nextUrl = sanitizeNextUrl(typeof body.next === "string" ? body.next : undefined, "/account");
    return rememberMethod(request, jsonResponse({ ok: true, redirect: nextUrl }, 200, { "set-cookie": setCookie }), "passkey");
  }

  if (method === "POST" && url.pathname === "/api/passkeys/register/options") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_SIGNIN_START, "signin", ip, periods.signinStart, "too many requests");
    const active = await requireSession(request, env.DB);
    const user = await getUserById(env.DB, active.session.user_id);
    if (!user) throw new HttpError("unauthenticated", "sign in required");
    const options = await createRegistrationOptions(env.DB, config.webauthnRpId, user);
    return attachRefreshedCookie(jsonResponse(options), active.refreshedCookie);
  }

  if (method === "POST" && url.pathname === "/api/passkeys/register/verify") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_CODE_CHECK, "code", ip, periods.codeCheck, "too many requests");
    const active = await requireSession(request, env.DB);
    const body = await readJsonObject(request, 32 * 1024);
    const row = await verifyRegistration(env.DB, {
      userId: active.session.user_id,
      rpId: config.webauthnRpId,
      origin: url.origin,
      challengeId: typeof body.challenge_id === "string" ? body.challenge_id : "",
      rawId: typeof body.rawId === "string" ? body.rawId : "",
      clientDataJSON: typeof body.clientDataJSON === "string" ? body.clientDataJSON : "",
      attestationObject: typeof body.attestationObject === "string" ? body.attestationObject : "",
      transports: Array.isArray(body.transports) ? (body.transports as string[]) : undefined,
      prfSupported: body.prf_supported === true,
      name: typeof body.name === "string" ? body.name : undefined,
    });
    return attachRefreshedCookie(
      jsonResponse(
        {
          credential_id: row.credential_id,
          name: row.name,
          prf_supported: row.prf_supported === 1,
        },
        201,
      ),
      active.refreshedCookie,
    );
  }

  if (method === "DELETE" && parts.length === 3 && parts[0] === "api" && parts[1] === "passkeys") {
    requireSameOrigin(request, url);
    const active = await requireSession(request, env.DB);
    const credId = decodeURIComponent(parts[2]!);
    const bundle = await getBundle(env.DB, active.session.user_id);
    if (bundle?.mode === "passkey" && bundle.passkey_credential_id === credId) {
      throw new HttpError(
        "conflict",
        "this passkey locks your recovery bundle; switch to sign-in mode or another passkey first",
      );
    }
    const methods = await countSignInMethods(env.DB, active.session.user_id);
    if (methods <= 1) {
      throw new HttpError("conflict", "you cannot remove your last sign-in method");
    }
    const res = await env.DB.prepare("DELETE FROM passkeys WHERE credential_id = ? AND user_id = ?")
      .bind(credId, active.session.user_id)
      .run();
    if ((res.meta.changes ?? 0) === 0) throw new HttpError("not_found", "passkey not found");
    return attachRefreshedCookie(jsonResponse({ ok: true }), active.refreshedCookie);
  }

  // --- Account management APIs ----------------------------------------------

  if (method === "GET" && url.pathname === "/api/account") {
    const active = await requireSession(request, env.DB);
    const user = await getUserById(env.DB, active.session.user_id);
    if (!user) throw new HttpError("unauthenticated", "sign in required");
    const [identities, passkeys, sessions, bundle, connections] = await Promise.all([
      listIdentities(env.DB, user.id),
      listPasskeys(env.DB, user.id),
      listUserSessions(env.DB, user.id),
      getBundle(env.DB, user.id),
      listConnections(env.DB, user.id),
    ]);
    return attachRefreshedCookie(
      jsonResponse({
        user: { id: user.id, email: user.email, created_at: user.created_at },
        identities: identities.map((i) => ({
          id: i.id,
          provider: i.provider,
          email: i.email,
          created_at: i.created_at,
        })),
        passkeys: passkeys.map((p) => ({
          credential_id: p.credential_id,
          name: p.name,
          prf_supported: p.prf_supported === 1,
          created_at: p.created_at,
          last_used_at: p.last_used_at,
        })),
        sessions: sessions.map((s) => ({
          id: s.id,
          current: s.id === active.session.id,
          user_agent: s.user_agent,
          created_at: s.created_at,
          last_seen_at: s.last_seen_at,
          expires_at: s.expires_at,
        })),
        connections: connections.map((c) => ({
          client_id: c.client_id,
          app_name: c.app_name,
          app_host: c.app_host,
          created_at: c.created_at,
        })),
        bundle: bundle
          ? {
              mode: bundle.mode,
              passkey_credential_id: bundle.passkey_credential_id,
              updated_at: bundle.updated_at,
            }
          : null,
        providers: {
          google: config.google !== null,
          github: config.github !== null,
        },
        rp_id: config.webauthnRpId,
      }),
      active.refreshedCookie,
    );
  }

  if (method === "DELETE" && parts.length === 3 && parts[0] === "api" && parts[1] === "connections") {
    requireSameOrigin(request, url);
    const active = await requireSession(request, env.DB);
    const clientId = decodeURIComponent(parts[2]!);
    if (!CLIENT_ID_RE.test(clientId)) {
      throw new HttpError("bad_request", "invalid client id");
    }
    const deleted = await deleteConnection(env.DB, active.session.user_id, clientId);
    if (!deleted) throw new HttpError("not_found", "connection not found");
    return attachRefreshedCookie(jsonResponse({ ok: true }), active.refreshedCookie);
  }

  if (method === "DELETE" && parts.length === 3 && parts[0] === "api" && parts[1] === "identities") {
    requireSameOrigin(request, url);
    const active = await requireSession(request, env.DB);
    const identId = parts[2]!;
    const methods = await countSignInMethods(env.DB, active.session.user_id);
    if (methods <= 1) {
      throw new HttpError("conflict", "you cannot remove your last sign-in method");
    }
    const existing = await env.DB.prepare("SELECT provider FROM identities WHERE id = ? AND user_id = ?")
      .bind(identId, active.session.user_id)
      .first<{ provider: string }>();
    if (!existing) throw new HttpError("not_found", "identity not found");

    const ops = [
      env.DB.prepare("DELETE FROM identities WHERE id = ? AND user_id = ?").bind(
        identId,
        active.session.user_id,
      ),
    ];
    if (existing.provider === "email") {
      ops.push(
        env.DB.prepare("UPDATE users SET email = NULL, updated_at = ? WHERE id = ?").bind(
          Date.now(),
          active.session.user_id,
        ),
      );
    }
    await env.DB.batch(ops);
    return attachRefreshedCookie(jsonResponse({ ok: true }), active.refreshedCookie);
  }

  if (method === "POST" && url.pathname === "/api/account/email/start") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_SIGNIN_START, "signin", ip, periods.signinStart, "too many email requests");
    const active = await requireSession(request, env.DB);
    const body = await readJsonObject(request, 4 * 1024);
    await startEmailChange(
      env,
      config,
      url.origin,
      active.session.user_id,
      typeof body.email === "string" ? body.email : "",
    );
    return attachRefreshedCookie(
      jsonResponse({
        sent: true,
        message: "We sent a 6-digit verification code to the new address. It expires in 10 minutes.",
      }),
      active.refreshedCookie,
    );
  }

  if (method === "POST" && url.pathname === "/api/account/email/verify") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_CODE_CHECK, "code", ip, periods.codeCheck, "too many code attempts");
    const active = await requireSession(request, env.DB);
    const body = await readJsonObject(request, 4 * 1024);
    const email = await verifyEmailChangeCode(
      env.DB,
      active.session.user_id,
      typeof body.email === "string" ? body.email : "",
      typeof body.code === "string" ? body.code : "",
    );
    return attachRefreshedCookie(jsonResponse({ ok: true, email }), active.refreshedCookie);
  }

  if (method === "DELETE" && parts.length === 3 && parts[0] === "api" && parts[1] === "sessions") {
    requireSameOrigin(request, url);
    const active = await requireSession(request, env.DB);
    const targetId = parts[2]!;
    if (targetId === "others") {
      const removed = await deleteOtherSessions(env.DB, active.session.user_id, active.session.id);
      return attachRefreshedCookie(jsonResponse({ ok: true, removed }), active.refreshedCookie);
    }
    const deleted = await deleteSessionById(env.DB, active.session.user_id, targetId);
    if (!deleted) throw new HttpError("not_found", "session not found");
    const headers: Record<string, string> = {};
    if (targetId === active.session.id) headers["set-cookie"] = clearSessionCookie();
    return jsonResponse({ ok: true }, 200, headers);
  }

  if (method === "POST" && url.pathname === "/api/account/delete") {
    requireSameOrigin(request, url);
    const active = await requireSession(request, env.DB);
    const body = await readJsonObject(request, 16 * 1024);
    const result = await deleteSignIn(env, config, active.session.user_id, body);
    return jsonResponse(result, 200, { "set-cookie": clearSessionCookie() });
  }

  // --- Bundle & Signup ticket APIs ------------------------------------------

  if (url.pathname === "/api/bundle") {
    const active = await requireSession(request, env.DB);
    if (method === "GET") {
      const view = await readUserBundle(env, active.session.user_id);
      if (!view) throw new HttpError("not_found", "no bundle stored");
      return attachRefreshedCookie(jsonResponse(view), active.refreshedCookie);
    }
    if (method === "PUT") {
      requireSameOrigin(request, url);
      const body = await readJsonObject(request, 32 * 1024);
      const saved = await storeUserBundle(env, active.session.user_id, body);
      return attachRefreshedCookie(jsonResponse(saved), active.refreshedCookie);
    }
  }

  if (method === "POST" && url.pathname === "/api/tickets") {
    requireSameOrigin(request, url);
    await enforceRateLimit(env.RL_TICKET, "ticket", ip, periods.ticket, "too many ticket requests");
    const active = await requireSession(request, env.DB);
    const issued = await issueSignupTicket(env, config, active.session.user_id);
    return attachRefreshedCookie(jsonResponse(issued, 201), active.refreshedCookie);
  }

  throw new HttpError("not_found", "no such route");
}

export async function handleRequest(request: Request, env: Env): Promise<Response> {
  const url = new URL(request.url);
  const parts = url.pathname.split("/").filter(Boolean);
  const publicLink = isPublicLinkEndpoint(request.method, parts);
  const response = await handleErrors(() => route(request, env));
  return publicLink ? withCors(response) : response;
}

export default class AccountsService extends WorkerEntrypoint<Env> {
  override async fetch(request: Request): Promise<Response> {
    return handleRequest(request, this.env);
  }

  override async scheduled(_controller: ScheduledController): Promise<void> {
    await purgeExpired(this.env.DB);
  }

  /**
   * RPC entrypoint called only by the hosted connector over a Cloudflare
   * service binding (`ACCOUNTS`). Public HTTP routes refuse `kind: "agent"`.
   */
  async createAgentLink(input: CreateAgentLinkInput): Promise<{ id: string; expires_at: number }> {
    const created = await createAgentLink(this.env.DB, input, getConnectorOrigins(this.env));
    return { id: created.id, expires_at: created.expires_at };
  }
}
