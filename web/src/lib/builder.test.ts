import { describe, expect, it } from 'vitest';
import * as fx from '../api/fixtures.gen';
import type { Rule } from '../api/types';
import {
  addChild,
  addToRoot,
  draftIssues,
  draftToRule,
  emptyDraft,
  item,
  move,
  newCondition,
  removeNode,
  ruleToDraft,
  sectionForMessage,
  unwrapNode,
  wrapNode,
} from './builder';

function strip(rule: Rule): Omit<Rule, 'id' | 'owner' | 'subject'> {
  const { id: _id, owner: _owner, subject: _subject, ...rest } = rule;
  return rest;
}

describe('draft and rule', () => {
  it('round-trips every demo rule and the full fixture', () => {
    const all = [...fx.rules.rules.map((r) => r.rule), fx.ruleAdded.rule];
    for (const rule of all) {
      const back = draftToRule(ruleToDraft(rule));
      const expected = strip(rule);
      // Allows carry no retire terms; everything else comes back the same.
      if (rule.kind === 'allow') delete expected.retire;
      expect(back).toEqual(expected);
    }
  });

  it('builds a nested rule', () => {
    const d = emptyDraft('block');
    d.name = 'Evenings';
    d.matchers = [item({ category: 'video' }), item({ section: { service: 'youtube', section: 'shorts' } })];
    const schedule = newCondition('schedule');
    const any = newCondition('any');
    const context = newCondition('context');
    d.when = addToRoot(addToRoot(d.when, schedule), any);
    d.when = addChild(d.when, any.id, context);
    d.when = wrapNode(d.when, context.id, 'not');
    d.actions = [item({ do: 'wait', seconds: 30 }), item({ do: 'block', close: true })];
    d.actions = move(d.actions, 1, -1);
    const rule = draftToRule(d);
    expect(rule.when).toEqual({
      all: [
        { schedule: { start: 1320, end: 420 } },
        { any: [{ not: { context: { key: 'location', is: 'work' } } }] },
      ],
    });
    expect(rule.action).toEqual([{ do: 'block', close: true }, { do: 'wait', seconds: 30 }]);
    expect(rule.retire).toEqual({ delay_ms: 86_400_000 });
    expect(rule.target).toEqual({ any: [{ category: 'video' }, { section: { service: 'youtube', section: 'shorts' } }] });
  });

  it('unwraps and removes nodes', () => {
    const c = newCondition('context');
    let tree = wrapNode(c, c.id, 'not');
    expect(tree.kind).toBe('not');
    tree = unwrapNode(tree, tree.id);
    expect(tree).toEqual(c);
    expect(removeNode(tree, c.id).kind).toBe('always');
  });

  it('leaves allows without actions or retire terms', () => {
    const d = emptyDraft('allow');
    d.matchers = [item({ service: 'maps' })];
    const rule = draftToRule(d);
    expect(rule.action).toBeUndefined();
    expect(rule.retire).toBeUndefined();
    expect(rule.unless).toBeUndefined();
  });
});

describe('issues', () => {
  it('catches what the form can see', () => {
    const d = emptyDraft('block');
    d.actions = [];
    const group = newCondition('any');
    d.when = group;
    d.hasExit = true;
    d.exit = newCondition('always');
    d.approver = 'bob';
    const sections = draftIssues(d).map((i) => i.section);
    expect(sections).toEqual(['target', 'when', 'actions', 'exit', 'retire']);
    expect(draftIssues(d)[1]!.node).toBe(group.id);
  });

  it('allows everything-except with no exceptions', () => {
    const d = emptyDraft('block');
    d.targetMode = 'all_except';
    expect(draftIssues(d)).toEqual([]);
  });

  it('places service errors', () => {
    expect(sectionForMessage('a block needs at least one action')).toBe('actions');
    expect(sectionForMessage('day_resets must be a minute of the day')).toBe('time');
    expect(sectionForMessage('a between window must end after it starts')).toBe('when');
    expect(sectionForMessage('malformed rule: unknown variant `bogus`')).toBe('rule');
  });
});
