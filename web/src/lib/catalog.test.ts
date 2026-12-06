import { describe, expect, it } from 'vitest';
import { blocksUsing, categories, categoryCovers, categoryName, cleanDomain, effectiveMembers, mappingChanges } from './catalog';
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

describe('cleanDomain', () => {
  it('reduces a pasted address to the domain', () => {
    expect(cleanDomain(' https://www.YouTube.com:443/watch?v=1 ')).toBe('youtube.com');
    expect(cleanDomain('news.ycombinator.com/item')).toBe('news.ycombinator.com');
    expect(cleanDomain('example.org.')).toBe('example.org');
  });
});

describe('nested categories', () => {
  it('are paths, named by their last part', () => {
    expect(categoryCovers('social', 'social/messaging')).toBe(true);
    expect(categoryCovers('social', 'socialite')).toBe(false);
    expect(categoryName('social/messaging')).toBe('Messaging (social)');
    expect(categories).toContain('social');
    expect(categories).toContain('social/messaging');
  });

  it('put a subcategory\'s services under its parent, and its blocks', () => {
    const members = effectiveMembers({ category: 'social' }, []).map((m) => m.value);
    expect(members).toContain('whatsapp');
    expect(members).toContain('instagram');
    const states = [state('a', 'block', { any: [{ category: 'social' }] })];
    expect(blocksUsing({ category: 'social/messaging' }, states).map((s) => s.rule.id)).toEqual(['a']);
  });
});
