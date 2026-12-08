// MCP over Streamable HTTP (JSON-RPC 2.0), tool catalog built from
// testdata/mcp-tools.json plus connector-only tools, grant-based filtering,
// and tool execution through killjoy-web (reads) and @killjoy/client (writes).

import sharedToolsJson from "../../testdata/mcp-tools.json";
import type { GrantOrderDispute } from "../../sdk/ts/src/cache.ts";
import type { Access, KilljoyClient } from "../../sdk/ts/src/client.ts";
import type { Mapping, Place, UnlockDecision } from "../../sdk/ts/src/model.ts";
import { type Account, MODEL_VERSION, lookup_catalog } from "./core.ts";

export const MCP_PROTOCOL_VERSIONS = ["2025-11-25", "2025-06-18", "2025-03-26"] as const;
export const DEFAULT_MCP_PROTOCOL_VERSION = "2025-11-25";

export const SERVER_INSTRUCTIONS =
  "Killjoy screen time connector. Times are milliseconds since the Unix epoch on the relay's clock; " +
  "call `status` first to get the current relay time (`now`), the person's timezone (`zone`), and what " +
  "this connection's grant allows. Call `lookup_catalog` before writing rules or mappings so you " +
  "use valid category paths and service names. Tightening changes (blocks, adding to a category or " +
  "place) apply at once; loosening changes (allows, retirements, removals) wait out each rule's " +
  "delay. Before any change, tell the person what it will block or allow and for how long, and have " +
  "them agree in the conversation: a block can't be removed before its retirement delay has passed. " +
  "Apart from an unlock a rule itself provides, nothing here removes or loosens a rule at once. When asked to, say so, and if the grant has no tool " +
  "for it, offer `propose`, which the person confirms on a device and which then waits out the rule's " +
  "delay; never say a rule is gone or loosened when it isn't. " +
  "On an unlock grant, the rule's `condition` is what the person wrote, when they made the " +
  "rule, for you to judge by. Apply it as written and check what you can yourself; being asked is " +
  "not the condition being met unless the condition says so. " +
  "A tool error (`isError: true`) means the call was refused (by the grant, the rule's terms, or " +
  "bad input); read the message and use `propose` when the grant does not allow a change directly.";

export interface ToolAnnotations {
  title: string;
  readOnlyHint: boolean;
  destructiveHint: boolean;
  idempotentHint?: boolean;
  openWorldHint: boolean;
}

export interface McpToolDef {
  name: string;
  title: string;
  description: string;
  inputSchema: Record<string, unknown>;
  annotations: ToolAnnotations;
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
  isError: boolean;
}

export interface ToolContext {
  client: KilljoyClient;
  core: Account;
  access: Access;
  zone: string;
  disputes: GrantOrderDispute[];
  now: number;
}

const SHARED_TOOLS: McpToolDef[] = sharedToolsJson as McpToolDef[];

function findSharedSchema(toolName: string): Record<string, unknown> {
  const tool = SHARED_TOOLS.find((t) => t.name === toolName);
  if (!tool) throw new Error(`missing shared tool "${toolName}" in testdata/mcp-tools.json`);
  return tool.inputSchema;
}

