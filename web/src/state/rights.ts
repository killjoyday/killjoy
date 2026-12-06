// What this page may do. The dashboard a device serves may do everything its
// device may, so `rights` stays null there. The web app is a client of the
// account with a grant a device issued, and sets `rights` from it, so that
// screens can say what is out of reach before the person tries.

import { signal } from '@preact/signals';
import type { ClientId, Mapping, NewRule, RetireTerms, RuleKind, Template } from '../api/types';
import { durationWords } from '../lib/format';

export interface Rights {
  /** `null`: may not add blocks. Otherwise the cap on their retirement delay (`null` cap: none). */
  addBlock: { maxRetireMs: number | null } | null;
  addAllow: boolean;
  retire: boolean;
  /** Adding to a category or service: needs the right to add blocks. */
  mapAdd: boolean;
  /** Taking something out of one: needs the right to add allows. */
  mapRemove: boolean;
  /** Whether it has a stream of its own, where proposals go. */
  propose: boolean;
  /** Whether it may append to the rules stream, which every rule change needs. */
  appendRules: boolean;
  /** Devices whose usage detail it may read. */
  detail: ClientId[];
  /** Whether it may read the rules stream. */
  readRules: boolean;
  /** Whether it may read other apps' and agents' streams, where their proposals are. */
  readOthers: boolean;
  /** Whether it may read devices' heartbeats and contributions. */
  readState: boolean;
  /** When the grant ends. */
  expiresAt: number | null;
  /** The grant in a few plain lines. */
  describe: string;
}

export const rights = signal<Rights | null>(null);

/** Why this page may not add a rule like this, or null if it may. */
export function addProblem(rule: { kind: RuleKind; retire?: RetireTerms }): string | null {
  const r = rights.value;
  if (!r) return null;
  if (!r.appendRules) return 'This browser may not change rules.';
  if (rule.kind === 'allow') return r.addAllow ? null : 'This browser may not add allows.';
  if (!r.addBlock) return 'This browser may not add blocks.';
  const cap = r.addBlock.maxRetireMs;
  if (cap === null) return null;
  const limit = `This browser may only add blocks that can be retired within ${durationWords(cap)}`;
  const terms = rule.retire ?? {};
  const delay = terms.delay_ms ?? 0;
  if (delay > cap) return `${limit}; this one takes ${durationWords(delay)}.`;
  if (terms.not_before !== undefined) return `${limit}, and not ones that can’t be retired before a set time.`;
  if (terms.approver !== undefined) return `${limit}, and not ones that need someone’s approval to retire.`;
  return null;
}

/** Why this page may not start or cancel a retirement, or null if it may. */
export function retireProblem(): string | null {
  const r = rights.value;
  if (!r) return null;
  if (!r.appendRules || !r.retire) return 'This browser may not retire rules.';
  return null;
}

/**
 * Why this page may not change a category, or null if it may: adding needs
 * the right to add blocks, taking out the right to add allows. With no `op`,
 * what it may not do of either.
 */
export function mapProblem(op?: 'add' | 'remove'): string | null {
  const r = rights.value;
  if (!r) return null;
  if (!r.appendRules) return 'This browser may not change categories.';
  const add = 'This browser may not add to categories: that needs the right to add blocks.';
  const remove = 'This browser may not take things out of categories: that needs the right to add allows.';
  if (op === 'add') return r.mapAdd ? null : add;
  if (op === 'remove') return r.mapRemove ? null : remove;
  if (!r.mapAdd && !r.mapRemove) return 'This browser may not change categories: adding needs the right to add blocks, and taking out the right to add allows.';
  return !r.mapAdd ? add : !r.mapRemove ? remove : null;
}

/**
 * When this page may add to categories only under a cap: what that means.
 * A capped addition counts only for blocks the browser could add itself.
 */
export function mapCapNote(): string | null {
  const r = rights.value;
  if (!r || !r.mapAdd || !r.appendRules) return null;
  const cap = r.addBlock?.maxRetireMs;
  if (cap === null || cap === undefined) return null;
  return `An addition from this browser counts only for blocks that can be retired within ${durationWords(cap)}; blocks with longer terms ignore it unless a device makes the same change.`;
}

/**
 * Asking the person, on a device, for what the grant doesn't allow. Set by
 * the web app when its grant gives it a stream to file proposals in.
 */
export const proposals: {
  rule: ((rule: NewRule | Template) => Promise<unknown>) | null;
  retire: ((id: string) => Promise<unknown>) | null;
  mapping: ((mapping: Mapping) => Promise<unknown>) | null;
} = { rule: null, retire: null, mapping: null };
