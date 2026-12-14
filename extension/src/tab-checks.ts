// A navigation can arrive while the previous document's decision is in flight.
// Keep at most one request and one replacement per tab. Never wait for another
// tab's request, and forget the whole generation when the tab closes.
interface Check {
  generation: number;
  running: boolean;
  retry?: ReturnType<typeof setTimeout>;
  delay: number;
}

export type CheckResult = "done" | "retry" | "changed" | "restored";

export class TabChecks {
  private readonly tabs = new Map<number, Check>();

  constructor(
    private readonly evaluate: (
      id: number, current: () => boolean
    ) => Promise<CheckResult>
  ) {}

  // A rule change can invalidate a reply before the batched tab scan runs.
  invalidateAll(): void {
    for (const state of this.tabs.values()) state.generation++;
  }

  forget(id: number): void {
    clearTimeout(this.tabs.get(id)?.retry);
    this.tabs.delete(id);
  }

  async request(id: number, invalidate = true): Promise<boolean> {
    let state = this.tabs.get(id);
    if (!state) {
      state = { generation: 0, running: false, delay: 250 };
      this.tabs.set(id, state);
    }
    if (invalidate) state.generation++;
    if (state.running) return false;
    clearTimeout(state.retry);
    state.running = true;
    let restored = false;
    while (this.tabs.get(id) === state) {
      const generation = state.generation;
      const current = () => this.tabs.get(id) === state && state.generation === generation;
      const result = await this.evaluate(id, current).catch(() => "retry");
      if (result === "restored") restored = true;
      if (!current() || result === "changed") continue;
      state.running = false;
      if (result === "retry") {
        state.retry = setTimeout(() => void this.request(id), state.delay);
        state.delay = Math.min(state.delay * 2, 10_000);
      } else {
        this.tabs.delete(id);
      }
      break;
    }
    return restored;
  }
}