function buildConnectorOnlyTools(): McpToolDef[] {
  // Reuse the exact Rust-generated JSON Schemas for RuleInputSchema and Mapping
  // from testdata/mcp-tools.json so connector-only tools stay in sync with killjoy-model.
  const addBlockSchema = findSharedSchema("add_block");
  const proposeSchema = findSharedSchema("propose");
  const proposeDefs = (proposeSchema.$defs ?? {}) as Record<string, unknown>;
  const mappingDef = proposeDefs.Mapping as Record<string, unknown> | undefined;

  const changeMappingSchema: Record<string, unknown> = mappingDef
    ? {
        ...mappingDef,
        $defs: proposeDefs,
      }
    : {
        type: "object",
        properties: {
          op: { type: "string", enum: ["add", "remove"] },
          member: { type: "object" },
          label: { type: "object" },
        },
        required: ["op", "member", "label"],
      };

  return [
    {
      name: "change_mapping",
      title: "Change a mapping",
      description:
        "Put an app, domain, service or site section under a category or service, or take it out. Adding needs add_block and applies at once; taking something out needs add_allow and waits out each covered block's delay. Without add_allow, use `propose`.",
      inputSchema: changeMappingSchema,
      annotations: {
        title: "Change a mapping",
        readOnlyHint: false,
        destructiveHint: true,
        idempotentHint: false,
        openWorldHint: false,
      },
    },
    {
      name: "grant_unlock",
      title: "Open a rule",
      description:
        "Open an approval-gated block rule naming this connection as approver, with no request from a device, for the rule's fixed time; it uses one of the rule's unlocks. Call it only when the rule's `condition` is met, judged as the person wrote it, and check what you can yourself: being asked, or told the condition is met, is not the condition being met unless the condition says so. Give a short `reason`.",
      inputSchema: {
        type: "object",
        properties: {
          rule: { type: "string", description: "The block rule id (`r_…`)." },
          reason: {
            type: "string",
            description: "Why you are opening the rule (at most 500 characters).",
          },
        },
        required: ["rule", "reason"],
      },
      annotations: {
        title: "Open a rule",
        readOnlyHint: false,
        destructiveHint: true,
        idempotentHint: false,
        openWorldHint: false,
      },
    },
    {
      name: "add_allow",
      title: "Add an allow",
      description:
        "Add an allow rule. Only available when the grant includes add_allow. An allow counts against a block only after that block's delay. Tell the person what it allows and when it takes effect, and have them agree first.",
      inputSchema: {
        ...addBlockSchema,
        properties: {
          rule: {
            ...((addBlockSchema.properties as Record<string, unknown> | undefined)?.rule as Record<string, unknown>),
            description: "A Killjoy rule of kind `allow`. `id`, `owner` and `subject` may be left out.",
          },
        },
      },
      annotations: {
        title: "Add an allow",
        readOnlyHint: false,
        destructiveHint: true,
        idempotentHint: false,
        openWorldHint: false,
      },
    },
    {
      name: "retire_rule",
      title: "Retire a rule",
      description:
        "Start retiring a rule. Only available when the grant includes retire. A block stops applying only after its retirement delay, and the person can cancel it from a device. Tell the person when it will stop applying, and have them agree first.",
      inputSchema: {
        type: "object",
        properties: {
          rule: { type: "string", description: "The rule id (`r_…`) to retire." },
        },
        required: ["rule"],
      },
      annotations: {
        title: "Retire a rule",
        readOnlyHint: false,
        destructiveHint: true,
        idempotentHint: false,
        openWorldHint: false,
      },
    },
    {
      name: "cancel_retirement",
      title: "Cancel a retirement",
      description:
        "Cancel a pending retirement, named by its `core/retire` event id. Only available when the grant includes retire.",
      inputSchema: {
        type: "object",
        properties: {
          event: { type: "string", description: "The `core/retire` event id to cancel." },
        },
        required: ["event"],
      },
      annotations: {
        title: "Cancel a retirement",
        readOnlyHint: false,
        destructiveHint: true,
        idempotentHint: false,
        openWorldHint: false,
      },
    },
  ];
}

const ALL_TOOLS: McpToolDef[] = [...SHARED_TOOLS, ...buildConnectorOnlyTools()].sort((a, b) =>
  a.name.localeCompare(b.name),
);

function canReadClass(access: Access, streamClass: "summary" | "rules" | "state" | "detail"): boolean {
  return access.streams.some((s) => s.class === streamClass && s.read);
}

function canAppendRules(access: Access): boolean {
  return access.streams.some((s) => s.class === "rules" && s.append);
}

function canReadAnyStream(access: Access): boolean {
  return access.streams.some((s) => s.read);
}

function canReadOtherExt(access: Access): boolean {
  return access.streams.some((s) => s.class === "ext" && !s.own && s.read);
}

