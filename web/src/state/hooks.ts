import { useCallback, useEffect, useRef, useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { WatchMessage } from '../api/types';
import { epoch, onWatch } from './store';

export interface Loaded<T> {
  data: T | null;
  error: ApiError | null;
  loading: boolean;
  /** Fetches again, keeping the current data on screen meanwhile. */
  reload: () => void;
}

/**
 * Runs `load` when `deps` change and after every reconnection. A newer run
 * wins over an older one that finishes late.
 */
export function useLoad<T>(load: () => Promise<T>, deps: unknown[]): Loaded<T> {
  const [data, setData] = useState<T | null>(null);
  const [error, setError] = useState<ApiError | null>(null);
  const [loading, setLoading] = useState(true);
  const run = useRef(0);
  const connected = epoch.value;

  const reload = useCallback(() => {
    const mine = ++run.current;
    setLoading(true);
    load().then(
      (value) => {
        if (mine !== run.current) return;
        setData(value);
        setError(null);
        setLoading(false);
      },
      (e: unknown) => {
        if (mine !== run.current) return;
        setError(e instanceof ApiError ? e : new ApiError('internal', String(e)));
        setLoading(false);
      },
    );
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, deps);

  useEffect(reload, [reload, connected]);
  return { data, error, loading, reload };
}

/** Calls `handler` for each /watch message while mounted. */
export function useWatch(handler: (message: WatchMessage) => void): void {
  const latest = useRef(handler);
  latest.current = handler;
  useEffect(() => onWatch((m) => latest.current(m)), []);
}

/** A function that calls `fn` once things go quiet for `ms`. */
export function useDebounced(fn: () => void, ms: number): () => void {
  const timer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const latest = useRef(fn);
  latest.current = fn;
  useEffect(() => () => {
    if (timer.current) clearTimeout(timer.current);
  }, []);
  return useCallback(() => {
    if (timer.current) clearTimeout(timer.current);
    timer.current = setTimeout(() => latest.current(), ms);
  }, [ms]);
}

/** A UI choice remembered for this tab in sessionStorage, such as History's grouping. */
export function useStoredState<T extends string>(key: string, initial: T): [T, (v: T) => void] {
  const read = (): T => {
    try {
      return (sessionStorage.getItem(`killjoy.ui.${key}`) as T | null) ?? initial;
    } catch {
      return initial;
    }
  };
  const [value, setValue] = useState<T>(read);
  const set = useCallback(
    (v: T) => {
      setValue(v);
      try {
        sessionStorage.setItem(`killjoy.ui.${key}`, v);
      } catch {
        // Only a convenience.
      }
    },
    [key],
  );
  return [value, set];
}
