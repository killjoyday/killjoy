import { describe, expect, it } from 'vitest';
import * as fx from '../api/fixtures.gen';
import { days, duration, durationWords, list, relative, signedDuration } from './format';
import { scheduleEdges, upcoming } from './next';
import { addDays, dayStart, fromLocal, isoDate, localParts, parseIsoDate, weekStart } from './time';

const MEL = 'Australia/Melbourne';

describe('durations', () => {
  it('formats compactly', () => {
    expect(duration(0)).toBe('0m');
    expect(duration(42)).toBe('42s');
    expect(duration(60)).toBe('1m');
    expect(duration(2700)).toBe('45m');
    expect(duration(4800)).toBe('1h 20m');
    expect(duration(7200)).toBe('2h');
    expect(duration(3 * 86400)).toBe('3d');
  });

  it('formats in words with at most two units', () => {
    expect(durationWords(86_400_000)).toBe('1 day');
    expect(durationWords(90 * 60_000)).toBe('1 hour 30 minutes');
    expect(durationWords(604_800_000)).toBe('1 week');
    expect(durationWords(10 * 86_400_000)).toBe('10 days');
    expect(durationWords(30_000)).toBe('30 seconds');
    expect(durationWords(3_661_000)).toBe('1 hour 1 minute');
  });

  it('formats relative times and differences', () => {
    const now = 1_000_000_000_000;
    expect(relative(now + 18 * 3600_000, now)).toBe('in 18 hours');
    expect(relative(now - 3 * 60_000, now)).toBe('3 minutes ago');
    expect(relative(now + 10_000, now)).toBe('just now');
    expect(relative(now + 90 * 60_000, now)).toBe('in 1 hour 30 minutes');
    expect(relative(now - 3 * 86_400_000, now)).toBe('3 days ago');
    expect(signedDuration(-3900)).toBe('−1h 5m');
    expect(signedDuration(10)).toBe('±0m');
  });

  it('lists and names days', () => {
    expect(list(['a'])).toBe('a');
    expect(list(['a', 'b', 'c'], 'or')).toBe('a, b or c');
    expect(days([])).toBe('every day');
    expect(days([5, 4, 3, 2, 1])).toBe('on weekdays');
    expect(days([6, 7])).toBe('at weekends');
    expect(days([1, 3])).toBe('on Mon and Wed');
  });
});

describe('zones', () => {
  it('finds local midnights across daylight saving', () => {
    // Melbourne's clocks went forward at 02:00 on 2026-10-04.
    const start = fromLocal(2026, 10, 4, 0, 0, MEL);
    expect(isoDate(start, MEL)).toBe('2026-10-04');
    expect(localParts(start, MEL).hour).toBe(0);
    const next = addDays(start, 1, MEL);
    expect(next - start).toBe(23 * 3600_000);
    expect(dayStart(start + 5 * 3600_000, MEL)).toBe(start);
  });

  it('honours a day reset and weeks', () => {
    const t = fromLocal(2026, 12, 6, 2, 30, MEL); // a Sunday, before 04:00
    expect(isoDate(dayStart(t, MEL, 240), MEL)).toBe('2026-12-05');
    expect(localParts(dayStart(t, MEL, 240), MEL).hour).toBe(4);
    expect(isoDate(weekStart(t, MEL), MEL)).toBe('2026-11-30');
    expect(parseIsoDate('2026-12-06', MEL)).toBe(fromLocal(2026, 12, 6, 0, 0, MEL));
  });
});

describe('what changes next', () => {
  it('finds schedule edges, including overnight', () => {
    const now = fromLocal(2026, 12, 6, 22, 0, MEL);
    const edges = scheduleEdges({ start: 23 * 60, end: 6 * 60 + 30 }, now, MEL);
    expect(edges.inside).toBe(false);
    expect(edges.start).toBe(fromLocal(2026, 12, 6, 23, 0, MEL));
    expect(edges.end).toBe(fromLocal(2026, 12, 7, 6, 30, MEL));
    const late = scheduleEdges({ start: 23 * 60, end: 6 * 60 + 30 }, fromLocal(2026, 12, 7, 1, 0, MEL), MEL);
    expect(late.inside).toBe(true);
  });

  it('skips days not in the schedule', () => {
    const saturday = fromLocal(2026, 12, 5, 10, 0, MEL);
    const edges = scheduleEdges({ days: [1, 2, 3, 4, 5], start: 9 * 60, end: 17 * 60 }, saturday, MEL);
    expect(isoDate(edges.start!, MEL)).toBe('2026-12-07');
  });

  it('lists upcoming changes from the demo rules', () => {
    const changes = upcoming(fx.rules.rules, 1_796_500_000_000, MEL);
    const words = changes.map((c) => `${c.rule.rule.name}: ${c.what}`);
    expect(words).toContain('Focus session: ends');
    expect(words).toContain('Break the Reels loop: retires');
    expect(words).toContain('Bedtime: starts');
    expect(words.some((w) => w.startsWith('Video budget'))).toBe(true);
    expect(words.some((w) => w.startsWith('Lock now'))).toBe(false);
    for (let i = 1; i < changes.length; i += 1) expect(changes[i]!.at).toBeGreaterThanOrEqual(changes[i - 1]!.at);
  });
});
