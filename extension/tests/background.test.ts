import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BrowserDecision, HostRequest, HostResponse } from "../src/protocol";

vi.mock("../src/device-runtime", () => ({
  DeviceRuntime: class {
    isOpen = () => false;
    hasPersistedDatabase = async () => false;
  },
}));

const origin = "chrome-extension://killjoy/";
const shortsUrl = "https://www.youtube.com/shorts/example";
const watchUrl = "https://www.youtube.com/watch?v=audio";
const blockedUrl = `${origin}blocked.html?url=${encodeURIComponent(shortsUrl)}`;
const allowed: BrowserDecision = {
  allowed: true,
  activity: {
    app: null, domain: "youtube.com", service: "youtube", category: null, section: "shorts", local: null,
  },
  restrictions: [],
};

describe("blocked tab rechecks in service mode", () => {
  let tab: Partial<chrome.tabs.Tab>;
  let foreground: Partial<chrome.tabs.Tab> | undefined;
  const observed: (string | null)[] = [];
  const updated = vi.fn();
  const alarm = vi.fn();
  const removed = vi.fn();
  const store = vi.fn(async () => {});
  const update = vi.fn(async () => {});
  const messages = vi.fn<(listener: Parameters<typeof chrome.runtime.onMessage.addListener>[0]) => void>();
  const listeners = new Set<(message: HostResponse) => void>();
  const decisions: number[] = [];
  const readOnly = vi.fn();
  const emit = (message: HostResponse) => {
    for (const listen of [...listeners]) listen(message);
  };
  const reply = (id: number, decision = allowed) => emit({ type: "decision", id, browser: "chrome", decision });
  const recheck = () => new Promise<{ lifted: boolean }>((resolve) => {
    messages.mock.calls[0]![0](
      { type: "recheck_blocked_tab" },
      { tab: { id: 7, url: blockedUrl } as chrome.tabs.Tab, url: blockedUrl },
      resolve
    );
  });

  beforeEach(async () => {
    vi.resetModules();
    update.mockClear();
    messages.mockClear();
    listeners.clear();
    decisions.length = observed.length = 0;
    updated.mockClear();
    alarm.mockClear();
    removed.mockClear();
    readOnly.mockClear();
    store.mockClear();
    foreground = undefined;
    tab = { url: blockedUrl };
    const event = { addListener: vi.fn() };
    vi.stubGlobal("chrome", {
      runtime: {
        getURL: (path: string) => origin + path,
        onMessage: { addListener: messages },
        onConnect: event,
        connectNative: () => ({
          onMessage: {
            addListener: (listen: (message: HostResponse) => void) => listeners.add(listen),
            removeListener: (listen: (message: HostResponse) => void) => listeners.delete(listen),
          },
          onDisconnect: { ...event, removeListener: vi.fn() },
          postMessage: (request: HostRequest) => {
            if (request.type === "heartbeat") {
              queueMicrotask(() => emit({ type: "heartbeat_ack", id: request.id, browser: "chrome", now: Date.now(), can_decide: true }));
            } else if (request.type === "observation") {
              observed.push(request.domain);
              queueMicrotask(() => reply(request.id));
            } else if (request.type === "decide") {
              readOnly(request);
              if (request.section === "shorts") decisions.push(request.id);
              else queueMicrotask(() => reply(request.id));
            }
          },
        }),
      },
      storage: { local: { get: async () => ({}), set: store } },
      windows: {
        onFocusChanged: event,
        getLastFocused: async () => ({ id: 1, focused: true }),
      },
      alarms: { create: vi.fn(), clear: vi.fn(), onAlarm: { addListener: alarm } },
      tabs: {
        query: async ({ windowId }: chrome.tabs.QueryInfo) => windowId === 1
          ? (foreground ? [foreground] : []) : (tab.active ? [tab] : []),
        onActivated: event,
        onUpdated: { addListener: updated },
        onRemoved: { addListener: removed },
        get: async (id: number) => ({ ...(id === 7 ? tab : foreground) }),
        update,
      },
    });
    await import("../src/background");
    await vi.waitFor(() => expect(observed).toContain(null));
  });

  afterEach(() => {
    expect(observed).not.toContain("youtube.com");
    removed.mock.calls[0]![0](7);
    vi.unstubAllGlobals();
  });

  it.each([
    { url: watchUrl },
    { url: blockedUrl, pendingUrl: watchUrl },
    { url: blockedUrl.replace(encodeURIComponent(shortsUrl), encodeURIComponent(watchUrl)) },
  ])("leaves newer navigation alone when the old decision returns (%j)", async (navigatedTab) => {
    const pending = recheck();
    await vi.waitFor(() => expect(decisions).toHaveLength(1));
    tab = navigatedTab;
    reply(decisions[0]!);

    const result = await pending;
    expect(update).not.toHaveBeenCalled();
    expect(result).toEqual({ lifted: false });
  });

  it("does not replace a different block page with details from an old decision", async () => {
    const pending = recheck();
    await vi.waitFor(() => expect(decisions).toHaveLength(1));
    tab = { url: blockedUrl.replace(encodeURIComponent(shortsUrl), encodeURIComponent(watchUrl)) };
    reply(decisions[0]!, {
      ...allowed,
      allowed: false,
      restrictions: [{ rule: "shorts", action: [{ do: "block" }] }],
    });

    await expect(pending).resolves.toEqual({ lifted: false });
    expect(update).not.toHaveBeenCalled();
  });

  it("restores the original page once when concurrent rechecks lift the same block", async () => {
    const first = recheck();
    const second = recheck();
    await vi.waitFor(() => expect(decisions).toHaveLength(1));
    for (const id of decisions) reply(id);

    const results = await Promise.all([first, second]);
    expect(update).toHaveBeenCalledExactlyOnceWith(7, { url: shortsUrl });
    expect(results).toEqual([{ lifted: true }, { lifted: false }]);
  });

  const denied: BrowserDecision = {
    ...allowed, allowed: false, restrictions: [{ rule: "shorts", action: [{ do: "block" }] }],
  };

  it("rechecks a changed URL even if no event arrived and the activity is identical", async () => {
    tab = { id: 7, active: true, windowId: 2, url: shortsUrl };
    updated.mock.calls[0]![0](7, { url: tab.url }, tab);
    await vi.waitFor(() => expect(decisions).toHaveLength(1));
    tab.url = shortsUrl + "#second";
    reply(decisions[0]!);
    await vi.waitFor(() => expect(decisions).toHaveLength(2));
    reply(decisions[1]!, denied);
    await vi.waitFor(() => expect(update).toHaveBeenCalledOnce());
    expect(update).toHaveBeenCalledWith(7, { url: expect.stringContaining(encodeURIComponent(tab.url)) });
  });

  it("checks an unfocused window on heartbeat without counting it or persisting private sites", async () => {
    foreground = { id: 8, windowId: 1, active: true, url: "https://example.com/" };
    tab = { id: 7, windowId: 2, active: true, url: shortsUrl, incognito: true };
    alarm.mock.calls[0]![0]({ name: "killjoy-heartbeat" });
    await vi.waitFor(() => expect(decisions).toHaveLength(1));
    reply(decisions[0]!, denied);
    await vi.waitFor(() => expect(update).toHaveBeenCalledOnce());
    expect(observed).toContain("example.com");
    expect(JSON.stringify(store.mock.calls)).not.toContain("youtube.com");
  });

  it("never checks the desktop settings page as a site", async () => {
    tab = foreground = { id: 7, windowId: 1, active: true, url: "http://127.0.0.1:4567/#/account" };
    updated.mock.calls[0]![0](7, { url: tab.url }, tab);
    await new Promise(resolve => setTimeout(resolve, 0));
    expect(observed).toEqual([null]);
    expect(readOnly).not.toHaveBeenCalled();
  });

  it("leaves a saved address protected when the host lacks read-only checks", async () => {
    emit({ type: "heartbeat_ack", browser: "chrome", id: 1000, now: Date.now() });
    await expect(recheck()).resolves.toEqual({ lifted: false });
    expect(decisions).toHaveLength(0);
    expect(update).not.toHaveBeenCalled();
  });
});
