import { describe, expect, it } from "vitest";

import {
  buildReplacedDeviceNotice,
  detectBrowserFromEnv,
  isExtensionContext,
  parsePersistedModeState,
} from "../src/mode";

describe("isExtensionContext", () => {
  const id = "fcpddjdedcmfnjfmnoobmnnpjonodbjp";
  const origin = `chrome-extension://${id}/`;

  it("accepts popup, blocked, and dashboard pages from this extension", () => {
    expect(isExtensionContext({ id, url: `${origin}popup.html` }, id, origin)).toBe(true);
    expect(
      isExtensionContext(
        { id, url: `${origin}blocked.html?url=https%3A%2F%2Fexample.com`, tab: { url: `${origin}blocked.html` } },
        id,
        origin
      )
    ).toBe(true);
    expect(isExtensionContext({ id }, id, origin)).toBe(true);
  });

  it("rejects content scripts running on web pages even though sender.id matches", () => {
    expect(
      isExtensionContext(
        { id, url: "https://youtube.com/watch?v=1", tab: { url: "https://youtube.com/watch?v=1" } },
        id,
        origin
      )
    ).toBe(false);
    expect(
      isExtensionContext(
        { id, tab: { url: "https://example.com/" } },
        id,
        origin
      )
    ).toBe(false);
  });

  it("rejects external extensions and web pages", () => {
    expect(
      isExtensionContext(
        { id: "other-extension-id", url: "chrome-extension://other-extension-id/popup.html" },
        id,
        origin
      )
    ).toBe(false);
    expect(isExtensionContext(undefined, id, origin)).toBe(false);
  });
});

describe("detectBrowserFromEnv", () => {
  it("identifies Firefox, Edge, Brave, Chromium, and Chrome", () => {
    expect(detectBrowserFromEnv("firefox", "Mozilla/5.0 Firefox/131.0")).toEqual({
      id: "firefox",
      name: "Firefox",
    });
    expect(
      detectBrowserFromEnv("chromium", "Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0")
    ).toEqual({
      id: "microsoft-edge",
      name: "Microsoft Edge",
    });
    expect(
      detectBrowserFromEnv("chromium", "Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36", true)
    ).toEqual({
      id: "brave-browser",
      name: "Brave",
    });
    expect(
      detectBrowserFromEnv("chromium", "Mozilla/5.0 HeadlessChrome/130.0.0.0 Safari/537.36")
    ).toEqual({
      id: "chromium",
      name: "Chromium",
    });
    expect(
      detectBrowserFromEnv("chromium", "Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36")
    ).toEqual({
      id: "google-chrome",
      name: "Chrome",
    });
  });
});

describe("persisted mode state", () => {
  it("parses defaults and replaced_device notices cleanly", () => {
    expect(parsePersistedModeState(undefined)).toEqual({ standalone: false });
    const notice = buildReplacedDeviceNotice("dev-1", "Chrome");
    expect(notice.message).toContain("Chrome");
    expect(notice.message).toContain("Devices");
    expect(parsePersistedModeState({ standalone: true, replaced_device: notice })).toEqual({
      standalone: true,
      replaced_device: notice,
    });
  });
});
