import { describe, expect, it } from "vitest";
import { DecisionCache } from "../src/cache";
import {
  buildHeartbeatRequest,
  buildObservationRequest,
  buildOpenAccountRequest,
  buildPopupInfoRequest,
  buildRecordIntentRequest,
  parseHostResponse,
  pickBrowserAction,
  resolveEnforcement,
  type BrowserDecision,
} from "../src/protocol";

describe("message protocol helpers", () => {
  it("builds valid host requests", () => {
    expect(
      buildObservationRequest(1, {
        domain: "youtube.com",
        section: "shorts",
        title: "Short",
        at: 1000,
        incognito: false,
        audible: true,
        video: true,
      })
    ).toEqual({
      id: 1,
      type: "observation",
      domain: "youtube.com",
      section: "shorts",
      title: "Short",
      at: 1000,
      incognito: false,
      audible: true,
      video: true,
    });

    expect(
      buildHeartbeatRequest(2, {
        enabled: true,
        incognitoAllowed: false,
        extensionVersion: "0.1.0",
        at: 2000,
      })
    ).toEqual({
      id: 2,
      type: "heartbeat",
      enabled: true,
      incognito_allowed: false,
      extension_version: "0.1.0",
      at: 2000,
    });

    expect(
      buildPopupInfoRequest(3, {
        domain: "reddit.com",
        section: null,
        dayStart: 100,
        now: 200,
      })
    ).toEqual({
      id: 3,
      type: "popup_info",
      domain: "reddit.com",
      section: null,
      day_start: 100,
      now: 200,
    });

    expect(
      buildRecordIntentRequest(4, {
        domain: "youtube.com",
        section: "watch",
        intent: "Studying",
        at: 3000,
      })
    ).toEqual({
      id: 4,
      type: "record_intent",
      domain: "youtube.com",
      section: "watch",
      intent: "Studying",
      at: 3000,
    });
    expect(buildOpenAccountRequest(5)).toEqual({
      id: 5,
      type: "open_account",
    });
  });

  it("parses valid host responses and rejects malformed payloads", () => {
    expect(
      parseHostResponse({
        id: 3,
        type: "popup_info",
        browser: "firefox",
        service_version: "0.1.0",
        device_name: "laptop",
        today_seconds: 120,
        rules: [],
        signed_in: true,
        account_url: "http://127.0.0.1:47310/#/account",
      })
    ).toEqual({
      id: 3,
      type: "popup_info",
      browser: "firefox",
      service_version: "0.1.0",
      device_name: "laptop",
      today_seconds: 120,
      rules: [],
      signed_in: true,
      account_url: "http://127.0.0.1:47310/#/account",
    });
    expect(parseHostResponse({ id: 5, type: "account_opened" })).toEqual({
      id: 5,
      type: "account_opened",
    });
    expect(parseHostResponse({ type: "recheck", reason: "rules" })).toEqual({
      type: "recheck",
      reason: "rules",
    });
    expect(parseHostResponse({ type: "service_connected", browser: "firefox" })).toEqual({
      type: "service_connected",
      browser: "firefox",
    });
    expect(
      parseHostResponse({ id: 5, type: "service_unavailable", message: "not running" })
    ).toEqual({
      id: 5,
      type: "service_unavailable",
      message: "not running",
    });
    expect(parseHostResponse({ type: "unknown_type" })).toBeNull();
    expect(parseHostResponse({ type: "recheck" })).toBeNull();
    expect(parseHostResponse(null)).toBeNull();
  });

  it("picks the first browser-enforceable action in preference order", () => {
    expect(
      pickBrowserAction([
        { do: "slow_network", kbps: 150 },
        { do: "grayscale" },
        { do: "block", close: false },
      ])
    ).toEqual({ do: "block", close: false });

    expect(pickBrowserAction([{ do: "lock_out" }, { do: "hold_notifications" }])).toBeNull();
  });

  it("resolves combined enforcement actions", () => {
    const decision: BrowserDecision = {
      allowed: false,
      activity: {
        app: "chromium",
        domain: "youtube.com",
        service: "youtube",
        category: "video",
        section: "shorts",
        local: null,
      },
      restrictions: [
        {
          rule: "r_1",
          name: "Wait first",
          action: [{ do: "wait", seconds: 15 }],
        },
        {
          rule: "r_2",
          name: "Block Shorts",
          reason: "Focus session",
          action: [{ do: "slow_network", kbps: 100 }, { do: "block" }],
          ends_at: 9_000_000,
        },
        {
          rule: "r_3",
          name: "Heads up",
          action: [{ do: "inform" }],
        },
      ],
      hidden_sections: ["shorts"],
    };

    const resolved = resolveEnforcement(decision);
    expect(resolved.block?.name).toBe("Block Shorts");
    expect(resolved.block?.endsAt).toBe(9_000_000);
    expect(resolved.wait?.action).toEqual({ do: "wait", seconds: 15 });
    expect(resolved.inform).toHaveLength(1);
    expect(resolved.hiddenSections).toEqual(["shorts"]);
  });
});

describe("DecisionCache", () => {
  it("retains active blocks across serialization and prunes expired ones", () => {
    const cache = new DecisionCache();
    cache.record("reddit.com", null, {
      allowed: false,
      activity: {
        app: "firefox",
        domain: "reddit.com",
        service: "reddit",
        category: "social",
        section: null,
        local: null,
      },
      restrictions: [
        {
          rule: "r_expiring",
          name: "Short lock",
          action: [{ do: "block" }],
          ends_at: 2_000,
        },
      ],
    });
    cache.record("youtube.com", "feed", {
      allowed: true,
      activity: {
        app: "firefox",
        domain: "youtube.com",
        service: "youtube",
        category: "video",
        section: "feed",
        local: null,
      },
      restrictions: [],
      hidden_sections: ["shorts"],
    });

    const restored = DecisionCache.fromJSON(cache.toJSON());
    expect(restored.hasActiveRestriction("reddit.com", null, 1_500)).toBe(true);
    expect(restored.hasActiveRestriction("reddit.com", null, 2_500)).toBe(false);

    const yt = restored.lookup("youtube.com", "watch", "youtube", 1_500);
    expect(yt?.allowed).toBe(true);
    expect(yt?.hidden_sections).toEqual(["shorts"]);
  });
});
