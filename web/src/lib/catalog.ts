// The default catalogue of services, categories and sections, taken at build
// time from crates/mast-catalog, which is what the service resolves against.
// Mappings added on the account (core/mapping events) change it; see
// `effectiveMembers`.

import raw from '../../../crates/mast-catalog/data/catalog.json';
import type { Label, Mapping, Matcher, RuleState, StoredEvent } from '../api/types';

interface RawService {
  category: string;
  apps: string[];
  domains: string[];
}

interface RawCatalog {
  version: number;
  services: Record<string, RawService>;
  sections: Record<string, string[]>;
  browsers: string[];
}

const catalog = raw as RawCatalog;

const SERVICE_NAMES: Record<string, string> = {
  youtube: 'YouTube',
  netflix: 'Netflix',
  twitch: 'Twitch',
  disney_plus: 'Disney+',
  prime_video: 'Prime Video',
  tiktok: 'TikTok',
  instagram: 'Instagram',
  facebook: 'Facebook',
  x: 'X',
  threads: 'Threads',
  bluesky: 'Bluesky',
  mastodon: 'Mastodon',
  reddit: 'Reddit',
  snapchat: 'Snapchat',
  pinterest: 'Pinterest',
  linkedin: 'LinkedIn',
  tumblr: 'Tumblr',
  hacker_news: 'Hacker News',
  whatsapp: 'WhatsApp',
  signal: 'Signal',
  telegram: 'Telegram',
  messenger: 'Messenger',
  discord: 'Discord',
  slack: 'Slack',
  spotify: 'Spotify',
  steam: 'Steam',
  amazon: 'Amazon',
  ebay: 'eBay',
  gmail: 'Gmail',
  maps: 'Maps',
  phone: 'Phone',
  clock: 'Clock',
};

