// One SQLite-backed Durable Object per connected AI app.
// Holds the SDK identity, account details, cursor and cached verified events
// sealed under STORE_KEY with the connection id as associated data.

import { DurableObject } from "cloudflare:workers";
import { EventCache, buildCoreSetup, syncAccountCore } from "../../sdk/ts/src/cache.ts";
import { MastClient, type PairingCode } from "../../sdk/ts/src/client.ts";
import { MastError } from "../../sdk/ts/src/errors.ts";
import { Account, loadCore } from "./core.ts";
import {
  type JsonRpcRequest,
  type JsonRpcResponse,
  callTool,
  handleInitialize,
  listToolsForGrant,
} from "./mcp.ts";
import { SealedSqlStorage } from "./sealed-storage.ts";

const META_KEY = "conn/meta";
export const DAILY_ALARM_MS = 24 * 60 * 60 * 1000;
export const IDLE_EXPIRY_MS = 90 * 24 * 60 * 60 * 1000;

interface ConnectionMeta {
  zone: string;
  appName: string;
}

export type PairingCheckResult =
  | { status: "waiting"; expiresAt: number }
  | { status: "joined"; clientId: string; account: string; person: string }
  | { status: "expired" }
  | { status: "failed"; message: string };

export type McpDispatchResult =
  | { kind: "response"; bodyJson: string }
  | { kind: "accepted" }
  | { kind: "revoked" };

export class Connection extends DurableObject<Env> {
  constructor(ctx: DurableObjectState, env: Env) {
    super(ctx, env);
    ctx.blockConcurrencyWhile(async () => {
      SealedSqlStorage.initSchema(this.ctx.storage.sql);
    });
  }

