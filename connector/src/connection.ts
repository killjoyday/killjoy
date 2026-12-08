// One SQLite-backed Durable Object per connected AI app.
// Holds the SDK identity, account details, cursor and cached verified events
// sealed under STORE_KEY with the connection id as associated data.

import { DurableObject } from "cloudflare:workers";
import { AccountLink, linkIdBytes } from "../../sdk/ts/src/account-link.ts";
import { EventCache, buildCoreSetup, syncAccountCore } from "../../sdk/ts/src/cache.ts";
import { KilljoyClient, type PairingCode } from "../../sdk/ts/src/client.ts";
import { b64, base32, fromB64Exact, randomBytes } from "../../sdk/ts/src/encoding.ts";
import { KilljoyError } from "../../sdk/ts/src/errors.ts";
import { EncKeyPair } from "../../sdk/ts/src/keys.ts";
import { Account, loadCore } from "./core.ts";
import {
  type JsonRpcRequest,
  type JsonRpcResponse,
  callTool,
  handleInitialize,
  listToolsForGrant,
  logToolCall,
} from "./mcp.ts";
import { getOAuthHelpers, revokeAllGrantsForConnection } from "./oauth.ts";
import { SealedSqlStorage } from "./sealed-storage.ts";

const META_KEY = "conn/meta";
const SIGNIN_LINK_KEY = "conn/signin_link";
export const DAILY_ALARM_MS = 24 * 60 * 60 * 1000;
export const IDLE_EXPIRY_MS = 90 * 24 * 60 * 60 * 1000;

interface ConnectionMeta {
  zone: string;
  appName: string;
}

interface StoredSignInLink {
  id: string;
  secretKey: string;
}

export interface SignInLinkStarted {
  id: string;
  key: string;
  client: string;
  sign_key: string;
  enc_key: string;
}

