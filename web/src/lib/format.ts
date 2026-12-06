// Durations, times and numbers formatted for people.

import type { TimeMs } from '../api/types';
import { DAY, HOUR, MINUTE, addDays, dayStart, localParts } from './time';

/** Compact duration from seconds: `1h 20m`, `45m`, `40s`, `0m`. */
export function duration(seconds: number): string {
  const s = Math.max(0, Math.round(seconds));
  if (s < 60) return s === 0 ? '0m' : `${s}s`;
  const totalMinutes = Math.round(s / 60);
  const h = Math.floor(totalMinutes / 60);
  const m = totalMinutes % 60;
  if (h === 0) return `${m}m`;
  if (h >= 48 && m === 0) return `${Math.round(h / 24)}d`;
  return m === 0 ? `${h}h` : `${h}h ${m}m`;
}

function plural(n: number, word: string): string {
  return `${n} ${word}${n === 1 ? '' : 's'}`;
}

/**
 * A duration in words from milliseconds, for sentences: `24 hours`,
 * `1 hour 30 minutes`, `45 seconds`, `7 days`. Uses at most two units.
 */
export function durationWords(ms: number): string {
  const total = Math.max(0, Math.round(ms / 1000));
  if (total === 0) return 'no time';
  const units: [number, string][] = [
    [7 * 86400, 'week'],
    [86400, 'day'],
    [3600, 'hour'],
    [60, 'minute'],
    [1, 'second'],
  ];
  const out: string[] = [];
  let rest = total;
  for (const [size, word] of units) {
    if (size === 7 * 86400 && total % size !== 0) continue; // "10 days", not "1 week 3 days"
    if (rest >= size) {
      const n = Math.floor(rest / size);
      out.push(plural(n, word));
      rest -= n * size;
      if (out.length === 2) break;
    } else if (out.length === 1) {
      break;
    }
  }
  return out.join(' ');
}

/** `14:05` or `2:05 pm`, as the browser's locale prefers. */
export function clock(t: TimeMs, zone: string): string {
  return new Intl.DateTimeFormat(undefined, { timeZone: zone, hour: 'numeric', minute: '2-digit' }).format(t);
}

/** A minute of the day as a clock time: 1380 → `23:00`. */
export function minuteClock(minute: number): string {
  const m = ((minute % 1440) + 1440) % 1440;
  const date = new Date(Date.UTC(2024, 0, 1, Math.floor(m / 60), m % 60));
  return new Intl.DateTimeFormat(undefined, { timeZone: 'UTC', hour: 'numeric', minute: '2-digit' }).format(date);
}

/** `Tue 3 Dec`, with the year when it isn't this year's. */
export function date(t: TimeMs, zone: string, now: TimeMs = Date.now()): string {
  const sameYear = localParts(t, zone).year === localParts(now, zone).year;
  return new Intl.DateTimeFormat(undefined, {
    timeZone: zone,
    weekday: 'short',
    day: 'numeric',
    month: 'short',
    ...(sameYear ? {} : { year: 'numeric' }),
  }).format(t);
}

/** `today`, `yesterday`, `tomorrow` or a date. */
export function dayName(t: TimeMs, zone: string, now: TimeMs = Date.now()): string {
  const today = dayStart(now, zone);
  const start = dayStart(t, zone);
  if (start === today) return 'today';
  if (start === addDays(today, -1, zone)) return 'yesterday';
  if (start === addDays(today, 1, zone)) return 'tomorrow';
  return date(t, zone, now);
}

/** `today at 14:05`, `tomorrow at 06:30`, `Tue 3 Dec at 14:05`. */
export function when(t: TimeMs, zone: string, now: TimeMs = Date.now()): string {
  return `${dayName(t, zone, now)} at ${clock(t, zone)}`;
}

/** `in 18 hours`, `3 minutes ago`, `just now`. Rounded to the largest unit. */
export function relative(t: TimeMs, now: TimeMs = Date.now()): string {
  const diff = t - now;
  const abs = Math.abs(diff);
  if (abs < 45 * 1000) return 'just now';
  let text: string;
  if (abs < HOUR) text = plural(Math.round(abs / MINUTE), 'minute');
  else if (abs < 36 * HOUR) {
    const h = Math.floor(abs / HOUR);
    const m = Math.round((abs - h * HOUR) / MINUTE);
    text = h < 6 && m >= 5 ? `${plural(h, 'hour')} ${plural(m, 'minute')}` : plural(Math.round(abs / HOUR), 'hour');
  } else text = plural(Math.round(abs / DAY), 'day');
  return diff > 0 ? `in ${text}` : `${text} ago`;
}

/** A whole number with grouping: 12,345. */
export function count(n: number): string {
  return new Intl.NumberFormat().format(Math.round(n));
}

/** A number with up to two decimals, no trailing zeros. */
export function number(n: number): string {
  return new Intl.NumberFormat(undefined, { maximumFractionDigits: 2 }).format(n);
}

/** `a`, `a and b`, `a, b and c`; `or` instead of `and` when asked. */
export function list(items: string[], word: 'and' | 'or' = 'and'): string {
  if (items.length <= 1) return items[0] ?? '';
  return `${items.slice(0, -1).join(', ')} ${word} ${items[items.length - 1]}`;
}

/** ISO weekday numbers as words: `weekdays`, `weekends`, `Mon, Wed and Fri`, `every day`. */
export function days(list_: number[] | undefined): string {
  const set = [...new Set(list_ ?? [])].sort();
  if (set.length === 0 || set.length === 7) return 'every day';
  const key = set.join('');
  if (key === '12345') return 'on weekdays';
  if (key === '67') return 'at weekends';
  const names = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];
  return `on ${list(set.map((d) => names[d - 1] ?? String(d)))}`;
}

/** A share as a whole percentage. */
export function percent(part: number, whole: number): string {
  if (whole <= 0) return '0%';
  return `${Math.round((part / whole) * 100)}%`;
}

/** Signed difference in compact duration: `+12m`, `−1h 5m`. */
export function signedDuration(seconds: number): string {
  if (Math.round(seconds / 60) === 0) return '±0m';
  return `${seconds > 0 ? '+' : '−'}${duration(Math.abs(seconds))}`;
}
