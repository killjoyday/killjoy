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

/** Whether category `label` is `parent` or under it. */
export function categoryCovers(parent: string, label: string): boolean {
  return label === parent || label.startsWith(`${parent}/`);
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

export const servicesWithSections: string[] = Object.keys(catalog.sections);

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

export type MemberKind = 'app' | 'domain' | 'service';

export interface Member {
  kind: MemberKind;
  value: string;
}

export function memberOf(matcher: Matcher): Member | null {
  if ('app' in matcher) return { kind: 'app', value: matcher.app };
  if ('domain' in matcher) return { kind: 'domain', value: matcher.domain };
  if ('service' in matcher) return { kind: 'service', value: matcher.service };
  return null;
}

export function memberMatcher(member: Member): Matcher {
  if (member.kind === 'app') return { app: member.value };
  if (member.kind === 'domain') return { domain: member.value };
  return { service: member.value };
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
    .sort((a, b) => (a.event.received ?? a.event.time) - (b.event.received ?? b.event.time));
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
