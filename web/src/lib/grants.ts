// Plain-language readings of client access (grants).
//
// `describeGrantCapabilities` mirrors `GrantSummary::describe_capabilities` in
// `crates/killjoy-api/src/types.rs`, verified by `grants.test.ts` against the
// Rust-generated fixtures in `fixtures.gen.ts`.

import type { ClientKind, DeviceInfo, GrantSpec, GrantSummary, RuleCaps, StreamClass, TimeMs } from '../api/types';
import { durationWords, list, relative, when } from './format';
import { DAY, HOUR } from './time';

export const STREAM_CLASS_ORDER: readonly StreamClass[] = ['summary', 'rules', 'detail', 'state', 'ext'];

export const STREAM_CLASS_NAMES: Record<StreamClass, string> = {
  summary: 'daily totals',
  rules: 'rules',
  detail: 'detailed usage',
  state: 'device status',
  ext: 'app and agent events',
};

export function canonicalStreamClasses(classes: readonly StreamClass[] | undefined): StreamClass[] {
  if (!classes || classes.length === 0) return [];
  const set = new Set(classes);
  return STREAM_CLASS_ORDER.filter((c) => set.has(c));
}

/**
 * Plain-language reading of what a grant allows, excluding expiry. Matches
 * `GrantSummary::describe_capabilities` in Rust character for character.
 */
export function describeGrantCapabilities(kind: ClientKind, grant: GrantSummary): string {
  if (kind === 'device' && grant.issue) {
    return 'Full device access.';
  }
  const sentences: string[] = [];

  const readClasses = canonicalStreamClasses(grant.read);
  if (readClasses.length === 0) {
    sentences.push('Can’t read your data.');
  } else {
    sentences.push(`Can read ${list(readClasses.map((c) => STREAM_CLASS_NAMES[c]))}.`);
  }

  const canExt = (grant.write ?? []).includes('ext');
  const rules = grant.rules;
  const addBlock = rules?.add_block;
  const addAllow = rules?.add_allow ?? false;
  const retire = rules?.retire ?? false;
  const hasAnyRuleRight = addBlock !== undefined || addAllow || retire;

  if (!hasAnyRuleRight) {
    sentences.push(canExt ? 'Can add its own events and propose changes.' : 'Can’t add events.');
    sentences.push('Can’t change rules directly.');
  } else {
    const can: string[] = [];
    if (canExt) {
      can.push('add its own events');
      can.push('propose changes');
    }
    if (addBlock !== undefined) {
      if (addBlock.max_retire_ms === null) {
        can.push('add blocks with any retirement delay');
      } else if (addBlock.max_retire_ms === 0) {
        can.push('add blocks with no retirement delay');
      } else {
        can.push(`add blocks (up to ${durationWords(addBlock.max_retire_ms)} to retire)`);
      }
    }
    if (addAllow) can.push('add allows');
    if (retire) can.push('start removing rules');
    sentences.push(`Can ${list(can)}.`);

    const cant: string[] = [];
    if (addBlock === undefined) cant.push('add blocks');
    if (!addAllow) cant.push(addBlock === undefined ? 'allows' : 'add allows');
    if (!retire) cant.push('start removing rules');
    if (cant.length > 0) {
      sentences.push(`Can’t ${list(cant, 'or')}.`);
    }
  }

  return sentences.join(' ');
}

/** Expiry sentence for a grant, or null when it doesn't expire and `showNever` is false. */
export function describeGrantExpiry(
  expiresAt: TimeMs | undefined,
  zone: string,
  now: TimeMs,
  showNever = false,
): string | null {
  if (expiresAt === undefined) {
    return showNever ? 'Does not expire.' : null;
  }
  if (expiresAt <= now) {
    return `Access expired ${when(expiresAt, zone, now)}.`;
  }
  return `Expires ${when(expiresAt, zone, now)} (${relative(expiresAt, now)}).`;
}

/** Full plain-language statement of a grant, including expiry when present (or always when `showNever`). */
export function describeGrant(
  kind: ClientKind,
  grant: GrantSummary,
  zone: string,
  now: TimeMs,
  showNever = false,
): string {
  const base = describeGrantCapabilities(kind, grant);
  const exp = describeGrantExpiry(grant.expires_at, zone, now, showNever);
  return exp ? `${base} ${exp}` : base;
}

/** Whether an inactive client expired vs was revoked. */
export function inactiveReason(d: DeviceInfo, now: TimeMs): 'expired' | 'removed' | null {
  if (d.valid) return null;
  if (d.grant?.expires_at !== undefined && d.grant.expires_at <= now) return 'expired';
  return 'removed';
}

// ---------------------------------------------------------------------------
// Admitting an app or agent: presets, draft state, validation and normalization

export type ExpiryPreset = 'never' | '24h' | '7d' | '30d' | '90d' | 'custom';

export interface GrantDraft {
  read: StreamClass[];
  writeRules: boolean;
  addBlock: boolean;
  blockCapMode: 'capped' | 'uncapped';
  blockCapMs: number;
  addAllow: boolean;
  retire: boolean;
  expiry: ExpiryPreset;
  customExpiryMs: number;
}

export interface GrantPreset {
  id: string;
  label: string;
  summary: string;
  draft: GrantDraft;
}

const BASE_DRAFT: GrantDraft = {
  read: [],
  writeRules: false,
  addBlock: false,
  blockCapMode: 'capped',
  blockCapMs: DAY,
  addAllow: false,
  retire: false,
  expiry: 'never',
  customExpiryMs: 7 * DAY,
};

