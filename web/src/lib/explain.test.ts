import { describe, expect, it } from 'vitest';
import type { AggregateExplanation } from '../api/types';
import { basisLabel, formatExplainValue, groupExplanation } from './explain';

const LAPTOP = 'c_aaaaaaaaaaaaaaaaaaaaaaaaaa';
const PHONE = 'c_bbbbbbbbbbbbbbbbbbbbbbbbbb';
const BASE = 1_796_600_000_000;

const OPTS = {
  thisDeviceId: LAPTOP,
  thisDeviceName: 'laptop',
  clientName: (id: string) => (id === PHONE ? 'Pixel 8' : id),
};

describe('groupExplanation', () => {
  it('groups pieces by device and app/site, preserving basis and exact totals', () => {
    const agg: AggregateExplanation = {
      index: 0,
      source: 'target_seconds',
      limit: 2700,
      window_start: BASE - 3_600_000,
      window_end: BASE + 82_800_000,
      value: 1500,
      own: 900,
      contributions: [{ device: PHONE, name: 'Pixel 8', this_device: false, value: 600 }],
      counted: [
        {
          event: '01EV1',
          start: BASE + 600_000,
          end: BASE + 900_000,
          basis: 'audible',
          app: 'firefox',
          domain: 'youtube.com',
          service: 'youtube',
          category: 'video',
        },
        {
          event: '01EV0',
          start: BASE,
          end: BASE + 600_000,
          basis: 'active',
          app: 'firefox',
          domain: 'youtube.com',
          service: 'youtube',
          category: 'video',
        },
      ],
      other_counted: [
        {
          event: '01EV2',
          device: PHONE,
          start: BASE + 1_200_000,
          end: BASE + 1_800_000,
          app: 'com.google.android.youtube',
          service: 'youtube',
          category: 'video',
          section: 'shorts',
        },
      ],
    };

    const grouped = groupExplanation(agg, OPTS);
    expect(grouped.unit).toBe('seconds');
    expect(grouped.total).toBe(1500);
    expect(grouped.devices.map((d) => [d.name, d.total, d.thisDevice])).toEqual([
      ['laptop', 900, true],
      ['Pixel 8', 600, false],
    ]);

    const laptop = grouped.devices[0]!;
    expect(laptop.unaccounted).toBe(0);
    expect(laptop.activities).toHaveLength(1);
    expect(laptop.activities[0]!.label).toBe('YouTube');
    expect(laptop.activities[0]!.detail).toBe('youtube.com');
    expect(laptop.activities[0]!.total).toBe(900);
    // Chronological inside an activity group.
    expect(laptop.activities[0]!.pieces.map((p) => [p.event, p.value, p.basis])).toEqual([
      ['01EV0', 600, 'active'],
      ['01EV1', 300, 'audible'],
    ]);

    const phone = grouped.devices[1]!;
    expect(phone.unaccounted).toBe(0);
    expect(phone.activities[0]!.label).toBe('YouTube Shorts');
    expect(phone.activities[0]!.detail).toBe('com.google.android.youtube');
    // Legacy core/usage has no basis.
    expect(phone.activities[0]!.pieces[0]!.basis).toBeUndefined();
    expect(basisLabel(phone.activities[0]!.pieces[0]!.basis)).toBeNull();
  });

  it('tracks unaccounted contribution when detail pieces are absent or behind', () => {
    const agg: AggregateExplanation = {
      index: 0,
      source: 'target_seconds',
      limit: 3600,
      window_start: BASE,
      value: 900,
      own: 0,
      contributions: [{ device: PHONE, name: 'Pixel 8', this_device: false, value: 900 }],
      counted: [],
      other_counted: [
        {
          event: '01EV1',
          device: PHONE,
          start: BASE,
          end: BASE + 600_000,
          basis: 'active',
          app: 'org.example.chess',
        },
      ],
    };

    const grouped = groupExplanation(agg, { ...OPTS, webApp: true });
    expect(grouped.devices).toHaveLength(1);
    expect(grouped.devices[0]!.total).toBe(900);
    expect(grouped.devices[0]!.piecesTotal).toBe(600);
    expect(grouped.devices[0]!.unaccounted).toBe(300);
  });

  it('formats basis labels and values for seconds, items and opens', () => {
    expect(basisLabel('active')).toBe('active');
    expect(basisLabel('audible')).toBe('audio playing');
    expect(basisLabel('video')).toBe('video playing');
    expect(basisLabel('unobserved')).toBe('activity unknown');
    expect(basisLabel(undefined)).toBeNull();

    expect(formatExplainValue(900, 'seconds')).toBe('15m');
    expect(formatExplainValue(1, 'items')).toBe('1 item');
    expect(formatExplainValue(12, 'items')).toBe('12 items');
    expect(formatExplainValue(1, 'opens')).toBe('1 open');
    expect(formatExplainValue(4, 'opens')).toBe('4 opens');
  });

  it('groups opens and items per app', () => {
    const agg: AggregateExplanation = {
      index: 0,
      source: 'target_opens',
      limit: 4,
      window_start: BASE - 600_000,
      value: 2,
      own: 2,
      counted: [
        { event: '01OP1', start: BASE - 300_000, end: BASE - 300_000, app: 'com.instagram.android', service: 'instagram' },
        { event: '01OP2', start: BASE - 60_000, end: BASE - 60_000, app: 'com.instagram.android', service: 'instagram' },
      ],
    };
    const grouped = groupExplanation(agg, OPTS);
    expect(grouped.unit).toBe('opens');
    expect(grouped.devices[0]!.total).toBe(2);
    expect(grouped.devices[0]!.activities[0]!.label).toBe('Instagram');
    expect(grouped.devices[0]!.activities[0]!.total).toBe(2);
    expect(grouped.devices[0]!.activities[0]!.pieces).toHaveLength(2);
  });
});
