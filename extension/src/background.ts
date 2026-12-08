// Killjoy MV3 background script (service worker in Chromium, event/module page in Firefox).
//
// Operates in one of three modes chosen on startup by probing `day.killjoy.native_host`:
// - "service": desktop `killjoyd` is present; this extension is strictly a sensor
//   and enforcer talking over native messaging so usage is never double-counted.
// - "device":  no desktop service is present and this browser has joined an
//   account or enabled browser-only standalone mode; the real Rust `killjoy-node`
//   runs here in WebAssembly with sealed IndexedDB SQLite persistence.
// - "none":    no desktop service is present and the browser has not been set up
//   yet; waits quietly for the user to sign in, pair, or choose standalone mode.

import { parseAccountReturnTab } from "./account-return";
import {
  ext,
  getLastFocusedWindow,
  getTab,
  hasNativeMessagingPermission,
  isAllowedIncognitoAccess,
  queryIdleState,
  queryTabs,
  storageGet,
  storageSet,
} from "./browser-api";
import { DecisionCache } from "./cache";
import { ActivityDebouncer, type ActivitySnapshot } from "./debouncer";
import { DeviceRuntime, type ApiResult, type WatchMessage } from "./device-runtime";
import {
  buildReplacedDeviceNotice,
  isExtensionContext,
  parsePersistedModeState,
  type ExtensionMode,
  type KilljoyModeResponse,
  type PersistedModeState,
} from "./mode";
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

declare const __KILLJOY_VERSION__: string;

const EXTENSION_VERSION =
  typeof __KILLJOY_VERSION__ === "string" ? __KILLJOY_VERSION__ : "0.1.0";
const DEBOUNCE_MS = 250;
const STARTUP_PROBE_TIMEOUT_MS = 4_000;
const LATER_PROBE_TIMEOUT_MS = 2_500;
const HEARTBEAT_ALARM = "killjoy-heartbeat";
const RECONNECT_ALARM = "killjoy-reconnect";
const DEVICE_TICK_ALARM = "killjoy-device-tick";
const SERVICE_PROBE_ALARM = "killjoy-service-probe";
const CACHE_STORAGE_KEY = "killjoy_decision_cache_v1";
const MODE_STORAGE_KEY = "killjoy_device_mode_v1";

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

interface ProbeSuccess {
  port: chrome.runtime.Port;
  firstMessage: HostResponse;
}

const api = ext();
const extensionOrigin = api.runtime.getURL("");
const blockedPageBase = api.runtime.getURL("blocked.html");

let extensionMode: ExtensionMode | "probing" = "probing";
let persistedMode: PersistedModeState = { standalone: false };
let serviceDashboardUrl: string | null = null;
let modeReadyResolve: (() => void) | null = null;
const modeReady = new Promise<void>((resolve) => {
  modeReadyResolve = resolve;
});

let port: chrome.runtime.Port | null = null;
let connectionState: ConnectionState = "connecting";
let connectionMessage = "Connecting to Killjoy service…";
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
let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
let pendingApiCalls = 0;
let deferredRecheck = false;
const deferredWatchMessages: WatchMessage[] = [];

const pendingRequests = new Map<number, PendingRequest>();
const tabActions = new Map<number, PageActionPayload>();
const restoringTabs = new Set<number>();
// Tabs that already passed wait/intent on a given (domain, section, rule) during this visit.
const passedFriction = new Map<string, number>();
const watchPorts = new Set<chrome.runtime.Port>();
/** Link ids whose `/link/{id}/done#...` return tab has already been handed to the node. */
const handledAccountReturns = new Set<string>();

