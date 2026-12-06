import { describe, expect, it, vi } from "vitest";
import { ActivityDebouncer, type ActivitySnapshot } from "../src/debouncer";

describe("ActivityDebouncer", () => {
  it("coalesces rapid navigations and emits only the latest after delay", () => {
    vi.useFakeTimers();
    const emitted: ActivitySnapshot[] = [];
    const debouncer = new ActivityDebouncer(250, (s) => emitted.push(s));

    debouncer.update({ domain: "example.com", section: null, title: "A", incognito: false });
    vi.advanceTimersByTime(100);
    debouncer.update({ domain: "youtube.com", section: "feed", title: "YT", incognito: false });
    vi.advanceTimersByTime(100);
    debouncer.update({
      domain: "youtube.com",
      section: "shorts",
      title: "Short",
      incognito: false,
    });
    expect(emitted).toHaveLength(0);

    vi.advanceTimersByTime(250);
    expect(emitted).toEqual([
      { domain: "youtube.com", section: "shorts", title: "Short", incognito: false },
    ]);
    vi.useRealTimers();
  });

  it("deduplicates unchanged activity even when title changes", () => {
    vi.useFakeTimers();
    const emitted: ActivitySnapshot[] = [];
    const debouncer = new ActivityDebouncer(100, (s) => emitted.push(s));

    debouncer.update({ domain: "youtube.com", section: "watch", title: "Video 1", incognito: false });
    vi.advanceTimersByTime(100);
    debouncer.update({ domain: "youtube.com", section: "watch", title: "Video 2", incognito: false });
    vi.advanceTimersByTime(100);
    expect(emitted).toHaveLength(1);

    // Changing incognito flag is a distinct observation.
    debouncer.update({ domain: "youtube.com", section: "watch", title: null, incognito: true });
    vi.advanceTimersByTime(100);
    expect(emitted).toHaveLength(2);
    vi.useRealTimers();
  });

  it("supports immediate emit, reemitCurrent on recheck, and resetHistory", () => {
    vi.useFakeTimers();
    const emitted: ActivitySnapshot[] = [];
    const debouncer = new ActivityDebouncer(250, (s) => emitted.push(s));

    debouncer.update(
      { domain: "reddit.com", section: null, title: "Reddit", incognito: false },
      { immediate: true }
    );
    expect(emitted).toHaveLength(1);

    // Re-check forces immediate re-emit of current snapshot.
    debouncer.reemitCurrent();
    expect(emitted).toHaveLength(2);

    // Unfocus -> null domain, then back.
    debouncer.update(
      { domain: null, section: null, title: null, incognito: false },
      { immediate: true }
    );
    expect(emitted[2]?.domain).toBeNull();

    debouncer.resetHistory();
    debouncer.update(
      { domain: null, section: null, title: null, incognito: false },
      { immediate: true }
    );
    expect(emitted).toHaveLength(4);
    vi.useRealTimers();
  });
});
