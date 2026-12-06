// Hash routes, so every screen is served by the one index.html:
// `#/rules/new/daily_limit`, `#/history?by=service`.

import { signal } from '@preact/signals';

export interface Route {
  /** Path segments: `['rules', 'new', 'daily_limit']`. */
  parts: string[];
  query: URLSearchParams;
}

function parse(hash: string): Route {
  const text = hash.replace(/^#\/?/, '');
  const [path = '', query = ''] = text.split('?');
  return { parts: path.split('/').filter(Boolean).map(decodeURIComponent), query: new URLSearchParams(query) };
}

export const route = signal<Route>(parse(typeof location === 'undefined' ? '' : location.hash));

if (typeof window !== 'undefined') {
  window.addEventListener('hashchange', () => {
    route.value = parse(location.hash);
  });
}

export function href(path: string, query?: Record<string, string | undefined>): string {
  const q = new URLSearchParams();
  for (const [k, v] of Object.entries(query ?? {})) if (v) q.set(k, v);
  const qs = q.toString();
  return `#/${path}${qs ? `?${qs}` : ''}`;
}

export function go(path: string, query?: Record<string, string | undefined>): void {
  location.hash = href(path, query);
}

/** Changes the query of the current route without adding a history entry. */
export function setQuery(changes: Record<string, string | undefined>): void {
  const current = route.value;
  const q = new URLSearchParams(current.query);
  for (const [k, v] of Object.entries(changes)) {
    if (v) q.set(k, v);
    else q.delete(k);
  }
  const qs = q.toString();
  const hash = `#/${current.parts.map(encodeURIComponent).join('/')}${qs ? `?${qs}` : ''}`;
  history.replaceState(history.state, '', hash);
  route.value = parse(hash);
}
