// Mast MV3 background script (service worker in Chromium, event/module page in Firefox).
// Tracks the active tab of the focused window, talks to `mast native-host` over
// native messaging (the only external I/O — zero network requests), and enforces
// returned decisions.

import {
  ext,
  getLastFocusedWindow,
  getTab,
  isAllowedIncognitoAccess,
  queryIdleState,
  queryTabs,
  storageGet,
  storageSet,
} from "./browser-api";
import { DecisionCache } from "./cache";
import { ActivityDebouncer, type ActivitySnapshot } from "./debouncer";
import {
  NATIVE_HOST_NAME,
  buildHeartbeatRequest,
  buildObservationRequest,
  buildOpenAccountRequest,
  buildPopupInfoRequest,
  buildRecordIntentRequest,
  parseHostResponse,
  resolveEnforcement,
  type BrowserDecision,
  type EffectiveEnforcement,
  type HostRequest,
  type HostResponse,
  type PopupRule,
} from "./protocol";
import { buildHideCss, classifyUrl, hideSelectorsFor } from "./url";
import { TabVideos, parseVideoReport } from "./video";

declare const __MAST_VERSION__: string;

const EXTENSION_VERSION =
  typeof __MAST_VERSION__ === "string" ? __MAST_VERSION__ : "0.1.0";
const DEBOUNCE_MS = 250;
const HEARTBEAT_ALARM = "mast-heartbeat";
const RECONNECT_ALARM = "mast-reconnect";
const CACHE_STORAGE_KEY = "mast_decision_cache_v1";

export type ConnectionState =
  | "connecting"
  | "connected"
  | "service_unavailable"
  | "host_disconnected";

export interface PageActionPayload {
  url: string;
  domain: string | null;
  section: string | null;
  hideCss: string;
  wait: { rule: string; name: string; seconds: number } | null;
  intent: { rule: string; name: string } | null;
  inform: { rule: string; name: string; reason: string }[];
}

export interface PopupStateResponse {
  connection: ConnectionState;
  connectionMessage: string;
  browser: string | null;
  incognitoAllowed: boolean;
  currentDomain: string | null;
  currentService: string | null;
  currentSection: string | null;
  todaySeconds: number | null;
  serviceVersion: string | null;
  deviceName: string | null;
  signedIn: boolean | null;
  accountUrl: string | null;
  rules: PopupRule[];
}

interface PendingRequest {
  resolve: (resp: HostResponse) => void;
  reject: (err: Error) => void;
  timer: ReturnType<typeof setTimeout>;
}

const api = ext();
const blockedPageBase = api.runtime.getURL("blocked.html");

let port: chrome.runtime.Port | null = null;
let connectionState: ConnectionState = "connecting";
let connectionMessage = "Connecting to Mast service…";
let detectedBrowser: string | null = null;
let incognitoAllowed = false;
let windowFocused = true;
let idleState: chrome.idle.IdleState = "active";

/** What is reported when no tab is in front: the window isn't focused or the screen is locked. */
const NOTHING: ActivitySnapshot = {
  domain: null,
  section: null,
  title: null,
  incognito: false,
  audible: false,
  video: false,
};

/**
 * Whether the person could be looking at the focused window's active tab.
 * Idle still counts: the node decides whether idle time is usage (it is
 * while the tab plays sound or a video the person can see), so the site
 * keeps being reported.
 */
function attending(): boolean {
  return windowFocused && idleState !== "locked";
}
let nextRequestId = 1;
let reconnectBackoffMs = 1_000;

const pendingRequests = new Map<number, PendingRequest>();
const tabActions = new Map<number, PageActionPayload>();
// Tabs that already passed wait/intent on a given (domain, section, rule) during this visit.
const passedFriction = new Map<string, number>();

let decisionCache = new DecisionCache();
/** Playing videos reported by each tab's frames (`watch.ts`). */
const tabVideos = new TabVideos();
let activeTabId: number | null = null;
let activeTabUrl: string | null = null;

