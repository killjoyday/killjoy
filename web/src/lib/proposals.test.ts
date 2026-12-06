import { describe, expect, it } from 'vitest';
import * as fx from '../api/fixtures.gen';
import { describeAcceptedProposal, proposalKindLabel, retirementTimingText } from './proposals';

const NOW = 1_796_500_000_000;
const ctx = {
  zone: 'Australia/Melbourne',
  now: NOW,
  rules: Object.fromEntries(fx.rules.rules.map((r) => [r.rule.id, r.rule.name ?? ''])),
};

describe('proposals', () => {
  it('labels add, retire and combined proposals', () => {
    const items = fx.proposals.proposals;
    expect(items.some((p) => p.retire && !p.add)).toBe(true);
    expect(items.some((p) => p.add && !p.retire)).toBe(true);

    const retire = items.find((p) => p.retire && !p.add)!;
    const add = items.find((p) => p.add && !p.retire)!;
    expect(proposalKindLabel(retire)).toBe('Remove a rule');
    expect(proposalKindLabel(add)).toBe('Add an allow');
    expect(proposalKindLabel({ ...retire, add: add.add })).toBe('Replace a rule');
  });

  it('describes retirement timing clearly across delay, instant and approval cases', () => {
    const delayed = retirementTimingText(
      { event: '01J', at: NOW + 86_400_000, needs_approval: false },
      'Video budget',
      ctx,
    );
    expect(delayed).toContain('Video budget');
    expect(delayed).toContain('in 24 hours');
    expect(delayed).toContain('cancel');

    const instant = retirementTimingText({ event: '01J', at: NOW, needs_approval: false }, 'Phone allow', ctx);
    expect(instant).toBe('Phone allow stopped applying at once.');

    const both = retirementTimingText(
      { event: '01J', at: NOW + 3_600_000, needs_approval: true },
      'Work hours',
      ctx,
    );
    expect(both).toContain('at the earliest');
    expect(both).toContain('approver');

    const approvalOnly = retirementTimingText({ event: '01J', needs_approval: true }, 'Work hours', ctx);
    expect(approvalOnly).toContain('once its approver approves');
  });

  it('summarizes an accepted proposal with both add and retire', () => {
    const item = fx.proposals.proposals.find((p) => p.retire)!;
    const lines = describeAcceptedProposal(fx.proposalAccepted, item, ctx);
    expect(lines).toHaveLength(2);
    expect(lines[0]).toContain('Added block');
    expect(lines[1]).toContain('Video budget');
    expect(lines[1]).toContain('in 24 hours');
  });
});
