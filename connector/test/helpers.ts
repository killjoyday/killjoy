// Scripted AI app OAuth 2.1 + PKCE + MCP test helper.

import { SELF } from "cloudflare:test";
import { b64, randomBytes, sha256, utf8 } from "../../sdk/ts/src/encoding.ts";
import type { AdmitOptions, TestDevice } from "../../sdk/ts/src/testing.ts";

export const CONNECTOR_ORIGIN = "https://mcp.killjoy.day";
export const RELAY_URL = "http://127.0.0.1:8791";

export interface RegisteredClient {
  client_id: string;
  client_secret?: string;
  redirect_uris: string[];
  client_name?: string;
}

export async function registerClient(options: {
  name?: string;
  redirectUri?: string;
  publicClient?: boolean;
} = {}): Promise<RegisteredClient> {
  const redirectUri = options.redirectUri ?? "https://claude.ai/api/mcp/auth_callback";
  const res = await SELF.fetch(`${CONNECTOR_ORIGIN}/register`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({
      client_name: options.name ?? "Claude",
      redirect_uris: [redirectUri],
      grant_types: ["authorization_code", "refresh_token"],
      response_types: ["code"],
      token_endpoint_auth_method: options.publicClient ? "none" : "client_secret_post",
    }),
  });
  if (!res.ok) {
    throw new Error(`DCR failed (${res.status}): ${await res.text()}`);
  }
  return (await res.json()) as RegisteredClient;
}

export function makePkce(): { verifier: string; challenge: string } {
  const verifier = b64(randomBytes(32));
  const challenge = b64(sha256(utf8(verifier)));
  return { verifier, challenge };
}

export function extractCookie(res: Response): string {
  const setCookie = res.headers.get("set-cookie");
  if (!setCookie) throw new Error("expected Set-Cookie header");
  return setCookie.split(";")[0]!;
}

export function extractHiddenInput(html: string, name: string): string {
  const match = html.match(new RegExp(`<input[^>]+name="${name}"[^>]+value="([^"]*)"`));
  if (!match?.[1]) throw new Error(`missing hidden input ${name}`);
  return match[1];
}

export function extractPairingCode(html: string): string {
  const match = html.match(/killjoy pair accept ([a-z2-7]{16})\b/);
  if (!match?.[1]) throw new Error(`missing pairing code in html`);
  return match[1];
}

export interface ConnectedApp {
  client: RegisteredClient;
  accessToken: string;
  refreshToken: string;
  connectionId: string;
  mcpCall(method: string, params?: Record<string, unknown>, id?: number): Promise<{ status: number; body: any }>;
  callTool(name: string, args?: Record<string, unknown>): Promise<{ isError: boolean; data: any; text: string }>;
  listTools(): Promise<{ name: string; description: string; inputSchema: Record<string, unknown> }[]>;
}