const debouncer = new ActivityDebouncer(DEBOUNCE_MS, (snapshot) => {
  void sendObservation(snapshot, activeTabId, activeTabUrl);
});

async function init(): Promise<void> {
  const savedCache = await storageGet(CACHE_STORAGE_KEY);
  decisionCache = DecisionCache.fromJSON(savedCache);
  incognitoAllowed = await isAllowedIncognitoAccess();
  idleState = await queryIdleState(60);

  connectNativeHost();
  scheduleAlarms();
  await sendHeartbeat();
  await observeCurrentActiveTab({ immediate: true, force: true });
  // Video reports held in memory are gone if the worker restarted: ask the
  // tab in front for them again.
  if (activeTabId !== null) {
    try {
      api.tabs.sendMessage(activeTabId, { type: "video_query" }, () => {
        void api.runtime.lastError;
      });
    } catch {
      // No content script in this tab.
    }
  }
}

function scheduleAlarms(): void {
  api.alarms?.create(HEARTBEAT_ALARM, { periodInMinutes: 1 });
}

function connectNativeHost(): void {
  if (port) return;
  try {
    const nextPort = api.runtime.connectNative(NATIVE_HOST_NAME);
    port = nextPort;
    setConnection("connecting", "Connecting to Mast service…");

    nextPort.onMessage.addListener((raw: unknown) => {
      const msg = parseHostResponse(raw);
      if (!msg) return;
      handleHostMessage(msg);
    });

    nextPort.onDisconnect.addListener(() => {
      const errMsg = api.runtime.lastError?.message ?? "Native messaging host disconnected";
      port = null;
      rejectAllPending(new Error(errMsg));
      setConnection("host_disconnected", errMsg);
      scheduleReconnect();
    });
  } catch (err) {
    port = null;
    const message = err instanceof Error ? err.message : String(err);
    setConnection("host_disconnected", message);
    scheduleReconnect();
  }
}

function scheduleReconnect(): void {
  const delayMs = reconnectBackoffMs;
  reconnectBackoffMs = Math.min(reconnectBackoffMs * 2, 15_000);
  setTimeout(() => {
    if (!port) {
      connectNativeHost();
      if (port) {
        void sendHeartbeat();
        void observeCurrentActiveTab({ immediate: true, force: true });
      }
    }
  }, delayMs);
  // Also ensure MV3 service worker wakes up via alarm if suspended.
  api.alarms?.create(RECONNECT_ALARM, { delayInMinutes: 0.5 });
}

function rejectAllPending(err: Error): void {
  for (const [id, pending] of pendingRequests) {
    clearTimeout(pending.timer);
    pending.reject(err);
    pendingRequests.delete(id);
  }
}

function setConnection(state: ConnectionState, message: string): void {
  connectionState = state;
  connectionMessage = message;
  updateBadge();
}

function updateBadge(): void {
  if (!api.action) return;
  if (connectionState === "connected") {
    void api.action.setBadgeText({ text: "" });
  } else if (connectionState === "service_unavailable" || connectionState === "host_disconnected") {
    void api.action.setBadgeText({ text: "!" });
    void api.action.setBadgeBackgroundColor({ color: "#b91c1c" });
  } else {
    void api.action.setBadgeText({ text: "…" });
    void api.action.setBadgeBackgroundColor({ color: "#6b7280" });
  }
}

function sendHostRequest(req: HostRequest, timeoutMs = 5_000): Promise<HostResponse> {
  if (!port) {
    connectNativeHost();
  }
  if (!port) {
    return Promise.reject(new Error(connectionMessage || "Native host not connected"));
  }
  const id = req.id;
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => {
      pendingRequests.delete(id);
      reject(new Error("Native host request timed out"));
    }, timeoutMs);
    pendingRequests.set(id, { resolve, reject, timer });
    try {
      port!.postMessage(req);
    } catch (err) {
      clearTimeout(timer);
      pendingRequests.delete(id);
      reject(err instanceof Error ? err : new Error(String(err)));
    }
  });
}

