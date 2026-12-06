import { describe, expect, it } from 'vitest';
import * as fx from '../api/fixtures.gen';
import { describeGrant, describeGrantCapabilities, describeGrantExpiry, inactiveReason } from './grants';

const NOW = 1_796_500_000_000;
const MEL = 'Australia/Melbourne';

describe('grant descriptions', () => {
  it('matches every Rust-generated grant reading', () => {
    expect(fx.grantDescriptions.length).toBeGreaterThan(0);
    for (const entry of fx.grantDescriptions) {
      expect(describeGrantCapabilities(entry.kind, entry.grant)).toBe(entry.text);
    }
  });

  it('includes expiry when present or requested', () => {
    const grant = fx.devices.devices.find((d) => d.kind === 'agent')?.grant;
    expect(grant).toBeDefined();
    const text = describeGrant('agent', grant!, MEL, NOW);
    expect(text).toContain('Can read daily totals and rules.');
    expect(text).toContain('Expires ');
    expect(text).toContain('in 28 days');

    const noExp = describeGrant('app', { write: ['ext'] }, MEL, NOW, true);
    expect(noExp).toContain('Does not expire.');
    expect(describeGrantExpiry(NOW - 60_000, MEL, NOW)).toMatch(/^Access expired /);
  });

  it('tells expired and removed clients apart', () => {
    const base = fx.devices.devices.find((d) => d.kind === 'agent')!;
    expect(inactiveReason(base, NOW)).toBeNull();
    expect(inactiveReason({ ...base, valid: false }, NOW)).toBe('removed');
    expect(
      inactiveReason({ ...base, valid: false, grant: { ...base.grant, expires_at: NOW - 1000 } }, NOW),
    ).toBe('expired');
  });
});