/** Runs the full OAuth 2.1 + PKCE + pairing-code flow with a TestDevice. */
export async function connectByPairing(
  device: TestDevice,
  admitOptions: AdmitOptions = {},
  options: { appName?: string; zone?: string; relay?: string; publicClient?: boolean } = {},
): Promise<ConnectedApp> {
  const client = await registerClient({
    name: options.appName ?? "Claude",
    publicClient: options.publicClient ?? true,
  });
  const redirectUri = client.redirect_uris[0]!;
  const pkce = makePkce();
  const state = b64(randomBytes(16));

  const authUrl = new URL(`${CONNECTOR_ORIGIN}/authorize`);
  authUrl.searchParams.set("response_type", "code");
  authUrl.searchParams.set("client_id", client.client_id);
  authUrl.searchParams.set("redirect_uri", redirectUri);
  authUrl.searchParams.set("state", state);
  authUrl.searchParams.set("code_challenge", pkce.challenge);
  authUrl.searchParams.set("code_challenge_method", "S256");
  authUrl.searchParams.set("resource", `${CONNECTOR_ORIGIN}/mcp`);

  const authRes = await SELF.fetch(authUrl.toString());
  if (authRes.status !== 200) {
    throw new Error(`/authorize failed (${authRes.status}): ${await authRes.text()}`);
  }
  const cookie = extractCookie(authRes);
  const authHtml = await authRes.text();
  const tx = extractHiddenInput(authHtml, "tx");

  const pairForm = new URLSearchParams({
    tx,
    relay: options.relay ?? RELAY_URL,
    zone: options.zone ?? "Etc/UTC",
  });
  const pairRes = await SELF.fetch(`${CONNECTOR_ORIGIN}/authorize/pair`, {
    method: "POST",
    headers: {
      "content-type": "application/x-www-form-urlencoded",
      origin: CONNECTOR_ORIGIN,
      cookie,
    },
    body: pairForm.toString(),
  });
  if (pairRes.status !== 200) {
    throw new Error(`/authorize/pair failed (${pairRes.status}): ${await pairRes.text()}`);
  }
  const pairHtml = await pairRes.text();
  const code = extractPairingCode(pairHtml);

  // Device admits the connection.
  await device.admit(code, admitOptions);

  // Browser checks admission and receives redirect with OAuth code.
  const checkRes = await SELF.fetch(`${CONNECTOR_ORIGIN}/authorize/pair/check`, {
    method: "POST",
    headers: {
      "content-type": "application/x-www-form-urlencoded",
      accept: "application/json",
      origin: CONNECTOR_ORIGIN,
      cookie,
    },
    body: new URLSearchParams({ tx }).toString(),
  });
  if (checkRes.status !== 200) {
    throw new Error(`/authorize/pair/check failed (${checkRes.status}): ${await checkRes.text()}`);
  }
  const checkJson = (await checkRes.json()) as { status: string; redirectTo?: string };
  if (checkJson.status !== "joined" || !checkJson.redirectTo) {
    throw new Error(`expected joined redirect, got ${JSON.stringify(checkJson)}`);
  }

  const callbackUrl = new URL(checkJson.redirectTo);
  if (callbackUrl.searchParams.get("state") !== state) {
    throw new Error("OAuth state mismatch");
  }
  const authCode = callbackUrl.searchParams.get("code");
  if (!authCode) throw new Error("missing OAuth code in redirect");

  // Exchange authorization code for access + refresh tokens.
  const tokenBody = new URLSearchParams({
    grant_type: "authorization_code",
    code: authCode,
    redirect_uri: redirectUri,
    client_id: client.client_id,
    code_verifier: pkce.verifier,
    resource: `${CONNECTOR_ORIGIN}/mcp`,
  });
  if (client.client_secret) {
    tokenBody.set("client_secret", client.client_secret);
  }
  const tokenRes = await SELF.fetch(`${CONNECTOR_ORIGIN}/token`, {
    method: "POST",
    headers: { "content-type": "application/x-www-form-urlencoded" },
    body: tokenBody.toString(),
  });
  if (tokenRes.status !== 200) {
    throw new Error(`/token failed (${tokenRes.status}): ${await tokenRes.text()}`);
  }
  const tokens = (await tokenRes.json()) as { access_token: string; refresh_token: string };
  const connectionId = tokens.access_token.split(":")[0]!;

  return makeConnectedApp(client, tokens.access_token, tokens.refresh_token, connectionId);
}

export function makeConnectedApp(
  client: RegisteredClient,
  accessToken: string,
  refreshToken: string,
  connectionId: string,
): ConnectedApp {
  let nextId = 1;
  const mcpCall = async (method: string, params?: Record<string, unknown>, id = nextId++) => {
    const res = await SELF.fetch(`${CONNECTOR_ORIGIN}/mcp`, {
      method: "POST",
      headers: {
        "content-type": "application/json",
        authorization: `Bearer ${accessToken}`,
      },
      body: JSON.stringify({ jsonrpc: "2.0", id, method, ...(params ? { params } : {}) }),
    });
    const text = await res.text();
    return { status: res.status, body: text ? JSON.parse(text) : null };
  };
  return {
    client,
    accessToken,
    refreshToken,
    connectionId,
    mcpCall,
    async listTools() {
      const { status, body } = await mcpCall("tools/list");
      if (status !== 200) throw new Error(`tools/list failed (${status}): ${JSON.stringify(body)}`);
      return body.result.tools;
    },
    async callTool(name: string, args: Record<string, unknown> = {}) {
      const { status, body } = await mcpCall("tools/call", { name, arguments: args });
      if (status !== 200) throw new Error(`tools/call ${name} failed (${status}): ${JSON.stringify(body)}`);
      if (body.error) throw new Error(`JSON-RPC error on ${name}: ${JSON.stringify(body.error)}`);
      return {
        isError: Boolean(body.result.isError),
        data: body.result.isError ? undefined : JSON.parse(body.result.content[0].text),
        text: body.result.content?.[0]?.text ?? "",
      };
    },
  };
}
