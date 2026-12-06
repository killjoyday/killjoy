// What this page may do. The dashboard a device serves may do everything its
// device may, so `rights` stays null there. The web app is a client of the
// account with a grant a device issued, and sets `rights` from it, so that
// screens can say what is out of reach before the person tries.

import { signal } from '@preact/signals';
import type { ClientId, NewRule, RetireTerms, RuleKind, Template } from '../api/types';
import { durationWords } from '../lib/format';

export interface Rights {
  /** `null`: may not add blocks. Otherwise the cap on their retirement delay (`null` cap: none). */
  addBlock: { maxRetireMs: number | null } | null;
  addAllow: boolean;
  retire: boolean;
  /** Changing what is in a category needs blocks with no cap and allows. */
  map: boolean;
  /** Whether it has a stream of its own, where proposals go. */
  propose: boolean;
  /** Whether it may append to the rules stream, which every rule change needs. */
  appendRules: boolean;
  /** Devices whose usage detail it may read. */
  detail: ClientId[];
  /** Whether it may read the rules stream. */
  readRules: boolean;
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

/** Why this page may not change a category, or null if it may. */
export function mapProblem(): string | null {
  const r = rights.value;
  if (!r) return null;
  if (!r.appendRules || !r.map) return 'This browser may not change categories: that needs the right to add blocks with no cap and allows.';
  return null;
}

/**
 * Asking the person, on a device, for what the grant doesn't allow. Set by
 * the web app when its grant gives it a stream to file proposals in.
 */
export const proposals: {
  rule: ((rule: NewRule | Template) => Promise<unknown>) | null;
  retire: ((id: string) => Promise<unknown>) | null;
} = { rule: null, retire: null };
