// Manages the in-browser Killjoy device node (WebAssembly `killjoy-extension`),
// its sealed IndexedDB SQLite persistence, and live watch fan-out.

import { ext, storageGet } from "./browser-api";
import initWasm, { ExtensionNode, type WatchHandle } from "./core/generated/killjoy_extension";
import { detectBrowserFromEnv, type DetectedBrowser } from "./mode";
import type { BrowserDecision } from "./protocol";
import { SealedDeviceDb, acquireDbLock } from "./sealed-db";

declare const __KILLJOY_TARGET__: string;

export const ACCOUNTS_URL_OVERRIDE_KEY = "killjoy_accounts_url_override";

export type { DetectedBrowser };

export interface ApiResult {
  status: number;
  body: unknown;
}

export interface WatchMessage {
  kind: "event" | "decision" | "rules" | string;
  [key: string]: unknown;
}

export interface TabObservationInput {
  domain: string | null;
  section: string | null;
  title: string | null;
  at: number;
  incognito: boolean;
  audible: boolean;
  video: boolean;
}

export interface DeviceRuntimeCallbacks {
  onWatchMessage: (msg: WatchMessage) => void;
  onRulesOrDecision: (reason: string) => void;
  onAccountJoined: () => void;
}

export function detectBrowser(): DetectedBrowser {
  const target = typeof __KILLJOY_TARGET__ === "string" ? __KILLJOY_TARGET__ : "chromium";
  const ua = typeof navigator !== "undefined" ? navigator.userAgent : "";
  const nav = globalThis.navigator as { brave?: unknown } | undefined;
  return detectBrowserFromEnv(target, ua, Boolean(nav?.brave));
}

export function detectTimeZone(): string {
  try {
    const tz = Intl.DateTimeFormat().resolvedOptions().timeZone;
    if (tz && tz.trim().length > 0) return tz;
  } catch {
    // Fall back to UTC.
  }
  return "Etc/UTC";
}

let wasmInitPromise: Promise<void> | null = null;

function ensureWasmLoaded(): Promise<void> {
  if (!wasmInitPromise) {
    const api = ext();
    const wasmUrl = api.runtime.getURL("killjoy_extension_bg.wasm");
    wasmInitPromise = initWasm({ module_or_path: wasmUrl }).then(() => undefined);
  }
  return wasmInitPromise;
}

const ROUTINE_PERSIST_INTERVAL_MS = 30_000;
const EVENT_PERSIST_DEBOUNCE_MS = 2_000;

export class DeviceRuntime {
  readonly browser: DetectedBrowser = detectBrowser();
  private readonly db = new SealedDeviceDb();
  private node: ExtensionNode | null = null;
  private initPromise: Promise<ExtensionNode> | null = null;
  private releaseLock: (() => void) | null = null;
  private watchHandle: WatchHandle | null = null;
  private dirtyTimer: ReturnType<typeof setInterval> | null = null;
  private debouncePersistTimer: ReturnType<typeof setTimeout> | null = null;
  private runLoopStarted = false;
  private knownHasAccount = false;

  constructor(private readonly callbacks: DeviceRuntimeCallbacks) {}

  /** Returns true if a sealed SQLite database already exists in IndexedDB. */
  async hasPersistedDatabase(): Promise<boolean> {
    return this.db.hasSnapshot();
  }

  isOpen(): boolean {
    return this.node !== null;
  }

  isRunning(): boolean {
    return this.runLoopStarted;
  }

  /**
   * Opens the WASM node (loading any saved SQLite image from IndexedDB) and
   * optionally starts its background sync/tick loop.
   */
  async ensureOpen(options: { startRunLoop?: boolean } = {}): Promise<ExtensionNode> {
    if (!this.initPromise) {
      this.initPromise = this.openInternal();
    }
    let node: ExtensionNode;
    try {
      node = await this.initPromise;
    } catch (err) {
      this.initPromise = null;
      throw err;
    }
    if (options.startRunLoop && !this.runLoopStarted) {
      this.startRunLoop(node);
    }
    return node;
  }

