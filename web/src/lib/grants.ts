// Plain-language readings of client access (grants).
//
// `describeGrantCapabilities` mirrors `GrantSummary::describe_capabilities` in
// `crates/mast-api/src/types.rs`, verified by `grants.test.ts` against the
// Rust-generated fixtures in `fixtures.gen.ts`.

import type { ClientKind, DeviceInfo, GrantSummary, StreamClass, TimeMs } from '../api/types';
import { durationWords, list, relative, when } from './format';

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
