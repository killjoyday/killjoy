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
    case 'domain':
      return i.domain ?? null;
    case 'section':
      return i.section ? `${i.service ?? '?'}/${i.section}` : null;
    case 'device':
      return i.device;
  }
}

/** An interval's length in seconds, fractions kept so sums don't drift. */
export function intervalSeconds(i: Interval): number {
  return (i.end - i.start) / 1000;
}

/**
 * Seconds of use, each minute of a device counted once: a mini viewer beside
 * something in front adds nothing, since what was in front covers that time.
 */
export function totalSeconds(intervals: Interval[]): number {
  return intervals.reduce((a, i) => (i.over ? a : a + intervalSeconds(i)), 0);
}

/** Event types whose arrival can change usage. */
export const USAGE_TYPES = ['core/foreground', 'core/floating', 'core/presence', 'core/usage'];

export interface Group {
  key: string | null;
  seconds: number;
}

/**
 * Seconds per group, largest first. A mini viewer adds to its own group
 * unless what was in front is in that group too, as GET /usage/summary
 * counts it; so the groups can add up to more than `totalSeconds`.
 */
export function groupIntervals(intervals: Interval[], by: GroupBy): Group[] {
  const totals = new Map<string | null, number>();
  for (const i of intervals) {
    const key = groupKey(i, by);
    if (i.over) {
      const { app, domain, service, category, section } = i.over;
      if (groupKey({ ...i, app, domain, service, category, section }, by) === key) continue;
    }
    totals.set(key, (totals.get(key) ?? 0) + intervalSeconds(i));
  }
  return [...totals.entries()]
    .map(([key, seconds]) => ({ key, seconds }))
    .sort((a, b) => b.seconds - a.seconds || String(a.key).localeCompare(String(b.key)));
}

const NO_KEY: Record<GroupBy, string> = {
  category: 'Uncategorised',
  service: 'No service',
  app: 'Unknown',
  domain: 'Not on a website',
  section: 'No section',
  device: 'Unknown',
};

/** A group's display name. Devices need their names from the caller. */
export function groupName(key: string | null, by: GroupBy, deviceName?: (id: string) => string): string {
  if (key === null) return NO_KEY[by];
  if (by === 'category') return categoryName(key);
  if (by === 'service') return serviceName(key);
  if (by === 'section') {
    const [service, ...section] = key.split('/');
    return `${serviceName(service!)} ${section.join('/')}`;
  }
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

/**
 * Why time that wasn't plainly active counted, for a line of detail, and
 * whether it was in a mini viewer over something else.
 */
export function basisNote(i: Interval): string {
  return `${i.over ? ', in a mini viewer' : ''}${basisOnly(i)}`;
}

function basisOnly(i: Interval): string {
  switch (i.basis) {
    case 'audible':
      return ', idle but playing sound';
    case 'video':
      return ', idle but a video playing in view';
    case 'unobserved':
      return ', with no activity reports';
    default:
      return '';
  }
}

/** The query filter that selects a group in GET /usage/detail, if any. */
export function detailFilter(key: string | null, by: GroupBy): Record<string, string> | null {
  if (key === null) return null;
  if (by === 'category') return { category: key };
  if (by === 'service') return { service: key };
  if (by === 'device') return { device: key };
  return null; // app, site and section groups are filtered after fetching.
}