async function maybeCompleteAccountReturnTab(
  tabId: number,
  rawUrl: string | undefined
): Promise<void> {
  const parsed = parseAccountReturnTab(rawUrl);
  if (!parsed || handledAccountReturns.has(parsed.id)) return;
  await modeReady;
  if (extensionMode === "service") return;
  handledAccountReturns.add(parsed.id);
  try {
    await handleKilljoyApi("POST", "/v1/account/link/complete", {
      id: parsed.id,
      code: parsed.code,
    });
  } catch {
    handledAccountReturns.delete(parsed.id);
    return;
  }
  try {
    await api.tabs.remove(tabId);
  } catch {
    // Tab may already be closed.
  }
  try {
    const appBase = api.runtime.getURL("app.html");
    const appTabs = await queryTabs({ url: `${appBase}*` });
    const first = appTabs[0];
    if (first?.id !== undefined) {
      await api.tabs.update(first.id, { active: true });
      if (first.windowId !== undefined && api.windows?.update) {
        api.windows.update(first.windowId, { focused: true });
      }
    }
  } catch {
    // Focusing the dashboard tab is best-effort.
  }
}

let decisionCache = new DecisionCache();
/** Playing videos reported by each tab's frames (`watch.ts`). */
const tabVideos = new TabVideos();
let activeTabId: number | null = null;
let activeTabUrl: string | null = null;

function scheduleDeviceRecheck(): void {
  setTimeout(() => {
    if (extensionMode !== "device") return;
    debouncer.resetHistory();
    void observeCurrentActiveTab({ immediate: true, force: true });
    void recheckBlockedTabs();
  }, 50);
}

function flushDeferredWatchMessages(): void {
  if (deferredWatchMessages.length === 0) return;
  const queued = deferredWatchMessages.splice(0, deferredWatchMessages.length);
  setTimeout(() => {
    for (const msg of queued) {
      broadcastWatchMessage(msg);
    }
  }, 0);
}

const deviceRuntime = new DeviceRuntime({
  onWatchMessage: (msg) => {
    if (pendingApiCalls > 0) {
      deferredWatchMessages.push(msg);
      return;
    }
    broadcastWatchMessage(msg);
  },
  onRulesOrDecision: () => {
    if (extensionMode !== "device") return;
    if (pendingApiCalls > 0) {
      deferredRecheck = true;
      return;
    }
    scheduleDeviceRecheck();
  },
  onAccountJoined: () => {
    if (extensionMode === "none") {
      void enterDeviceMode();
    }
  },
});

const debouncer = new ActivityDebouncer(DEBOUNCE_MS, (snapshot) => {
  void sendObservation(snapshot, activeTabId, activeTabUrl);
});

function broadcastWatchMessage(msg: WatchMessage): void {
  for (const watchPort of watchPorts) {
    try {
      watchPort.postMessage(msg);
    } catch {
      watchPorts.delete(watchPort);
    }
  }
}

async function savePersistedMode(): Promise<void> {
  await storageSet({ [MODE_STORAGE_KEY]: persistedMode });
}

async function init(): Promise<void> {
  const savedCache = await storageGet(CACHE_STORAGE_KEY);
  decisionCache = DecisionCache.fromJSON(savedCache);
  persistedMode = parsePersistedModeState(await storageGet(MODE_STORAGE_KEY));
  incognitoAllowed = await isAllowedIncognitoAccess();
  idleState = await queryIdleState(60);

  const probe = await probeNativeHost(STARTUP_PROBE_TIMEOUT_MS);
  if (probe) {
    await enterServiceMode(probe.port, probe.firstMessage);
  } else {
    let shouldRunDevice = persistedMode.standalone;
    if (!shouldRunDevice && (await deviceRuntime.hasPersistedDatabase())) {
      try {
        await deviceRuntime.ensureOpen({ startRunLoop: false });
        shouldRunDevice = await deviceRuntime.hasAccount();
      } catch {
        shouldRunDevice = false;
      }
    }
    if (shouldRunDevice) {
      await enterDeviceMode();
    } else {
      enterNoneMode();
    }
  }

  if (modeReadyResolve) {
    modeReadyResolve();
    modeReadyResolve = null;
  }

  // Video reports held in memory are gone if the worker restarted: ask the
  // tab in front for them again.
  if (activeTabId !== null && (extensionMode === "service" || extensionMode === "device")) {
    try {
      api.tabs.sendMessage(activeTabId, { type: "video_query" }, () => {
        void api.runtime.lastError;
      });
    } catch {
      // No content script in this tab.
    }
  }
}