  #storageFor(connectionId: string): SealedSqlStorage {
    if (!this.env.STORE_KEY) {
      throw new Error("STORE_KEY secret is not configured");
    }
    return new SealedSqlStorage(this.ctx.storage.sql, this.env.STORE_KEY, connectionId);
  }

  #recordLifecycle(connectionId: string, now = Date.now()): void {
    const existing = this.ctx.storage.sql
      .exec<{ connection_id: string }>("SELECT connection_id FROM lifecycle WHERE id = 1")
      .toArray()[0];
    if (!existing) {
      this.ctx.storage.sql.exec(
        "INSERT INTO lifecycle (id, connection_id, created_at, last_used_at) VALUES (1, ?, ?, ?)",
        connectionId,
        now,
        now,
      );
    } else {
      this.ctx.storage.sql.exec("UPDATE lifecycle SET last_used_at = ? WHERE id = 1", now);
    }
  }

  async #scheduleAlarm(now = Date.now()): Promise<void> {
    await this.ctx.storage.setAlarm(now + DAILY_ALARM_MS);
  }

  async #readMeta(storage: SealedSqlStorage): Promise<ConnectionMeta> {
    const raw = await storage.get(META_KEY);
    if (!raw) return { zone: "Etc/UTC", appName: "AI app" };
    try {
      const parsed = JSON.parse(raw) as Partial<ConnectionMeta>;
      return {
        zone: typeof parsed.zone === "string" && parsed.zone ? parsed.zone : "Etc/UTC",
        appName: typeof parsed.appName === "string" && parsed.appName ? parsed.appName : "AI app",
      };
    } catch {
      return { zone: "Etc/UTC", appName: "AI app" };
    }
  }

  /** Starts pairing this connection as an `agent` client via a code on a device. */
  async startPairing(
    connectionId: string,
    options: { relay: string; name: string; zone?: string },
  ): Promise<PairingCode & { clientId: string }> {
    const storage = this.#storageFor(connectionId);
    const now = Date.now();
    this.#recordLifecycle(connectionId, now);
    await storage.set(
      META_KEY,
      JSON.stringify({ zone: options.zone || "Etc/UTC", appName: options.name }),
    );
    const client = await MastClient.open({ storage });
    if (client.state === "pairing") {
      await client.cancelPairing();
    }
    const code = await client.startPairing({
      relay: options.relay,
      name: options.name,
      kind: "agent",
    });
    return { ...code, clientId: client.clientId };
  }

  /** Checks once whether a device has admitted the pending pairing. */
  async checkPairing(connectionId: string): Promise<PairingCheckResult> {
    const storage = this.#storageFor(connectionId);
    const client = await MastClient.open({ storage });
    if (client.state === "joined") {
      const access = client.access();
      this.#recordLifecycle(connectionId);
      await this.#scheduleAlarm();
      return { status: "joined", clientId: access.client, account: access.account, person: access.person };
    }
    const pending = client.pendingPairing();
    if (!pending) {
      return { status: "expired" };
    }
    try {
      const access = await client.checkAdmission();
      if (!access) {
        return { status: "waiting", expiresAt: pending.expiresAt };
      }
      this.#recordLifecycle(connectionId);
      await this.#scheduleAlarm();
      return { status: "joined", clientId: access.client, account: access.account, person: access.person };
    } catch (error) {
      if (error instanceof MastError && error.code === "pairing_expired") {
        return { status: "expired" };
      }
      return { status: "failed", message: error instanceof Error ? error.message : String(error) };
    }
  }

  /** Handles one MCP JSON-RPC request for this connection. */
  async handleMcp(connectionId: string, reqJson: string): Promise<McpDispatchResult> {
    const req = JSON.parse(reqJson) as JsonRpcRequest;
    const isNotification = req.id === undefined;
    const id = req.id ?? null;
    const reply = (body: JsonRpcResponse): McpDispatchResult => ({
      kind: "response",
      bodyJson: JSON.stringify(body),
    });

    if (req.method === "notifications/initialized" || req.method.startsWith("notifications/")) {
      return { kind: "accepted" };
    }
    if (req.method === "initialize") {
      return reply({ jsonrpc: "2.0", id, result: handleInitialize(req.params) });
    }
    if (req.method === "ping") {
      return reply({ jsonrpc: "2.0", id, result: {} });
    }

    const storage = this.#storageFor(connectionId);
    let client: MastClient;
    try {
      client = await MastClient.open({ storage });
    } catch (error) {
      if (error instanceof MastError && error.code === "revoked") {
        await this.destroy();
        return { kind: "revoked" };
      }
      if (isNotification) return { kind: "accepted" };
      return reply({
        jsonrpc: "2.0",
        id,
        error: { code: -32603, message: error instanceof Error ? error.message : String(error) },
      });
    }

    if (client.state !== "joined") {
      return { kind: "revoked" };
    }

    const now = Date.now();
    this.#recordLifecycle(connectionId, now);
    await this.#scheduleAlarm(now);

    if (req.method === "tools/list") {
      const access = client.access();
      return reply({ jsonrpc: "2.0", id, result: { tools: listToolsForGrant(access) } });
    }

    if (req.method === "tools/call") {
      const params = req.params ?? {};
      const toolName = typeof params.name === "string" ? params.name : "";
      const toolArgs =
        params.arguments && typeof params.arguments === "object" && !Array.isArray(params.arguments)
          ? (params.arguments as Record<string, unknown>)
          : {};
      if (!toolName) {
        return reply({
          jsonrpc: "2.0",
          id,
          error: { code: -32602, message: "missing tool name" },
        });
      }

      loadCore();
      const meta = await this.#readMeta(storage);
      const cache = new EventCache(storage);
      const core = new Account(buildCoreSetup(client, { zone: meta.zone }));
      try {
        const synced = await syncAccountCore({ client, core, cache });
        const result = await callTool(
          {
            client,
            core,
            access: client.access(),
            zone: meta.zone,
            disputes: synced.disputes,
            now: client.relayNow(),
          },
          toolName,
          toolArgs,
        );
        return reply({ jsonrpc: "2.0", id, result });
      } catch (error) {
        if (error instanceof MastError && error.code === "revoked") {
          await this.destroy();
          return { kind: "revoked" };
        }
        return reply({
          jsonrpc: "2.0",
          id,
          error: { code: -32603, message: error instanceof Error ? error.message : String(error) },
        });
      } finally {
        core.free();
      }
    }

    if (isNotification) return { kind: "accepted" };
    return reply({
      jsonrpc: "2.0",
      id,
      error: { code: -32601, message: `method not found: ${req.method}` },
    });
  }

  /** Deletes everything this connection holds. */
  async destroy(): Promise<void> {
    await this.ctx.storage.deleteAlarm();
    await this.ctx.storage.deleteAll();
  }

  override async alarm(): Promise<void> {
    const row = this.ctx.storage.sql
      .exec<{ connection_id: string; last_used_at: number }>(
        "SELECT connection_id, last_used_at FROM lifecycle WHERE id = 1",
      )
      .toArray()[0];
    if (!row) {
      await this.destroy();
      return;
    }
    const now = Date.now();
    if (now - row.last_used_at >= IDLE_EXPIRY_MS) {
      await this.destroy();
      return;
    }
    try {
      const storage = this.#storageFor(row.connection_id);
      const client = await MastClient.open({ storage });
      if (client.state !== "joined") {
        await this.destroy();
        return;
      }
    } catch (error) {
      if (error instanceof MastError && error.code === "revoked") {
        await this.destroy();
        return;
      }
      // Transient relay/network failure: keep data and try again tomorrow.
    }
    await this.#scheduleAlarm(now);
  }
}
