import { describe, expect, it } from 'vitest';
import {
  allCategories,
  blocksUsing,
  categories,
  categoryCovers,
  categoryName,
  categoryParent,
  categoryShortName,
  categoryTree,
  cleanDomain,
  effectiveMembers,
  mappingChanges,
  memberMatcher,
  memberOf,
  sectionMappedCategories,
  sectionsOf,
  serviceName,
  serviceOf,
} from './catalog';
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

  it('read a category that moved by its path today', () => {
    expect(categoryCovers('messaging', 'social/messaging')).toBe(true);
    expect(categoryCovers('social', 'messaging')).toBe(true);
    expect(categoryCovers('messaging', 'social')).toBe(false);
  });

  it('put a subcategory\'s services under its parent, and its blocks', () => {
    const members = effectiveMembers({ category: 'social' }, []).map((m) => m.value);
    expect(members).toContain('whatsapp');
    expect(members).toContain('instagram');
    const states = [state('a', 'block', { any: [{ category: 'social' }] })];
    expect(blocksUsing({ category: 'social/messaging' }, states).map((s) => s.rule.id)).toEqual(['a']);
  });

  it('builds a nested tree with children under their parent', () => {
    const tree = categoryTree(allCategories());
    const social = tree.find((n) => n.path === 'social');
    expect(social).toBeDefined();
    expect(social!.name).toBe('Social');
    expect(social!.children.map((c) => [c.path, c.name])).toEqual([
      ['social/forums', 'Forums'],
      ['social/messaging', 'Messaging'],
    ]);
    expect(tree.some((n) => n.path === 'social/messaging')).toBe(false);
    expect(categoryParent('social/messaging')).toBe('social');
    expect(categoryParent('social')).toBeNull();
    expect(categoryShortName('social/messaging')).toBe('Messaging');
  });

  it('includes custom nested category paths from mappings in the tree', () => {
    const changes = mappingChanges([
      mapping('add', { section: { service: 'youtube', section: 'shorts' } }, { category: 'video/short-form' }, 10),
    ]);
    const tree = categoryTree(allCategories(changes));
    const video = tree.find((n) => n.path === 'video');
    expect(video?.children.map((c) => c.path)).toEqual(['video/live', 'video/short-form', 'video/streaming']);
  });
});

describe('section mappings', () => {
  it('round-trips section matchers and tracks adds and removals', () => {
    const matcher = { section: { service: 'youtube', section: 'shorts' } };
    const member = memberOf(matcher);
    expect(member).toEqual({ kind: 'section', service: 'youtube', section: 'shorts', value: 'youtube/shorts' });
    expect(memberMatcher(member!)).toEqual(matcher);

    const changes = mappingChanges([
      mapping('add', matcher, { category: 'social' }, 1),
      mapping('add', { section: { service: 'instagram', section: 'reels' } }, { category: 'video' }, 2),
      mapping('remove', { section: { service: 'instagram', section: 'reels' } }, { category: 'video' }, 3),
    ]);
    expect(effectiveMembers({ category: 'social' }, changes).some((m) => m.kind === 'section' && m.value === 'youtube/shorts')).toBe(true);
    expect(effectiveMembers({ category: 'video' }, changes).some((m) => m.kind === 'section' && m.value === 'instagram/reels')).toBe(false);
    expect(sectionMappedCategories('youtube', 'shorts', changes)).toEqual(['social']);
    expect(sectionMappedCategories('instagram', 'reels', changes)).toEqual([]);
    expect(sectionsOf('youtube')).toContain('shorts');
  });
});

describe('the catalogue as the service reads it', () => {
  it('names services and categories from the data', () => {
    expect(serviceName('disney_plus')).toBe('Disney+');
    expect(serviceName('made_up_thing')).toBe('Made up thing');
    expect(categoryName('ai')).toBe('AI');
    expect(categoryName('games/launchers')).toBe('Launchers and stores (games)');
    expect(categoryName('custom/thing')).toBe('Thing (custom)');
  });

  it('finds a service by any platform id, as Rust does', () => {
    expect(serviceOf({ app: 'com.spotify.music' })).toBe('spotify');
    expect(serviceOf({ app: 'com.spotify.Client' })).toBe('spotify');
    expect(serviceOf({ app: 'SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify' })).toBe('spotify');
    expect(serviceOf({ app: 'org.example.unknown' })).toBeNull();
  });

  it('takes the nearest domain entry, and the domain over the app', () => {
    expect(serviceOf({ domain: 'music.amazon.com' })).toBe('amazon_music');
    expect(serviceOf({ domain: 'www.amazon.com' })).toBe('amazon');
    expect(serviceOf({ domain: 'WWW.YouTube.com.' })).toBe('youtube');
    expect(serviceOf({ domain: 'notyoutube.com' })).toBeNull();
    expect(serviceOf({ app: 'firefox', domain: 'm.youtube.com' })).toBe('youtube');
  });

  it('keeps every category of the first catalogue', () => {
    for (const c of ['video', 'social', 'social/messaging', 'news', 'work', 'music', 'games', 'shopping', 'mail', 'navigation', 'essential']) {
      expect(categories).toContain(c);
    }
  });
});

// Third review: a category name is whatever a mapping says, and an admitted
// agent can map into one named after an Object property. Looking it up in a
// plain object returned a function and the screen threw while rendering.
describe('categories named after Object properties', () => {
  it('are read as themselves', () => {
    for (const name of ['constructor', 'toString', '__proto__', 'hasOwnProperty']) {
      expect(categoryCovers(name, name)).toBe(true);
      expect(categoryCovers(name, `${name}/x`)).toBe(true);
      expect(categoryCovers('games', name)).toBe(false);
    }
  });
});
