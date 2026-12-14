// Debounces active-tab activity changes before sending observations to the
// native host, deduplicating unchanged observations and supporting immediate
// flushes on `recheck` or known-blocked sites.

export interface ActivitySnapshot {
  unfocused?: boolean;
  domain: string | null;
  section: string | null;
  title: string | null;
  incognito: boolean;
  /** Whether the tab is playing sound. */
  audible: boolean;
  /** Whether a video the person can plainly see is playing in the tab (`video.ts`). */
  video: boolean;
}

export interface DebouncerTimers {
  setTimeout: (fn: () => void, ms: number) => ReturnType<typeof setTimeout>;
  clearTimeout: (handle: ReturnType<typeof setTimeout>) => void;
}

const DEFAULT_TIMERS: DebouncerTimers = {
  setTimeout: (fn, ms) => globalThis.setTimeout(fn, ms),
  clearTimeout: (handle) => globalThis.clearTimeout(handle),
};

export class ActivityDebouncer {
  private readonly delayMs: number;
  private readonly onEmit: (snapshot: ActivitySnapshot) => void;
  private readonly timers: DebouncerTimers;
  private pending: ActivitySnapshot | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private lastEmitted: ActivitySnapshot | null = null;

  constructor(
    delayMs: number,
    onEmit: (snapshot: ActivitySnapshot) => void,
    timers: DebouncerTimers = DEFAULT_TIMERS
  ) {
    this.delayMs = delayMs;
    this.onEmit = onEmit;
    this.timers = timers;
  }

  /**
   * Queues a new snapshot. If `immediate` is true (e.g. a cached block or
   * server `recheck`), emits immediately without waiting for `delayMs`.
   * If `force` is true, emits even if identical to the last emitted snapshot.
   */
  update(
    snapshot: ActivitySnapshot,
    options: { immediate?: boolean; force?: boolean } = {}
  ): void {
    if (!options.force && this.lastEmitted && sameActivity(this.lastEmitted, snapshot)) {
      this.clearTimer();
      this.pending = null;
      return;
    }

    if (options.immediate || this.delayMs <= 0) {
      this.clearTimer();
      this.pending = null;
      this.emit(snapshot);
      return;
    }

    this.pending = snapshot;
    // The delay runs from the first change, not the last: a page that keeps
    // changing its title (or anything else that calls this) must not hold
    // its site back from being reported for good.
    if (this.timer !== null) {
      return;
    }
    this.timer = this.timers.setTimeout(() => {
      this.timer = null;
      const next = this.pending;
      this.pending = null;
      if (next && (!this.lastEmitted || !sameActivity(this.lastEmitted, next))) {
        this.emit(next);
      }
    }, this.delayMs);
  }

  /**
   * Re-emits the latest snapshot (pending or last emitted) immediately,
   * bypassing deduplication — used on `recheck` or after reconnect.
   */
  reemitCurrent(): void {
    const current = this.pending ?? this.lastEmitted;
    this.clearTimer();
    this.pending = null;
    if (current) {
      this.emit(current);
    }
  }

  /** Clears deduplication memory so the next update always emits. */
  resetHistory(): void {
    this.lastEmitted = null;
  }

  cancel(): void {
    this.clearTimer();
    this.pending = null;
  }

  private emit(snapshot: ActivitySnapshot): void {
    this.lastEmitted = { ...snapshot };
    this.onEmit(snapshot);
  }

  private clearTimer(): void {
    if (this.timer !== null) {
      this.timers.clearTimeout(this.timer);
      this.timer = null;
    }
  }
}

export function sameActivity(a: ActivitySnapshot, b: ActivitySnapshot): boolean {
  return (
    a.unfocused === b.unfocused &&
    a.domain === b.domain &&
    a.section === b.section &&
    a.incognito === b.incognito &&
    a.audible === b.audible &&
    a.video === b.video
  );
}