function handleHostMessage(msg: HostResponse): void {
  if ("id" in msg && typeof msg.id === "number") {
    const pending = pendingRequests.get(msg.id);
    if (pending) {
      clearTimeout(pending.timer);
      pendingRequests.delete(msg.id);
      pending.resolve(msg);
      // Still update connection state below.
    }
  }

  switch (msg.type) {
    case "service_connected":
      detectedBrowser = msg.browser;
      reconnectBackoffMs = 1_000;
      setConnection("connected", "Connected to Mast service");
      void sendHeartbeat();
      break;
    case "service_unavailable":
      setConnection("service_unavailable", msg.message || "Mast service is not running");
      break;
    case "heartbeat_ack":
      detectedBrowser = msg.browser;
      reconnectBackoffMs = 1_000;
      setConnection("connected", "Connected to Mast service");
      break;
    case "decision":
      detectedBrowser = msg.browser;
      reconnectBackoffMs = 1_000;
      setConnection("connected", "Connected to Mast service");
      break;
    case "recheck":
      debouncer.resetHistory();
      void observeCurrentActiveTab({ immediate: true, force: true });
      void recheckBlockedTabs();
      break;
    default:
      break;
  }
}

async function sendHeartbeat(): Promise<void> {
  incognitoAllowed = await isAllowedIncognitoAccess();
  const req = buildHeartbeatRequest(nextRequestId++, {
    enabled: true,
    incognitoAllowed,
    extensionVersion: EXTENSION_VERSION,
    at: Date.now(),
  });
  try {
    const resp = await sendHostRequest(req);
    if (resp.type === "service_unavailable") {
      setConnection("service_unavailable", resp.message);
    } else if (resp.type === "heartbeat_ack") {
      detectedBrowser = resp.browser;
      setConnection("connected", "Connected to Mast service");
    }
  } catch {
    // Disconnected state already handled by onDisconnect / scheduleReconnect.
  }
}

async function observeCurrentActiveTab(
  options: { immediate?: boolean; force?: boolean } = {}
): Promise<void> {
  if (!attending()) {
    activeTabUrl = null;
    debouncer.update(NOTHING, options);
    return;
  }

  const win = await getLastFocusedWindow();
  if (!win || win.id === undefined || win.focused === false) {
    activeTabUrl = null;
    debouncer.update(NOTHING, options);
    return;
  }

  const tabs = await queryTabs({ active: true, windowId: win.id });
  const tab = tabs[0];
  if (!tab || tab.id === undefined) {
    activeTabId = null;
    activeTabUrl = null;
    debouncer.update(NOTHING, options);
    return;
  }

  observeTab(tab, options);
}

function observeTab(
  tab: chrome.tabs.Tab,
  options: { immediate?: boolean; force?: boolean } = {}
): void {
  const tabId = tab.id ?? null;
  const rawUrl = tab.url ?? null;
  activeTabId = tabId;
  activeTabUrl = rawUrl;

  if (!rawUrl || rawUrl.startsWith(blockedPageBase)) {
    debouncer.update(
      { ...NOTHING, incognito: Boolean(tab.incognito) },
      options
    );
    return;
  }

  const classified = classifyUrl(rawUrl);
  const snapshot: ActivitySnapshot = {
    domain: classified.domain,
    section: classified.section,
    title: tab.incognito ? null : (tab.title ?? null),
    incognito: Boolean(tab.incognito),
    audible: Boolean(tab.audible),
    video: tabId !== null && tabVideos.watching(tabId),
  };

  // Fail closed immediately if this site is already known to be restricted in cache.
  const cachedRestricted = decisionCache.hasActiveRestriction(
    classified.domain,
    classified.section,
    Date.now()
  );
  if (cachedRestricted && tabId !== null) {
    const cached = decisionCache.lookup(
      classified.domain,
      classified.section,
      classified.service,
      Date.now()
    );
    if (cached) {
      void enforceDecisionOnTab(tabId, rawUrl, classified.service, cached);
    }
  }

  debouncer.update(snapshot, {
    immediate: Boolean(options.immediate || cachedRestricted),
    force: options.force,
  });
}