export function isToolAllowed(access: Access, name: string): boolean {
  const readSummary = canReadClass(access, "summary");
  const readRules = canReadClass(access, "rules");
  const readState = canReadClass(access, "state");
  const readDetail = canReadClass(access, "detail");
  const appendRules = canAppendRules(access);
  const hasOwn = access.ownStream !== null;
  const hasAddBlock = appendRules && access.rules.addBlock !== null;
  const hasAddAllow = appendRules && access.rules.addAllow;
  const hasRetire = appendRules && access.rules.retire;

  switch (name) {
    case "status":
    case "lookup_catalog":
    case "list_devices":
      return true;
    case "usage_summary":
      return readSummary || readDetail;
    case "usage_detail":
      return readDetail;
    case "list_events":
      return canReadAnyStream(access);
    case "add_event":
      return hasOwn;
    case "list_rules":
      return readRules;
    case "explain_rule":
    case "decide":
      return readRules && readState;
    case "list_places":
      return readRules;
    case "change_place":
      return hasAddBlock || hasAddAllow;
    case "get_context":
      return readState || readDetail;
    case "add_block":
    case "add_block_from_template":
      return hasAddBlock;
    case "change_mapping":
      return hasAddBlock || hasAddAllow;
    case "propose":
      return hasOwn;
    case "list_proposals":
      return hasOwn || canReadOtherExt(access);
    case "list_unlock_requests":
      return readRules;
    case "answer_unlock_request":
    case "grant_unlock":
      return readRules && hasOwn;
    case "add_allow":
      return hasAddAllow;
    case "retire_rule":
    case "cancel_retirement":
      return hasRetire;
    default:
      return false;
  }
}

export function listToolsForGrant(access: Access): McpToolDef[] {
  return ALL_TOOLS.filter((tool) => isToolAllowed(access, tool.name));
}

const TOOL_NAMES = new Set(ALL_TOOLS.map((tool) => tool.name));

/**
 * Writes one line to the Worker's logs for a tool call: the tool's name (or
 * "unknown"), whether it worked, was refused or failed, and how long it took.
 * Never the arguments, the result, an error message or the connection, so the
 * logs say how the connector is used and where it breaks without saying who
 * did what.
 */
export function logToolCall(name: string, outcome: "ok" | "refused" | "error", ms: number): void {
  const line = JSON.stringify({ event: "tool_call", tool: TOOL_NAMES.has(name) ? name : "unknown", outcome, ms });
  if (outcome === "ok") console.log(line);
  else console.warn(line);
}

