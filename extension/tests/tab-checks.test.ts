import { afterEach, expect, it, vi } from "vitest";
import { TabChecks } from "../src/tab-checks";

afterEach(() => vi.useRealTimers());

it("invalidates an old document even on A to B to A, coalescing a burst into one replacement", async () => {
  let release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  const applied: number[] = [];
  const evaluate = vi.fn(async (id: number, current: () => boolean) => {
    if (id === 1) await pending;
    if (current()) applied.push(id);
    return "done" as const;
  });
  const checks = new TabChecks(evaluate);
  const first = checks.request(1);
  await checks.request(1);
  await checks.request(1);
  await checks.request(2);
  expect(applied).toEqual([2]);
  release();
  await first;
  expect(applied).toEqual([2, 1]);
  expect(evaluate).toHaveBeenCalledTimes(3);
});

it("backs off for pending navigations or errors and cancels on removal", async () => {
  vi.useFakeTimers();
  const evaluate = vi.fn(async () => "retry" as const).mockRejectedValueOnce(new Error("busy"));
  const checks = new TabChecks(evaluate);
  await checks.request(7);
  await vi.advanceTimersByTimeAsync(749);
  expect(evaluate).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(1);
  expect(evaluate).toHaveBeenCalledTimes(3);
  checks.forget(7);
  await vi.runAllTimersAsync();
  expect(evaluate).toHaveBeenCalledTimes(3);
});