export type SignInCompleteResult =
  | { status: "joined"; clientId: string; account: string; person: string }
  | { status: "failed"; message: string };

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
  }

  #storageFor(connectionId: string): SealedSqlStorage {
    if (!this.env.STORE_KEY) {
      throw new Error("STORE_KEY secret is not configured");
    }
    return new SealedSqlStorage(this.ctx.storage.sql, this.env.STORE_KEY, connectionId);
  }

  #readLifecycle(): { connection_id: string; created_at: number; last_used_at: number } | undefined {
    const tables = this.ctx.storage.sql
      .exec<{ name: string }>("SELECT name FROM sqlite_master WHERE type='table' AND name='lifecycle'")
      .toArray();
    if (tables.length === 0) return undefined;
    return this.ctx.storage.sql
      .exec<{ connection_id: string; created_at: number; last_used_at: number }>(
        "SELECT connection_id, created_at, last_used_at FROM lifecycle WHERE id = 1",
      )
      .toArray()[0];
  }

  #recordLifecycle(connectionId: string, now = Date.now()): void {
    const existing = this.#readLifecycle();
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

  async #revokeOAuthGrants(connectionId: string): Promise<void> {
    if (!this.env.OAUTH_KV) return;
    try {
      await revokeAllGrantsForConnection(getOAuthHelpers(this.env), connectionId);
    } catch {
      // Best-effort cleanup of OAuth grants during alarm housekeeping.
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
    SealedSqlStorage.initSchema(this.ctx.storage.sql);
    const storage = this.#storageFor(connectionId);
    const now = Date.now();
    this.#recordLifecycle(connectionId, now);
    // An authorization the person abandons leaves keys behind; the alarm
    // finds no OAuth grant for them and deletes everything.
    await this.#scheduleAlarm(now);
    await storage.set(
      META_KEY,
      JSON.stringify({ zone: options.zone || "Etc/UTC", appName: options.name }),
    );
    const client = await KilljoyClient.open({ storage });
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

  /**
   * Prepares this connection for sign-in admission through the accounts
   * service: generates its Killjoy identity (if not already present) and an
   * ephemeral X25519 link keypair, storing both sealed under STORE_KEY.
   */
  async startSignIn(
    connectionId: string,
    options: { name: string; zone?: string },
  ): Promise<SignInLinkStarted> {
    SealedSqlStorage.initSchema(this.ctx.storage.sql);
    const storage = this.#storageFor(connectionId);
    const now = Date.now();
    this.#recordLifecycle(connectionId, now);
    // An authorization the person abandons leaves keys behind; the alarm
    // finds no OAuth grant for them and deletes everything.
    await this.#scheduleAlarm(now);
    await storage.set(
      META_KEY,
      JSON.stringify({ zone: options.zone || "Etc/UTC", appName: options.name }),
    );
    const client = await KilljoyClient.open({ storage });
    const idBytes = randomBytes(16);
    const linkId = base32(idBytes);
    const linkKey = EncKeyPair.generate();
    const secretBytes = linkKey.toBytes();
    try {
      const publicKey = linkKey.publicKeyB64;
      await storage.set(
        SIGNIN_LINK_KEY,
        JSON.stringify({ id: linkId, secretKey: b64(secretBytes) } satisfies StoredSignInLink),
      );
      return {
        id: linkId,
        key: publicKey,
        client: client.clientId,
        sign_key: client.identity.signKeyB64,
        enc_key: client.identity.encKeyB64,
      };
    } finally {
      secretBytes.fill(0);
      linkKey.zeroize();
    }
  }

  /**
   * Opens the sealed `{ admitted: ... }` answer box from the accounts service,
   * checks the admission on the relay (valid grant for this client, `first_v2`
   * agrees), stores the account sealed, and schedules the daily alarm.
   */
  async completeSignIn(
    connectionId: string,
    linkId: string,
    answerBox: string,
  ): Promise<SignInCompleteResult> {
    const storage = this.#storageFor(connectionId);
    const rawLink = await storage.get(SIGNIN_LINK_KEY);
    if (!rawLink) {
      return { status: "failed", message: "no sign-in link is pending for this connection" };
    }
    await storage.remove(SIGNIN_LINK_KEY);

    let storedLink: StoredSignInLink;
    try {
      storedLink = JSON.parse(rawLink) as StoredSignInLink;
    } catch {
      return { status: "failed", message: "corrupted sign-in link state" };
    }
    if (storedLink.id !== linkId) {
      return { status: "failed", message: "sign-in link id mismatch" };
    }

    const secretBytes = fromB64Exact("link key", storedLink.secretKey, 32);
    let linkKey: EncKeyPair | undefined;
    let link: AccountLink | undefined;
    try {
      linkKey = EncKeyPair.fromBytes(secretBytes);
      link = AccountLink.fromParts(linkIdBytes(linkId), linkKey);
      const answer = link.openAnswer(answerBox);
      if (answer.kind !== "admitted") {
        return { status: "failed", message: "unexpected link answer kind" };
      }
      const meta = await this.#readMeta(storage);
      const client = await KilljoyClient.open({ storage });
      const access = await client.joinFromAdmission(answer.admitted, { name: meta.appName });
      const now = Date.now();
      this.#recordLifecycle(connectionId, now);
      await this.#scheduleAlarm(now);
      return {
        status: "joined",
        clientId: access.client,
        account: access.account,
        person: access.person,
      };
    } catch (error) {
      return { status: "failed", message: error instanceof Error ? error.message : String(error) };
    } finally {
      secretBytes.fill(0);
      link?.zeroize();
      linkKey?.zeroize();
    }
  }

  /** Checks once whether a device has admitted the pending pairing. */
  async checkPairing(connectionId: string): Promise<PairingCheckResult> {
    const storage = this.#storageFor(connectionId);
    const client = await KilljoyClient.open({ storage });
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
      if (error instanceof KilljoyError && error.code === "pairing_expired") {
        return { status: "expired" };
      }
      return { status: "failed", message: error instanceof Error ? error.message : String(error) };
    }
  }

  #queue: Promise<unknown> = Promise.resolve();

  /**
   * Handles one MCP JSON-RPC request for this connection. An AI app may send
   * several tool calls at once; they run one at a time, because each syncs
   * the account and saves the cursor and the event cache.
   */
  handleMcp(connectionId: string, reqJson: string): Promise<McpDispatchResult> {
    const run = this.#queue.then(() => this.#handleMcp(connectionId, reqJson));
    this.#queue = run.catch(() => undefined);
    return run;
  }

  async #handleMcp(connectionId: string, reqJson: string): Promise<McpDispatchResult> {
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

    const life = this.#readLifecycle();
    if (!life || life.connection_id !== connectionId) {
      return { kind: "revoked" };
    }

    const storage = this.#storageFor(connectionId);
    let client: KilljoyClient;
    try {
      client = await KilljoyClient.open({ storage });
    } catch (error) {
      if (error instanceof KilljoyError && error.code === "revoked") {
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
      const started = Date.now();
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
        logToolCall(toolName, result.isError ? "refused" : "ok", Date.now() - started);
        return reply({ jsonrpc: "2.0", id, result });
      } catch (error) {
        logToolCall(toolName, "error", Date.now() - started);
        if (error instanceof KilljoyError && error.code === "revoked") {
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
    const row = this.#readLifecycle();
    if (!row) {
      await this.destroy();
      return;
    }
    const now = Date.now();
    if (now - row.last_used_at >= IDLE_EXPIRY_MS) {
      await this.#revokeOAuthGrants(row.connection_id);
      await this.destroy();
      return;
    }
    if (this.env.OAUTH_KV) {
      try {
        const listed = await getOAuthHelpers(this.env).listUserGrants(row.connection_id);
        if (listed.items.length === 0) {
          await this.destroy();
          return;
        }
      } catch {
        // Transient KV failure: keep data and try again tomorrow.
      }
    }
    try {
      const storage = this.#storageFor(row.connection_id);
      const client = await KilljoyClient.open({ storage });
      if (client.state !== "joined") {
        await this.#revokeOAuthGrants(row.connection_id);
        await this.destroy();
        return;
      }
    } catch (error) {
      if (error instanceof KilljoyError && error.code === "revoked") {
        await this.#revokeOAuthGrants(row.connection_id);
        await this.destroy();
        return;
      }
      // Transient relay/network failure: keep data and try again tomorrow.
    }
    await this.#scheduleAlarm(now);
  }
}
