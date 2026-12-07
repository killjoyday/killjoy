import { env, runInDurableObject, SELF } from "cloudflare:test";
import { describe, expect, it } from "vitest";
import { TestDevice } from "../../sdk/ts/src/testing.ts";
import { importStoreKey, openValue } from "../src/sealed-storage.ts";

const RELAY = "http://127.0.0.1:8791";
const WRONG_STORE_KEY = "QUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUE";

async function mcpPost(connectionId: string, body: unknown): Promise<Response> {
  return SELF.fetch("https://mcp.mast.day/mcp", {
    method: "POST",
    headers: {
      "content-type": "application/json",
      "x-mast-connection": connectionId,
    },
    body: JSON.stringify(body),
  });
}

describe("connector skeleton, sealed storage, pairing and core", () => {
  it("serves a plain landing page linking privacy", async () => {
    const res = await SELF.fetch("https://mcp.mast.day/");
    expect(res.status).toBe(200);
    expect(res.headers.get("content-type")).toContain("text/html");
    const html = await res.text();
    expect(html).toContain("https://mast.day/privacy");
    expect(html).toContain("https://mcp.mast.day/mcp");
  });

  it("joins by pairing code, loads mast-web core, answers status and list_rules, and seals storage", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY,
      signupToken: "test",
      name: "laptop",
    });

    // Add a block rule on the device.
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

    const connectionId = "conn_test_pairing_01";
    const stub = env.CONNECTION.getByName(connectionId);
    const pairing = await stub.startPairing(connectionId, {
      relay: RELAY,
      name: "Claude",
      zone: "Australia/Melbourne",
    });
    expect(pairing.code).toHaveLength(16);
    expect(pairing.clientId).toMatch(/^c_/);

    // Before admission: waiting.
    const before = await stub.checkPairing(connectionId);
    expect(before.status).toBe("waiting");

    // Device admits the connection as an agent reading summary, rules, state, detail.
    await device.admit(pairing.code, {
      read: ["summary", "rules", "state", "detail"],
      append: ["rules"],
      rules: { add_block: { max_retire_ms: 86_400_000 }, add_allow: false, retire: false },
    });

    const joined = await stub.checkPairing(connectionId);
    expect(joined.status).toBe("joined");
    if (joined.status !== "joined") throw new Error("expected joined");
    expect(joined.account).toBe(device.account);
    expect(joined.person).toBe(device.person);

    // Initialize MCP session over /mcp.
    const initRes = await mcpPost(connectionId, {
      jsonrpc: "2.0",
      id: 1,
      method: "initialize",
      params: {
        protocolVersion: "2025-11-25",
        capabilities: {},
        clientInfo: { name: "test-ai", version: "0.1" },
      },
    });
    expect(initRes.status).toBe(200);
    const initJson = (await initRes.json()) as {
      result: { serverInfo: { name: string }; instructions: string };
    };
    expect(initJson.result.serverInfo.name).toBe("mast");
    expect(initJson.result.instructions).toContain("status");

    // tools/list returns status and list_rules.
    const listRes = await mcpPost(connectionId, {
      jsonrpc: "2.0",
      id: 2,
      method: "tools/list",
    });
    const listJson = (await listRes.json()) as { result: { tools: { name: string }[] } };
    expect(listJson.result.tools.map((t) => t.name).sort()).toEqual(["list_rules", "status"]);

    // Call status.
    const statusRes = await mcpPost(connectionId, {
      jsonrpc: "2.0",
      id: 3,
      method: "tools/call",
      params: { name: "status", arguments: {} },
    });
    const statusJson = (await statusRes.json()) as {
      result: {
        isError: boolean;
        structuredContent: {
          account: string;
          person: string;
          zone: string;
          access: string;
          unreadable_devices: unknown[];
          disputes: unknown[];
        };
      };
    };
    expect(statusJson.result.isError).toBe(false);
    expect(statusJson.result.structuredContent.account).toBe(device.account);
    expect(statusJson.result.structuredContent.person).toBe(device.person);
    expect(statusJson.result.structuredContent.zone).toBe("Australia/Melbourne");
    expect(statusJson.result.structuredContent.access).toContain("Claude");
    expect(statusJson.result.structuredContent.unreadable_devices).toEqual([]);
    expect(statusJson.result.structuredContent.disputes).toEqual([]);

    // Call list_rules and verify the block is returned by the WASM core.
    const rulesRes = await mcpPost(connectionId, {
      jsonrpc: "2.0",
      id: 4,
      method: "tools/call",
      params: { name: "list_rules", arguments: {} },
    });
    const rulesJson = (await rulesRes.json()) as {
      result: {
        isError: boolean;
        structuredContent: { rules: { rule: { id: string; name: string }; in_force: boolean }[] };
      };
    };
    expect(rulesJson.result.isError).toBe(false);
    expect(rulesJson.result.structuredContent.rules).toHaveLength(1);
    expect(rulesJson.result.structuredContent.rules[0]?.rule.id).toBe(ruleId);
    expect(rulesJson.result.structuredContent.rules[0]?.rule.name).toBe("No YouTube");
    expect(rulesJson.result.structuredContent.rules[0]?.in_force).toBe(true);

    // Inspect raw Durable Object SQLite storage: every kv row is ciphertext,
    // contains no plaintext account/rule/secret strings, cannot be opened with
    // another STORE_KEY or another connection id AAD.
    const rawRows = await runInDurableObject(stub, async (_instance, state) => {
      return state.storage.sql
        .exec<{ k: string; v: ArrayBuffer }>("SELECT k, v FROM kv")
        .toArray()
        .map((r) => ({ k: r.k, bytes: Array.from(new Uint8Array(r.v)) }));
    });
    expect(rawRows.length).toBeGreaterThanOrEqual(3); // identity, account, cache meta/chunk
    const decoder = new TextDecoder("utf-8", { fatal: false });
    const wrongKey = await importStoreKey(WRONG_STORE_KEY);
    const rightKey = await importStoreKey(env.STORE_KEY);
    for (const row of rawRows) {
      const text = decoder.decode(new Uint8Array(row.bytes));
      expect(text).not.toContain(device.account);
      expect(text).not.toContain("No YouTube");
      expect(text).not.toContain(device.secret.toB64());
      await expect(openValue(wrongKey, connectionId, row.k, new Uint8Array(row.bytes))).rejects.toThrow();
      await expect(openValue(rightKey, "conn_other", row.k, new Uint8Array(row.bytes))).rejects.toThrow();
    }
  });
});
