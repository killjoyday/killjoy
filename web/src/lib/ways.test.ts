import { describe, expect, it } from 'vitest';
import type { WayState, WayThrough } from '../api/types';
import { ARRIVED_LATE, wayNow, wayText, wayUse } from './ways';

const ZONE = 'UTC';
const NOW = Date.UTC(2026, 11, 7, 10, 0);

function state(way: WayState['way'], rest: Partial<WayState> = {}): WayState {
  return { way, ...rest };
}

const passes: WayThrough = { how: { kind: 'ask', wait_minutes: 0 }, opens_minutes: 10, cap: { count: 2, per: 'day' } };
const ask: WayThrough = { how: { kind: 'ask', wait_minutes: 20 }, opens_minutes: 15 };
const earn: WayThrough = { how: { kind: 'earn', apps: ['org.example.notes'], minutes: 30 }, opens_minutes: 20 };
const tag: WayThrough = { how: { kind: 'tag', id: '04a1b2c3' }, opens_minutes: 30 };

describe('ways through', () => {
  it('reads as the phone says them', () => {
    expect(wayText(passes)).toBe('2 passes a day open it for 10 minutes each.');
    expect(wayText(ask)).toBe('Asking opens it for 15 minutes once you’ve waited 20 minutes.');
    expect(wayText(earn)).toBe('30 minutes of org.example.notes earns 20 minutes of it, once a day.');
    expect(wayText(tag)).toBe('Scanning your tag opens it for 30 minutes.');
  });

  it('says what is left and how to use it', () => {
    expect(wayNow(state(passes, { used: 1 }), ZONE, NOW)).toEqual({
      lines: ['1 of 2 passes left today. A pass opens it for 10 minutes.'],
      action: 'Use a pass',
      spent: false,
    });
    expect(wayNow(state(passes, { used: 2 }), ZONE, NOW).lines).toEqual(['No passes left today.']);
    expect(wayNow(state(ask), ZONE, NOW).lines[0]).toMatch(/^Ask now and it opens at .+, for 15 minutes\.$/);
    expect(wayNow(state(ask, { opens_at: NOW + 20 * 60_000 }), ZONE, NOW).action).toBeNull();
    expect(wayNow(state(earn, { used: 0, earned_seconds: 1800 }), ZONE, NOW).action).toBe('Use it now');
    expect(wayNow(state(earn, { used: 0, earned_seconds: 600 }), ZONE, NOW).lines[1]).toBe('10 minutes so far today on this device.');
    expect(wayNow(state(earn, { used: 0, earned_seconds: 1800, arrived_late: true }), ZONE, NOW)).toEqual({
      lines: ['You’ve earned 20 minutes of it today. It starts when you say.', ARRIVED_LATE],
      action: 'Use it now',
      spent: false,
    });
    expect(wayNow(state(tag), ZONE, NOW).lines).toEqual([
      'This rule opens with an NFC tag, which only the phone that made it can scan.',
    ]);
    expect(wayNow(state(passes, { used: 1, waiting_for_relay: 'use' }), ZONE, NOW).lines).toEqual([
      'You’ve used a pass. It opens for 10 minutes once this device reaches the relay.',
    ]);
  });

  it('is only shown in the web app', () => {
    expect(wayNow(state(passes, { used: 0 }), ZONE, NOW, false).action).toBeNull();
    expect(wayNow(state(earn, { used: 0 }), ZONE, NOW, false).lines).toEqual([
      '30 minutes of org.example.notes earns 20 minutes of it, once a day.',
      'It is earned and used on a device.',
    ]);
    expect(wayUse(tag)).toBeNull();
    expect(wayUse(passes)).toBe('pass');
  });
});
