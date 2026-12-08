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

/** Why this page can't add a rule like this, or null if it can. */
export function addProblem(rule: { kind: RuleKind; retire?: RetireTerms }): string | null {
  const r = rights.value;
  if (!r) return null;
  if (!r.appendRules) return 'This browser can’t change rules directly.';
  if (rule.kind === 'allow') return r.addAllow ? null : 'This browser can’t add allow rules directly.';
  if (!r.addBlock) return 'This browser can’t add blocks directly.';
  const cap = r.addBlock.maxRetireMs;
  if (cap === null) return null;
  const limit = `This browser can only add blocks with a removal delay of ${durationWords(cap)} or less`;
  const terms = rule.retire ?? {};
  const delay = terms.delay_ms ?? 0;
  if (delay > cap) return `${limit}; this one takes ${durationWords(delay)}.`;
  if (terms.not_before !== undefined) return `${limit}, and not blocks locked until a fixed date.`;
  if (terms.approver !== undefined) return `${limit}, and not blocks that require someone else’s approval to remove.`;
  return null;
}

/** Why this page can't start or cancel a removal, or null if it can. */
export function retireProblem(): string | null {
  const r = rights.value;
  if (!r) return null;
  if (!r.appendRules || !r.retire) return 'This browser can’t remove rules directly.';
  return null;
}

/**
 * Why this page can't change a category, or null if it can: adding needs
 * the right to add blocks, taking out the right to add allows. With no `op`,
 * a short summary of what's restricted.
 */
export function mapProblem(op?: 'add' | 'remove'): string | null {
  const r = rights.value;
  if (!r) return null;
  if (!r.appendRules) return 'This browser can’t change categories directly.';
  const add = 'This browser can’t add to categories directly.';
  const remove = 'This browser can’t remove items from categories directly (that requires permission to loosen blocks).';
  if (op === 'add') return r.mapAdd ? null : add;
  if (op === 'remove') return r.mapRemove ? null : remove;
  if (!r.mapAdd && !r.mapRemove) return 'This browser can’t change categories directly.';
  if (r.mapAdd && !r.mapRemove) {
    return 'You can add apps and websites to categories here. Removing items requires approving a request on one of your devices.';
  }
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
  return `Items added from this browser apply to blocks with a removal delay of ${durationWords(cap)} or less. For longer blocks, make the change on a device.`;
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
