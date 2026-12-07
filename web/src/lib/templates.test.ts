import { describe, expect, it } from 'vitest';
import * as fx from '../api/fixtures.gen';
import type { Rule, Template } from '../api/types';
import { previewRule } from './templates';

const pairs: [Template, Rule][] = [
  [fx.dailyLimit, fx.dailyLimitRule],
  [fx.bedtime, fx.bedtimeRule],
  [fx.focusSession, fx.focusSessionRule],
  [fx.breakTheLoop, fx.breakTheLoopRule],
  [fx.earnIt, fx.earnItRule],
  [fx.lockNow, fx.lockNowRule],
  [fx.askSomeone, fx.askSomeoneRule],
];

/** Drops fields whose value is the serde default, which Rust may leave out. */
function normal(value: unknown): unknown {
  return JSON.parse(JSON.stringify(value), (_, v) => (v && typeof v === 'object' && !Array.isArray(v) && 'do' in v && v.close === false ? { ...v, close: undefined } : v));
}

describe('template previews match the rules Rust builds', () => {
  for (const [template, rule] of pairs) {
    it(template.template, () => {
      const preview = previewRule(template, rule.id, rule.owner, fx.templateNow);
      expect(normal(preview)).toEqual(normal(rule));
    });
  }
});