async function sendObservation(
  snapshot: ActivitySnapshot,
  tabId: number | null,
  tabUrl: string | null
): Promise<void> {
  const classified = classifyUrl(tabUrl);
  const req = buildObservationRequest(nextRequestId++, {
    domain: snapshot.domain,
    section: snapshot.section,
    title: snapshot.title,
    at: Date.now(),
    incognito: snapshot.incognito,
    audible: snapshot.audible,
    video: snapshot.video,
  });

  try {
    const resp = await sendHostRequest(req);
    if (resp.type === "decision") {
      detectedBrowser = resp.browser;
      setConnection("connected", "Connected to Mast service");
      decisionCache.record(snapshot.domain, snapshot.section, resp.decision);
      await persistCache();
      if (tabId !== null && tabUrl) {
        const service = resp.decision.activity.service ?? classified.service;
        await enforceDecisionOnTab(tabId, tabUrl, service, resp.decision);
      }
      return;
    }
    if (resp.type === "service_unavailable") {
      setConnection("service_unavailable", resp.message);
      await enforceFromCache(tabId, tabUrl, classified.domain, classified.section, classified.service);
    }
  } catch {
    await enforceFromCache(tabId, tabUrl, classified.domain, classified.section, classified.service);
  }
}

async function enforceFromCache(
  tabId: number | null,
  tabUrl: string | null,
  domain: string | null,
  section: string | null,
  service: string | null
): Promise<void> {
  if (tabId === null || !tabUrl) return;
  const cached = decisionCache.lookup(domain, section, service, Date.now());
  if (cached) {
    await enforceDecisionOnTab(tabId, tabUrl, service, cached);
  }
}

async function persistCache(): Promise<void> {
  await storageSet({ [CACHE_STORAGE_KEY]: decisionCache.toJSON() });
}

async function enforceDecisionOnTab(
  tabId: number,
  originalUrl: string,
  service: string | null,
  decision: BrowserDecision
): Promise<void> {
  // Confirm the tab is still on the same URL (avoid clobbering a newer navigation).
  const currentTab = await getTab(tabId);
  if (!currentTab || !currentTab.url) return;
  if (currentTab.url !== originalUrl && !currentTab.url.startsWith(blockedPageBase)) {
    return;
  }

  const enforcement: EffectiveEnforcement = resolveEnforcement(decision);

  if (enforcement.block) {
    if (enforcement.block.action.close) {
      try {
        await api.tabs.remove(tabId);
      } catch {
        // Tab may already be closed.
      }
      return;
    }
    const params = new URLSearchParams();
    params.set("url", originalUrl);
    params.set("rule", enforcement.block.rule);
    params.set("name", enforcement.block.name);
    params.set("reason", enforcement.block.reason);
    if (enforcement.block.endsAt !== null) {
      params.set("ends", String(enforcement.block.endsAt));
    }
    if (decision.activity.domain) {
      params.set("domain", decision.activity.domain);
    }
    if (decision.activity.section) {
      params.set("section", decision.activity.section);
    }
    const targetUrl = `${blockedPageBase}?${params.toString()}`;
    if (currentTab.url !== targetUrl) {
      tabActions.delete(tabId);
      await api.tabs.update(tabId, { url: targetUrl });
    }
    return;
  }

  const selectors = hideSelectorsFor(service, enforcement.hiddenSections);
  const hideCss = buildHideCss(selectors);

  const waitAction =
    enforcement.wait && !hasPassedFriction(tabId, decision.activity.domain, enforcement.wait.rule)
      ? {
          rule: enforcement.wait.rule,
          name: enforcement.wait.name,
          seconds: enforcement.wait.action.seconds,
        }
      : null;

  const intentAction =
    enforcement.intent &&
    !hasPassedFriction(tabId, decision.activity.domain, enforcement.intent.rule)
      ? {
          rule: enforcement.intent.rule,
          name: enforcement.intent.name,
        }
      : null;

  const payload: PageActionPayload = {
    url: originalUrl,
    domain: decision.activity.domain,
    section: decision.activity.section,
    hideCss,
    wait: waitAction,
    intent: intentAction,
    inform: enforcement.inform.map((i) => ({
      rule: i.rule,
      name: i.name,
      reason: i.reason,
    })),
  };

  tabActions.set(tabId, payload);
  try {
    api.tabs.sendMessage(tabId, { type: "apply_page_actions", payload }, () => {
      // Ignore error when content script isn't injected yet; it pulls on content_ready.
      void api.runtime.lastError;
    });
  } catch {
    // Ignore transient messaging failures.
  }
}