export const APP_PRESETS: GrantPreset[] = [
  {
    id: 'events_only',
    label: 'Send events only',
    summary: 'Add its own events and propose changes; can’t read your data or change rules.',
    draft: { ...BASE_DRAFT },
  },
  {
    id: 'totals_and_events',
    label: 'Read daily totals & send events',
    summary: 'Read daily totals, add its own events and propose changes.',
    draft: { ...BASE_DRAFT, read: ['summary'] },
  },
];

export const AGENT_PRESETS: GrantPreset[] = [
  {
    id: 'read_propose',
    label: 'Read & propose only',
    summary: 'Read daily totals and rules, and propose changes for you to confirm.',
    draft: { ...BASE_DRAFT, read: ['summary', 'rules'] },
  },
  {
    id: 'coach',
    label: 'Coach (blocks up to 1 day)',
    summary: 'Read daily totals and rules, and add blocks that retire within 1 day. Expires in 30 days.',
    draft: {
      ...BASE_DRAFT,
      read: ['summary', 'rules'],
      writeRules: true,
      addBlock: true,
      blockCapMode: 'capped',
      blockCapMs: DAY,
      expiry: '30d',
    },
  },
  {
    id: 'coach_detail',
    label: 'Detailed coach',
    summary: 'Also read detailed usage (apps, sites and opens), and add blocks up to 1 day. Expires in 30 days.',
    draft: {
      ...BASE_DRAFT,
      read: ['summary', 'rules', 'detail'],
      writeRules: true,
      addBlock: true,
      blockCapMode: 'capped',
      blockCapMs: DAY,
      expiry: '30d',
    },
  },
];

export function presetsFor(kind: 'app' | 'agent'): GrantPreset[] {
  return kind === 'app' ? APP_PRESETS : AGENT_PRESETS;
}

export function defaultDraft(kind: 'app' | 'agent'): GrantDraft {
  const first = presetsFor(kind)[0]!.draft;
  return { ...first, read: [...first.read] };
}

export function hasRuleRights(d: GrantDraft): boolean {
  return d.addBlock || d.addAllow || d.retire;
}

export function draftExpiryMs(d: GrantDraft): number | null {
  switch (d.expiry) {
    case 'never':
      return null;
    case '24h':
      return 24 * HOUR;
    case '7d':
      return 7 * DAY;
    case '30d':
      return 30 * DAY;
    case '90d':
      return 90 * DAY;
    case 'custom':
      return d.customExpiryMs;
  }
}

export function matchingPreset(kind: 'app' | 'agent', d: GrantDraft): string {
  const readKey = canonicalStreamClasses(d.read).join(',');
  for (const p of presetsFor(kind)) {
    const pd = p.draft;
    const sameRead = canonicalStreamClasses(pd.read).join(',') === readKey;
    const sameRules =
      pd.addBlock === d.addBlock &&
      pd.addAllow === d.addAllow &&
      pd.retire === d.retire &&
      (!d.addBlock || (pd.blockCapMode === d.blockCapMode && (d.blockCapMode === 'uncapped' || pd.blockCapMs === d.blockCapMs)));
    const sameWrite = (pd.writeRules || hasRuleRights(pd)) === (d.writeRules || hasRuleRights(d));
    const sameExpiry = pd.expiry === d.expiry && (d.expiry !== 'custom' || pd.customExpiryMs === d.customExpiryMs);
    if (sameRead && sameRules && sameWrite && sameExpiry) return p.id;
  }
  return 'custom';
}

/** Matches what `killjoy pair accept` and `Node::accept_pairing` refuse. */
export function validateGrantDraft(d: GrantDraft): string | null {
  if (d.addBlock && d.blockCapMode === 'capped') {
    if (!Number.isFinite(d.blockCapMs) || d.blockCapMs < 0) {
      return 'The longest block retirement delay must be zero or longer.';
    }
  }
  if (d.expiry === 'custom') {
    if (!Number.isFinite(d.customExpiryMs) || d.customExpiryMs <= 0) {
      return 'Expiry must be in the future.';
    }
  }
  return null;
}

export function draftToSpec(d: GrantDraft, now: TimeMs): GrantSpec {
  const read = canonicalStreamClasses(d.read);
  const rulesEnabled = hasRuleRights(d);
  const write: StreamClass[] = rulesEnabled || d.writeRules ? ['rules', 'ext'] : ['ext'];
  const rules: RuleCaps | undefined = rulesEnabled
    ? {
        ...(d.addBlock ? { add_block: { max_retire_ms: d.blockCapMode === 'capped' ? Math.round(d.blockCapMs) : null } } : {}),
        add_allow: d.addAllow,
        retire: d.retire,
      }
    : undefined;
  const expMs = draftExpiryMs(d);
  return {
    ...(read.length > 0 ? { read } : {}),
    write,
    ...(rules ? { rules } : {}),
    ...(expMs !== null ? { expires_at: now + Math.round(expMs) } : {}),
  };
}

/** Normalizes a `GrantSpec` to the effective `GrantSummary`, matching `GrantSummary::from_spec`. */
export function normalizeGrantSpec(spec: GrantSpec): GrantSummary {
  const read = canonicalStreamClasses(spec.read);
  const writeSet = new Set<StreamClass>(spec.write ?? []);
  writeSet.add('ext');
  const hasRules = Boolean(spec.rules && (spec.rules.add_block !== undefined || spec.rules.add_allow || spec.rules.retire));
  if (hasRules) writeSet.add('rules');
  const write = canonicalStreamClasses([...writeSet]);
  return {
    ...(read.length > 0 ? { read } : {}),
    ...(write.length > 0 ? { write } : {}),
    ...(hasRules && spec.rules ? { rules: spec.rules } : {}),
    ...(spec.expires_at !== undefined ? { expires_at: spec.expires_at } : {}),
  };
}

