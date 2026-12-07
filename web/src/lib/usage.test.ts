import { describe, expect, it } from 'vitest';
import type { Interval } from '../api/types';
import { groupIntervals, groupKey, groupName, totalSeconds } from './usage';

function interval(start: number, end: number, usage: Partial<Interval>): Interval {
  return { event: `e${start}`, device: 'd1', start, end, seconds: (end - start) / 1000, ...usage };
}

describe('grouping by site and section', () => {
  const watch = interval(0, 60_000, { app: 'firefox', domain: 'youtube.com', service: 'youtube', section: 'watch' });
  const shorts = interval(60_000, 90_000, { app: 'firefox', domain: 'youtube.com', service: 'youtube', section: 'shorts' });
  const notes = interval(90_000, 210_000, { app: 'org.example.notes' });

  it('keys sections by their service, as GET /usage/summary does', () => {
    expect(groupKey(shorts, 'section')).toBe('youtube/shorts');
    expect(groupKey(notes, 'section')).toBeNull();
    expect(groupKey(watch, 'domain')).toBe('youtube.com');
    expect(groupKey(notes, 'domain')).toBeNull();
  });

  it('names sections after their service and says what has none', () => {
    expect(groupName('youtube/shorts', 'section')).toBe('YouTube shorts');
    expect(groupName(null, 'section')).toBe('No section');
    expect(groupName(null, 'domain')).toBe('Not on a website');
  });

  it('sums each site, the longest first', () => {
    expect(groupIntervals([watch, shorts, notes], 'domain')).toEqual([
      { key: null, seconds: 120 },
      { key: 'youtube.com', seconds: 90 },
    ]);
  });
});

describe('a mini viewer beside what is in front', () => {
  const notes = interval(0, 120_000, { app: 'org.example.notes', category: 'productivity' });
  const viewer = interval(0, 120_000, { app: 'com.google.android.youtube', category: 'video', over: { app: 'org.example.notes', category: 'productivity' } });
  const alone = interval(120_000, 180_000, { app: 'com.google.android.youtube', category: 'video' });
  const overVideo = interval(180_000, 240_000, { app: 'com.google.android.youtube', category: 'video', over: { app: 'tv.example', category: 'video' } });
  const tv = interval(180_000, 240_000, { app: 'tv.example', category: 'video' });
  const all = [notes, viewer, alone, overVideo, tv];

  it('adds to its own group, so the groups can pass the total', () => {
    expect(totalSeconds(all)).toBe(240);
    expect(groupIntervals(all, 'app')).toEqual([
      { key: 'com.google.android.youtube', seconds: 240 },
      { key: 'org.example.notes', seconds: 120 },
      { key: 'tv.example', seconds: 60 },
    ]);
  });

  it('adds nothing to a group that what was in front is in too', () => {
    expect(groupIntervals(all, 'category')).toEqual([
      { key: 'video', seconds: 240 },
      { key: 'productivity', seconds: 120 },
    ]);
    expect(groupIntervals(all, 'device')).toEqual([{ key: 'd1', seconds: 240 }]);
  });
});
