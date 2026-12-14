// Thin cross-browser WebExtension API access for Firefox and Chromium MV3.

export function ext(): typeof chrome {
  const g = globalThis as unknown as { browser?: typeof chrome; chrome?: typeof chrome };
  // These wrappers use callbacks. Firefox exposes them under chrome,
  // while its browser namespace rejects the extra callback argument.
  return g.chrome ?? g.browser!;
}

export async function isAllowedIncognitoAccess(): Promise<boolean> {
  const api = ext();
  if (!api.extension?.isAllowedIncognitoAccess) return false;
  return new Promise<boolean>((resolve) => {
    try {
      const maybePromise = api.extension.isAllowedIncognitoAccess((allowed) => {
        resolve(Boolean(allowed));
      }) as unknown as Promise<boolean> | undefined;
      if (maybePromise && typeof maybePromise.then === "function") {
        maybePromise.then((v) => resolve(Boolean(v)), () => resolve(false));
      }
    } catch {
      resolve(false);
    }
  });
}

export async function storageGet<T = unknown>(key: string): Promise<T | undefined> {
  const api = ext();
  return new Promise((resolve) => {
    try {
      const maybe = api.storage.local.get(key, (items) => {
        resolve(items?.[key] as T | undefined);
      }) as unknown as Promise<Record<string, unknown>> | undefined;
      if (maybe && typeof maybe.then === "function") {
        maybe.then((items) => resolve(items?.[key] as T | undefined), () => resolve(undefined));
      }
    } catch {
      resolve(undefined);
    }
  });
}

export async function storageSet(values: Record<string, unknown>): Promise<void> {
  const api = ext();
  return new Promise((resolve) => {
    try {
      const maybe = api.storage.local.set(values, () => resolve()) as unknown as
        | Promise<void>
        | undefined;
      if (maybe && typeof maybe.then === "function") {
        maybe.then(() => resolve(), () => resolve());
      }
    } catch {
      resolve();
    }
  });
}

export async function queryTabs(queryInfo: chrome.tabs.QueryInfo): Promise<chrome.tabs.Tab[]> {
  const api = ext();
  return new Promise((resolve) => {
    try {
      const maybe = api.tabs.query(queryInfo, (tabs) => resolve(tabs ?? [])) as unknown as
        | Promise<chrome.tabs.Tab[]>
        | undefined;
      if (maybe && typeof maybe.then === "function") {
        maybe.then((tabs) => resolve(tabs ?? []), () => resolve([]));
      }
    } catch {
      resolve([]);
    }
  });
}

export async function getTab(tabId: number): Promise<chrome.tabs.Tab | null> {
  const api = ext();
  return new Promise((resolve) => {
    try {
      const maybe = api.tabs.get(tabId, (tab) => {
        if (api.runtime.lastError) {
          resolve(null);
        } else {
          resolve(tab ?? null);
        }
      }) as unknown as Promise<chrome.tabs.Tab> | undefined;
      if (maybe && typeof maybe.then === "function") {
        maybe.then((tab) => resolve(tab ?? null), () => resolve(null));
      }
    } catch {
      resolve(null);
    }
  });
}

export async function getLastFocusedWindow(): Promise<chrome.windows.Window | null> {
  const api = ext();
  return new Promise((resolve) => {
    try {
      const maybe = api.windows.getLastFocused({ populate: false }, (win) => {
        if (api.runtime.lastError) {
          resolve(null);
        } else {
          resolve(win ?? null);
        }
      }) as unknown as Promise<chrome.windows.Window> | undefined;
      if (maybe && typeof maybe.then === "function") {
        maybe.then((win) => resolve(win ?? null), () => resolve(null));
      }
    } catch {
      resolve(null);
    }
  });
}

export async function queryIdleState(seconds: number): Promise<chrome.idle.IdleState> {
  const api = ext();
  if (!api.idle?.queryState) return "active";
  return new Promise((resolve) => {
    try {
      const maybe = api.idle.queryState(seconds, (state) => resolve(state)) as unknown as
        | Promise<chrome.idle.IdleState>
        | undefined;
      if (maybe && typeof maybe.then === "function") {
        maybe.then((s) => resolve(s), () => resolve("active"));
      }
    } catch {
      resolve("active");
    }
  });
}

export async function hasNativeMessagingPermission(): Promise<boolean> {
  const api = ext();
  if (!api.runtime?.connectNative) return false;
  if (!api.permissions?.contains) return true;
  return new Promise((resolve) => {
    try {
      const maybe = api.permissions.contains(
        { permissions: ["nativeMessaging"] },
        (granted) => {
          void api.runtime.lastError;
          resolve(Boolean(granted));
        }
      ) as unknown as Promise<boolean> | undefined;
      if (maybe && typeof maybe.then === "function") {
        maybe.then((granted) => resolve(Boolean(granted)), () => resolve(false));
      }
    } catch {
      resolve(false);
    }
  });
}
