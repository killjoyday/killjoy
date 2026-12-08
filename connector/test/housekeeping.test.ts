import { env, runDurableObjectAlarm, runInDurableObject } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { TestDevice } from "../../sdk/ts/src/testing.ts";
import { IDLE_EXPIRY_MS } from "../src/connection.ts";
import { checkRateLimit, clientAddress, tokenLimitKey } from "../src/limits.ts";
import { getOAuthHelpers, revokeAllGrantsForConnection } from "../src/oauth.ts";
import { RELAY_URL, connectByPairing } from "./helpers.ts";

async function countKvRows(connectionId: string): Promise<number> {
  const stub = env.CONNECTION.getByName(connectionId);
  return runInDurableObject(stub, async (_instance, state) => {
    const tables = state.storage.sql
      .exec<{ name: string }>("SELECT name FROM sqlite_master WHERE type='table' AND name='kv'")
      .toArray();
    if (tables.length === 0) return 0;
    const rows = state.storage.sql.exec<{ k: string }>("SELECT k FROM kv").toArray();
    return rows.length;
  });
}

describe("connector housekeeping (daily alarm) and rate limits", () => {
  it("daily alarm keeps an active connection and reschedules itself", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });
    const app = await connectByPairing(device, { read: ["rules"] }, { appName: "Claude" });
    expect(await countKvRows(app.connectionId)).toBeGreaterThanOrEqual(2);

    const stub = env.CONNECTION.getByName(app.connectionId);
    const ran = await runDurableObjectAlarm(stub);
    expect(ran).toBe(true);

    // Still present, still works, and has a fresh alarm scheduled.
    expect(await countKvRows(app.connectionId)).toBeGreaterThanOrEqual(2);
    const nextAlarm = await runInDurableObject(stub, async (_instance, state) => state.storage.getAlarm());
    expect(typeof nextAlarm).toBe("number");
    expect(nextAlarm!).toBeGreaterThan(Date.now());

    const status = await app.callTool("status");
    expect(status.isError).toBe(false);
  });

  it("daily alarm wipes DO storage and revokes OAuth grants when Killjoy revoked the agent", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });
    const app = await connectByPairing(device, { read: ["rules"] }, { appName: "Claude" });
    const status = await app.callTool("status");
    expect(status.isError).toBe(false);
    const agentClientId = status.data.client as string;

    await device.revoke(agentClientId);

    // Trigger the daily alarm (without any MCP call arriving first).
    const stub = env.CONNECTION.getByName(app.connectionId);
    const ran = await runDurableObjectAlarm(stub);
    expect(ran).toBe(true);

    expect(await countKvRows(app.connectionId)).toBe(0);
    const grants = await getOAuthHelpers(env).listUserGrants(app.connectionId);
    expect(grants.items).toHaveLength(0);

    const after = await app.mcpCall("tools/list");
    expect(after.status).toBe(401);
  });

  it("daily alarm wipes DO storage when the OAuth grant is gone", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });
    const app = await connectByPairing(device, { read: ["rules"] }, { appName: "Claude" });
    expect(await countKvRows(app.connectionId)).toBeGreaterThanOrEqual(2);

    // Simulate the OAuth grant expiring or disappearing in OAUTH_KV without /revoke hitting the DO.
    await revokeAllGrantsForConnection(getOAuthHelpers(env), app.connectionId);

    const stub = env.CONNECTION.getByName(app.connectionId);
    const ran = await runDurableObjectAlarm(stub);
    expect(ran).toBe(true);

    expect(await countKvRows(app.connectionId)).toBe(0);
  });

  it("daily alarm wipes DO storage and revokes OAuth grants after 90 days idle", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });
    const app = await connectByPairing(device, { read: ["rules"] }, { appName: "Claude" });
    expect(await countKvRows(app.connectionId)).toBeGreaterThanOrEqual(2);

    const stub = env.CONNECTION.getByName(app.connectionId);
    const expiredAt = Date.now() - IDLE_EXPIRY_MS - 1000;
    await runInDurableObject(stub, async (_instance, state) => {
      state.storage.sql.exec("UPDATE lifecycle SET last_used_at = ? WHERE id = 1", expiredAt);
    });

    const ran = await runDurableObjectAlarm(stub);
    expect(ran).toBe(true);

    expect(await countKvRows(app.connectionId)).toBe(0);
    const grants = await getOAuthHelpers(env).listUserGrants(app.connectionId);
    expect(grants.items).toHaveLength(0);

    const after = await app.mcpCall("tools/list");
    expect(after.status).toBe(401);
  });

  it("enforces rate limits with 429 + Retry-After and ignores X-Forwarded-For", async () => {
    const reqWithSpoof = new Request("https://mcp.killjoy.day/token", {
      headers: { "x-forwarded-for": "1.2.3.4" },
    });
    expect(clientAddress(reqWithSpoof)).toBe("unknown");

    const reqWithCfIp = new Request("https://mcp.killjoy.day/token", {
      headers: { "cf-connecting-ip": "203.0.113.9", "x-forwarded-for": "1.2.3.4" },
    });
    expect(clientAddress(reqWithCfIp)).toBe("203.0.113.9");

    const seenKeys: string[] = [];
    const rejectingLimiter: RateLimit = {
      async limit({ key }) {
        seenKeys.push(key);
        return { success: false };
      },
    };

    const jsonRes = await checkRateLimit({
      limiter: rejectingLimiter,
      scope: "mcp",
      key: "conn_test",
      periodSeconds: 60,
      message: "Too many MCP requests.",
    });
    expect(jsonRes).not.toBeNull();
    expect(jsonRes!.status).toBe(429);
    expect(jsonRes!.headers.get("retry-after")).toBe("60");
    expect(seenKeys).toEqual(["killjoy-connector:mcp:conn_test"]);
    expect(await jsonRes!.json()).toEqual({
      error: "rate_limited",
      error_description: "Too many MCP requests.",
    });

    const browserRes = await checkRateLimit({
      limiter: rejectingLimiter,
      scope: "authorize",
      key: "203.0.113.9",
      periodSeconds: 45,
      message: "Too many authorization attempts.",
      request: new Request("https://mcp.killjoy.day/authorize", { headers: { accept: "text/html" } }),
      htmlWhenBrowser: true,
    });
    expect(browserRes).not.toBeNull();
    expect(browserRes!.status).toBe(429);
    expect(browserRes!.headers.get("retry-after")).toBe("45");
    expect(browserRes!.headers.get("content-type")).toContain("text/html");
    expect(await browserRes!.text()).toContain("Too many authorization attempts.");
  });

  it("keys /token limits on the grant, then the client, then the address", async () => {
    const form = (body: string, headers: Record<string, string> = {}) =>
      new Request("https://mcp.killjoy.day/token", {
        method: "POST",
        headers: { "content-type": "application/x-www-form-urlencoded", "cf-connecting-ip": "203.0.113.9", ...headers },
        body,
      });

    const refresh = form("grant_type=refresh_token&refresh_token=conn_a%3Agrant_b%3Asecret&client_id=cl1");
    expect(await tokenLimitKey(refresh)).toBe("grant:conn_a:grant_b");
    // The provider still reads the body afterwards.
    expect(await refresh.text()).toContain("refresh_token=");

    expect(await tokenLimitKey(form("grant_type=authorization_code&code=u%3Ag%3Ax&client_id=cl1"))).toBe("grant:u:g");
    expect(await tokenLimitKey(form("token=u%3Ag%3Ax"))).toBe("grant:u:g");
    expect(await tokenLimitKey(form("grant_type=refresh_token&refresh_token=nonsense&client_id=cl1"))).toBe("client:cl1");
    expect(
      await tokenLimitKey(form("grant_type=refresh_token&refresh_token=nonsense", { authorization: `Basic ${btoa("cl2:pw")}` })),
    ).toBe("client:cl2");
    expect(await tokenLimitKey(form("grant_type=refresh_token"))).toBe("address:203.0.113.9");
    expect(
      await tokenLimitKey(
        new Request("https://mcp.killjoy.day/token", {
          method: "POST",
          headers: { "content-type": "application/json", "cf-connecting-ip": "203.0.113.9" },
          body: "{}",
        }),
      ),
    ).toBe("address:203.0.113.9");
  });
});
