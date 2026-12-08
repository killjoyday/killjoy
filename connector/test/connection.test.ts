import { env, runInDurableObject, SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { TestDevice } from "../../sdk/ts/src/testing.ts";
import { importStoreKey, openValue } from "../src/sealed-storage.ts";
import {
  CONNECTOR_ORIGIN,
  RELAY_URL,
  connectByPairing,
  extractCookie,
  extractHiddenInput,
  makePkce,
  registerClient,
} from "./helpers.ts";

const WRONG_STORE_KEY = "QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE";

describe("connector OAuth, pairing flow, sealed storage, and revocation", () => {
  it("serves OpenAI's domain verification token as plain text", async () => {
    const res = await SELF.fetch(`${CONNECTOR_ORIGIN}/.well-known/openai-apps-challenge`);
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toBe("text/plain; charset=utf-8");
    expect(await res.text()).toBe("test-challenge-token");
  });

  it("serves landing page and OAuth discovery metadata", async () => {
    const home = await SELF.fetch(`${CONNECTOR_ORIGIN}/`);
    expect(home.status).toBe(200);
    const html = await home.text();
    expect(html).toContain("https://killjoy.day/privacy");
    expect(html).toContain("https://mcp.killjoy.day/mcp");

    const prm = await SELF.fetch(`${CONNECTOR_ORIGIN}/.well-known/oauth-protected-resource`);
    expect(prm.status).toBe(200);
    const prmJson = (await prm.json()) as { resource: string; authorization_servers: string[] };
    expect(prmJson.resource).toBe(`${CONNECTOR_ORIGIN}/mcp`);
    expect(prmJson.authorization_servers).toEqual([CONNECTOR_ORIGIN]);

    const prmMcp = await SELF.fetch(`${CONNECTOR_ORIGIN}/.well-known/oauth-protected-resource/mcp`);
    expect(prmMcp.status).toBe(200);
    expect(await prmMcp.json()).toEqual(prmJson);

    const asm = await SELF.fetch(`${CONNECTOR_ORIGIN}/.well-known/oauth-authorization-server`);
    expect(asm.status).toBe(200);
    const asmJson = (await asm.json()) as {
      authorization_endpoint: string;
      token_endpoint: string;
      registration_endpoint: string;
      revocation_endpoint: string;
    };
    expect(asmJson.authorization_endpoint).toBe(`${CONNECTOR_ORIGIN}/authorize`);
    expect(asmJson.token_endpoint).toBe(`${CONNECTOR_ORIGIN}/token`);
    expect(asmJson.registration_endpoint).toBe(`${CONNECTOR_ORIGIN}/register`);
    expect(asmJson.revocation_endpoint).toBe(`${CONNECTOR_ORIGIN}/revoke`);

    // Unauthenticated /mcp returns 401 with Bearer challenge.
    const unauth = await SELF.fetch(`${CONNECTOR_ORIGIN}/mcp`, { method: "POST", body: "{}" });
    expect(unauth.status).toBe(401);
    expect(unauth.headers.get("www-authenticate")).toContain("Bearer");
  });

  it("enforces browser-binding cookie on /authorize steps", async () => {
    const client = await registerClient({ name: "Claude", publicClient: true });
    const pkce = makePkce();
    const authUrl = new URL(`${CONNECTOR_ORIGIN}/authorize`);
    authUrl.searchParams.set("response_type", "code");
    authUrl.searchParams.set("client_id", client.client_id);
    authUrl.searchParams.set("redirect_uri", client.redirect_uris[0]!);
    authUrl.searchParams.set("state", "st1");
    authUrl.searchParams.set("code_challenge", pkce.challenge);
    authUrl.searchParams.set("code_challenge_method", "S256");

    const authRes = await SELF.fetch(authUrl.toString());
    expect(authRes.status).toBe(200);
    const html = await authRes.text();
    const tx = extractHiddenInput(html, "tx");
    const realCookie = extractCookie(authRes);

    // Missing cookie is refused.
    const noCookie = await SELF.fetch(`${CONNECTOR_ORIGIN}/authorize/pair`, {
      method: "POST",
      headers: {
        "content-type": "application/x-www-form-urlencoded",
        origin: CONNECTOR_ORIGIN,
      },
      body: new URLSearchParams({ tx, relay: RELAY_URL }).toString(),
    });
    expect(noCookie.status).toBe(400);

    // Wrong cookie is refused.
    const wrongCookie = await SELF.fetch(`${CONNECTOR_ORIGIN}/authorize/pair`, {
      method: "POST",
      headers: {
        "content-type": "application/x-www-form-urlencoded",
        origin: CONNECTOR_ORIGIN,
        cookie: "__Host-killjoy-auth=wrong-token",
      },
      body: new URLSearchParams({ tx, relay: RELAY_URL }).toString(),
    });
    expect(wrongCookie.status).toBe(400);

    // Cancel with real cookie redirects with access_denied.
    const cancelRes = await SELF.fetch(`${CONNECTOR_ORIGIN}/authorize/cancel`, {
      method: "POST",
      headers: {
        "content-type": "application/x-www-form-urlencoded",
        origin: CONNECTOR_ORIGIN,
        cookie: realCookie,
      },
      body: new URLSearchParams({ tx }).toString(),
      redirect: "manual",
    });
    expect(cancelRes.status).toBe(302);
    const loc = new URL(cancelRes.headers.get("location")!);
    expect(loc.searchParams.get("error")).toBe("access_denied");
    expect(loc.searchParams.get("state")).toBe("st1");
  });

  it("completes OAuth via pairing code, answers status and list_rules, seals DO storage, and wipes on /revoke", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });
    const ruleId = "r_aaaaaaaaaaaaaaaaaaaaaaaaaa";
    await device.publish(device.streamId("rules"), "core/rule", {
      id: ruleId,
      kind: "block",
      owner: device.person,
      subject: device.person,
      name: "No YouTube",
      target: { any: [{ service: "youtube" }] },
      when: "always",
      action: [{ do: "block", close: true }],
      time: { zone: "device", day_resets: 240 },
      retire: { delay_ms: 86_400_000 },
      on_silence: { policy: "ignore", after_ms: 900_000 },
      min_version: 1,
    });

    const app = await connectByPairing(
      device,
      {
        read: ["summary", "rules", "state", "detail"],
        append: ["rules"],
        rules: { add_block: { max_retire_ms: 86_400_000 }, add_allow: false, retire: false },
      },
      { appName: "Claude", zone: "Australia/Melbourne" },
    );

    const init = await app.mcpCall("initialize", {
      protocolVersion: "2025-11-25",
      capabilities: {},
      clientInfo: { name: "Claude", version: "1.0" },
    });
    expect(init.status).toBe(200);
    expect(init.body.result.serverInfo.name).toBe("killjoy");
    expect(init.body.result.instructions).toContain("status");

    const tools = await app.listTools();
    const names = tools.map((t) => t.name);
    expect(names).toContain("status");
    expect(names).toContain("list_rules");
    expect(names).toContain("add_block");
    expect(names).not.toContain("add_allow");
    expect(names).not.toContain("retire_rule");

    const status = await app.callTool("status");
    expect(status.isError).toBe(false);
    expect(status.data.account).toBe(device.account);
    expect(status.data.person).toBe(device.person);
    expect(status.data.zone).toBe("Australia/Melbourne");
    expect(status.data.access).toContain("Claude");
    expect(status.data.unreadable_devices).toEqual([]);
    expect(status.data.disputes).toEqual([]);

    const rules = await app.callTool("list_rules");
    expect(rules.isError).toBe(false);
    expect(rules.data.rules).toHaveLength(1);
    expect(rules.data.rules[0].rule.id).toBe(ruleId);
    expect(rules.data.rules[0].in_force).toBe(true);

    // Raw DO SQLite rows are ciphertext unreadable without STORE_KEY and connectionId AAD.
    const stub = env.CONNECTION.getByName(app.connectionId);
    const rawRows = await runInDurableObject(stub, async (_instance, state) => {
      return state.storage.sql
        .exec<{ k: string; v: ArrayBuffer }>("SELECT k, v FROM kv")
        .toArray()
        .map((r) => ({ k: r.k, bytes: Array.from(new Uint8Array(r.v)) }));
    });
    expect(rawRows.length).toBeGreaterThanOrEqual(3);
    const decoder = new TextDecoder("utf-8", { fatal: false });
    const wrongKey = await importStoreKey(WRONG_STORE_KEY);
    const rightKey = await importStoreKey(env.STORE_KEY);
    for (const row of rawRows) {
      const text = decoder.decode(new Uint8Array(row.bytes));
      expect(text).not.toContain(device.account);
      expect(text).not.toContain("No YouTube");
      expect(text).not.toContain(device.secret.toB64());
      await expect(openValue(wrongKey, app.connectionId, row.k, new Uint8Array(row.bytes))).rejects.toThrow();
      await expect(openValue(rightKey, "conn_aaaaaaaaaaaaaaaaaaaaaaaaaa", row.k, new Uint8Array(row.bytes))).rejects.toThrow();
    }

    // Revoking the OAuth grant via /revoke invalidates tokens AND deletes everything in the DO.
    const revokeRes = await SELF.fetch(`${CONNECTOR_ORIGIN}/revoke`, {
      method: "POST",
      headers: { "content-type": "application/x-www-form-urlencoded" },
      body: new URLSearchParams({
        token: app.refreshToken,
        client_id: app.client.client_id,
      }).toString(),
    });
    expect(revokeRes.status).toBe(200);

    // Token no longer works.
    const afterRevoke = await app.mcpCall("tools/list");
    expect(afterRevoke.status).toBe(401);

    // Durable Object storage is completely empty.
    const rowsAfter = await runInDurableObject(stub, async (_instance, state) => {
      const tables = state.storage.sql
        .exec<{ name: string }>("SELECT name FROM sqlite_master WHERE type='table' AND name='kv'")
        .toArray();
      if (tables.length === 0) return [];
      return state.storage.sql.exec<{ k: string }>("SELECT k FROM kv").toArray();
    });
    expect(rowsAfter).toEqual([]);
  });

  it("wipes DO storage and revokes OAuth tokens when the Killjoy device revokes the connection", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });
    const app = await connectByPairing(device, { read: ["rules"] }, { appName: "ChatGPT" });
    const before = await app.callTool("status");
    expect(before.isError).toBe(false);
    const agentClientId = before.data.client as string;

    // Device revokes the agent on the relay.
    await device.revoke(agentClientId);

    // Next MCP call detects revocation, deletes everything in DO, revokes OAuth grant, returns 401.
    const after = await app.mcpCall("tools/call", { name: "status", arguments: {} });
    expect(after.status).toBe(401);

    const stub = env.CONNECTION.getByName(app.connectionId);
    const rowsAfter = await runInDurableObject(stub, async (_instance, state) => {
      const tables = state.storage.sql
        .exec<{ name: string }>("SELECT name FROM sqlite_master WHERE type='table' AND name='kv'")
        .toArray();
      if (tables.length === 0) return [];
      return state.storage.sql.exec<{ k: string }>("SELECT k FROM kv").toArray();
    });
    expect(rowsAfter).toEqual([]);
  });
});
