import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { ApiError } from "../../web/src/api/client";
import type { WatchMessage } from "../../web/src/api/types";
import {
  ExtensionApi,
  enterStandaloneMode,
  extensionWatch,
  getExtensionMode,
} from "../src/ext-api";

type MessageListener = (msg: unknown) => void;
type DisconnectListener = () => void;

interface FakePort {
  name: string;
  onMessage: { addListener: (fn: MessageListener) => void };
  onDisconnect: { addListener: (fn: DisconnectListener) => void };
  disconnect: ReturnType<typeof vi.fn>;
  emitMessage: (msg: unknown) => void;
  emitDisconnect: () => void;
}

function makeFakePort(name: string): FakePort {
  const msgListeners: MessageListener[] = [];
  const disconnectListeners: DisconnectListener[] = [];
  return {
    name,
    onMessage: {
      addListener: (fn) => msgListeners.push(fn),
    },
    onDisconnect: {
      addListener: (fn) => disconnectListeners.push(fn),
    },
    disconnect: vi.fn(),
    emitMessage: (msg) => {
      for (const fn of msgListeners) fn(msg);
    },
    emitDisconnect: () => {
      for (const fn of disconnectListeners) fn();
    },
  };
}

describe("ext-api", () => {
  const sentMessages: unknown[] = [];
  const ports: FakePort[] = [];
  const storage = new Map<string, unknown>();
  let responder: (msg: unknown) => unknown = () => undefined;

  beforeEach(() => {
    sentMessages.length = 0;
    ports.length = 0;
    storage.clear();
    responder = () => undefined;

    (globalThis as Record<string, unknown>).chrome = {
      runtime: {
        lastError: undefined,
        sendMessage: (msg: unknown, cb?: (resp: unknown) => void) => {
          sentMessages.push(msg);
          const out = responder(msg);
          cb?.(out);
        },
        connect: ({ name }: { name: string }) => {
          const port = makeFakePort(name);
          ports.push(port);
          return port;
        },
        getURL: (p: string) => `chrome-extension://test-ext/${p}`,
      },
      storage: {
        local: {
          get: (key: string, cb: (items: Record<string, unknown>) => void) => {
            cb({ [key]: storage.get(key) });
          },
          set: (items: Record<string, unknown>, cb?: () => void) => {
            for (const [k, v] of Object.entries(items)) storage.set(k, v);
            cb?.();
          },
        },
      },
    };
  });

  afterEach(() => {
    delete (globalThis as Record<string, unknown>).chrome;
    vi.useRealTimers();
  });

  it("sends GET and POST requests over killjoy/api and unwraps responses", async () => {
    responder = (msg) => {
      const m = msg as { method: string; path: string; body?: unknown };
      if (m.method === "GET" && m.path === "/v1/status") {
        return { status: 200, body: { version: "0.1.0", now: 1234 } };
      }
      if (m.method === "POST" && m.path === "/v1/rules/r1/way") {
        return { status: 200, body: { ok: true, echo: m.body } };
      }
      return { status: 404, body: { error: { code: "not_found", message: "No route" } } };
    };

    const api = new ExtensionApi();
    const reach: string[] = [];
    api.onReachability((r) => reach.push(r));

    const status = await api.status();
    expect(status.now).toBe(1234);
    expect(sentMessages[0]).toEqual({ type: "killjoy/api", method: "GET", path: "/v1/status" });

    const res = await api.request<{ ok: boolean; echo: unknown }>("POST", "/rules/r1/way", {
      use: { kind: "pass" },
    });
    expect(res).toEqual({ ok: true, echo: { use: { kind: "pass" } } });
    expect(sentMessages[1]).toEqual({
      type: "killjoy/api",
      method: "POST",
      path: "/v1/rules/r1/way",
      body: { use: { kind: "pass" } },
    });
    expect(reach).toEqual(["ok", "ok"]);
  });

  it("maps error responses, 401 unauthorized, and offline status cleanly", async () => {
    const api = new ExtensionApi();
    const reach: string[] = [];
    api.onReachability((r) => reach.push(r));

    responder = () => ({
      status: 409,
      body: { error: { code: "already_exists", message: "Rule already active" } },
    });
    try {
      await api.request("POST", "/v1/rules", {});
      expect.unreachable("should reject");
    } catch (err) {
      expect(err).toBeInstanceOf(ApiError);
      const apiErr = err as ApiError;
      expect(apiErr.kind).toBe("already_exists");
      expect(apiErr.message).toBe("Rule already active");
      expect(apiErr.status).toBe(409);
    }

    responder = () => ({ status: 401, body: {} });
    await expect(api.request("GET", "/v1/state")).rejects.toBeInstanceOf(ApiError);
    expect(reach.at(-1)).toBe("unauthorized");

    responder = () => ({ status: 502, body: {} });
    await expect(api.request("GET", "/v1/state")).rejects.toMatchObject({
      kind: "offline",
      status: 502,
    });
    expect(reach.at(-1)).toBe("offline");

    responder = () => undefined;
    await expect(api.request("GET", "/v1/state")).rejects.toMatchObject({
      kind: "offline",
    });
  });

  it("reads extension mode including service_dashboard and replaced_device", async () => {
    const notice = {
      device: "c_browser_1",
      device_name: "Chrome",
      message: "Remove Chrome from Devices.",
    };
    responder = () => ({
      mode: "service",
      service_dashboard: "http://127.0.0.1:4173/#/account",
      replaced_device: notice,
    });
    expect(await getExtensionMode()).toEqual({
      mode: "service",
      service_dashboard: "http://127.0.0.1:4173/#/account",
      replaced_device: notice,
    });

    responder = () => ({ mode: "device" });
    expect(await getExtensionMode()).toEqual({ mode: "device" });

    responder = () => ({ mode: "none" });
    expect(await getExtensionMode()).toEqual({ mode: "none" });

    responder = () => undefined;
    expect(await getExtensionMode()).toBeNull();
  });

  it("activates standalone mode through killjoy/standalone without duplicating storage state", async () => {
    responder = (msg) => {
      if ((msg as { type?: string }).type === "killjoy/standalone") {
        return { ok: true, mode: "device" };
      }
      return { mode: "none" };
    };
    const next = await enterStandaloneMode();
    expect(next).toEqual({ ok: true, mode: "device" });
    expect(storage.size).toBe(0);
    expect(sentMessages[0]).toEqual({ type: "killjoy/standalone" });

    responder = () => ({
      ok: false,
      mode: "service",
      error: "Desktop Killjoy service is active on this machine.",
    });
    await expect(enterStandaloneMode()).rejects.toThrow("Desktop Killjoy service is active");
  });

  it("connects killjoy/watch, delivers events, and reconnects after disconnect", async () => {
    vi.useFakeTimers();
    const api = new ExtensionApi();
    const events: WatchMessage[] = [];
    const onOpen = vi.fn();
    const onDown = vi.fn();

    const stop = extensionWatch(api, {
      onMessage: (m) => events.push(m),
      onOpen,
      onDown,
    });

    await Promise.resolve();
    expect(ports).toHaveLength(1);
    expect(ports[0]!.name).toBe("killjoy/watch");
    expect(onOpen).toHaveBeenCalledTimes(1);

    ports[0]!.emitMessage({ kind: "rules" });
    ports[0]!.emitMessage({ kind: "unknown_junk" });
    ports[0]!.emitMessage({ kind: "decision", decision: { state: "allow" } });
    expect(events).toHaveLength(2);
    expect(events[0]!.kind).toBe("rules");
    expect(events[1]!.kind).toBe("decision");

    ports[0]!.emitDisconnect();
    expect(onDown).toHaveBeenCalledWith("offline");

    vi.advanceTimersByTime(500);
    await Promise.resolve();
    expect(ports).toHaveLength(2);
    expect(onOpen).toHaveBeenCalledTimes(2);

    stop();
    expect(ports[1]!.disconnect).toHaveBeenCalledTimes(1);
  });
});