function frictionKey(tabId: number, domain: string | null, rule: string): string {
  return `${tabId}:${domain ?? ""}:${rule}`;
}

function hasPassedFriction(tabId: number, domain: string | null, rule: string): boolean {
  return passedFriction.has(frictionKey(tabId, domain, rule));
}

async function recheckBlockedTabs(): Promise<void> {
  const tabs = await queryTabs({});
  for (const tab of tabs) {
    if (tab.id === undefined || !tab.url || !tab.url.startsWith(blockedPageBase)) {
      continue;
    }
    await recheckSingleBlockedTab(tab.id, tab.url, Boolean(tab.incognito));
  }
}

async function recheckSingleBlockedTab(
  tabId: number,
  blockedUrl: string,
  incognito: boolean
): Promise<boolean> {
  let originalUrl: string | null = null;
  try {
    originalUrl = new URL(blockedUrl).searchParams.get("url");
  } catch {
    return false;
  }
  if (!originalUrl) return false;
  const classified = classifyUrl(originalUrl);
  const req = buildObservationRequest(nextRequestId++, {
    domain: classified.domain,
    section: classified.section,
    title: null,
    at: Date.now(),
    incognito,
    audible: false,
    video: false,
  });
  try {
    const resp = await sendHostRequest(req);
    if (resp.type !== "decision") return false;
    decisionCache.record(classified.domain, classified.section, resp.decision);
    await persistCache();
    const enforcement = resolveEnforcement(resp.decision);
    if (!enforcement.block) {
      await api.tabs.update(tabId, { url: originalUrl });
      return true;
    }
    // Update block page details if end time or reason changed.
    await enforceDecisionOnTab(
      tabId,
      originalUrl,
      resp.decision.activity.service ?? classified.service,
      resp.decision
    );
    return false;
  } catch {
    return false;
  }
}

async function buildPopupState(): Promise<PopupStateResponse> {
  const tabs = await queryTabs({ active: true, lastFocusedWindow: true });
  const tab = tabs[0];
  let effectiveUrl = tab?.url ?? null;
  if (effectiveUrl && effectiveUrl.startsWith(blockedPageBase)) {
    try {
      effectiveUrl = new URL(effectiveUrl).searchParams.get("url") ?? effectiveUrl;
    } catch {
      // keep as is
    }
  }
  const classified = classifyUrl(effectiveUrl);

  const now = Date.now();
  const startOfDay = new Date();
  startOfDay.setHours(0, 0, 0, 0);

  let todaySeconds: number | null = null;
  let serviceVersion: string | null = null;
  let deviceName: string | null = null;
  let signedIn: boolean | null = null;
  let accountUrl: string | null = null;
  let rules: PopupRule[] = [];

  try {
    const resp = await sendHostRequest(
      buildPopupInfoRequest(nextRequestId++, {
        domain: classified.domain,
        section: classified.section,
        dayStart: startOfDay.getTime(),
        now,
      }),
      3_000
    );
    if (resp.type === "popup_info") {
      detectedBrowser = resp.browser;
      setConnection("connected", "Connected to Mast service");
      todaySeconds = resp.today_seconds;
      serviceVersion = resp.service_version;
      deviceName = resp.device_name;
      signedIn = typeof resp.signed_in === "boolean" ? resp.signed_in : null;
      accountUrl = typeof resp.account_url === "string" ? resp.account_url : null;
      rules = resp.rules;
    } else if (resp.type === "service_unavailable") {
      setConnection("service_unavailable", resp.message);
    }
  } catch {
    // Popup shows disconnected/unavailable state cleanly.
  }

  return {
    connection: connectionState,
    connectionMessage,
    browser: detectedBrowser,
    incognitoAllowed,
    currentDomain: classified.domain,
    currentService: classified.service,
    currentSection: classified.section,
    todaySeconds,
    serviceVersion,
    deviceName,
    signedIn,
    accountUrl,
    rules,
  };
}

