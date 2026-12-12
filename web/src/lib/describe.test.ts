import { describe, expect, it } from 'vitest';
import * as fx from '../api/fixtures.gen';
import type { Rule, RuleState } from '../api/types';
import {
  actionsText,
  conditionText,
  countedPerDevice,
  progressText,
  retireConsequence,
  retireText,
  ruleParagraph,
  ruleSentence,
  senderName,
  stateText,
  targetText,
} from './describe';

const NOW = 1_796_500_000_000;
const ctx = {
  zone: 'Australia/Melbourne',
  now: NOW,
  person: 'p_aaaaaaaaaaaaaaaaaaaaaaaaaa',
  clients: {
    c_focustimeraaaaaaaaaaaaaaaa: 'Focus timer',
    c_agentaaaaaaaaaaaaaaaaaaaaa: 'Claude (coach)',
    c_aaaaaaaaaaaaaaaaaaaaaaaaaa: 'laptop (this device)',
    c_bbbbbbbbbbbbbbbbbbbbbbbbbb: 'Pixel 8',
  },
  rules: Object.fromEntries(fx.rules.rules.map((r) => [r.rule.id, r.rule.name ?? ''])),
};

function demo(name: string): RuleState {
  const found = fx.rules.rules.find((r) => r.rule.name === name);
  if (!found) throw new Error(`no demo rule ${name}`);
  return found;
}

describe('rule sentences', () => {
  it('describes local removal without asking a standalone device to sync', () => {
    const local = { ...ctx, standalone: true };
    const rule = { ...demo('Bedtime').rule, min_version: 4, retire: { delay_ms: 0 } };
    expect(retireConsequence(rule, local)).toBe('This block stops immediately.');
    expect(retireText(rule, local)).not.toContain('sync');
    expect(ruleParagraph(rule, local).join(' ')).not.toContain('older than');
    expect(ruleParagraph(rule, ctx).join(' ')).toContain('older than v4');
  });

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
      'Allow Phone, Google Maps and essentials at all times.',
    );
  });

  it('covers every part of the model', () => {
    const rule = fx.ruleAdded.rule as Rule;
    const text = ruleParagraph(rule, ctx).join(' ');
    expect(text).toContain('everything except essentials, Google Maps, the app com.android.dialer, example.org, YouTube Shorts');
    expect(text).toContain('make you wait 30 seconds first');
    expect(text).toContain('If a device goes offline for 15 minutes, its offline time counts as usage.');
    expect(text).toContain('Days run from');
  });
});

describe('retirement', () => {
  it('states how and when a block can be removed', () => {
    expect(retireText({ kind: 'block', retire: { delay_ms: 86_400_000 } }, ctx)).toBe(
      'To remove this block, request removal — it stays active for 1 day after your request syncs. An allow rule overriding it has to wait out the same terms.',
    );
    expect(retireText({ kind: 'block', retire: { delay_ms: 0 } }, ctx)).toContain('remove this block anytime');
    expect(retireText({ kind: 'block', retire: { delay_ms: 3_600_000, approver: 'p_partneraaaaaaaaaaaaaaaaaa' } }, ctx)).toContain(
      'must also approve removing it',
    );
    expect(retireText({ kind: 'allow' }, ctx)).toContain('stops right away');
  });

  it('says what retiring now means', () => {
    const text = retireConsequence(demo('Video budget').rule, ctx);
    expect(text).toContain('(in 24 hours)');
    expect(text).toContain('cancel before then');
  });
});

describe('state', () => {
  it('describes each state', () => {
    expect(stateText(demo('Break the Reels loop'), ctx).label).toMatch(/^Inactive · removing in 18 hours$/);
    expect(stateText(demo('Lock now'), ctx).label).toBe('Removed');
    expect(stateText(demo('Shared with a newer phone app'), ctx).label).toBe('Blocking all use');
    const allow = stateText(demo('Phone and maps, always'), ctx);
    expect(allow.label).toBe('Active');
    expect(allow.detail[0]).toBe('Currently overrides Bedtime and Focus session.');
    const focus = stateText(demo('Focus session'), ctx);
    expect(focus.label).toMatch(/^Active until today at /);
    expect(focus.detail[0]).toContain('in 30 minutes');
    expect(focus.tone).toBe('active');
    const bedtime = stateText(demo('Bedtime'), ctx);
    expect(bedtime.label).toMatch(/^Starts today at /);
    expect(bedtime.detail[0]).toContain('Next starts');
  });

  it('reads progress, per-device contributions and sender from RuleState', () => {
    const everything = demo('Everything');
    expect(everything.progress).toBeDefined();
    const shared = progressText(everything.rule, everything.progress!, ctx);
    expect(shared.summary).toBe('20m of 45m used');
    expect(shared.remaining).toBe('25m left');
    expect(shared.devices).toHaveLength(2);
    expect(shared.inline).toBe('20m of 45m used, 25m left (laptop 15m, phone 5m)');

    const video = demo('Video budget');
    expect(video.progress).toBeDefined();
    expect(progressText(video.rule, video.progress!, ctx).summary).toContain('of 45m used');

    const loop = demo('Break the Reels loop');
    expect(progressText(loop.rule, loop.progress!, ctx).inline).toBe('2 of 4 opens');

    const agentRule = demo('Evening Reddit pause');
    expect(senderName(agentRule.sender, ctx)).toBe('Claude (coach)');
  });

  it('reads a rule counted on each device, as the web app reports it', () => {
    const rule: Rule = {
      ...demo('Everything').rule,
      when: { aggregate: { source: 'target_seconds', window: 'day', scope: 'local', cmp: 'over', value: 3600 } },
    };
    expect(countedPerDevice({ source: 'target_seconds', window: 'day', scope: 'local', cmp: 'over', value: 1 })).toBe(true);
    expect(countedPerDevice({ source: 'target_seconds', window: 'session', cmp: 'over', value: 1 })).toBe(true);
    expect(countedPerDevice({ source: 'target_seconds', window: 'day', cmp: 'over', value: 1 })).toBe(false);
    const progress = {
      value: 900,
      limit: 3600,
      by_device: [
        { device: 'c_aaaaaaaaaaaaaaaaaaaaaaaaaa', name: 'laptop', this_device: false, value: 900 },
        { device: 'c_bbbbbbbbbbbbbbbbbbbbbbbbbb', name: 'Pixel 8', this_device: false, value: 120 },
      ],
    };
    const both = progressText(rule, progress, ctx);
    expect(both.summary).toBe('15m of 1h used on laptop');
    expect(both.inline).toBe('15m of 1h used on laptop, 45m left (laptop 15m, Pixel 8 2m)');
    const one = progressText(rule, { ...progress, by_device: progress.by_device.slice(0, 1) }, ctx);
    expect(one.inline).toBe('15m of 1h used on laptop, 45m left');
    // On a device's own dashboard a rule like this has no breakdown.
    expect(progressText(rule, { value: 900, limit: 3600 }, ctx).inline).toBe('15m of 1h used, 45m left');
  });

  it('describes a lift', () => {
    const lifted: RuleState = { ...demo('Earn your social time'), lifted: true, lifted_until: NOW + 19 * 60_000 };
    const text = stateText(lifted, ctx);
    expect(text.label).toMatch(/^Paused until today at /);
    expect(text.detail[0]).toContain('in 19 minutes');
  });
});
