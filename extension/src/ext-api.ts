// Backend adapter for Mast extension pages (`app.html`, `popup.html`, `blocked.html`).
//
// Speaks the contract with the extension background (`lane/extension-node`):
//   - `chrome.runtime.sendMessage({ type: "mast/mode" })`
//       -> `{ mode: "service" | "device" | "none", service_dashboard?: string }`
//   - `chrome.runtime.sendMessage({ type: "mast/api", method, path, body? })`
//       -> `{ status: number, body: unknown }` (local API routes & error bodies)
//   - `chrome.runtime.connect({ name: "mast/watch" })`
//       -> posts local API `WatchMessage` objects

import { Api, ApiError } from "../../web/src/api/client";
import type { ErrorBody, WatchMessage } from "../../web/src/api/types";
import type { WatchHandlers } from "../../web/src/api/watch";
import { ext, storageGet, storageSet } from "./browser-api";

export type ExtensionMode = "service" | "device" | "none";

export interface MastModeResponse {
  mode: ExtensionMode;
  service_dashboard?: string;
}

export interface MastApiResponse {
  status: number;
  body: unknown;
}

const STANDALONE_PREF_KEY = "mast_ext_standalone_v1";

/** Sends a runtime message cleanly across Chrome callback and Firefox Promise APIs. */
export function sendRuntimeMessage<T = unknown>(message: unknown): Promise<T | undefined> {
  const api = ext();
  return new Promise((resolve) => {
    try {
      let settled = false;
      const done = (val: T | undefined) => {
        if (settled) return;
        settled = true;
        resolve(val);
      };
      const maybe = api.runtime.sendMessage(message, (resp: unknown) => {
        if (api.runtime.lastError) {
          done(undefined);
        } else {
          done(resp as T | undefined);
        }
      }) as unknown as Promise<T> | undefined;
      if (maybe && typeof maybe.then === "function") {
        maybe.then(
          (val) => done(val),
          () => done(undefined),
        );
      }
    } catch {
      resolve(undefined);
    }
  });
}

/**
 * Asks the background what mode the extension is running in.
 * Returns `null` when the background does not implement the new contract yet
 * (e.g. legacy native-host-only `background.ts`).
 */
export async function getExtensionMode(): Promise<MastModeResponse | null> {
  const raw = await sendRuntimeMessage<unknown>({ type: "mast/mode" });
  if (!raw || typeof raw !== "object") return null;
  const obj = raw as Record<string, unknown>;
  if (obj.mode !== "service" && obj.mode !== "device" && obj.mode !== "none") {
    return null;
  }
  return {
    mode: obj.mode,
    ...(typeof obj.service_dashboard === "string" && obj.service_dashboard.length > 0
      ? { service_dashboard: obj.service_dashboard }
      : {}),
  };
}

/**
 * Signals that the user chose "Use on this browser only" during first run.
 * Notifies the background (`mast/use_standalone`) and records the local choice.
 */
export async function enterStandaloneMode(): Promise<MastModeResponse | null> {
  await storageSet({ [STANDALONE_PREF_KEY]: true });
  const resp = await sendRuntimeMessage<unknown>({ type: "mast/use_standalone" });
  if (resp && typeof resp === "object" && "mode" in resp) {
    return resp as MastModeResponse;
  }
  return getExtensionMode();
}

export async function isStandaloneChosen(): Promise<boolean> {
  return Boolean(await storageGet<boolean>(STANDALONE_PREF_KEY));
}

export async function clearStandaloneChoice(): Promise<void> {
  await storageSet({ [STANDALONE_PREF_KEY]: false });
}

/**
 * Third backend for Mast's shared screens (`web/src/screens/`), answering
 * every local API call over `chrome.runtime.sendMessage({ type: "mast/api" })`.
 */
export class ExtensionApi extends Api {
  constructor() {
    super("extension-internal");
  }

  override hasToken(): boolean {
    return true;
  }

  override async request<T>(method: "GET" | "POST", path: string, body?: unknown): Promise<T> {
    const normalized = path.startsWith("/") ? path : `/${path}`;
    const fullPath = normalized.startsWith("/v1/") || normalized === "/v1" ? normalized : `/v1${normalized}`;
    const payload =
      body !== undefined
        ? { type: "mast/api", method, path: fullPath, body }
        : { type: "mast/api", method, path: fullPath };

    const resp = await sendRuntimeMessage<MastApiResponse>(payload);
    if (!resp || typeof resp !== "object" || typeof resp.status !== "number") {
      this.report("offline");
      throw new ApiError("offline", "Mast isn’t answering in this browser.");
    }

    const { status, body: respBody } = resp;

    if (status === 0 || status === 502 || status === 504) {
      this.report("offline");
      throw new ApiError("offline", "Mast isn’t answering.", status);
    }

    if (status === 401) {
      this.report("unauthorized");
      throw new ApiError("unauthorized", "Access was refused.", 401);
    }

    if (status < 200 || status >= 300) {
      this.report("ok");
      const errObj =
        respBody && typeof respBody === "object" && "error" in respBody
          ? (respBody as ErrorBody).error
          : null;
      throw new ApiError(
        errObj?.code ?? (status === 503 ? "unavailable" : "internal"),
        errObj?.message ?? `Request failed (status ${status})`,
        status,
      );
    }

    this.report("ok");
    return (respBody ?? {}) as T;
  }
}