  private async openInternal(): Promise<ExtensionNode> {
    const release = await acquireDbLock();
    try {
      await ensureWasmLoaded();
      const snapshot = await this.db.loadSnapshot();
      const overrideAccountsUrl = await storageGet<string>(ACCOUNTS_URL_OVERRIDE_KEY);
      const zone = detectTimeZone();
      // Pass `saveSnapshot` into Rust so `PersistingTransport` flushes dirty
      // SQLite state to IndexedDB before any mutating relay/accounts push.
      const node = ExtensionNode.open(
        snapshot,
        this.browser.name,
        zone,
        typeof overrideAccountsUrl === "string" && overrideAccountsUrl.trim().length > 0
          ? overrideAccountsUrl.trim()
          : undefined,
        (bytes: Uint8Array) => this.db.saveSnapshot(bytes)
      );
      this.releaseLock = release;
      this.node = node;
      this.knownHasAccount = node.has_account();

      // Persist initial identity/database (or any open-interval recovery writes).
      await this.persistIfDirty();

      this.watchHandle = node.subscribe_watch((rawJson: string) => {
        try {
          const msg = JSON.parse(rawJson) as WatchMessage;
          this.callbacks.onWatchMessage(msg);
          if (msg.kind === "rules" || msg.kind === "decision") {
            this.callbacks.onRulesOrDecision(msg.kind);
          }
          if (msg.kind === "event" || msg.kind === "rules") {
            this.scheduleEventPersist();
          }
        } catch {
          // Ignore malformed watch payloads.
        }
        this.checkAccountTransition();
      });

      this.ensureDirtyTimer();

      return node;
    } catch (err) {
      release();
      throw err;
    }
  }

  private scheduleEventPersist(): void {
    if (this.debouncePersistTimer !== null) return;
    this.debouncePersistTimer = setTimeout(() => {
      this.debouncePersistTimer = null;
      void this.persistIfDirty();
    }, EVENT_PERSIST_DEBOUNCE_MS);
  }

  private ensureDirtyTimer(): void {
    if (this.dirtyTimer === null) {
      // Routine usage ticks and incoming read-only sync cursor updates persist
      // on a 30-second cadence; mutating API calls and outgoing relay pushes
      // persist immediately via `callApi` and `PersistingTransport`.
      this.dirtyTimer = setInterval(() => {
        this.checkAccountTransition();
        void this.persistIfDirty();
      }, ROUTINE_PERSIST_INTERVAL_MS);
    }
  }

  private startRunLoop(node: ExtensionNode): void {
    if (this.runLoopStarted) return;
    this.runLoopStarted = true;
    node.start();
    this.ensureDirtyTimer();
  }

  private checkAccountTransition(): void {
    if (!this.node) return;
    try {
      const hasAccount = this.node.has_account();
      if (hasAccount && !this.knownHasAccount) {
        this.knownHasAccount = true;
        if (!this.runLoopStarted) {
          this.startRunLoop(this.node);
        }
        void this.persistIfDirty();
        this.callbacks.onAccountJoined();
      }
    } catch {
      // Ignore transient lock errors.
    }
  }

  /** Returns whether the open node currently belongs to a synced account. */
  async hasAccount(): Promise<boolean> {
    const node = await this.ensureOpen();
    return node.has_account();
  }

  /** Persists a new encrypted snapshot if SQLite recorded any writes since the last save. */
  async persistIfDirty(): Promise<void> {
    if (!this.node) return;
    await this.node.persist_if_dirty();
  }

