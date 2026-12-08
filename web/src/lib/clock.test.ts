import { describe, expect, it } from 'vitest';
import { clockNeedsAdvice, clockNeedsWarning, clockWarning, clockWords } from './clock';

const account = { account: 'a_x', relay: 'https://relay.example', connected: true };

describe('clock words', () => {
  it('says how far behind Killjoy is and that nothing corrects it', () => {
    const s = { clock: { ahead_ms: 90 * 60_000, corrected: false } };
    expect(clockWords(s)).toBe('1 hour 30 minutes behind this device’s clock; nothing corrects it');
    expect(clockNeedsAdvice(s)).toBe(true);
  });

  it('names the relay a device with no account asks', () => {
    const s = { clock: { ahead_ms: 500, corrected: true, time_relay: 'https://relay.example' } };
    expect(clockWords(s)).toBe('Agrees with this device’s clock; kept right by asking https://relay.example the time');
    expect(clockNeedsAdvice(s)).toBe(false);
  });

  it('credits the device’s own network time when there is no relay', () => {
    const s = { clock: { ahead_ms: 500, corrected: true } };
    expect(clockWords(s)).toBe('Agrees with this device’s clock; kept right by the time this device gets from the network');
    expect(clockNeedsAdvice(s)).toBe(false);
  });

  it('credits the account’s relay', () => {
    const s = { account, clock: { ahead_ms: -5000, corrected: true } };
    expect(clockWords(s)).toBe('5 seconds ahead of this device’s clock; the account’s relay keeps it right');
  });

  it('gives no advice for a small difference', () => {
    expect(clockNeedsAdvice({ clock: { ahead_ms: 30_000, corrected: false } })).toBe(false);
    expect(clockNeedsWarning({ clock: { ahead_ms: 4 * 60_000, corrected: false } })).toBe(false);
  });

  it('warns on Today once Killjoy is at least five minutes behind', () => {
    const s = { clock: { ahead_ms: 12 * 60_000 + 45_000, corrected: false }, capabilities: { platform: 'browser' } };
    expect(clockNeedsWarning(s)).toBe(true);
    expect(clockWarning(s)).toBe(
      'Schedules and daily resets are running 12 minutes late because Killjoy only counts time while this browser is on.',
    );
    expect(clockNeedsWarning({ clock: { ahead_ms: 12 * 60_000, corrected: true } })).toBe(false);
  });
});