const PAUSES = [500, 1000, 2000, 5000, 10000];

/**
 * Follows live local API watch events over `chrome.runtime.connect({ name: "mast/watch" })`.
 * Reconnects with backoff if the MV3 service worker suspends and drops the port.
 */
export function extensionWatch(api: Api, handlers: WatchHandlers): () => void {
  let stopped = false;
  let port: chrome.runtime.Port | null = null;
  let attempt = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;

  const schedule = () => {
    if (stopped) return;
    const pause = PAUSES[Math.min(attempt, PAUSES.length - 1)]!;
    attempt += 1;
    timer = setTimeout(connect, pause);
  };

  const connect = () => {
    if (stopped) return;
    const runtime = ext().runtime;
    try {
      port = runtime.connect({ name: "mast/watch" });
    } catch {
      handlers.onDown("offline");
      api.report("offline");
      schedule();
      return;
    }

    let opened = false;
    const markOpen = () => {
      if (opened || stopped) return;
      opened = true;
      attempt = 0;
      api.report("ok");
      handlers.onOpen();
    };

    port.onMessage.addListener((raw: unknown) => {
      if (stopped) return;
      markOpen();
      if (raw && typeof raw === "object" && "kind" in raw) {
        const msg = raw as WatchMessage;
        if (msg.kind === "rules" || msg.kind === "decision" || msg.kind === "event") {
          handlers.onMessage(msg);
        }
      }
    });

    port.onDisconnect.addListener(() => {
      void runtime.lastError;
      port = null;
      if (stopped) return;
      if (opened) {
        handlers.onDown("offline");
        api.report("offline");
      }
      schedule();
    });

    // Trigger initial fetch right after connecting so screens load immediately
    // even before the first watch message arrives.
    queueMicrotask(() => {
      if (!stopped && port) markOpen();
    });
  };

  connect();

  return () => {
    stopped = true;
    if (timer) clearTimeout(timer);
    try {
      port?.disconnect();
    } catch {
      // Already disconnected.
    }
    port = null;
  };
}

/** Suggests a clean default device name for this browser. */
export function defaultBrowserDeviceName(): string {
  const ua = typeof navigator !== "undefined" ? navigator.userAgent : "";
  if (/Edg\//.test(ua)) return "Edge";
  if (/Brave/i.test(ua)) return "Brave";
  if (/Firefox\//.test(ua)) return "Firefox";
  if (/Chrome\//.test(ua)) return "Chrome";
  return "Browser";
}

/** Opens a URL in a new browser tab (using `chrome.tabs.create` when available). */
export function openExtensionTab(url: string): void {
  const api = ext();
  if (api.tabs?.create) {
    try {
      api.tabs.create({ url });
      return;
    } catch {
      // Fall through to window.open.
    }
  }
  window.open(url, "_blank", "noopener,noreferrer");
}

/** Opens the extension's full app page, focusing an existing tab if one is open. */
export async function openMastApp(hash = "#/today", serviceDashboard?: string): Promise<void> {
  if (serviceDashboard) {
    openExtensionTab(serviceDashboard);
    return;
  }
  const api = ext();
  const baseUrl = api.runtime.getURL("app.html");
  const targetUrl = `${baseUrl}${hash.startsWith("#") ? hash : `#/${hash}`}`;
  if (api.tabs?.query && api.tabs?.update) {
    try {
      const existing = await new Promise<chrome.tabs.Tab[]>((resolve) => {
        const maybe = api.tabs.query({ url: `${baseUrl}*` }, (tabs) => resolve(tabs ?? [])) as
          | Promise<chrome.tabs.Tab[]>
          | undefined;
        if (maybe && typeof maybe.then === "function") {
          maybe.then((t) => resolve(t ?? []), () => resolve([]));
        }
      });
      const first = existing[0];
      if (first?.id !== undefined) {
        await new Promise<void>((resolve) => {
          api.tabs.update(first.id!, { active: true, url: targetUrl }, () => resolve());
        });
        if (first.windowId !== undefined && api.windows?.update) {
          api.windows.update(first.windowId, { focused: true });
        }
        return;
      }
    } catch {
      // Fall through to creating a new tab.
    }
  }
  openExtensionTab(targetUrl);
}