/** `hacker_news` → `Hacker news`, for ids without a known name. */
function humanize(id: string): string {
  const text = id.replace(/[_-]+/g, ' ').trim();
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export function serviceName(id: string): string {
  return SERVICE_NAMES[id] ?? humanize(id);
}

/**
 * Categories are paths: `social/messaging` is under `social`, and a rule on
 * `social` covers it. Named by their last part, with the parent after it:
 * `Messaging (social)`.
 */
export function categoryName(id: string): string {
  const parts = id.split('/');
  const last = humanize(parts[parts.length - 1] ?? id);
  return parts.length > 1 ? `${last} (${parts.slice(0, -1).join(' / ').toLowerCase()})` : last;
}

/** The final segment name of a category path: `social/messaging` → `Messaging`. */
export function categoryShortName(id: string): string {
  const parts = id.split('/');
  return humanize(parts[parts.length - 1] ?? id);
}

/** The parent path of a nested category, or null for a top-level category. */
export function categoryParent(id: string): string | null {
  const slash = id.lastIndexOf('/');
  return slash > 0 ? id.slice(0, slash) : null;
}

/** Whether category `label` is `parent` or under it. */
export function categoryCovers(parent: string, label: string): boolean {
  return label === parent || label.startsWith(`${parent}/`);
}

export interface CategoryNode {
  path: string;
  name: string;
  children: CategoryNode[];
}

/** Every category from the catalogue plus any custom category paths from mappings, with every ancestor included. */
export function allCategories(changes: MappingChange[] = []): string[] {
  const set = new Set<string>(categories);
  for (const { mapping } of changes) {
    if ('category' in mapping.label) {
      const parts = mapping.label.category.split('/').filter(Boolean);
      for (let i = 0; i < parts.length; i += 1) {
        set.add(parts.slice(0, i + 1).join('/'));
      }
    }
  }
  return [...set].sort();
}

/** Organizes category paths (`social`, `social/messaging`) into a nested tree sorted by display name. */
export function categoryTree(paths: readonly string[]): CategoryNode[] {
  const nodes = new Map<string, CategoryNode>();
  const ensure = (path: string): CategoryNode => {
    let node = nodes.get(path);
    if (!node) {
      node = { path, name: categoryShortName(path), children: [] };
      nodes.set(path, node);
      const parent = categoryParent(path);
      if (parent) ensure(parent).children.push(node);
    }
    return node;
  };
  for (const p of paths) {
    if (p) ensure(p);
  }
  const sortNodes = (list: CategoryNode[]): CategoryNode[] => {
    list.sort((a, b) => a.name.localeCompare(b.name) || a.path.localeCompare(b.path));
    for (const n of list) sortNodes(n.children);
    return list;
  };
  const roots = [...nodes.values()].filter((n) => categoryParent(n.path) === null);
  return sortNodes(roots);
}

/** Direct child categories under `parent` in `paths`. */
export function subcategoriesOf(parent: string, paths: readonly string[]): string[] {
  return paths.filter((p) => categoryParent(p) === parent).sort((a, b) => categoryShortName(a).localeCompare(categoryShortName(b)));
}

export function sectionName(service: string, section: string): string {
  return `${serviceName(service)} ${humanize(section)}`;
}

export const services: string[] = Object.keys(catalog.services).sort((a, b) =>
  serviceName(a).localeCompare(serviceName(b)),
);

/** Every category the catalogue names, with each parent of a nested one. */
export const categories: string[] = [
  ...new Set(
    Object.values(catalog.services).flatMap((s) => s.category.split('/').map((_, i, parts) => parts.slice(0, i + 1).join('/'))),
  ),
].sort();

export function sectionsOf(service: string): string[] {
  return catalog.sections[service] ?? [];
}

export const servicesWithSections: string[] = Object.keys(catalog.sections).sort((a, b) =>
  serviceName(a).localeCompare(serviceName(b)),
);

export function isBrowser(app: string): boolean {
  return catalog.browsers.includes(app);
}

/** The service an app or domain belongs to in the default catalogue. */
export function serviceOf(member: { app?: string | null; domain?: string | null }): string | null {
  for (const [id, s] of Object.entries(catalog.services)) {
    if (member.app && s.apps.includes(member.app)) return id;
    if (member.domain && s.domains.some((d) => member.domain === d || member.domain!.endsWith(`.${d}`))) return id;
  }
  return null;
}

export function defaultCategoryOf(service: string): string | null {
  return catalog.services[service]?.category ?? null;
}

/** Known app ids, for suggestions. */
export const knownApps: string[] = Object.values(catalog.services).flatMap((s) => s.apps);
/** Known domains, for suggestions. */
export const knownDomains: string[] = Object.values(catalog.services).flatMap((s) => s.domains);

export function labelText(label: Label): string {
  return 'category' in label ? categoryName(label.category) : serviceName(label.service);
}

export function labelKey(label: Label): string {
  return 'category' in label ? `category:${label.category}` : `service:${label.service}`;
}

export type MemberKind = 'app' | 'domain' | 'service' | 'section';

export type Member =
  | { kind: 'app'; value: string }
  | { kind: 'domain'; value: string }
  | { kind: 'service'; value: string }
  | { kind: 'section'; service: string; section: string; value: string };

export function memberOf(matcher: Matcher): Member | null {
  if ('app' in matcher) return { kind: 'app', value: matcher.app };
  if ('domain' in matcher) return { kind: 'domain', value: matcher.domain };
  if ('service' in matcher) return { kind: 'service', value: matcher.service };
  if ('section' in matcher) {
    const { service, section } = matcher.section;
    return { kind: 'section', service, section, value: `${service}/${section}` };
  }
  return null;
}

export function memberMatcher(member: Member): Matcher {
  if (member.kind === 'app') return { app: member.value };
  if (member.kind === 'domain') return { domain: member.value };
  if (member.kind === 'section') return { section: { service: member.service, section: member.section } };
  return { service: member.value };
}

/** Latest category mapping for a known section (`service`/`section`), or null if unmapped/removed. */
export function sectionMappedCategories(service: string, section: string, changes: MappingChange[]): string[] {
  const active = new Map<string, boolean>();
  for (const { mapping } of changes) {
    if (!('category' in mapping.label) || !('section' in mapping.member)) continue;
    if (mapping.member.section.service !== service || mapping.member.section.section !== section) continue;
    active.set(mapping.label.category, mapping.op === 'add');
  }
  return [...active.entries()]
    .filter(([, on]) => on)
    .map(([cat]) => cat)
    .sort();
}

export function memberKey(member: Member): string {
  return `${member.kind}:${member.value}`;
}

/** A recorded mapping change with its time. */
export interface MappingChange {
  mapping: Mapping;
  event: StoredEvent;
}

export function mappingChanges(events: StoredEvent[]): MappingChange[] {
  return events
    .filter((e) => e.type === 'core/mapping')
    .map((event) => ({ event, mapping: event.data as Mapping }))
    .sort(
      (a, b) =>
        (a.event.received ?? a.event.time) - (b.event.received ?? b.event.time) ||
        a.event.id.localeCompare(b.event.id),
    );
}

/**
 * The members under a label: the catalogue's, plus members added on the
 * account, minus members removed, latest change winning. This is for
 * display; the service resolves with its own engine.
 */
export function effectiveMembers(label: Label, changes: MappingChange[]): Member[] {
  const members = new Map<string, Member>();
  if ('category' in label) {
    for (const [id, s] of Object.entries(catalog.services)) {
      if (categoryCovers(label.category, s.category)) members.set(`service:${id}`, { kind: 'service', value: id });
    }
  } else {
    const s = catalog.services[label.service];
    for (const app of s?.apps ?? []) members.set(`app:${app}`, { kind: 'app', value: app });
    for (const domain of s?.domains ?? []) members.set(`domain:${domain}`, { kind: 'domain', value: domain });
  }
  const key = labelKey(label);
  for (const { mapping } of changes) {
    if (labelKey(mapping.label) !== key) continue;
    const member = memberOf(mapping.member);
    if (!member) continue;
    if (mapping.op === 'add') members.set(memberKey(member), member);
    else members.delete(memberKey(member));
  }
  return [...members.values()];
}

function matcherNames(m: Matcher, label: Label): boolean {
  // A rule on `social` takes in `social/messaging` too.
  return 'category' in label ? 'category' in m && categoryCovers(m.category, label.category) : 'service' in m && m.service === label.service;
}

/**
 * The blocks in force or standing that take a label as part of their
 * target. Removing a member from that label makes each of them looser, so
 * the removal counts against each only after that block's retirement
 * delay (docs/spec.md, "Category and section mappings follow the same
 * rule"). Additions are instant.
 */
export function blocksUsing(label: Label, states: RuleState[]): RuleState[] {
  return states.filter(
    (s) =>
      s.rule.kind === 'block' &&
      s.retired === undefined &&
      !s.unreadable &&
      'any' in s.rule.target &&
      s.rule.target.any.some((m) => matcherNames(m, label)),
  );
}

/**
 * A domain as rules and mappings name it, from whatever was typed or
 * pasted: no scheme, path, port or `www.`, in lower case. A domain covers
 * its subdomains, so `www.` would only narrow it by accident.
 */
export function cleanDomain(text: string): string {
  return text
    .trim()
    .toLowerCase()
    .replace(/^[a-z]+:\/\//, '')
    .replace(/[/?#].*$/, '')
    .replace(/:\d+$/, '')
    .replace(/^www\./, '')
    .replace(/\.$/, '');
}
