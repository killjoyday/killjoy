// Wire protocol between the Killjoy browser extension and `killjoy native-host`.

export const NATIVE_HOST_NAME = "day.killjoy.native_host";

export type Action =
  | { do: "inform" }
  | { do: "wait"; seconds: number }
  | { do: "intent" }
  | { do: "task"; kind: string }
  | { do: "grayscale" }
  | { do: "slow_network"; kbps: number }
  | { do: "hide_section" }
  | { do: "hold_notifications" }
  | { do: "block"; close?: boolean }
  | { do: "lock_out"; allow?: unknown[]; screen_off?: boolean };

export type BrowserEnforceableAction =
  | { do: "block"; close?: boolean }
  | { do: "hide_section" }
  | { do: "wait"; seconds: number }
  | { do: "intent" }
  | { do: "inform" };

export interface Activity {
  app: string | null;
  domain: string | null;
  service: string | null;
  category: string | null;
  section: string | null;
  local: string | null;
}

export interface BrowserRestriction {
  rule: string;
  name?: string;
  reason?: string | null;
  action: Action[];
  ends_at?: number | null;
}

export interface BrowserDecision {
  allowed: boolean;
  activity: Activity;
  restrictions: BrowserRestriction[];
  hidden_sections?: string[];
}

export interface PopupRule {
  id: string;
  name: string;
  kind: "block" | "allow" | string;
  in_force: boolean;
  lifted: boolean;
  actions: string[];
}

export type HostRequest =
  | {
      id: number;
      type: "decide";
      domain: string | null;
      section: string | null;
      at: number;
    }
  | {
      id: number;
      type: "observation";
      domain: string | null;
      section: string | null;
      title?: string | null;
      at: number;
      incognito: boolean;
      audible: boolean;
      /** Absent from extensions that predate it; the node reads absent as false. */
      video: boolean;
    }
  | {
      id: number;
      type: "heartbeat";
      enabled: boolean;
      incognito_allowed: boolean;
      extension_version: string;
      at: number;
    }
  | {
      id: number;
      type: "popup_info";
      domain: string | null;
      section: string | null;
      day_start: number;
      now: number;
    }
  | {
      id: number;
      type: "record_intent";
      domain: string | null;
      section: string | null;
      intent: string;
      at: number;
    }
  | {
      id: number;
      type: "ping";
    }
  | {
      id: number;
      type: "open_account";
    };

export type HostResponse =
  | {
      id?: number;
      type: "decision";
      browser: string;
      decision: BrowserDecision;
    }
  | {
      id?: number;
      type: "heartbeat_ack";
      can_decide?: boolean;
      browser: string;
      now: number;
    }
  | {
      id?: number;
      type: "popup_info";
      browser: string;
      service_version: string;
      device_name: string;
      today_seconds: number;
      rules: PopupRule[];
      signed_in?: boolean;
      account_url?: string;
    }
  | {
      id?: number;
      type: "account_opened";
    }
  | {
      id?: number;
      type: "intent_recorded";
      event: string;
    }
  | {
      id?: number;
      type: "pong";
      browser: string;
    }
  | {
      type: "recheck";
      reason: string;
    }
  | {
      type: "service_connected";
      browser: string;
    }
  | {
      id?: number;
      type: "service_unavailable";
      message: string;
    }
  | {
      id?: number;
      type: "error";
      message: string;
    };

export interface EffectiveRestriction {
  rule: string;
  name: string;
  reason: string;
  endsAt: number | null;
  action: BrowserEnforceableAction;
}

export interface EffectiveEnforcement {
  block: (EffectiveRestriction & { action: { do: "block"; close?: boolean } }) | null;
  wait: (EffectiveRestriction & { action: { do: "wait"; seconds: number } }) | null;
  intent: (EffectiveRestriction & { action: { do: "intent" } }) | null;
  inform: (EffectiveRestriction & { action: { do: "inform" } })[];
  hiddenSections: string[];
}

export function pickBrowserAction(actions: readonly Action[]): BrowserEnforceableAction | null {
  for (const action of actions) {
    switch (action.do) {
      case "block":
      case "hide_section":
      case "wait":
      case "intent":
      case "inform":
        return action;
      default:
        continue;
    }
  }
  return null;
}

/**
 * Turns a `BrowserDecision` into the concrete actions the extension enforces
 * on the active tab.
 */
