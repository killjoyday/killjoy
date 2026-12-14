// Mode types, sender validation, and browser detection shared by the background
// script and unit tests (no WebAssembly or WebExtension side effects).

export type ExtensionMode = "service" | "device" | "none";

export interface ReplacedDeviceNotice {
  device: string;
  device_name: string;
  message: string;
}

export interface KilljoyModeResponse {
  mode: ExtensionMode;
  service_dashboard?: string;
  replaced_device?: ReplacedDeviceNotice;
}

export interface PersistedModeState {
  standalone: boolean;
  desktop?: boolean;
  replaced_device?: ReplacedDeviceNotice;
}

export interface DetectedBrowser {
  /** Canonical browser app id matching `crates/killjoy-catalog` (`chromium`, `google-chrome`, `firefox`, ...). */
  id: string;
  /** Human-readable default device name (`Chrome`, `Chromium`, `Firefox`, `Edge`, `Brave`). */
  name: string;
}

export interface SenderLike {
  id?: string;
  url?: string;
  tab?: { url?: string };
}

/**
 * Accepts only messages and ports originating from this extension's own pages
 * or background worker (`chrome-extension://<id>/...`, `moz-extension://<uuid>/...`).
 *
 * Rejects web pages (`sender.id !== extensionId`) and content scripts running
 * inside web pages (`sender.url` is `http(s)://...` even though `sender.id`
 * matches the extension).
 */
export function isExtensionContext(
  sender: SenderLike | undefined,
  extensionId: string,
  extensionOrigin: string
): boolean {
  if (!sender || !extensionId || sender.id !== extensionId) return false;
  if (typeof sender.url === "string" && sender.url.length > 0) {
    return sender.url.startsWith(extensionOrigin);
  }
  // A content script in a web tab always has `sender.tab` set; only allow an
  // omitted `sender.url` for non-tab internal extension contexts.
  return sender.tab === undefined;
}

export function parsePersistedModeState(raw: unknown): PersistedModeState {
  if (!raw || typeof raw !== "object") {
    return { standalone: false };
  }
  const obj = raw as Record<string, unknown>;
  const standalone = obj.standalone === true;
  let replaced: ReplacedDeviceNotice | undefined;
  if (obj.replaced_device && typeof obj.replaced_device === "object") {
    const r = obj.replaced_device as Record<string, unknown>;
    if (
      typeof r.device === "string" &&
      typeof r.device_name === "string" &&
      typeof r.message === "string"
    ) {
      replaced = {
        device: r.device,
        device_name: r.device_name,
        message: r.message,
      };
    }
  }
  return {
    standalone,
    ...(obj.desktop === true ? { desktop: true } : {}),
    ...(replaced ? { replaced_device: replaced } : {}),
  };
}

export function buildReplacedDeviceNotice(
  device: string,
  deviceName: string
): ReplacedDeviceNotice {
  return {
    device,
    device_name: deviceName,
    message: `Killjoy's desktop service now tracks ${deviceName}. This browser stopped reporting as its own device so usage is not counted twice. Remove "${deviceName}" from your account's Devices screen.`,
  };
}

export function detectBrowserFromEnv(
  target: string,
  userAgent: string,
  hasBrave = false
): DetectedBrowser {
  if (target === "firefox" || /Firefox\//i.test(userAgent)) {
    return { id: "firefox", name: "Firefox" };
  }
  if (/Edg\//i.test(userAgent)) {
    return { id: "microsoft-edge", name: "Microsoft Edge" };
  }
  if (hasBrave) {
    return { id: "brave-browser", name: "Brave" };
  }
  if (/HeadlessChrome|Chromium/i.test(userAgent)) {
    return { id: "chromium", name: "Chromium" };
  }
  if (/Chrome\//i.test(userAgent)) {
    return { id: "google-chrome", name: "Chrome" };
  }
  return { id: "chromium", name: "Browser" };
}
