// Grouping usage intervals the way GET /usage/summary does, for views that
// already hold the intervals (such as one device's day).

import type { GroupBy, Interval } from '../api/types';
import { categoryName, serviceName } from './catalog';

export function groupKey(i: Interval, by: GroupBy): string | null {
  switch (by) {
    case 'category':
      return i.category ?? null;
    case 'service':
      return i.service ?? null;
    case 'app':
      return i.app ?? i.domain ?? null;
    case 'device':
      return i.device;
  }
}

export interface Group {
  key: string | null;
  seconds: number;
}

/** Seconds per group, largest first. */
export function groupIntervals(intervals: Interval[], by: GroupBy): Group[] {
  const totals = new Map<string | null, number>();
  for (const i of intervals) {
    const key = groupKey(i, by);
    totals.set(key, (totals.get(key) ?? 0) + i.seconds);
  }
  return [...totals.entries()]
    .map(([key, seconds]) => ({ key, seconds }))
    .sort((a, b) => b.seconds - a.seconds || String(a.key).localeCompare(String(b.key)));
}

/** A group's display name. Devices need their names from the caller. */
export function groupName(key: string | null, by: GroupBy, deviceName?: (id: string) => string): string {
  if (key === null) return by === 'category' ? 'Uncategorised' : by === 'service' ? 'No service' : 'Unknown';
  if (by === 'category') return categoryName(key);
  if (by === 'service') return serviceName(key);
  if (by === 'device') return deviceName ? deviceName(key) : key;
  return key;
}

/** What an interval was, in a few words: `YouTube on youtube.com`, `code`. */
export function intervalTitle(i: Interval): string {
  const where = i.domain ?? i.app ?? 'Unknown';
  const service = i.service ? serviceName(i.service) : null;
  const section = i.section ? ` ${i.section}` : '';
  if (service && service.toLowerCase() !== where.toLowerCase()) return `${service}${section} (${where})`;
  return `${where}${section}`;
}

/** The query filter that selects a group in GET /usage/detail, if any. */
export function detailFilter(key: string | null, by: GroupBy): Record<string, string> | null {
  if (key === null) return null;
  if (by === 'category') return { category: key };
  if (by === 'service') return { service: key };
  if (by === 'device') return { device: key };
  return null; // app groups may be domains; filter after fetching.
}