// Results are text only. A tool that returned `structuredContent` would have to
// declare an `outputSchema` for ChatGPT, and the same JSON twice doubles the size.
export function okResult(value: unknown): CallToolResult {
  return {
    content: [{ type: "text", text: JSON.stringify(value) }],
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
  try {
    return JSON.parse(fn()) as T;
  } catch (error) {
    const text = error instanceof Error ? error.message : String(error);
    if (text.startsWith("bad_request: ")) throw new Error(text.slice("bad_request: ".length));
    if (text.startsWith("not_found: ")) throw new Error(text.slice("not_found: ".length));
    throw error;
  }
}

function compactQuery(q: Record<string, unknown>): string {
  return JSON.stringify(
    Object.fromEntries(Object.entries(q).filter(([, v]) => v !== undefined && v !== null && v !== "")),
  );
}

function optBoolFlag(v: unknown): true | undefined {
  return v === true ? true : undefined;
}

function optString(v: unknown): string | undefined {
  return typeof v === "string" && v.length > 0 ? v : undefined;
}

function optNumber(v: unknown): number | undefined {
  return typeof v === "number" && Number.isFinite(v) ? v : undefined;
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

function ingestOwnWritten(
  ctx: ToolContext,
  published: { id: string; stream: string; seq: number; received: number },
  type: string,
  data: unknown,
  time: number,
): void {
  ctx.core.ingest(
    JSON.stringify([
      {
        id: published.id,
        stream: published.stream,
        sender: ctx.access.client,
        seq: published.seq,
        received: published.received,
        type,
        time,
        data,
      },
    ]),
  );
}

export async function callTool(
  ctx: ToolContext,
  name: string,
  args: Record<string, unknown>,
): Promise<CallToolResult> {
  if (!isToolAllowed(ctx.access, name)) {
    return errorResult(`tool "${name}" is not available under this connection's grant`);
  }
  const at = JSON.stringify({ now: ctx.now, last_heard: ctx.now });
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

      case "lookup_catalog": {
        return okResult(callCoreJson(() => lookup_catalog(JSON.stringify(args))));
      }

      case "list_devices": {
        return okResult(callCoreJson(() => ctx.core.devices(ctx.now)));
      }

      case "usage_summary": {
        const from = optNumber(args.from);
        const to = optNumber(args.to);
        if (from === undefined || to === undefined) {
          return errorResult("from and to (Unix ms) are required");
        }
        const groupBy = optString(args.group_by);
        if (
          groupBy !== undefined &&
          !["category", "service", "app", "domain", "section", "device"].includes(groupBy)
        ) {
          return errorResult("group_by is category, service, app, domain, section or device");
        }
        return okResult(
          callCoreJson(() =>
            ctx.core.usage_summary(
              compactQuery({
                from,
                to,
                group_by: groupBy ?? "category",
                active: optBoolFlag(args.active),
              }),
              ctx.now,
            ),
          ),
        );
      }

      case "usage_detail": {
        const from = optNumber(args.from);
        const to = optNumber(args.to);
        if (from === undefined || to === undefined) {
          return errorResult("from and to (Unix ms) are required");
        }
        return okResult(
          callCoreJson(() =>
            ctx.core.usage_detail(
              compactQuery({
                from,
                to,
                device: optString(args.device),
                app: optString(args.app),
                service: optString(args.service),
                category: optString(args.category),
                limit: optNumber(args.limit),
                active: optBoolFlag(args.active),
                flood: optBoolFlag(args.flood),
              }),
            ),
          ),
        );
      }

      case "list_events": {
        const from = optNumber(args.from);
        if (from === undefined) {
          return errorResult("from (Unix ms) is required");
        }
        return okResult(
          callCoreJson(() =>
            ctx.core.events(
              compactQuery({
                type: optString(args.type),
                from,
                to: optNumber(args.to),
                limit: optNumber(args.limit),
                order: args.latest_first === true ? "desc" : undefined,
              }),
            ),
          ),
        );
      }

      case "add_event": {
        const kind = optString(args.type);
        if (!kind || !kind.startsWith("app.")) {
          return errorResult(
            "add_event takes app.<name>/<event> types; use propose to suggest a rule change",
          );
        }
        const time = optNumber(args.time);
        const published = await ctx.client.publish(
          kind,
          args.data ?? {},
          time !== undefined ? { time } : { time: ctx.now },
        );
        return okResult({ event: published.id });
      }

      case "list_rules": {
        return okResult(callCoreJson(() => ctx.core.rules(at)));
      }

      case "explain_rule": {
        const rule = optString(args.rule);
        if (!rule) return errorResult("rule id is required");
        return okResult(callCoreJson(() => ctx.core.explain_rule(rule, at)));
      }

      case "decide": {
        const app = optString(args.app);
        const domain = optString(args.domain);
        if (!app && !domain) return errorResult("give app, domain, or both");
        return okResult(callCoreJson(() => ctx.core.decide(compactQuery({ app, domain }), at)));
      }

      case "list_places": {
        return okResult(callCoreJson(() => ctx.core.places(ctx.now)));
      }

      case "change_place": {
        const published = await ctx.client.changePlace(args as unknown as Place, { time: ctx.now });
        return okResult({ event: published.id });
      }

      case "get_context": {
        return okResult(callCoreJson(() => ctx.core.context(ctx.now)));
      }

      case "add_block": {
        if (!args.rule || typeof args.rule !== "object") {
          return errorResult("rule must be a JSON object");
        }
        const built = callCoreJson<{ kind: string; [k: string]: unknown }>(() =>
          ctx.core.new_rule(JSON.stringify(args.rule)),
        );
        if (built.kind !== "block") {
          return errorResult("add_block only adds blocks; use add_allow or propose");
        }
        const { kind: _kind, ...rest } = built;
        const added = await ctx.client.addBlock(rest as Parameters<KilljoyClient["addBlock"]>[0], {
          time: ctx.now,
        });
        return okResult({ rule: added.rule, event: added.event.id });
      }

      case "add_block_from_template": {
        const built = callCoreJson<{ kind: string; [k: string]: unknown }>(() =>
          ctx.core.template_rule(JSON.stringify(args), ctx.now),
        );
        const { kind: _kind, ...rest } = built;
        const added = await ctx.client.addBlock(rest as Parameters<KilljoyClient["addBlock"]>[0], {
          time: ctx.now,
        });
        return okResult({ rule: added.rule, event: added.event.id });
      }

      case "change_mapping": {
        const published = await ctx.client.changeMapping(args as unknown as Mapping, { time: ctx.now });
        return okResult({ event: published.id });
      }

      case "propose": {
        const reason = typeof args.reason === "string" ? args.reason.trim() : "";
        if (!reason) return errorResult("give a reason");
        if (
          args.add === undefined &&
          args.retire === undefined &&
          args.mapping === undefined &&
          args.place === undefined
        ) {
          return errorResult(
            "propose a rule to add, one to retire, a mapping, a place, or any of them together",
          );
        }
        const builtAdd =
          args.add !== undefined
            ? callCoreJson<Parameters<KilljoyClient["propose"]>[0]["add"]>(() =>
                ctx.core.new_rule(JSON.stringify(args.add)),
              )
            : undefined;
        const retire = optString(args.retire);
        const published = await ctx.client.propose(
          {
            ...(builtAdd !== undefined ? { add: builtAdd } : {}),
            ...(retire !== undefined ? { retire } : {}),
            ...(args.mapping !== undefined ? { mapping: args.mapping as Mapping } : {}),
            ...(args.place !== undefined ? { place: args.place as Place } : {}),
            reason,
          },
          { time: ctx.now },
        );
        return okResult({ event: published.id });
      }

      case "list_proposals": {
        return okResult(callCoreJson(() => ctx.core.proposals(ctx.now)));
      }

      case "list_unlock_requests": {
        const rawStatus = optString(args.status);
        let status: string | undefined;
        if (rawStatus === undefined || rawStatus === "open") {
          status = "open";
        } else if (rawStatus === "all") {
          status = undefined;
        } else if (["pending_sync", "granted", "declined", "expired"].includes(rawStatus)) {
          status = rawStatus;
        } else {
          return errorResult(
            "status must be open, pending_sync, granted, declined, expired, or all",
          );
        }
        const forMe = args.for_me === undefined ? true : Boolean(args.for_me);
        const rule = optString(args.rule);
        return okResult(
          callCoreJson(() =>
            ctx.core.unlock_requests(
              JSON.stringify({
                ...(status !== undefined ? { status } : {}),
                for_me: forMe,
                ...(rule !== undefined ? { rule } : {}),
              }),
              ctx.now,
            ),
          ),
        );
      }

      case "answer_unlock_request": {
        const request = optString(args.request);
        const decision = optString(args.decision);
        const note = optString(args.note);
        if (!request) return errorResult("request event id is required");
        if (decision !== "grant" && decision !== "decline") {
          return errorResult('decision must be "grant" or "decline"');
        }
        const listed = callCoreJson<{
          requests: {
            event: string;
            rule: string;
            status: string;
            can_answer: boolean;
            opens_minutes: number;
            cap?: { count: number; per: string };
            used?: number;
          }[];
        }>(() => ctx.core.unlock_requests(JSON.stringify({ for_me: false }), ctx.now));
        const req = listed.requests.find((r) => r.event === request);
        if (!req) return errorResult(`no unlock request ${request}`);
        if (!req.can_answer) {
          if (req.status !== "open") {
            return errorResult(`unlock request ${request} is ${req.status}`);
          }
          return errorResult(`this connection is not the approver for rule ${req.rule}`);
        }
        if (
          decision === "grant" &&
          req.cap !== undefined &&
          req.used !== undefined &&
          req.used >= req.cap.count
        ) {
          return errorResult(`rule ${req.rule} has no unlocks left in its current window`);
        }
        const published = await ctx.client.answerUnlockRequest(
          request,
          { decision: decision as UnlockDecision, ...(note !== undefined ? { note } : {}) },
          { time: ctx.now },
        );
        const liftedUntil =
          decision === "grant" ? published.received + req.opens_minutes * 60_000 + 1 : undefined;
        return okResult({
          event: published.id,
          request,
          decision,
          ...(liftedUntil !== undefined ? { lifted_until: liftedUntil } : {}),
        });
      }

      case "grant_unlock": {
        const ruleId = optString(args.rule);
        const reason = typeof args.reason === "string" ? args.reason.trim() : "";
        if (!ruleId) return errorResult("rule id is required");
        if (!reason) return errorResult("give a reason");
        const rulesResp = callCoreJson<{
          rules: {
            rule: { id: string; kind: string };
            retired?: number;
            way_through?: {
              way: {
                how: { kind: string; approver?: { client?: string; person?: string } };
                opens_minutes: number;
                cap?: { count: number; per: string };
              };
              used?: number;
            };
          }[];
        }>(() => ctx.core.rules(at));
        const state = rulesResp.rules.find((r) => r.rule.id === ruleId);
        if (!state) return errorResult(`no rule ${ruleId}`);
        if (state.retired !== undefined) return errorResult(`rule ${ruleId} is already retired`);
        const wt = state.way_through;
        if (!wt || wt.way.how.kind !== "approval") {
          return errorResult(`rule ${ruleId} does not have an approval unlock grant`);
        }
        if (wt.way.how.approver?.client !== ctx.access.client) {
          return errorResult(`this connection is not the approver for rule ${ruleId}`);
        }
        if (wt.way.cap !== undefined && wt.used !== undefined && wt.used >= wt.way.cap.count) {
          return errorResult(`rule ${ruleId} has no unlocks left in its current window`);
        }
        const published = await ctx.client.grantUnlock(ruleId, { note: reason, time: ctx.now });
        const liftedUntil = published.received + wt.way.opens_minutes * 60_000 + 1;
        return okResult({
          event: published.id,
          rule: ruleId,
          decision: "grant",
          lifted_until: liftedUntil,
        });
      }

      case "add_allow": {
        if (!args.rule || typeof args.rule !== "object") {
          return errorResult("rule must be a JSON object");
        }
        const input = args.rule as Record<string, unknown>;
        if (input.kind !== undefined && input.kind !== "allow") {
          return errorResult("add_allow only adds allows; use add_block for blocks");
        }
        const built = callCoreJson<{ kind: string; [k: string]: unknown }>(() =>
          ctx.core.new_rule(JSON.stringify({ ...input, kind: "allow" })),
        );
        const { kind: _kind, ...rest } = built;
        const added = await ctx.client.addAllow(rest as Parameters<KilljoyClient["addAllow"]>[0], {
          time: ctx.now,
        });
        return okResult({ rule: added.rule, event: added.event.id });
      }

      case "retire_rule": {
        const ruleId = optString(args.rule);
        if (!ruleId) return errorResult("rule id is required");
        if (canReadClass(ctx.access, "rules")) {
          const rulesResp = callCoreJson<{ rules: { rule: { id: string }; retired?: number }[] }>(
            () => ctx.core.rules(at),
          );
          const found = rulesResp.rules.find((r) => r.rule.id === ruleId);
          if (!found) return errorResult(`no rule ${ruleId}`);
          if (found.retired !== undefined) return errorResult(`rule ${ruleId} is already retired`);
        }
        const published = await ctx.client.retire(ruleId, { time: ctx.now });
        if (canReadClass(ctx.access, "rules")) {
          ingestOwnWritten(ctx, published, "core/retire", { rule: ruleId }, ctx.now);
          const updated = callCoreJson<{
            rules: {
              rule: { id: string };
              retiring?: { event: string; at?: number; needs_approval?: boolean }[];
            }[];
          }>(() => ctx.core.rules(JSON.stringify({ now: published.received, last_heard: published.received })));
          const state = updated.rules.find((r) => r.rule.id === ruleId);
          const ret = state?.retiring?.find((r) => r.event === published.id);
          return okResult({
            event: published.id,
            ...(ret?.at !== undefined ? { at: ret.at } : {}),
            needs_approval: ret?.needs_approval ?? false,
          });
        }
        return okResult({ event: published.id, needs_approval: false });
      }

      case "cancel_retirement": {
        const eventId = optString(args.event);
        if (!eventId) return errorResult("event id is required");
        const published = await ctx.client.cancelRetirement(eventId, { time: ctx.now });
        return okResult({ event: published.id });
      }

      default:
        return errorResult(`unknown tool "${name}"`);
    }
  } catch (error) {
    return errorResult(error instanceof Error ? error.message : String(error));
  }
}

export function handleInitialize(params: Record<string, unknown> | undefined): unknown {
  const requested =
    typeof params?.protocolVersion === "string"
      ? params.protocolVersion
      : DEFAULT_MCP_PROTOCOL_VERSION;
  const protocolVersion = (MCP_PROTOCOL_VERSIONS as readonly string[]).includes(requested)
    ? requested
    : DEFAULT_MCP_PROTOCOL_VERSION;
  return {
    protocolVersion,
    capabilities: { tools: {} },
    serverInfo: { name: "killjoy", version: "0.1.0" },
    instructions: SERVER_INSTRUCTIONS,
  };
}