// --- Browser event listeners ---

api.tabs.onActivated.addListener((info) => {
  void getTab(info.tabId).then((tab) => {
    if (tab && attending()) {
      observeTab(tab);
    }
  });
});

api.tabs.onUpdated.addListener((tabId, changeInfo, tab) => {
  if (!tab.active || !attending()) return;
  if (
    changeInfo.url ||
    changeInfo.status === "complete" ||
    changeInfo.title ||
    changeInfo.audible !== undefined
  ) {
    if (changeInfo.url) {
      // Clear per-visit friction passes on full URL change to another domain.
      const prev = tabActions.get(tabId);
      const next = classifyUrl(changeInfo.url);
      if (prev && prev.domain !== next.domain) {
        for (const key of passedFriction.keys()) {
          if (key.startsWith(`${tabId}:`)) {
            passedFriction.delete(key);
          }
        }
      }
    }
    observeTab(tab);
  }
});

api.tabs.onRemoved.addListener((tabId) => {
  tabActions.delete(tabId);
  tabVideos.forgetTab(tabId);
  for (const key of passedFriction.keys()) {
    if (key.startsWith(`${tabId}:`)) {
      passedFriction.delete(key);
    }
  }
});

api.webNavigation?.onHistoryStateUpdated.addListener((details) => {
  if (details.frameId !== 0) return;
  void getTab(details.tabId).then((tab) => {
    if (tab?.active && attending()) {
      observeTab({ ...tab, url: details.url });
    }
  });
});

api.webNavigation?.onCommitted.addListener((details) => {
  // A frame that navigated plays nothing until it says otherwise.
  tabVideos.forgetFrame(details.tabId, details.frameId);
  if (details.frameId !== 0) return;
  void getTab(details.tabId).then((tab) => {
    if (tab?.active && attending()) {
      observeTab({ ...tab, url: details.url });
    }
  });
});

api.windows?.onFocusChanged.addListener((windowId) => {
  const noneId = api.windows.WINDOW_ID_NONE ?? -1;
  if (windowId === noneId) {
    windowFocused = false;
    activeTabUrl = null;
    debouncer.update(NOTHING);
  } else {
    windowFocused = true;
    void observeCurrentActiveTab();
  }
});

api.idle?.onStateChanged.addListener((newState) => {
  idleState = newState;
  if (newState === "locked") {
    activeTabUrl = null;
    debouncer.update(NOTHING, { immediate: true });
  } else {
    void observeCurrentActiveTab({ immediate: true });
  }
});

api.alarms?.onAlarm.addListener((alarm) => {
  if (alarm.name === HEARTBEAT_ALARM) {
    void sendHeartbeat();
    void recheckBlockedTabs();
  } else if (alarm.name === RECONNECT_ALARM && !port) {
    connectNativeHost();
  }
});