export function resolveEnforcement(decision: BrowserDecision): EffectiveEnforcement {
  let block: EffectiveEnforcement["block"] = null;
  let wait: EffectiveEnforcement["wait"] = null;
  let intent: EffectiveEnforcement["intent"] = null;
  const inform: EffectiveEnforcement["inform"] = [];
  const hiddenSet = new Set<string>(decision.hidden_sections ?? []);

  for (const r of decision.restrictions) {
    const picked = pickBrowserAction(r.action);
    if (!picked) continue;
    const base = {
      rule: r.rule,
      name: r.name && r.name.trim().length > 0 ? r.name : r.rule,
      reason: r.reason ?? "Restricted by Killjoy rule",
      endsAt: r.ends_at ?? null,
    };

    switch (picked.do) {
      case "block":
        // Prefer `close: true` or the latest end time if multiple blocks apply.
        if (
          !block ||
          (picked.close && !block.action.close) ||
          (base.endsAt === null && block.endsAt !== null) ||
          (base.endsAt !== null && block.endsAt !== null && base.endsAt > block.endsAt)
        ) {
          block = { ...base, action: picked };
        }
        break;
      case "hide_section":
        if (decision.activity.section) {
          hiddenSet.add(decision.activity.section);
        }
        break;
      case "wait":
        if (!wait || picked.seconds > wait.action.seconds) {
          wait = { ...base, action: picked };
        }
        break;
      case "intent":
        if (!intent) {
          intent = { ...base, action: picked };
        }
        break;
      case "inform":
        inform.push({ ...base, action: picked });
        break;
    }
  }

  return {
    block,
    wait,
    intent,
    inform,
    hiddenSections: Array.from(hiddenSet),
  };
}

/**
 * Validates and narrows an untrusted message received from the native host.
 */
export function parseHostResponse(raw: unknown): HostResponse | null {
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (typeof obj.type !== "string") return null;

  switch (obj.type) {
    case "decision":
      if (typeof obj.browser === "string" && obj.decision && typeof obj.decision === "object") {
        return obj as unknown as HostResponse;
      }
      return null;
    case "heartbeat_ack":
      if (typeof obj.browser === "string" && typeof obj.now === "number") {
        return obj as unknown as HostResponse;
      }
      return null;
    case "popup_info":
      if (
        typeof obj.browser === "string" &&
        typeof obj.today_seconds === "number" &&
        Array.isArray(obj.rules)
      ) {
        return obj as unknown as HostResponse;
      }
      return null;
    case "intent_recorded":
      if (typeof obj.event === "string") {
        return obj as unknown as HostResponse;
      }
      return null;
    case "pong":
      if (typeof obj.browser === "string") {
        return obj as unknown as HostResponse;
      }
      return null;
    case "account_opened":
      return obj as unknown as HostResponse;
    case "recheck":
      if (typeof obj.reason === "string") {
        return obj as unknown as HostResponse;
      }
      return null;
    case "service_connected":
      if (typeof obj.browser === "string") {
        return obj as unknown as HostResponse;
      }
      return null;
    case "service_unavailable":
    case "error":
      if (typeof obj.message === "string") {
        return obj as unknown as HostResponse;
      }
      return null;
    default:
      return null;
  }
}

export function buildObservationRequest(
  id: number,
  params: {
    domain: string | null;
    section: string | null;
    title?: string | null;
    at: number;
    incognito: boolean;
    audible: boolean;
    video: boolean;
  }
): HostRequest {
  return {
    id,
    type: "observation",
    domain: params.domain,
    section: params.section,
    title: params.title ?? null,
    at: params.at,
    incognito: params.incognito,
    audible: params.audible,
    video: params.video,
  };
}

export function buildHeartbeatRequest(
  id: number,
  params: {
    enabled: boolean;
    incognitoAllowed: boolean;
    extensionVersion: string;
    at: number;
  }
): HostRequest {
  return {
    id,
    type: "heartbeat",
    enabled: params.enabled,
    incognito_allowed: params.incognitoAllowed,
    extension_version: params.extensionVersion,
    at: params.at,
  };
}

export function buildPopupInfoRequest(
  id: number,
  params: {
    domain: string | null;
    section: string | null;
    dayStart: number;
    now: number;
  }
): HostRequest {
  return {
    id,
    type: "popup_info",
    domain: params.domain,
    section: params.section,
    day_start: params.dayStart,
    now: params.now,
  };
}

export function buildRecordIntentRequest(
  id: number,
  params: {
    domain: string | null;
    section: string | null;
    intent: string;
    at: number;
  }
): HostRequest {
  return {
    id,
    type: "record_intent",
    domain: params.domain,
    section: params.section,
    intent: params.intent,
    at: params.at,
  };
}

export function buildOpenAccountRequest(id: number): HostRequest {
  return { id, type: "open_account" };
}