  /** Dispatches a local API request through `killjoy_api::server::router`. */
  async callApi(method: string, path: string, body?: unknown): Promise<ApiResult> {
    const node = await this.ensureOpen();
    const bodyJson = body !== undefined ? JSON.stringify(body) : undefined;
    const raw = await node.api(method, path, bodyJson);
    const parsed = JSON.parse(raw) as ApiResult;
    this.checkAccountTransition();
    const upper = method.trim().toUpperCase();
    if (upper !== "GET" && upper !== "HEAD") {
      await this.persistIfDirty();
    }
    return parsed;
  }

  /** Records an active-tab observation and returns the `BrowserDecision` to enforce. */
  async observeTab(obs: TabObservationInput): Promise<BrowserDecision> {
    const node = await this.ensureOpen({ startRunLoop: true });
    const payload = JSON.stringify({
      browser: this.browser.id,
      domain: obs.domain,
      section: obs.section,
      title: obs.title,
      at: obs.at,
      incognito: obs.incognito,
      audible: obs.audible,
      video: obs.video,
    });
    const raw = await node.observe_tab(payload);
    return JSON.parse(raw) as BrowserDecision;
  }

  /** Evaluates a tab (such as a blocked page) without updating foreground tracking. */
  async decideTab(obs: TabObservationInput): Promise<BrowserDecision> {
    const node = await this.ensureOpen({ startRunLoop: true });
    const payload = JSON.stringify({
      browser: this.browser.id,
      domain: obs.domain,
      section: obs.section,
      title: obs.title,
      at: obs.at,
      incognito: obs.incognito,
      audible: obs.audible,
      video: obs.video,
    });
    const raw = await node.decide_tab(payload);
    return JSON.parse(raw) as BrowserDecision;
  }

  async observeUnfocused(): Promise<void> {
    if (!this.node) return;
    await this.node.observe_unfocused();
  }

  async observeIdleState(state: chrome.idle.IdleState): Promise<void> {
    if (!this.node) return;
    await this.node.observe_idle_state(state);
    if (state === "locked") {
      await this.persistIfDirty();
    }
  }

  async tick(): Promise<void> {
    if (!this.node) return;
    await this.node.tick();
    await this.persistIfDirty();
  }

  /**
   * Stops the browser device node cleanly (used when a desktop `killjoyd` service
   * is detected on this machine, so this browser stops observing/counting).
   * Returns summary info about the stopped device if it had an account.
   */
  async stopAndInspect(): Promise<{
    device: string;
    device_name: string;
    has_account: boolean;
    revoked: boolean;
  } | null> {
    if (!this.node) {
      const hasDb = await this.hasPersistedDatabase();
      if (!hasDb) return null;
      await this.ensureOpen({ startRunLoop: false });
    }
    const node = this.node;
    if (!node) return null;

    let info: {
      device: string;
      device_name: string;
      has_account: boolean;
      revoked: boolean;
    } | null = null;
    try {
      const statusResp = JSON.parse(await node.api("GET", "/status", undefined)) as ApiResult;
      if (statusResp.status === 200 && statusResp.body && typeof statusResp.body === "object") {
        const s = statusResp.body as {
          device?: string;
          device_name?: string;
          account?: { revoked?: boolean } | null;
        };
        info = {
          device: s.device ?? "",
          device_name: s.device_name ?? this.browser.name,
          has_account: Boolean(s.account),
          revoked: Boolean(s.account?.revoked),
        };
      }
    } catch {
      // Best-effort inspection.
    }

    if (this.dirtyTimer !== null) {
      clearInterval(this.dirtyTimer);
      this.dirtyTimer = null;
    }
    if (this.debouncePersistTimer !== null) {
      clearTimeout(this.debouncePersistTimer);
      this.debouncePersistTimer = null;
    }
    if (this.watchHandle) {
      this.watchHandle.close();
      this.watchHandle = null;
    }
    node.stop();
    this.runLoopStarted = false;
    await this.persistIfDirty();
    node.free();
    this.node = null;
    this.initPromise = null;
    if (this.releaseLock) {
      this.releaseLock();
      this.releaseLock = null;
    }
    await this.db.close();
    return info;
  }
}