// Messages from popup, blocked page, and content script.
api.runtime.onMessage.addListener((message: unknown, sender, sendResponse) => {
  if (!message || typeof message !== "object") return false;
  const msg = message as Record<string, unknown>;

  switch (msg.type) {
    case "get_popup_state":
      void buildPopupState().then(sendResponse);
      return true;

    case "open_account":
      void sendHostRequest(buildOpenAccountRequest(nextRequestId++), 3_000)
        .then((resp) => sendResponse({ ok: resp.type === "account_opened" }))
        .catch(() => sendResponse({ ok: false }));
      return true;

    case "recheck_blocked_tab": {
      const tabId = sender.tab?.id;
      const tabUrl = sender.tab?.url;
      if (tabId !== undefined && tabUrl) {
        void recheckSingleBlockedTab(tabId, tabUrl, Boolean(sender.tab?.incognito)).then(
          (lifted) => sendResponse({ lifted })
        );
        return true;
      }
      sendResponse({ lifted: false });
      return false;
    }

    case "content_ready": {
      const tabId = sender.tab?.id;
      const url = typeof msg.url === "string" ? msg.url : sender.tab?.url ?? null;
      if (tabId !== undefined) {
        const existing = tabActions.get(tabId);
        if (existing && (!url || existing.url === url)) {
          sendResponse({ payload: existing });
        } else {
          sendResponse({ payload: null });
          if (sender.tab?.active && attending()) {
            observeTab({ ...sender.tab, url: url ?? sender.tab.url }, { immediate: true });
          }
        }
        return false;
      }
      sendResponse({ payload: null });
      return false;
    }

    case "video_report": {
      const report = parseVideoReport(msg);
      const tabId = sender.tab?.id;
      const frameId = sender.frameId;
      if (!report || tabId === undefined || frameId === undefined) return false;
      const before = tabVideos.watching(tabId);
      tabVideos.record(tabId, frameId, report);
      // Frames removed from the page without a last report are dropped.
      void pruneFrames(tabId).then(() => {
        if (tabVideos.watching(tabId) === before) return;
        if (sender.tab?.active && attending()) {
          void getTab(tabId).then((tab) => {
            if (tab?.active && attending()) observeTab(tab);
          });
        }
      });
      return false;
    }

    case "spa_url_changed": {
      const url = typeof msg.url === "string" ? msg.url : null;
      if (sender.tab?.active && url && attending()) {
        observeTab({ ...sender.tab, url });
      }
      return false;
    }

    case "friction_passed": {
      const tabId = sender.tab?.id;
      const domain = typeof msg.domain === "string" ? msg.domain : null;
      const rule = typeof msg.rule === "string" ? msg.rule : "";
      if (tabId !== undefined && rule) {
        passedFriction.set(frictionKey(tabId, domain, rule), Date.now());
      }
      return false;
    }

    case "submit_intent": {
      const tabId = sender.tab?.id;
      const domain = typeof msg.domain === "string" ? msg.domain : null;
      const section = typeof msg.section === "string" ? msg.section : null;
      const rule = typeof msg.rule === "string" ? msg.rule : "";
      const intent = typeof msg.intent === "string" ? msg.intent.trim() : "";
      if (tabId !== undefined && rule) {
        passedFriction.set(frictionKey(tabId, domain, rule), Date.now());
      }
      if (!intent) {
        sendResponse({ ok: false, error: "empty intent" });
        return false;
      }
      void sendHostRequest(
        buildRecordIntentRequest(nextRequestId++, {
          domain,
          section,
          intent,
          at: Date.now(),
        })
      )
        .then((resp) => {
          sendResponse({ ok: resp.type === "intent_recorded" });
        })
        .catch(() => {
          sendResponse({ ok: false });
        });
      return true;
    }

    default:
      return false;
  }
});

/** Forgets video reports from frames that are no longer in the tab. */
async function pruneFrames(tabId: number): Promise<void> {
  const nav = api.webNavigation;
  if (!nav?.getAllFrames) return;
  const frames = await new Promise<chrome.webNavigation.GetAllFrameResultDetails[] | null>(
    (resolve) => {
      try {
        const maybe = nav.getAllFrames({ tabId }, (result) => {
          void api.runtime.lastError;
          resolve(result ?? null);
        }) as unknown as Promise<chrome.webNavigation.GetAllFrameResultDetails[]> | undefined;
        if (maybe && typeof maybe.then === "function") {
          maybe.then((r) => resolve(r ?? null), () => resolve(null));
        }
      } catch {
        resolve(null);
      }
    }
  );
  if (frames) tabVideos.keepFrames(tabId, frames.map((f) => f.frameId));
}

void init();
