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
  let tab: Pick<chrome.tabs.Tab, "url" | "pendingUrl">;
  const update = vi.fn(async () => {});
  const messages = vi.fn<(listener: Parameters<typeof chrome.runtime.onMessage.addListener>[0]) => void>();
  const listeners = new Set<(message: HostResponse) => void>();
  const observations: number[] = [];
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
    observations.length = 0;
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
              queueMicrotask(() => emit({ type: "heartbeat_ack", id: request.id, browser: "chrome", now: Date.now() }));
            } else if (request.type === "observation") {
              if (request.section === "shorts") {
                observations.push(request.id);
              } else {
                queueMicrotask(() => reply(request.id));
              }
            }
          },
        }),
      },
      storage: { local: { get: async () => ({}), set: async () => {} } },
      tabs: {
        onActivated: event,
        onUpdated: event,
        onRemoved: event,
        get: async () => ({ ...tab }),
        update,
      },
    });
    await import("../src/background");
  });

  afterEach(() => vi.unstubAllGlobals());

  it.each([
    { url: watchUrl },
    { url: blockedUrl, pendingUrl: watchUrl },
    { url: blockedUrl.replace(encodeURIComponent(shortsUrl), encodeURIComponent(watchUrl)) },
  ])("leaves newer navigation alone when the old decision returns (%j)", async (navigatedTab) => {
    const pending = recheck();
    await vi.waitFor(() => expect(observations).toHaveLength(1));
    tab = navigatedTab;
    reply(observations[0]!);

    const result = await pending;
    expect(update).not.toHaveBeenCalled();
    expect(result).toEqual({ lifted: false });
  });

  it("does not replace a different block page with details from an old decision", async () => {
    const pending = recheck();
    await vi.waitFor(() => expect(observations).toHaveLength(1));
    tab = { url: blockedUrl.replace(encodeURIComponent(shortsUrl), encodeURIComponent(watchUrl)) };
    reply(observations[0]!, {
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
    await vi.waitFor(() => expect(observations).toHaveLength(2));
    for (const id of observations) reply(id);

    const results = await Promise.all([first, second]);
    expect(update).toHaveBeenCalledExactlyOnceWith(7, { url: shortsUrl });
    expect(results).toEqual([{ lifted: true }, { lifted: false }]);
  });
});
