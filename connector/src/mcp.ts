// MCP over Streamable HTTP (JSON-RPC 2.0) and tool dispatch.

import type { GrantOrderDispute } from "../../sdk/ts/src/cache.ts";
import type { Access, MastClient } from "../../sdk/ts/src/client.ts";
import { type Account, MODEL_VERSION } from "./core.ts";

export const MCP_PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26"] as const;
export const DEFAULT_MCP_PROTOCOL_VERSION = "2025-11-25";

export const SERVER_INSTRUCTIONS =
  "Mast screen time connector. Times are milliseconds since the Unix epoch on the relay's clock; " +
  "call `status` to get the current relay time (`now`), the person's timezone (`zone`), and what " +
  "this connection's grant allows. Tightening changes (blocks, adding to a category or place) apply " +
  "at once; loosening changes (allows, retirements, removals) wait out each rule's delay. On an " +
  "unlock grant, the rule's `condition` is the person's written instruction to you — verify it " +
  "independently and apply it as written, never granting solely because the person asked. A tool " +
  "error (`isError: true`) means the call was refused (by the grant, the rule's terms, or bad " +
  "input); read the message and use `propose` when the grant does not allow a change directly.";

export interface McpToolDef {
  name: string;
  description: string;
  inputSchema: Record<string, unknown>;
}

export interface JsonRpcRequest {
  jsonrpc: "2.0";
  id?: string | number | null;
  method: string;
  params?: Record<string, unknown>;
}

export interface JsonRpcResponse {
  jsonrpc: "2.0";
  id: string | number | null;
  result?: unknown;
  error?: { code: number; message: string; data?: unknown };
}

export interface CallToolResult {
  content: { type: "text"; text: string }[];
  structuredContent?: unknown;
  isError: boolean;
}

export interface ToolContext {
  client: MastClient;
  core: Account;
  access: Access;
  zone: string;
  disputes: GrantOrderDispute[];
  now: number;
}

// Initial minimal tool set for commit (a); expanded from testdata/mcp-tools.json in commit (c).
const INITIAL_TOOLS: McpToolDef[] = [
  {
    name: "status",
    description:
      "Connection status: current relay-clock time (`now` in Unix ms), timezone (`zone`), person id, this connection's access in words, which devices it cannot read, and any dispute with the relay's listing.",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
  {
    name: "list_rules",
    description:
      "Every rule with its state: whether it is in force or lifted, pending retirements, for allows which blocks they win against, and for a block with a way through (way_through) how it opens and how much of it is used.",
    inputSchema: { type: "object", properties: {}, additionalProperties: false },
  },
];

export function canReadClass(access: Access, streamClass: "summary" | "rules" | "state" | "detail"): boolean {
  return access.streams.some((s) => s.class === streamClass && s.read);
}

export function listToolsForGrant(access: Access): McpToolDef[] {
  return INITIAL_TOOLS.filter((tool) => {
    if (tool.name === "status") return true;
    if (tool.name === "list_rules") return canReadClass(access, "rules");
    return false;
  });
}

export function okResult(value: unknown): CallToolResult {
  return {
    content: [{ type: "text", text: JSON.stringify(value) }],
    structuredContent: value,
    isError: false,
  };
}

export function errorResult(message: string): CallToolResult {
  return {
    content: [{ type: "text", text: message }],
    isError: true,
  };
}

function callCoreJson<T>(fn: () => string): T {
  return JSON.parse(fn()) as T;
}

function unreadableDevices(ctx: ToolContext): { id: string; name: string }[] {
  const devicesResp = callCoreJson<{
    devices: { id: string; kind: string; name: string; person: string; valid: boolean }[];
  }>(() => ctx.core.devices(ctx.now));
  const readableDetail = new Set(
    ctx.access.streams.filter((s) => s.class === "detail" && s.read && s.device).map((s) => s.device!),
  );
  return devicesResp.devices
    .filter((d) => d.kind === "device" && d.valid && d.person === ctx.access.person && !readableDetail.has(d.id))
    .map((d) => ({ id: d.id, name: d.name }));
}

export async function callTool(
  ctx: ToolContext,
  name: string,
  _args: Record<string, unknown>,
): Promise<CallToolResult> {
  const allowed = listToolsForGrant(ctx.access);
  if (!allowed.some((t) => t.name === name)) {
    return errorResult(`tool "${name}" is not available under this connection's grant`);
  }
  try {
    switch (name) {
      case "status": {
        const records = ctx.client.accountRecords();
        const rulesMissing = callCoreJson<string[]>(() => ctx.core.rules_missing());
        const readClasses = [...new Set(ctx.access.streams.filter((s) => s.read).map((s) => (s.own ? "own" : s.class)))];
        const writeClasses = [
          ...new Set(ctx.access.streams.filter((s) => s.append).map((s) => (s.own ? "own" : s.class))),
        ];
        return okResult({
          client: ctx.access.client,
          name: ctx.access.name,
          account: records.account,
          person: ctx.access.person,
          relay: records.relay,
          now: ctx.now,
          zone: ctx.zone,
          model_version: MODEL_VERSION,
          valid: true,
          access: ctx.access.describe(),
          grant: {
            read: readClasses,
            write: writeClasses,
            rules: {
              add_block: ctx.access.rules.addBlock
                ? { max_retire_ms: ctx.access.rules.addBlock.maxRetireMs }
                : null,
              add_allow: ctx.access.rules.addAllow,
              retire: ctx.access.rules.retire,
            },
            ...(ctx.access.expiresAt === null ? {} : { expires_at: ctx.access.expiresAt }),
          },
          unreadable_devices: unreadableDevices(ctx),
          disputes: ctx.disputes,
          rules_missing: rulesMissing,
          problems: ctx.access.problems,
        });
      }
      case "list_rules": {
        const at = JSON.stringify({ now: ctx.now, last_heard: ctx.now });
        return okResult(callCoreJson(() => ctx.core.rules(at)));
      }
      default:
        return errorResult(`unknown tool "${name}"`);
    }
  } catch (error) {
    return errorResult(error instanceof Error ? error.message : String(error));
  }
}

export function handleInitialize(params: Record<string, unknown> | undefined): unknown {
  const requested = typeof params?.protocolVersion === "string" ? params.protocolVersion : DEFAULT_MCP_PROTOCOL_VERSION;
  const protocolVersion = (MCP_PROTOCOL_VERSIONS as readonly string[]).includes(requested)
    ? requested
    : DEFAULT_MCP_PROTOCOL_VERSION;
  return {
    protocolVersion,
    capabilities: { tools: {} },
    serverInfo: { name: "mast", version: "0.1.0" },
    instructions: SERVER_INSTRUCTIONS,
  };
}
