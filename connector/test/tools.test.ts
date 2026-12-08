import { describe, expect, it, vi } from "vitest";
import { logToolCall } from "../src/mcp.ts";
import { TestDevice } from "../../sdk/ts/src/testing.ts";
import { RELAY_URL, connectByPairing } from "./helpers.ts";

describe("connector MCP tools and grant filtering", () => {
  it("lists only tools allowed by the connection's grant and refuses disallowed ones", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });

    // 1. Minimal grant: own ext stream only, no read of core streams.
    const minimal = await connectByPairing(device, { read: [] }, { appName: "Minimal" });
    const minimalNames = (await minimal.listTools()).map((t) => t.name).sort();
    expect(minimalNames).toEqual([
      "add_event",
      "list_devices",
      "list_events",
      "list_proposals",
      "lookup_catalog",
      "propose",
      "status",
    ]);
    // Calling an unlisted tool returns isError: true.
    const refused = await minimal.callTool("list_rules");
    expect(refused.isError).toBe(true);
    expect(refused.text).toContain("not available");

    // status reports laptop as unreadable (detail stream not granted).
    const minStatus = await minimal.callTool("status");
    expect(minStatus.isError).toBe(false);
    expect(minStatus.data.unreadable_devices.map((d: { id: string }) => d.id)).toEqual([device.client]);

    // 2. Approver-only grant: read rules + own ext.
    const approver = await connectByPairing(device, { read: ["rules"] }, { appName: "Approver" });
    const approverNames = (await approver.listTools()).map((t) => t.name).sort();
    expect(approverNames).toEqual([
      "add_event",
      "answer_unlock_request",
      "grant_unlock",
      "list_devices",
      "list_events",
      "list_places",
      "list_proposals",
      "list_rules",
      "list_unlock_requests",
      "lookup_catalog",
      "propose",
      "status",
    ]);

    // 3. Coach grant: read all core streams + add_block up to 24h (no loosening).
    const coach = await connectByPairing(
      device,
      {
        read: ["summary", "rules", "state", "detail"],
        append: ["rules"],
        rules: { add_block: { max_retire_ms: 86_400_000 }, add_allow: false, retire: false },
      },
      { appName: "Coach" },
    );
    const coachNames = (await coach.listTools()).map((t) => t.name).sort();
    expect(coachNames).toEqual([
      "add_block",
      "add_block_from_template",
      "add_event",
      "answer_unlock_request",
      "change_mapping",
      "change_place",
      "decide",
      "explain_rule",
      "get_context",
      "grant_unlock",
      "list_devices",
      "list_events",
      "list_places",
      "list_proposals",
      "list_rules",
      "list_unlock_requests",
      "lookup_catalog",
      "propose",
      "status",
      "usage_detail",
      "usage_summary",
    ]);

    // 4. Full loosening grant: all 24 tools.
    const full = await connectByPairing(
      device,
      {
        read: ["summary", "rules", "state", "detail"],
        append: ["rules"],
        rules: { add_block: { max_retire_ms: 30 * 86_400_000 }, add_allow: true, retire: true },
      },
      { appName: "Full" },
    );
    const fullNames = (await full.listTools()).map((t) => t.name).sort();
    expect(fullNames).toHaveLength(24);
    expect(fullNames).toEqual([
      "add_allow",
      "add_block",
      "add_block_from_template",
      "add_event",
      "answer_unlock_request",
      "cancel_retirement",
      "change_mapping",
      "change_place",
      "decide",
      "explain_rule",
      "get_context",
      "grant_unlock",
      "list_devices",
      "list_events",
      "list_places",
      "list_proposals",
      "list_rules",
      "list_unlock_requests",
      "lookup_catalog",
      "propose",
      "retire_rule",
      "status",
      "usage_detail",
      "usage_summary",
    ]);
  });

  it("exercises every read and write tool including unlock requests, direct grant_unlock, mappings, places, proposals and loosening", async () => {
    const device = await TestDevice.createAccount({
      relay: RELAY_URL,
      signupToken: "test",
      name: "laptop",
    });

    const now = device.relay.now();
    // Publish a foreground interval + presence + context + location on the device.
    await device.publish(
      device.streamId("detail"),
      "core/presence",
      { duration_ms: 600_000, state: "active" },
      { time: now - 600_000 },
    );
    await device.publish(
      device.streamId("detail"),
      "core/foreground",
      {
        duration_ms: 300_000,
        app: "org.mozilla.firefox",
        domain: "youtube.com",
        service: "youtube",
        category: "video",
      },
      { time: now - 300_000 },
    );
    await device.publish(
      device.streamId("detail"),
      "core/context",
      { key: "network", value: "OfficeWiFi" },
      { time: now - 10_000 },
    );
    await device.publish(
      device.streamId("state"),
      "core/location",
      { lat: -33.8688, lon: 151.2093, accuracy_m: 15 },
      { slot: "location", time: now - 10_000 },
    );

    const app = await connectByPairing(
      device,
      {
        read: ["summary", "rules", "state", "detail"],
        append: ["rules"],
        rules: { add_block: { max_retire_ms: 86_400_000 }, add_allow: true, retire: true },
      },
      { appName: "Claude", zone: "Etc/UTC" },
    );

    const status = await app.callTool("status");
    expect(status.isError).toBe(false);
    const agentId = status.data.client as string;

    // lookup_catalog
    const cat = await app.callTool("lookup_catalog", { query: "youtube" });
    expect(cat.isError).toBe(false);
    expect(cat.data.services.some((s: { id: string }) => s.id === "youtube")).toBe(true);

    // list_devices
    const devices = await app.callTool("list_devices");
    expect(devices.isError).toBe(false);
    expect(devices.data.devices.some((d: { id: string }) => d.id === device.client)).toBe(true);
    expect(devices.data.devices.some((d: { id: string }) => d.id === agentId)).toBe(true);

    // usage_summary & usage_detail
    const summary = await app.callTool("usage_summary", { from: now - 3_600_000, to: now + 60_000 });
    expect(summary.isError).toBe(false);
    expect(summary.data.total_seconds).toBe(300);
    expect(summary.data.groups[0].key).toBe("video");

    const detail = await app.callTool("usage_detail", {
      from: now - 3_600_000,
      to: now + 60_000,
      service: "youtube",
    });
    expect(detail.isError).toBe(false);
    expect(detail.data.intervals).toHaveLength(1);
    expect(detail.data.intervals[0].seconds).toBe(300);

    // add_event & list_events
    const badEv = await app.callTool("add_event", { type: "core/retire", data: {} });
    expect(badEv.isError).toBe(true);
    const addedEv = await app.callTool("add_event", {
      type: "app.coach/checkin",
      data: { note: "focused" },
    });
    expect(addedEv.isError).toBe(false);
    expect(addedEv.data.event).toBeTruthy();

    const events = await app.callTool("list_events", { type: "app.coach/*", from: 0 });
    expect(events.isError).toBe(false);
    expect(events.data.events).toHaveLength(1);
    expect(events.data.events[0].data.note).toBe("focused");

    // add_block (enforces cap)
    const overCap = await app.callTool("add_block", {
      rule: {
        kind: "block",
        target: { any: [{ service: "youtube" }] },
        action: [{ do: "block" }],
        retire: { delay_ms: 48 * 3_600_000 },
      },
    });
    expect(overCap.isError).toBe(true);

    const block = await app.callTool("add_block", {
      rule: {
        kind: "block",
        name: "No YouTube",
        target: { any: [{ service: "youtube" }] },
        action: [{ do: "block", close: true }],
        retire: { delay_ms: 3_600_000 },
      },
    });
    expect(block.isError).toBe(false);
    const blockId = block.data.rule.id as string;

    // decide & explain_rule
    const dec = await app.callTool("decide", { domain: "youtube.com" });
    expect(dec.isError).toBe(false);
    expect(dec.data.allowed).toBe(false);
    expect(dec.data.restrictions[0].rule).toBe(blockId);

    const explained = await app.callTool("explain_rule", { rule: blockId });
    expect(explained.isError).toBe(false);
    expect(explained.data.rule).toBe(blockId);

    // add_block_from_template (ask_someone naming this connection as approver!)
    const approvalBlock = await app.callTool("add_block_from_template", {
      template: "ask_someone",
      params: {
        target: { any: [{ service: "reddit" }] },
        approver: { kind: "client", client: agentId },
        condition: "Show 500 words written",
        opens_minutes: 30,
        cap: { count: 2, per: "day" },
        name: "Reddit gate",
        retire: { delay_ms: 3_600_000 },
      },
    });
    expect(approvalBlock.isError).toBe(false);
    const approvalRuleId = approvalBlock.data.rule.id as string;

    // Device files a core/unlock_request for the approval block.
    const reqPub = await device.publish(device.streamId("rules"), "core/unlock_request", {
      rule: approvalRuleId,
      note: "Done writing",
      expires_at: device.relay.now() + 3_600_000,
    });

    const unlockReqs = await app.callTool("list_unlock_requests", {});
    expect(unlockReqs.isError).toBe(false);
    expect(unlockReqs.data.requests).toHaveLength(1);
    expect(unlockReqs.data.requests[0].event).toBe(reqPub.id);
    expect(unlockReqs.data.requests[0].condition).toBe("Show 500 words written");

    // answer_unlock_request (grant)
    const answered = await app.callTool("answer_unlock_request", {
      request: reqPub.id,
      decision: "grant",
      note: "Verified 520 words",
    });
    expect(answered.isError).toBe(false);
    expect(answered.data.decision).toBe("grant");
    expect(answered.data.lifted_until).toBeGreaterThan(now);

    // Rule is now lifted on decide!
    const decReddit = await app.callTool("decide", { domain: "reddit.com" });
    expect(decReddit.isError).toBe(false);
    expect(decReddit.data.allowed).toBe(true);

    // Direct grant_unlock (no request) on a second approval block!
    const directBlock = await app.callTool("add_block_from_template", {
      template: "ask_someone",
      params: {
        target: { any: [{ service: "twitch" }] },
        approver: { kind: "client", client: agentId },
        condition: "Done with workout",
        opens_minutes: 20,
        cap: { count: 1, per: "day" },
        name: "Twitch gate",
        retire: { delay_ms: 3_600_000 },
      },
    });
    expect(directBlock.isError).toBe(false);
    const directRuleId = directBlock.data.rule.id as string;

    expect((await app.callTool("decide", { domain: "twitch.tv" })).data.allowed).toBe(false);

    const granted = await app.callTool("grant_unlock", {
      rule: directRuleId,
      reason: "Confirmed 30m workout logged",
    });
    expect(granted.isError).toBe(false);
    expect(granted.data.decision).toBe("grant");
    expect(granted.data.lifted_until).toBeGreaterThan(now);

    expect((await app.callTool("decide", { domain: "twitch.tv" })).data.allowed).toBe(true);

    // Cap of 1/day is now exhausted: second grant_unlock is refused.
    const secondGrant = await app.callTool("grant_unlock", {
      rule: directRuleId,
      reason: "Another one",
    });
    expect(secondGrant.isError).toBe(true);
    expect(secondGrant.text).toContain("no unlocks left");

    // change_mapping (add + remove)
    const mapAdd = await app.callTool("change_mapping", {
      op: "add",
      member: { domain: "nebula.tv" },
      label: { category: "video" },
    });
    expect(mapAdd.isError).toBe(false);
    const mapRem = await app.callTool("change_mapping", {
      op: "remove",
      member: { domain: "nebula.tv" },
      label: { category: "video" },
    });
    expect(mapRem.isError).toBe(false);

    // change_place, list_places, get_context
    const placeAdd = await app.callTool("change_place", {
      op: "add",
      name: "Office",
      zone: { kind: "circle", lat: -33.8688, lon: 151.2093, radius_m: 200 },
    });
    expect(placeAdd.isError).toBe(false);
    const places = await app.callTool("list_places");
    expect(places.isError).toBe(false);
    expect(places.data.places.some((p: { name: string }) => p.name === "Office")).toBe(true);
    const ctx = await app.callTool("get_context");
    expect(ctx.isError).toBe(false);
    expect(ctx.data.inside_places).toContain("Office");

    // propose & list_proposals
    const prop = await app.callTool("propose", {
      retire: blockId,
      reason: "You finished your focus sprint.",
    });
    expect(prop.isError).toBe(false);
    const props = await app.callTool("list_proposals");
    expect(props.isError).toBe(false);
    expect(props.data.proposals.some((p: { event: string }) => p.event === prop.data.event)).toBe(true);

    // add_allow, retire_rule, cancel_retirement
    const allow = await app.callTool("add_allow", {
      rule: {
        kind: "allow",
        name: "Allow docs",
        target: { any: [{ domain: "docs.rs" }] },
      },
    });
    expect(allow.isError).toBe(false);
    expect(allow.data.rule.kind).toBe("allow");

    const retired = await app.callTool("retire_rule", { rule: blockId });
    expect(retired.isError).toBe(false);
    expect(retired.data.at).toBeGreaterThan(now);

    const cancelled = await app.callTool("cancel_retirement", { event: retired.data.event });
    expect(cancelled.isError).toBe(false);
    expect(cancelled.data.event).toBeTruthy();
  });
});

describe("tool call logs", () => {
  it("record the tool, the outcome and the time, and nothing a caller typed", () => {
    const log = vi.spyOn(console, "log").mockImplementation(() => {});
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      logToolCall("status", "ok", 12);
      logToolCall("grant_unlock", "refused", 30);
      logToolCall("Reddit for 20 minutes please", "error", 5);
      expect(log.mock.calls.map((c) => JSON.parse(c[0] as string))).toEqual([
        { event: "tool_call", tool: "status", outcome: "ok", ms: 12 },
      ]);
      expect(warn.mock.calls.map((c) => JSON.parse(c[0] as string))).toEqual([
        { event: "tool_call", tool: "grant_unlock", outcome: "refused", ms: 30 },
        { event: "tool_call", tool: "unknown", outcome: "error", ms: 5 },
      ]);
    } finally {
      log.mockRestore();
      warn.mockRestore();
    }
  });
});