/**
 * Probes `day.killjoy.native_host` once. Resolves with the live port and its first
 * valid message if the desktop native host is installed, or `null` if absent
 * (or `nativeMessaging` permission is not granted).
 */
async function probeNativeHost(timeoutMs: number): Promise<ProbeSuccess | null> {
  if (!(await hasNativeMessagingPermission())) {
    return null;
  }

  let probePort: chrome.runtime.Port;
  try {
    probePort = api.runtime.connectNative(NATIVE_HOST_NAME);
  } catch {
    return null;
  }

  return new Promise<ProbeSuccess | null>((resolve) => {
    let settled = false;

    const cleanup = () => {
      clearTimeout(timer);
      probePort.onMessage.removeListener(onMessage);
      probePort.onDisconnect.removeListener(onDisconnect);
    };

    const onMessage = (raw: unknown) => {
      const msg = parseHostResponse(raw);
      if (!msg || settled) return;
      settled = true;
      cleanup();
      resolve({ port: probePort, firstMessage: msg });
    };

    const onDisconnect = () => {
      void api.runtime.lastError;
      if (settled) return;
      settled = true;
      cleanup();
      resolve(null);
    };

    const timer = setTimeout(() => {
      if (settled) return;
      settled = true;
      cleanup();
      try {
        probePort.disconnect();
      } catch {
        // Ignore disconnect error.
      }
      resolve(null);
    }, timeoutMs);

    probePort.onMessage.addListener(onMessage);
    probePort.onDisconnect.addListener(onDisconnect);

    try {
      const req = buildHeartbeatRequest(nextRequestId++, {
        enabled: true,
        incognitoAllowed,
        extensionVersion: EXTENSION_VERSION,
        at: Date.now(),
      });
      probePort.postMessage(req);
    } catch {
      if (!settled) {
        settled = true;
        cleanup();
        resolve(null);
      }
    }
  });
}

async function handleDesktopTakeoverIfNeeded(): Promise<void> {
  const hadDevice =
    deviceRuntime.isOpen() ||
    persistedMode.standalone ||
    (await deviceRuntime.hasPersistedDatabase());
  if (!hadDevice) return;

  const info = await deviceRuntime.stopAndInspect();
  let changed = false;
  if (persistedMode.standalone) {
    persistedMode.standalone = false;
    changed = true;
  }
  if (info && info.has_account && !info.revoked && info.device) {
    persistedMode.replaced_device = buildReplacedDeviceNotice(info.device, info.device_name);
    changed = true;
  }
  if (changed) {
    await savePersistedMode();
  }
}

async function enterServiceMode(
  activePort: chrome.runtime.Port,
  firstMessage: HostResponse
): Promise<void> {
  await handleDesktopTakeoverIfNeeded();

  extensionMode = "service";
  api.alarms?.clear(DEVICE_TICK_ALARM);
  api.alarms?.clear(SERVICE_PROBE_ALARM);
  api.alarms?.create(HEARTBEAT_ALARM, { periodInMinutes: 1 });

  attachNativePort(activePort);
  handleHostMessage(firstMessage);
  await sendHeartbeat();
  await observeCurrentActiveTab({ immediate: true, force: true });
  broadcastWatchMessage({ kind: "status" });
}

