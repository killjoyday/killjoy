// Calendar arithmetic in a named IANA zone, using only Intl.
//
// The dashboard shows times in the device's zone (from GET /status), which
// is normally the browser's too. Day boundaries here are for display and
// for choosing query ranges; the engine does its own for rules.

import type { TimeMs } from '../api/types';

export const SECOND = 1000;
export const MINUTE = 60 * SECOND;
export const HOUR = 60 * MINUTE;
export const DAY = 24 * HOUR;

export interface LocalParts {
  year: number;
  month: number; // 1-12
  day: number;
  hour: number;
  minute: number;
  second: number;
  /** ISO weekday, 1 Monday to 7 Sunday. */
  weekday: number;
}

const partsFormatters = new Map<string, Intl.DateTimeFormat>();

function partsFormatter(zone: string): Intl.DateTimeFormat {
  let f = partsFormatters.get(zone);
  if (!f) {
    f = new Intl.DateTimeFormat('en-US', {
      timeZone: zone,
      hourCycle: 'h23',
      year: 'numeric',
      month: 'numeric',
      day: 'numeric',
      hour: 'numeric',
      minute: 'numeric',
      second: 'numeric',
      weekday: 'short',
    });
    partsFormatters.set(zone, f);
  }
  return f;
}

const WEEKDAYS: Record<string, number> = { Mon: 1, Tue: 2, Wed: 3, Thu: 4, Fri: 5, Sat: 6, Sun: 7 };

/** The browser's zone, used when the device doesn't report one. */
export function browserZone(): string {
  return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
}

/** Whether Intl knows this zone. */
export function isZone(zone: string): boolean {
  try {
    new Intl.DateTimeFormat('en-US', { timeZone: zone });
    return true;
  } catch {
    return false;
  }
}

export function localParts(t: TimeMs, zone: string): LocalParts {
  const out: Record<string, string> = {};
  for (const p of partsFormatter(zone).formatToParts(new Date(t))) out[p.type] = p.value;
  return {
    year: Number(out.year),
    month: Number(out.month),
    day: Number(out.day),
    hour: Number(out.hour) % 24,
    minute: Number(out.minute),
    second: Number(out.second),
    weekday: WEEKDAYS[out.weekday ?? 'Mon'] ?? 1,
  };
}

/** Milliseconds to add to UTC to get local wall time at `t`. */
export function zoneOffset(t: TimeMs, zone: string): number {
  const p = localParts(t, zone);
  const asUtc = Date.UTC(p.year, p.month - 1, p.day, p.hour, p.minute, p.second);
  return asUtc - (t - (t % 1000));
}

/**
 * The instant at a local wall time. A time skipped by a daylight-saving
 * change resolves to just after the jump; a repeated one to its first
 * occurrence (as the engine does).
 */
export function fromLocal(
  year: number,
  month: number,
  day: number,
  hour = 0,
  minute = 0,
  zone: string,
): TimeMs {
  const wall = Date.UTC(year, month - 1, day, hour, minute);
  // Two passes settle the offset for every real zone.
  let guess = wall - zoneOffset(wall, zone);
  guess = wall - zoneOffset(guess, zone);
  const earlier = wall - zoneOffset(guess - HOUR, zone);
  if (earlier < guess && localMinutes(earlier, zone) === localMinutes(guess, zone)) return earlier;
  return guess;
}

function localMinutes(t: TimeMs, zone: string): number {
  const p = localParts(t, zone);
  return Date.UTC(p.year, p.month - 1, p.day, p.hour, p.minute) / MINUTE;
}

/** Start of the local day containing `t`, where days start `resetMin` minutes after midnight. */
export function dayStart(t: TimeMs, zone: string, resetMin = 0): TimeMs {
  // The calendar date the day belongs to, then that date's reset.
  const date = localParts(t - resetMin * MINUTE, zone);
  const start = fromLocal(date.year, date.month, date.day, Math.floor(resetMin / 60), resetMin % 60, zone);
  // Near a daylight-saving change, shifting by wall minutes can pick the
  // neighbouring date; the day containing `t` never starts after it.
  return start > t ? dayStart(t - 2 * HOUR, zone, resetMin) : start;
}

/** Start of the local day `n` days after the one starting at `start`. */
export function addDays(start: TimeMs, n: number, zone: string, resetMin = 0): TimeMs {
  // Midday avoids landing on the wrong side of a DST change.
  return dayStart(start + n * DAY + 12 * HOUR, zone, resetMin);
}

/** Start of the ISO week (Monday) containing `t`. */
export function weekStart(t: TimeMs, zone: string, resetMin = 0): TimeMs {
  const start = dayStart(t, zone, resetMin);
  const weekday = localParts(start + 12 * HOUR, zone).weekday;
  return addDays(start, -(weekday - 1), zone, resetMin);
}

/** Local `YYYY-MM-DD` for `t`, for date inputs. */
export function isoDate(t: TimeMs, zone: string): string {
  const p = localParts(t, zone);
  return `${p.year}-${String(p.month).padStart(2, '0')}-${String(p.day).padStart(2, '0')}`;
}

/** The start of a local `YYYY-MM-DD`, or null if it doesn't parse. */
export function parseIsoDate(text: string, zone: string): TimeMs | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(text);
  if (!m) return null;
  return fromLocal(Number(m[1]), Number(m[2]), Number(m[3]), 0, 0, zone);
}

/** Local `YYYY-MM-DDTHH:MM`, for datetime-local inputs. */
export function isoDateTime(t: TimeMs, zone: string): string {
  const p = localParts(t, zone);
  return `${isoDate(t, zone)}T${String(p.hour).padStart(2, '0')}:${String(p.minute).padStart(2, '0')}`;
}

export function parseIsoDateTime(text: string, zone: string): TimeMs | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})T(\d{2}):(\d{2})/.exec(text);
  if (!m) return null;
  return fromLocal(Number(m[1]), Number(m[2]), Number(m[3]), Number(m[4]), Number(m[5]), zone);
}

/** Minutes since local midnight. */
export function minuteOfDay(t: TimeMs, zone: string): number {
  const p = localParts(t, zone);
  return p.hour * 60 + p.minute;
}
