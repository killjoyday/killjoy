import { describe, expect, it } from 'vitest';
import * as fx from '../api/fixtures.gen';
import {
  AGENT_PRESETS,
  defaultDraft,
  describeGrant,
  describeGrantCapabilities,
  describeGrantExpiry,
  draftToSpec,
  inactiveReason,
  matchingPreset,
  normalizeGrantSpec,
  validateGrantDraft,
} from './grants';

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

  it('builds, normalizes and validates grant drafts', () => {
    const coach = AGENT_PRESETS.find((p) => p.id === 'coach')!.draft;
    expect(matchingPreset('agent', coach)).toBe('coach');
    expect(validateGrantDraft(coach)).toBeNull();

    const spec = draftToSpec(coach, NOW);
    expect(spec.read).toEqual(['summary', 'rules']);
    expect(spec.write).toEqual(['rules', 'ext']);
    expect(spec.rules).toEqual({ add_block: { max_retire_ms: 86_400_000 }, add_allow: false, retire: false });
    expect(spec.expires_at).toBe(NOW + 30 * 86_400_000);

    const summary = normalizeGrantSpec(spec);
    expect(describeGrantCapabilities('agent', summary)).toBe(
      'Can read daily totals and rules. Can add its own events, propose changes and add blocks (up to 1 day to retire). Can’t add allows or start removing rules.',
    );

    const custom = { ...defaultDraft('agent'), expiry: 'custom' as const, customExpiryMs: 0 };
    expect(matchingPreset('agent', custom)).toBe('custom');
    expect(validateGrantDraft(custom)).toContain('future');
    expect(validateGrantDraft({ ...coach, blockCapMs: -1000 })).toContain('zero or longer');
  });
});