async function enterDeviceMode(): Promise<void> {
  if (extensionMode === "service") return;
  clearReconnectTimer();
  extensionMode = "device";
  detectedBrowser = deviceRuntime.browser.id;
  setConnection("connected", "Running on this browser");

  api.alarms?.clear(HEARTBEAT_ALARM);
  api.alarms?.clear(RECONNECT_ALARM);
  api.alarms?.create(DEVICE_TICK_ALARM, { periodInMinutes: 0.5 });
  api.alarms?.create(SERVICE_PROBE_ALARM, { periodInMinutes: 5 });

  await deviceRuntime.ensureOpen({ startRunLoop: true });
  await deviceRuntime.observeIdleState(idleState);
  debouncer.resetHistory();
  await observeCurrentActiveTab({ immediate: true, force: true });
  await recheckBlockedTabs();
}

function enterNoneMode(): void {
  clearReconnectTimer();
  extensionMode = "none";
  detectedBrowser = deviceRuntime.browser.id;
  setConnection("connecting", "Not set up yet");
  api.alarms?.clear(HEARTBEAT_ALARM);
  api.alarms?.clear(RECONNECT_ALARM);
  api.alarms?.clear(DEVICE_TICK_ALARM);
  api.alarms?.create(SERVICE_PROBE_ALARM, { periodInMinutes: 5 });
}

let serviceProbeInFlight: Promise<boolean> | null = null;

async function probeForLaterDesktopService(): Promise<boolean> {
  if (extensionMode === "service") return true;
  if (serviceProbeInFlight) return serviceProbeInFlight;
  serviceProbeInFlight = (async () => {
    const probe = await probeNativeHost(LATER_PROBE_TIMEOUT_MS);
    if (!probe) return false;
    await enterServiceMode(probe.port, probe.firstMessage);
    return true;
  })();
  try {
    return await serviceProbeInFlight;
  } finally {
    serviceProbeInFlight = null;
  }
}

function attachNativePort(nextPort: chrome.runtime.Port): void {
  port = nextPort;
  nextPort.onMessage.addListener((raw: unknown) => {
    const msg = parseHostResponse(raw);
    if (!msg) return;
    handleHostMessage(msg);
  });

  nextPort.onDisconnect.addListener(() => {
    const errMsg = api.runtime.lastError?.message ?? "Native messaging host disconnected";
    port = null;
    rejectAllPending(new Error(errMsg));
    if (extensionMode === "service") {
      setConnection("host_disconnected", errMsg);
      scheduleReconnect();
    }
  });
}

function connectNativeHost(): void {
  if (port || extensionMode !== "service") return;
  try {
    const nextPort = api.runtime.connectNative(NATIVE_HOST_NAME);
    setConnection("connecting", "Connecting to Killjoy service…");
    attachNativePort(nextPort);
  } catch (err) {
    port = null;
    const message = err instanceof Error ? err.message : String(err);
    setConnection("host_disconnected", message);
    scheduleReconnect();
  }
}

function clearReconnectTimer(): void {
  if (reconnectTimer !== null) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
}

function scheduleReconnect(): void {
  if (extensionMode !== "service") return;
  const delayMs = reconnectBackoffMs;
  reconnectBackoffMs = Math.min(reconnectBackoffMs * 2, 15_000);
  clearReconnectTimer();
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    if (!port && extensionMode === "service") {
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
  if (extensionMode === "none" || extensionMode === "device") {
    void api.action.setBadgeText({ text: "" });
    return;
  }
  if (connectionState === "connected") {
    void api.action.setBadgeText({ text: "" });
  } else if (connectionState === "service_unavailable" || connectionState === "host_disconnected") {
    void api.action.setBadgeText({ text: "!" });
    void api.action.setBadgeBackgroundColor({ color: "#c81e64" });
  } else {
    void api.action.setBadgeText({ text: "…" });
    void api.action.setBadgeBackgroundColor({ color: "#6f6650" });
  }
}

function sendHostRequest(req: HostRequest, timeoutMs = 5_000): Promise<HostResponse> {
  if (extensionMode !== "service") {
    return Promise.reject(new Error("Native host is not active in this mode"));
  }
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
      setConnection("connected", "Connected to Killjoy service");
      void sendHeartbeat();
      break;
    case "service_unavailable":
      setConnection("service_unavailable", msg.message || "Killjoy service is not running");
      break;
    case "heartbeat_ack":
      detectedBrowser = msg.browser;
      reconnectBackoffMs = 1_000;
      setConnection("connected", "Connected to Killjoy service");
      break;
    case "decision":
      detectedBrowser = msg.browser;
      reconnectBackoffMs = 1_000;
      setConnection("connected", "Connected to Killjoy service");
      break;
    case "popup_info":
      detectedBrowser = msg.browser;
      if (typeof msg.account_url === "string" && msg.account_url.length > 0) {
        serviceDashboardUrl = msg.account_url;
      }
      break;
    case "recheck":
      debouncer.resetHistory();
      void observeCurrentActiveTab({ immediate: true, force: true });
      void recheckBlockedTabs();
      broadcastWatchMessage({ kind: msg.reason === "decision" ? "decision" : "rules" });
      break;
    default:
      break;
  }
}

