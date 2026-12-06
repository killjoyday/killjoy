import { describe, expect, it } from 'vitest';
import { blocksUsing, effectiveMembers, mappingChanges } from './catalog';
import type { RuleState, StoredEvent } from '../api/types';

function state(id: string, kind: 'block' | 'allow', target: RuleState['rule']['target'], extra: Partial<RuleState> = {}): RuleState {
  return { rule: { id, kind, owner: 'p', subject: 'p', target }, event: `e_${id}`, in_force: true, ...extra };
}

function mapping(op: 'add' | 'remove', member: object, label: object, received: number): StoredEvent {
  return { id: `e${received}`, stream: 's', stream_class: 'rules', sender: 'c', type: 'core/mapping', time: received, received, data: { op, member, label }, trusted: true };
}

describe('blocksUsing', () => {
  it('finds standing blocks that target the label', () => {
    const states = [
      state('a', 'block', { any: [{ category: 'video' }] }),
      state('b', 'allow', { any: [{ category: 'video' }] }),
      state('c', 'block', { any: [{ category: 'social' }] }),
      state('d', 'block', { any: [{ category: 'video' }] }, { retired: 5 }),
      state('e', 'block', { all_except: [{ category: 'video' }] }),
    ];
    expect(blocksUsing({ category: 'video' }, states).map((s) => s.rule.id)).toEqual(['a']);
  });
});

describe('effectiveMembers', () => {
  it('applies the latest change for each member', () => {
    const changes = mappingChanges([
      mapping('add', { domain: 'nebula.tv' }, { category: 'video' }, 2),
      mapping('remove', { service: 'youtube' }, { category: 'video' }, 1),
      mapping('add', { service: 'youtube' }, { category: 'video' }, 3),
    ]);
    const keys = effectiveMembers({ category: 'video' }, changes).map((m) => `${m.kind}:${m.value}`);
    expect(keys).toContain('domain:nebula.tv');
    expect(keys).toContain('service:youtube');
  });
});
