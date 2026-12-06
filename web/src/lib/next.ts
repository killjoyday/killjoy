// What will change next and when, read from the rules' states and terms.
//
// This is a reading for people, not enforcement: it lists the moments the
// rules themselves name (schedule edges, the end of a window, a retirement
// taking effect, a lift ending, a day resetting) without evaluating usage.

import type { Condition, RuleState, TimeMs } from '../api/types';
import { DAY, MINUTE, addDays, dayStart, localParts, minuteOfDay } from './time';

export interface Change {
  at: TimeMs;
  rule: RuleState;
  /** "starts", "ends", "retires", "applies again", "resets". */
  what: string;
}

/** The next start and end of a schedule after `now`, in `zone`. */
export function scheduleEdges(
  s: { days?: number[]; start: number; end: number },
  now: TimeMs,
  zone: string,
): { start: TimeMs | null; end: TimeMs | null; inside: boolean } {
  const days = s.days?.length ? s.days : [1, 2, 3, 4, 5, 6, 7];
  const crosses = s.end <= s.start;
  let nextStart: TimeMs | null = null;
  let nextEnd: TimeMs | null = null;
  let inside = false;
  // Look from yesterday (a window that crossed midnight) through the next week.
  const today = dayStart(now, zone);
  for (let i = -1; i <= 8; i += 1) {
    const day = addDays(today, i, zone);
    const weekday = localParts(day + 12 * 3600_000, zone).weekday;
    if (!days.includes(weekday)) continue;
    const start = day + s.start * MINUTE;
    const end = (crosses ? addDays(day, 1, zone) : day) + s.end * MINUTE;
    if (start <= now && now < end) inside = true;
    if (start > now && (nextStart === null || start < nextStart)) nextStart = start;
    if (end > now && (nextEnd === null || end < nextEnd)) nextEnd = end;
  }
  if (s.start === s.end) return { start: null, end: null, inside: true };
  return { start: nextStart, end: nextEnd, inside };
}

function schedulesIn(c: Condition | undefined, negated = false): { s: { days?: number[]; start: number; end: number }; negated: boolean }[] {
  if (!c || c === 'always') return [];
  if ('all' in c) return c.all.flatMap((p) => schedulesIn(p, negated));
  if ('any' in c) return c.any.flatMap((p) => schedulesIn(p, negated));
  if ('not' in c) return schedulesIn(c.not, !negated);
  if ('schedule' in c) return [{ s: c.schedule, negated }];
  return [];
}

function betweensIn(c: Condition | undefined): { from: TimeMs; to: TimeMs }[] {
  if (!c || c === 'always') return [];
  if ('all' in c) return c.all.flatMap(betweensIn);
  if ('any' in c) return c.any.flatMap(betweensIn);
  if ('not' in c) return betweensIn(c.not);
  if ('between' in c) return [c.between];
  return [];
}

function hasDayWindow(c: Condition | undefined): boolean {
  if (!c || c === 'always') return false;
  if ('all' in c) return c.all.some(hasDayWindow);
  if ('any' in c) return c.any.some(hasDayWindow);
  if ('not' in c) return hasDayWindow(c.not);
  return 'aggregate' in c && c.aggregate.window === 'day';
}

/** Upcoming changes within `horizon` of `now`, soonest first. */
export function upcoming(rules: RuleState[], now: TimeMs, deviceZone: string, horizon = DAY): Change[] {
  const out: Change[] = [];
  for (const state of rules) {
    if (state.retired !== undefined && state.retired <= now) continue;
    const rule = state.rule;
    const zone = rule.time?.zone && rule.time.zone !== 'device' ? rule.time.zone : deviceZone;
    if (state.retired !== undefined) out.push({ at: state.retired, rule: state, what: 'retires' });
    for (const r of state.retiring ?? []) if (r.at !== undefined) out.push({ at: r.at, rule: state, what: 'retires' });
    if (state.lifted && state.lifted_until !== undefined) out.push({ at: state.lifted_until, rule: state, what: 'applies again' });
    if (rule.kind !== 'block') continue;
    for (const { s, negated } of schedulesIn(rule.when)) {
      const edges = scheduleEdges(s, now, zone);
      const [startWord, endWord] = negated ? ['pauses', 'resumes'] : ['starts', 'ends'];
      if (edges.start !== null) out.push({ at: edges.start, rule: state, what: startWord });
      if (edges.end !== null) out.push({ at: edges.end, rule: state, what: endWord });
    }
    for (const b of betweensIn(rule.when)) {
      if (b.from > now) out.push({ at: b.from, rule: state, what: 'starts' });
      if (b.to > now) out.push({ at: b.to, rule: state, what: 'ends' });
    }
    if (hasDayWindow(rule.when)) {
      const reset = rule.time?.day_resets ?? 240;
      const start = dayStart(now, zone, reset);
      out.push({ at: addDays(start, 1, zone, reset), rule: state, what: state.in_force ? 'resets for the new day' : 'starts a new day' });
    }
  }
  return out.filter((c) => c.at > now && c.at <= now + horizon).sort((a, b) => a.at - b.at);
}

export { minuteOfDay };