async function sendHeartbeat(): Promise<void> {
  if (extensionMode !== "service") return;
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
      setConnection("connected", "Connected to Killjoy service");
    }
  } catch {
    // Disconnected state already handled by onDisconnect / scheduleReconnect.
  }
}

async function observeCurrentActiveTab(
  options: { immediate?: boolean; force?: boolean } = {}
): Promise<void> {
  if (extensionMode !== "service" && extensionMode !== "device") return;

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
  if (extensionMode !== "service" && extensionMode !== "device") return;

  const tabId = tab.id ?? null;
  const rawUrl = tab.url ?? null;
  activeTabId = tabId;
  activeTabUrl = rawUrl;

  if (!rawUrl || rawUrl.startsWith(extensionOrigin)) {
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
  if (extensionMode === "device") {
    await sendDeviceObservation(snapshot, tabId, tabUrl);
    return;
  }
  if (extensionMode !== "service") return;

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
      setConnection("connected", "Connected to Killjoy service");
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

async function sendDeviceObservation(
  snapshot: ActivitySnapshot,
  tabId: number | null,
  tabUrl: string | null
): Promise<void> {
  if (!attending() || (tabUrl !== null && tabUrl.startsWith(extensionOrigin))) {
    try {
      await deviceRuntime.observeUnfocused();
    } catch {
      // Ignore transient errors during shutdown/reload.
    }
    return;
  }

  const classified = classifyUrl(tabUrl);
  try {
    const decision = await deviceRuntime.observeTab({
      domain: snapshot.domain,
      section: snapshot.section,
      title: snapshot.title,
      at: Date.now(),
      incognito: snapshot.incognito,
      audible: snapshot.audible,
      video: snapshot.video,
    });
    decisionCache.record(snapshot.domain, snapshot.section, decision);
    await persistCache();
    if (tabId !== null && tabUrl) {
      const service = decision.activity.service ?? classified.service;
      await enforceDecisionOnTab(tabId, tabUrl, service, decision);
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
  decision: BrowserDecision,
  expectedBlockedUrl?: string
): Promise<void> {
  // Confirm the tab is still on the same URL (avoid clobbering a newer navigation).
  const currentTab = await getTab(tabId);
  if (!currentTab || !currentTab.url) return;
  // Never block or close Killjoy's own extension pages (such as app.html), even
  // under a fail-closed missing-rules block, so the user can always reach the
  // dashboard to inspect or release missing rules.
  if (
    originalUrl.startsWith(extensionOrigin) ||
    (currentTab.url.startsWith(extensionOrigin) && !currentTab.url.startsWith(blockedPageBase))
  ) {
    return;
  }
  if (expectedBlockedUrl) {
    if (currentTab.url !== expectedBlockedUrl || currentTab.pendingUrl) return;
  } else if (currentTab.url !== originalUrl && !currentTab.url.startsWith(blockedPageBase)) {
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
  if (extensionMode !== "service" && extensionMode !== "device") return;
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
  if (!blockedUrl.startsWith(`${blockedPageBase}?`)) return false;
  await modeReady;
  let originalUrl: string | null = null;
  try {
    originalUrl = new URL(blockedUrl).searchParams.get("url");
  } catch {
    return false;
  }
  if (!originalUrl) return false;
  const classified = classifyUrl(originalUrl);

  let decision: BrowserDecision | null = null;
  if (extensionMode === "device") {
    try {
      decision = await deviceRuntime.decideTab({
        domain: classified.domain,
        section: classified.section,
        title: null,
        at: Date.now(),
        incognito,
        audible: false,
        video: false,
      });
    } catch {
      return false;
    }
  } else if (extensionMode === "service") {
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
      decision = resp.decision;
    } catch {
      return false;
    }
  } else {
    return false;
  }

  decisionCache.record(classified.domain, classified.section, decision);
  await persistCache();
  const enforcement = resolveEnforcement(decision);
  if (!enforcement.block) {
    // The daemon push and the block page can recheck the same tab together.
    if (restoringTabs.has(tabId)) return false;
    restoringTabs.add(tabId);
    try {
      const tab = await getTab(tabId);
      if (tab?.url !== blockedUrl || tab.pendingUrl) return false;
      await api.tabs.update(tabId, { url: originalUrl });
      return true;
    } catch {
      // The tab can close between the lookup and the update.
      return false;
    } finally {
      restoringTabs.delete(tabId);
    }
  }
  // Update block page details if end time or reason changed.
  await enforceDecisionOnTab(
    tabId,
    originalUrl,
    decision.activity.service ?? classified.service,
    decision,
    blockedUrl
  );
  return false;
}

async function getModeResponse(): Promise<KilljoyModeResponse> {
  await modeReady;
  const mode: ExtensionMode = extensionMode === "probing" ? "none" : extensionMode;
  if (mode === "service") {
    if (!serviceDashboardUrl && port) {
      const now = Date.now();
      const startOfDay = new Date();
      startOfDay.setHours(0, 0, 0, 0);
      try {
        const resp = await sendHostRequest(
          buildPopupInfoRequest(nextRequestId++, {
            domain: null,
            section: null,
            dayStart: startOfDay.getTime(),
            now,
          }),
          1_500
        );
        if (resp.type === "popup_info" && typeof resp.account_url === "string") {
          serviceDashboardUrl = resp.account_url;
        }
      } catch {
        // Return mode even if killjoyd is temporarily stopped.
      }
    }
    const result: KilljoyModeResponse = { mode: "service" };
    if (serviceDashboardUrl) {
      result.service_dashboard = serviceDashboardUrl;
    }
    if (persistedMode.replaced_device) {
      result.replaced_device = persistedMode.replaced_device;
    }
    return result;
  }
  return { mode };
}

async function handleKilljoyApi(
  method: string,
  path: string,
  body: unknown
): Promise<{ result: ApiResult; shouldRecheck: boolean }> {
  await modeReady;
  if (extensionMode === "service") {
    return {
      result: {
        status: 503,
        body: {
          error: "unavailable",
          message: "Killjoy desktop service owns this device.",
          ...(serviceDashboardUrl ? { service_dashboard: serviceDashboardUrl } : {}),
        },
      },
      shouldRecheck: false,
    };
  }

  const normalizedMethod = method.trim().toUpperCase();
  const normalizedPath = path.startsWith("/") ? path : `/${path}`;
  pendingApiCalls += 1;
  try {
    const result = await deviceRuntime.callApi(normalizedMethod, normalizedPath, body);
    const shouldRecheck =
      extensionMode === "device" &&
      (deferredRecheck || (normalizedMethod !== "GET" && normalizedMethod !== "HEAD"));
    return { result, shouldRecheck };
  } finally {
    pendingApiCalls -= 1;
    if (pendingApiCalls === 0) {
      deferredRecheck = false;
    }
  }
}

async function buildPopupState(): Promise<PopupStateResponse> {
  await modeReady;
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

  if (extensionMode === "service") {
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
        setConnection("connected", "Connected to Killjoy service");
        todaySeconds = resp.today_seconds;
        serviceVersion = resp.service_version;
        deviceName = resp.device_name;
        signedIn = typeof resp.signed_in === "boolean" ? resp.signed_in : null;
        accountUrl = typeof resp.account_url === "string" ? resp.account_url : null;
        if (accountUrl) serviceDashboardUrl = accountUrl;
        rules = resp.rules;
      } else if (resp.type === "service_unavailable") {
        setConnection("service_unavailable", resp.message);
      }
    } catch {
      // Popup shows disconnected/unavailable state cleanly.
    }
  } else if (extensionMode === "device") {
    try {
      const statusRes = await deviceRuntime.callApi("GET", "/status");
      if (statusRes.status === 200 && statusRes.body && typeof statusRes.body === "object") {
        const s = statusRes.body as {
          device_name?: string;
          version?: string;
          account?: unknown;
        };
        deviceName = s.device_name ?? deviceRuntime.browser.name;
        serviceVersion = s.version ?? EXTENSION_VERSION;
        signedIn = Boolean(s.account);
      }
      if (classified.domain) {
        const summaryRes = await deviceRuntime.callApi(
          "GET",
          `/usage/summary?from=${startOfDay.getTime()}&to=${now}&group_by=domain`
        );
        if (
          summaryRes.status === 200 &&
          summaryRes.body &&
          typeof summaryRes.body === "object"
        ) {
          const groups = (
            summaryRes.body as { groups?: { key?: string | null; seconds?: number }[] }
          ).groups;
          if (Array.isArray(groups)) {
            const match = groups.find((g) => g.key === classified.domain);
            todaySeconds = match && typeof match.seconds === "number" ? match.seconds : 0;
          }
        }
      }
    } catch {
      // Keep graceful defaults.
    }
  }

  return {
    connection: extensionMode === "none" ? "host_disconnected" : connectionState,
    connectionMessage:
      extensionMode === "none" ? "Not connected to an account yet" : connectionMessage,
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
  const candidateUrl = changeInfo.url ?? tab.url;
  if (candidateUrl) {
    void maybeCompleteAccountReturnTab(tabId, candidateUrl);
  }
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
  if (extensionMode === "device") {
    void deviceRuntime.observeIdleState(newState);
  }
  if (newState === "locked") {
    activeTabUrl = null;
    debouncer.update(NOTHING, { immediate: true });
  } else {
    void observeCurrentActiveTab({ immediate: true });
  }
});

api.alarms?.onAlarm.addListener((alarm) => {
  if (alarm.name === HEARTBEAT_ALARM && extensionMode === "service") {
    void sendHeartbeat();
    void recheckBlockedTabs();
  } else if (alarm.name === RECONNECT_ALARM && extensionMode === "service" && !port) {
    connectNativeHost();
  } else if (alarm.name === DEVICE_TICK_ALARM && extensionMode === "device") {
    void deviceRuntime
      .tick()
      .then(() => {
        void recheckBlockedTabs();
        void observeCurrentActiveTab({ immediate: true, force: true });
      })
      .catch(() => {
        // Ignore transient tick errors.
      });
  } else if (
    alarm.name === SERVICE_PROBE_ALARM &&
    (extensionMode === "device" || extensionMode === "none")
  ) {
    void probeForLaterDesktopService();
  }
});

api.permissions?.onAdded?.addListener((perms) => {
  if (
    perms.permissions?.includes("nativeMessaging") &&
    (extensionMode === "device" || extensionMode === "none")
  ) {
    void probeForLaterDesktopService();
  }
});

// Watch port for extension pages (`chrome.runtime.connect({ name: "killjoy/watch" })`).
api.runtime.onConnect.addListener((watchPort) => {
  if (watchPort.name !== "killjoy/watch") return;
  if (!isExtensionContext(watchPort.sender, api.runtime.id, extensionOrigin)) {
    watchPort.disconnect();
    return;
  }
  watchPorts.add(watchPort);
  watchPort.onDisconnect.addListener(() => {
    watchPorts.delete(watchPort);
  });
});

// Messages from extension pages (popup, dashboard, blocked page) and content scripts.
api.runtime.onMessage.addListener((message: unknown, sender, sendResponse) => {
  if (!message || typeof message !== "object") return false;
  const msg = message as Record<string, unknown>;

  switch (msg.type) {
    case "killjoy/mode": {
      if (!isExtensionContext(sender, api.runtime.id, extensionOrigin)) {
        sendResponse({ error: "forbidden" });
        return false;
      }
      void getModeResponse().then(sendResponse);
      return true;
    }

    case "killjoy/standalone": {
      if (!isExtensionContext(sender, api.runtime.id, extensionOrigin)) {
        sendResponse({ ok: false, error: "forbidden" });
        return false;
      }
      void (async () => {
        await modeReady;
        if (extensionMode === "service") {
          sendResponse({
            ok: false,
            mode: "service",
            error: "Desktop Killjoy service is active on this machine.",
          });
          return;
        }
        persistedMode.standalone = true;
        await savePersistedMode();
        await enterDeviceMode();
        sendResponse({ ok: true, mode: "device" });
      })();
      return true;
    }

    case "killjoy/probe_service": {
      if (!isExtensionContext(sender, api.runtime.id, extensionOrigin)) {
        sendResponse({ error: "forbidden" });
        return false;
      }
      void (async () => {
        await modeReady;
        if (extensionMode !== "service") {
          await probeForLaterDesktopService();
        }
        sendResponse(await getModeResponse());
      })();
      return true;
    }

    case "killjoy/api": {
      if (!isExtensionContext(sender, api.runtime.id, extensionOrigin)) {
        sendResponse({ status: 403, body: { error: "forbidden" } });
        return false;
      }
      const method = typeof msg.method === "string" ? msg.method : "";
      const path = typeof msg.path === "string" ? msg.path : "";
      if (!method || !path) {
        sendResponse({
          status: 400,
          body: { error: "bad_request", message: "method and path are required" },
        });
        return false;
      }
      void handleKilljoyApi(method, path, msg.body)
        .then(({ result, shouldRecheck }) => {
          sendResponse(result);
          if (pendingApiCalls === 0) {
            flushDeferredWatchMessages();
          }
          if (shouldRecheck) {
            scheduleDeviceRecheck();
          }
        })
        .catch((err) => {
          sendResponse({
            status: 500,
            body: {
              error: "internal",
              message: err instanceof Error ? err.message : String(err),
            },
          });
          if (pendingApiCalls === 0) {
            flushDeferredWatchMessages();
          }
        });
      return true;
    }

    case "get_popup_state":
      if (!isExtensionContext(sender, api.runtime.id, extensionOrigin)) {
        sendResponse(null);
        return false;
      }
      void buildPopupState().then(sendResponse);
      return true;

    case "open_account":
      if (!isExtensionContext(sender, api.runtime.id, extensionOrigin)) {
        sendResponse({ ok: false });
        return false;
      }
      if (extensionMode !== "service") {
        sendResponse({ ok: false });
        return false;
      }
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
      if (extensionMode === "device") {
        void deviceRuntime
          .callApi("POST", "/events", {
            type: "app.browser/intent",
            time: Date.now(),
            data: {
              browser: deviceRuntime.browser.id,
              domain,
              section,
              intent,
            },
          })
          .then((res) => {
            sendResponse({ ok: res.status >= 200 && res.status < 300 });
          })
          .catch(() => {
            sendResponse({ ok: false });
          });
        return true;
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
