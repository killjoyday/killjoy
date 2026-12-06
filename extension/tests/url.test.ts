import { describe, expect, it } from "vitest";
import { buildHideCss, classifyUrl, hideSelectorsFor, matchSection } from "../src/url";

describe("classifyUrl - Public Suffix List and domain normalization", () => {
  it("reduces subdomains to registrable domains across multi-part TLDs", () => {
    expect(classifyUrl("https://m.youtube.com/watch?v=dQw4w9WgXcQ")).toMatchObject({
      domain: "youtube.com",
      service: "youtube",
      category: "video",
      section: "watch",
    });
    expect(classifyUrl("https://news.example.co.uk/sport/football")).toEqual({
      domain: "example.co.uk",
      service: null,
      category: null,
      section: null,
    });
    expect(classifyUrl("https://shop.amazon.com.au/dp/B123")).toEqual({
      domain: "amazon.com.au",
      service: "amazon",
      category: "shopping",
      section: null,
    });
    expect(classifyUrl("https://alice.github.io/project")).toEqual({
      domain: "alice.github.io",
      service: null,
      category: null,
      section: null,
    });
  });

  it("preserves catalogued service subdomains while collapsing others", () => {
    expect(classifyUrl("https://mail.google.com/mail/u/0/#inbox")).toMatchObject({
      domain: "mail.google.com",
      service: "gmail",
      category: "mail",
    });
    expect(classifyUrl("https://news.ycombinator.com/item?id=1")).toMatchObject({
      domain: "news.ycombinator.com",
      service: "hacker_news",
      category: "news",
    });
    expect(classifyUrl("https://docs.google.com/document/d/1")).toMatchObject({
      domain: "docs.google.com",
      service: "google_docs",
      category: "work/office",
    });
    expect(classifyUrl("https://accounts.google.com/signin")).toMatchObject({
      domain: "google.com",
      service: null,
    });
    expect(classifyUrl("https://WWW.Reddit.COM./r/popular")).toMatchObject({
      domain: "reddit.com",
      service: "reddit",
      section: "feed",
    });
  });

  it("returns null for non-web schemes, IPs, and localhost", () => {
    for (const url of [
      "",
      null,
      undefined,
      "chrome://extensions/",
      "about:blank",
      "moz-extension://abc/popup.html",
      "chrome-extension://abc/blocked.html",
      "file:///home/user/doc.html",
      "http://127.0.0.1:8080/test",
      "http://[::1]:3000/",
      "http://localhost:5173/",
    ]) {
      expect(classifyUrl(url)).toEqual({
        domain: null,
        service: null,
        category: null,
        section: null,
      });
    }
  });
});

describe("matchSection and hide_section CSS", () => {
  it("maps YouTube, Instagram, Facebook, X, and Reddit paths to catalogue sections", () => {
    expect(classifyUrl("https://www.youtube.com/shorts/abc123").section).toBe("shorts");
    expect(classifyUrl("https://www.youtube.com/shorts").section).toBe("shorts");
    expect(classifyUrl("https://www.youtube.com/shorts/").section).toBe("shorts");
    expect(classifyUrl("https://www.youtube.com/").section).toBe("feed");
    expect(classifyUrl("https://www.youtube.com/results?search_query=rust").section).toBe("search");
    expect(classifyUrl("https://www.youtube.com/feed/subscriptions").section).toBe("subscriptions");
    expect(classifyUrl("https://www.youtube.com/channel/UC123").section).toBeNull();

    expect(classifyUrl("https://www.instagram.com/reels/xyz/").section).toBe("reels");
    expect(classifyUrl("https://www.instagram.com/reel/xyz").section).toBe("reels");
    expect(classifyUrl("https://www.instagram.com/stories/alice/1").section).toBe("stories");
    expect(classifyUrl("https://www.instagram.com/direct/inbox/").section).toBe("messages");

    expect(classifyUrl("https://www.facebook.com/reel/999").section).toBe("reels");
    expect(classifyUrl("https://x.com/home").section).toBe("feed");
    expect(classifyUrl("https://x.com/explore").section).toBe("search");
    expect(matchSection("unknown_service", "/shorts/1")).toBeNull();
  });

  it("produces deduplicated CSS selectors for hidden sections", () => {
    const selectors = hideSelectorsFor("youtube", ["shorts", "shorts"]);
    expect(selectors.length).toBeGreaterThan(0);
    expect(new Set(selectors).size).toBe(selectors.length);
    const css = buildHideCss(selectors);
    expect(css).toContain("display: none !important;");
    expect(buildHideCss([])).toBe("");
    expect(hideSelectorsFor(null, ["shorts"])).toEqual([]);
  });
});
