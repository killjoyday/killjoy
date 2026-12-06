import { describe, expect, it } from 'vitest';
import * as fx from '../api/fixtures.gen';
import type { Rule, RuleState } from '../api/types';
import {
  actionsText,
  conditionText,
  retireConsequence,
  retireText,
  ruleParagraph,
  ruleSentence,
  stateText,
  targetText,
} from './describe';

const NOW = 1_796_500_000_000;
const ctx = {
  zone: 'Australia/Melbourne',
  now: NOW,
  person: 'p_aaaaaaaaaaaaaaaaaaaaaaaaaa',
  clients: { c_focustimeraaaaaaaaaaaaaaaa: 'Focus timer' },
  rules: Object.fromEntries(fx.rules.rules.map((r) => [r.rule.id, r.rule.name ?? ''])),
};

function demo(name: string): RuleState {
  const found = fx.rules.rules.find((r) => r.rule.name === name);
  if (!found) throw new Error(`no demo rule ${name}`);
  return found;
}

describe('rule sentences', () => {
  it('reads a daily limit', () => {
    expect(ruleSentence(demo('Video budget').rule, ctx)).toBe(
      'Block video after more than 45 minutes of use today across your devices.',
    );
    expect(actionsText(demo('Video budget').rule.action!, ctx)).toBe(
      'Slow the network to 150 kbps; where a device can’t, block it.',
    );
  });

  it('reads a bedtime lock-out', () => {
    const rule = demo('Bedtime').rule;
    expect(ruleSentence(rule, ctx)).toMatch(/^Block everything, 11:00\s?PM to 6:30\s?AM \(overnight\), every day\.$|^Block everything, 23:00 to 06:30 \(overnight\), every day\.$/);
    expect(actionsText(rule.action!, ctx)).toBe(
      'Lock the whole device except Phone and Clock; where a device can’t, block it and close the app.',
    );
  });

  it('reads nested conditions', () => {
    const text = conditionText(demo('Work hours: no news or social').rule.when!, ctx);
    expect(text).toContain('on weekdays');
    expect(text).toContain('not while focus mode is off');
    expect(text).toContain('(either while the location is work or after more than 10 minutes of use this hour across your devices)');
  });

  it('reads sections, rolling windows and exits', () => {
    const loop = demo('Break the Reels loop').rule;
    expect(targetText(loop.target, ctx)).toBe('Instagram Reels and YouTube Shorts');
    expect(ruleSentence(loop, ctx)).toBe(
      'Block Instagram Reels and YouTube Shorts after at least 4 opens in the last 10 minutes on one device.',
    );
    const earn = ruleParagraph(demo('Earn your social time').rule, ctx);
    expect(earn).toContain(
      'Lifted for 30 minutes once there have been at least 50 minutes in app.focus/session events from Focus timer today.',
    );
  });

  it('reads allows', () => {
    expect(ruleSentence(demo('Phone and maps, always').rule, ctx)).toBe(
      'Allow Phone, Maps and essential at all times.',
    );
  });

  it('covers every part of the model', () => {
    const rule = fx.ruleAdded.rule as Rule;
    const text = ruleParagraph(rule, ctx).join(' ');
    expect(text).toContain('everything except essential, Maps, the app com.android.dialer, example.org, YouTube Shorts');
    expect(text).toContain('make you wait 30 seconds first');
    expect(text).toContain('A device silent for 15 minutes counts its silent time as use.');
    expect(text).toContain('Days run from');
  });
});

describe('retirement', () => {
  it('states how and when a block can be removed', () => {
    expect(retireText({ kind: 'block', retire: { delay_ms: 86_400_000 } }, ctx)).toBe(
      'To remove this block you ask to retire it, and it keeps applying for 1 day after the relay receives that request. An allow that overrides it waits the same terms.',
    );
    expect(retireText({ kind: 'block', retire: { delay_ms: 0 } }, ctx)).toContain('whenever you like');
    expect(retireText({ kind: 'block', retire: { delay_ms: 3_600_000, approver: 'p_partneraaaaaaaaaaaaaaaaaa' } }, ctx)).toContain(
      'must also approve the retirement',
    );
    expect(retireText({ kind: 'allow' }, ctx)).toContain('stops at once');
  });

  it('says what retiring now means', () => {
    const text = retireConsequence(demo('Video budget').rule, ctx);
    expect(text).toContain('(in 24 hours)');
    expect(text).toContain('cancel the retirement');
  });
});

describe('state', () => {
  it('describes each state', () => {
    expect(stateText(demo('Break the Reels loop'), ctx).label).toMatch(/^Not in force now · retiring in 18 hours$/);
    expect(stateText(demo('Lock now'), ctx).label).toBe('Retired');
    expect(stateText(demo('Shared with a newer phone app'), ctx).label).toBe('Applied as a plain block');
    const allow = stateText(demo('Phone and maps, always'), ctx);
    expect(allow.label).toBe('Standing');
    expect(allow.detail[0]).toBe('Wins against Bedtime and Focus session now.');
    const focus = stateText(demo('Focus session'), ctx);
    expect(focus.label).toBe('In force');
    expect(focus.tone).toBe('active');
  });

  it('describes a lift', () => {
    const lifted: RuleState = { ...demo('Earn your social time'), lifted: true, lifted_until: NOW + 19 * 60_000 };
    const text = stateText(lifted, ctx);
    expect(text.label).toMatch(/^Lifted until today at /);
    expect(text.detail[0]).toContain('in 19 minutes');
  });
});
