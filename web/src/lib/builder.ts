// The rule builder's model: a draft shaped for editing (every node has an id
// so the form can be keyed, durations are plain milliseconds), and the
// conversions between drafts and rules.
//
// The service is the judge of whether a rule is valid (`Rule::validate`);
// `draftIssues` only catches what a form can see at once, such as an empty
// target, so the person isn't told about it only when saving.

import type {
  Action,
  Aggregate,
  Cmp,
  Condition,
  Matcher,
  NewRule,
  RetireEvent,
  Rule,
  RuleKind,
  Scope,
  SilencePolicy,
  Source,
  Target,
  TimeMs,
  Window,
} from '../api/types';

let counter = 0;
export function newId(): string {
  counter += 1;
  return `n${counter}`;
}

export type SourceDraft =
  | { kind: 'target_seconds' | 'target_opens' | 'target_items' }
  | { kind: 'events'; type: string; from: string; field: string; matching: [string, string][] };

export type WindowDraft = { kind: 'day' | 'week' | 'hour' | 'session' } | { kind: 'rolling'; ms: number };

export type CondNode =
  | { id: string; kind: 'always' }
  | { id: string; kind: 'all' | 'any'; children: CondNode[] }
  | { id: string; kind: 'not'; child: CondNode }
  | {
      id: string;
      kind: 'aggregate';
      source: SourceDraft;
      target?: Target;
      window: WindowDraft;
      scope: Scope;
      cmp: Cmp;
      /** In the source's unit: seconds for time, a count otherwise. */
      value: number;
    }
  | { id: string; kind: 'schedule'; days: number[]; start: number; end: number }
  | { id: string; kind: 'between'; from: TimeMs; to: TimeMs }
  | { id: string; kind: 'context'; key: string; is: string; failClosed?: boolean }
  | { id: string; kind: 'device'; mode: 'client' | 'platform'; value: string }
  | { id: string; kind: 'place'; name: string; scope: Scope };

export type CondKind = CondNode['kind'];
export type ExitKind = 'custom' | 'passes' | 'ask';

const BASE32_ALPHABET = 'abcdefghijklmnopqrstuvwxyz234567';

export function generateRuleId(): string {
  const bytes = new Uint8Array(26);
  if (typeof globalThis.crypto?.getRandomValues === 'function') {
    globalThis.crypto.getRandomValues(bytes);
  } else {
    for (let i = 0; i < bytes.length; i += 1) {
      bytes[i] = Math.floor(Math.random() * 256);
    }
  }
  let id = 'r_';
  for (let i = 0; i < bytes.length; i += 1) {
    id += BASE32_ALPHABET[bytes[i]! & 31];
  }
  return id;
}

export interface Item<T> {
  id: string;
  value: T;
}

export interface Draft {
  kind: RuleKind;
  name: string;
  /** Optional preset rule id when a pass/ask exit binds to the rule's own id. */
  ruleId?: string;
  targetMode: 'any' | 'all_except';
  matchers: Item<Matcher>[];
  when: CondNode;
  hasExit: boolean;
  exitKind: ExitKind;
  wayOpensMinutes: number;
  wayWaitMinutes: number;
  wayCapCount: number;
  wayCapPer: 'day' | 'week';
  exit: CondNode;
  /** null: lifted only while the exit holds. */
  grantsMs: number | null;
  exitLabel?: string;
  exitUrl?: string;
  actions: Item<Action>[];
  /** `device` or an IANA zone. */
  zone: string;
  dayResets: number;
  silence: SilencePolicy;
  silenceAfterMs: number;
  minVersion: number;
  delayMs: number;
  notBefore: TimeMs | null;
  approver: string;
  retireOrEvent?: RetireEvent;
}

export function item<T>(value: T): Item<T> {
  return { id: newId(), value };
}

export function newCondition(kind: CondKind, now: TimeMs = Date.now()): CondNode {
  const id = newId();
  switch (kind) {
    case 'always':
      return { id, kind };
    case 'all':
    case 'any':
      return { id, kind, children: [] };
    case 'not':
      return { id, kind, child: { id: newId(), kind: 'always' } };
    case 'aggregate':
      return { id, kind, source: { kind: 'target_seconds' }, window: { kind: 'day' }, scope: 'shared', cmp: 'over', value: 3600 };
    case 'schedule':
      return { id, kind, days: [], start: 22 * 60, end: 7 * 60 };
    case 'between':
      return { id, kind, from: now, to: now + 2 * 3600_000 };
    case 'context':
      return { id, kind, key: 'location', is: 'work' };
    case 'device':
      return { id, kind, mode: 'platform', value: 'android' };
    case 'place':
      return { id, kind, name: 'Office', scope: 'local' };
  }
}

export const DEFAULT_ACTION: Action = { do: 'block' };

export function emptyDraft(kind: RuleKind = 'block'): Draft {
  return {
    kind,
    name: '',
    targetMode: 'any',
    matchers: [],
    when: newCondition('always'),
    hasExit: false,
    exitKind: 'custom',
    wayOpensMinutes: 10,
    wayWaitMinutes: 15,
    wayCapCount: 2,
    wayCapPer: 'day',
    exit: newCondition('aggregate'),
    grantsMs: 30 * 60_000,
    actions: kind === 'block' ? [item<Action>({ do: 'block' })] : [],
    zone: 'device',
    dayResets: 240,
    silence: 'ignore',
    silenceAfterMs: 15 * 60_000,
    minVersion: 1,
    delayMs: kind === 'block' ? 24 * 3600_000 : 0,
    notBefore: null,
    approver: '',
  };
}

// ---------------------------------------------------------------------------
// Draft → rule

function sourceOf(s: SourceDraft): Source {
  if (s.kind !== 'events') return s.kind;
  const events: { type: string; from?: string; field?: string; matching?: Record<string, string> } = { type: s.type.trim() };
  if (s.from) events.from = s.from;
  if (s.field.trim()) events.field = s.field.trim();
  const matching = s.matching.filter(([k]) => k.trim());
  if (matching.length) events.matching = Object.fromEntries(matching.map(([k, v]) => [k.trim(), v]));
  return { events };
}

function windowOf(w: WindowDraft): Window {
  return w.kind === 'rolling' ? { rolling_ms: w.ms } : w.kind;
}

export function conditionOf(node: CondNode): Condition {
  switch (node.kind) {
    case 'always':
      return 'always';
    case 'all':
      return { all: node.children.map(conditionOf) };
    case 'any':
      return { any: node.children.map(conditionOf) };
    case 'not':
      return { not: conditionOf(node.child) };
    case 'aggregate': {
      const aggregate: Aggregate = {
        source: sourceOf(node.source),
        ...(node.target !== undefined ? { target: node.target } : {}),
        window: windowOf(node.window),
        scope: node.scope,
        cmp: node.cmp,
        value: node.value,
      };
      return { aggregate };
    }
    case 'schedule':
      return { schedule: node.days.length ? { days: [...node.days].sort(), start: node.start, end: node.end } : { start: node.start, end: node.end } };
    case 'between':
      return { between: { from: node.from, to: node.to } };
    case 'context':
      return {
        context: {
          key: node.key.trim(),
          is: node.is.trim(),
          ...(node.failClosed ? { fail_closed: true } : {}),
        },
      };
    case 'device':
      return {
        device: node.mode === 'client' ? { client: node.value.trim() } : { platform: node.value.trim() },
      };
    case 'place':
      return {
        place: {
          name: node.name.trim(),
          ...(node.scope === 'shared' ? { scope: 'shared' } : {}),
        },
      };
  }
}

function condRequiredVersion(node: CondNode): number {
  switch (node.kind) {
    case 'all':
    case 'any':
      return node.children.reduce((m, c) => Math.max(m, condRequiredVersion(c)), 1);
    case 'not':
      return condRequiredVersion(node.child);
    case 'aggregate':
      return node.target !== undefined ? 2 : 1;
    case 'device':
    case 'place':
      return 4;
    case 'context':
      return node.failClosed ? 4 : 1;
    default:
      return 1;
  }
}

const WAY_TRIGGER_MS = 60_000;
const ASK_GOOD_FOR_MS = 3_600_000;

function wayExit(d: Draft, ruleId: string): NonNullable<Rule['unless']> {
  const uses: Source = {
    events: {
      type: 'core/attestation',
      matching: { kind: 'pass', subject: ruleId },
    },
  };
  const happened = (withinMs: number): Condition => ({
    aggregate: {
      source: uses,
      window: { rolling_ms: withinMs },
      scope: 'local',
      cmp: 'at_least',
      value: 1,
    },
  });
  const parts: Condition[] =
    d.exitKind === 'passes'
      ? [happened(WAY_TRIGGER_MS)]
      : [
          happened(d.wayWaitMinutes * 60_000 + ASK_GOOD_FOR_MS),
          { not: happened(d.wayWaitMinutes * 60_000) },
        ];
  if (d.exitKind === 'passes' || d.wayCapCount > 0) {
    parts.push({
      aggregate: {
        source: uses,
        window: d.wayCapPer,
        scope: 'local',
        cmp: 'under',
        value: d.wayCapCount + 1,
      },
    });
  }
  return {
    when: parts.length === 1 ? parts[0]! : { all: parts },
    grants_ms: d.wayOpensMinutes * 60_000,
  };
}

/** The rule to send to `POST /rules`. Id, owner and subject are left to the service unless a pass/ask exit binds to the rule id. */
export function draftToRule(d: Draft): NewRule {
  const required = Math.max(
    condRequiredVersion(d.when),
    d.hasExit && d.exitKind === 'custom' ? condRequiredVersion(d.exit) : 1,
  );
  const rule: NewRule = {
    kind: d.kind,
    target: d.targetMode === 'any' ? { any: d.matchers.map((m) => m.value) } : { all_except: d.matchers.map((m) => m.value) },
    when: conditionOf(d.when),
    time: { zone: d.zone, day_resets: d.dayResets },
    on_silence: { policy: d.silence, after_ms: d.silenceAfterMs },
    min_version: Math.max(d.minVersion, required),
  };
  if (d.name.trim()) rule.name = d.name.trim();
  if (d.kind === 'block') {
    rule.action = d.actions.map((a) => a.value);
    if (d.hasExit) {
      if (d.exitKind === 'passes' || d.exitKind === 'ask') {
        const id = d.ruleId ?? generateRuleId();
        rule.id = id;
        rule.unless = wayExit(d, id);
      } else {
        rule.unless = {
          when: conditionOf(d.exit),
          ...(d.grantsMs !== null ? { grants_ms: d.grantsMs } : {}),
          ...(d.exitLabel ? { label: d.exitLabel } : {}),
          ...(d.exitUrl ? { url: d.exitUrl } : {}),
        };
      }
    }
    rule.retire = { delay_ms: d.delayMs };
    if (d.notBefore !== null) rule.retire.not_before = d.notBefore;
    if (d.approver.trim()) rule.retire.approver = d.approver.trim();
    if (d.retireOrEvent) rule.retire.or_event = d.retireOrEvent;
  }
  return rule;
}

// ---------------------------------------------------------------------------
// Rule → draft, to change an existing rule (which adds a new one)

function sourceDraft(s: Source): SourceDraft {
  if (typeof s === 'string') return { kind: s };
  return {
    kind: 'events',
    type: s.events.type,
    from: s.events.from ?? '',
    field: s.events.field ?? '',
    matching: Object.entries(s.events.matching ?? {}),
  };
}

function windowDraft(w: Window): WindowDraft {
  return typeof w === 'string' ? { kind: w } : { kind: 'rolling', ms: w.rolling_ms };
}

export function conditionDraft(c: Condition): CondNode {
  const id = newId();
  if (c === 'always') return { id, kind: 'always' };
  if ('all' in c) return { id, kind: 'all', children: c.all.map(conditionDraft) };
  if ('any' in c) return { id, kind: 'any', children: c.any.map(conditionDraft) };
  if ('not' in c) return { id, kind: 'not', child: conditionDraft(c.not) };
  if ('aggregate' in c) {
    const a = c.aggregate;
    return {
      id,
      kind: 'aggregate',
      source: sourceDraft(a.source),
      ...(a.target !== undefined ? { target: a.target } : {}),
      window: windowDraft(a.window),
      scope: a.scope ?? 'shared',
      cmp: a.cmp,
      value: a.value,
    };
  }
  if ('schedule' in c) return { id, kind: 'schedule', days: c.schedule.days ?? [], start: c.schedule.start, end: c.schedule.end };
  if ('between' in c) return { id, kind: 'between', from: c.between.from, to: c.between.to };
  if ('device' in c) {
    return 'client' in c.device
      ? { id, kind: 'device', mode: 'client', value: c.device.client }
      : { id, kind: 'device', mode: 'platform', value: c.device.platform };
  }
  if ('place' in c) {
    return { id, kind: 'place', name: c.place.name, scope: c.place.scope ?? 'local' };
  }
  return {
    id,
    kind: 'context',
    key: c.context.key,
    is: c.context.is,
    ...(c.context.fail_closed ? { failClosed: true } : {}),
  };
}

export function ruleToDraft(rule: Rule): Draft {
  const base = emptyDraft(rule.kind);
  return {
    ...base,
    name: rule.name ?? '',
    targetMode: 'any' in rule.target ? 'any' : 'all_except',
    matchers: ('any' in rule.target ? rule.target.any : rule.target.all_except).map(item),
    when: conditionDraft(rule.when ?? 'always'),
    hasExit: !!rule.unless,
    exit: rule.unless ? conditionDraft(rule.unless.when) : base.exit,
    grantsMs: rule.unless ? (rule.unless.grants_ms ?? null) : base.grantsMs,
    ...(rule.unless?.label ? { exitLabel: rule.unless.label } : {}),
    ...(rule.unless?.url ? { exitUrl: rule.unless.url } : {}),
    actions: (rule.action ?? []).map(item),
    zone: rule.time?.zone ?? 'device',
    dayResets: rule.time?.day_resets ?? 240,
    silence: rule.on_silence?.policy ?? 'ignore',
    silenceAfterMs: rule.on_silence?.after_ms ?? 15 * 60_000,
    minVersion: rule.min_version ?? 1,
    delayMs: rule.retire?.delay_ms ?? 0,
    notBefore: rule.retire?.not_before ?? null,
    approver: rule.retire?.approver ?? '',
    ...(rule.retire?.or_event ? { retireOrEvent: rule.retire.or_event } : {}),
  };
}

// ---------------------------------------------------------------------------
// Tree edits. Each returns a new tree.

export function mapNode(node: CondNode, id: string, change: (n: CondNode) => CondNode | null): CondNode | null {
  if (node.id === id) return change(node);
  if (node.kind === 'all' || node.kind === 'any') {
    const children: CondNode[] = [];
    for (const child of node.children) {
      const next = mapNode(child, id, change);
      if (next) children.push(next);
    }
    return { ...node, children };
  }
  if (node.kind === 'not') {
    const child = mapNode(node.child, id, change);
    return { ...node, child: child ?? { id: newId(), kind: 'always' } };
  }
  return node;
}

export function replaceNode(tree: CondNode, id: string, next: CondNode): CondNode {
  return mapNode(tree, id, () => next) ?? { id: newId(), kind: 'always' };
}

/** Removes a node; removing the root leaves `always`. */
export function removeNode(tree: CondNode, id: string): CondNode {
  if (tree.id === id) return { id: newId(), kind: 'always' };
  return mapNode(tree, id, () => null) ?? { id: newId(), kind: 'always' };
}

/** Wraps a node in a group or a `not`. */
export function wrapNode(tree: CondNode, id: string, kind: 'all' | 'any' | 'not'): CondNode {
  return replaceNode(tree, id, wrapped(findNode(tree, id)!, kind));
}

function wrapped(node: CondNode, kind: 'all' | 'any' | 'not'): CondNode {
  return kind === 'not' ? { id: newId(), kind: 'not', child: node } : { id: newId(), kind, children: [node] };
}

/** Adds a condition to the root: into it if it is a group, otherwise grouping both with `all`. */
export function addToRoot(tree: CondNode, node: CondNode): CondNode {
  if (tree.kind === 'always') return node;
  if (tree.kind === 'all' || tree.kind === 'any') return { ...tree, children: [...tree.children, node] };
  return { id: newId(), kind: 'all', children: [tree, node] };
}

export function addChild(tree: CondNode, groupId: string, node: CondNode): CondNode {
  return mapNode(tree, groupId, (g) => (g.kind === 'all' || g.kind === 'any' ? { ...g, children: [...g.children, node] } : g)) ?? tree;
}

/** Replaces a `not` with its child, or a one-child group with that child. */
export function unwrapNode(tree: CondNode, id: string): CondNode {
  const node = findNode(tree, id);
  if (!node) return tree;
  if (node.kind === 'not') return replaceNode(tree, id, node.child);
  if ((node.kind === 'all' || node.kind === 'any') && node.children.length === 1) return replaceNode(tree, id, node.children[0]!);
  return tree;
}

export function findNode(tree: CondNode, id: string): CondNode | null {
  if (tree.id === id) return tree;
  if (tree.kind === 'all' || tree.kind === 'any') {
    for (const c of tree.children) {
      const found = findNode(c, id);
      if (found) return found;
    }
  }
  if (tree.kind === 'not') return findNode(tree.child, id);
  return null;
}

export function move<T>(list: T[], index: number, by: -1 | 1): T[] {
  const to = index + by;
  if (to < 0 || to >= list.length) return list;
  const next = [...list];
  [next[index], next[to]] = [next[to]!, next[index]!];
  return next;
}

// ---------------------------------------------------------------------------
// Issues

export type Section = 'kind' | 'target' | 'when' | 'exit' | 'actions' | 'time' | 'silence' | 'retire' | 'rule';

export interface Issue {
  section: Section;
  /** The condition node the issue is about, if any. */
  node?: string;
  message: string;
}

function conditionIssues(node: CondNode, section: Section, out: Issue[]): void {
  switch (node.kind) {
    case 'all':
    case 'any':
      if (node.children.length === 0) {
        out.push({ section, node: node.id, message: node.kind === 'any' ? 'An empty “any of” group never holds. Add a condition or remove the group.' : 'Add a condition to this group, or remove it.' });
      }
      node.children.forEach((c) => conditionIssues(c, section, out));
      return;
    case 'not':
      conditionIssues(node.child, section, out);
      return;
    case 'aggregate':
      if (!Number.isFinite(node.value) || node.value < 0) out.push({ section, node: node.id, message: 'The threshold must be a number, zero or more.' });
      if (node.window.kind === 'rolling' && node.window.ms <= 0) out.push({ section, node: node.id, message: 'The rolling window needs a length.' });
      if (node.source.kind === 'events' && !node.source.type.trim()) out.push({ section, node: node.id, message: 'Name the event type to count, such as app.focus/session.' });
      return;
    case 'schedule':
      if (node.start < 0 || node.start >= 1440 || node.end < 0 || node.end >= 1440) out.push({ section, node: node.id, message: 'Times must be within the day.' });
      return;
    case 'between':
      if (!(node.to > node.from)) out.push({ section, node: node.id, message: 'The window must end after it starts.' });
      return;
    case 'context':
      if (!node.key.trim() || !node.is.trim()) out.push({ section, node: node.id, message: 'Give both what to check and the value it must have.' });
      return;
    case 'device':
      if (!node.value.trim()) out.push({ section, node: node.id, message: 'Choose a device or platform.' });
      return;
    case 'place':
      if (!node.name.trim()) out.push({ section, node: node.id, message: 'Name a place (defined under Places).' });
      return;
    case 'always':
      return;
  }
}

/** Problems the form can see before asking the service. */
export function draftIssues(d: Draft): Issue[] {
  const out: Issue[] = [];
  if (d.targetMode === 'any' && d.matchers.length === 0) {
    out.push({ section: 'target', message: 'Choose at least one thing this rule covers, or switch to “everything except”.' });
  }
  conditionIssues(d.when, 'when', out);
  if (d.kind === 'block') {
    if (d.actions.length === 0) out.push({ section: 'actions', message: 'A block needs at least one action.' });
    if (d.hasExit) {
      if (d.exitKind === 'passes') {
        if (!Number.isFinite(d.wayOpensMinutes) || d.wayOpensMinutes < 1) {
          out.push({ section: 'exit', message: 'Say how many minutes each pass opens it for.' });
        }
        if (!Number.isFinite(d.wayCapCount) || d.wayCapCount < 1) {
          out.push({ section: 'exit', message: 'Passes need a cap of at least 1.' });
        }
      } else if (d.exitKind === 'ask') {
        if (!Number.isFinite(d.wayWaitMinutes) || d.wayWaitMinutes < 1) {
          out.push({ section: 'exit', message: 'Say how many minutes to wait after asking.' });
        }
        if (!Number.isFinite(d.wayOpensMinutes) || d.wayOpensMinutes < 1) {
          out.push({ section: 'exit', message: 'Say how many minutes it opens for.' });
        }
        if (!Number.isFinite(d.wayCapCount) || d.wayCapCount < 0) {
          out.push({ section: 'exit', message: 'The cap can’t be negative.' });
        }
      } else {
        conditionIssues(d.exit, 'exit', out);
        if (d.exit.kind === 'always') out.push({ section: 'exit', message: 'An exit that always holds means the rule never applies.' });
      }
    }
    if (d.delayMs < 0) out.push({ section: 'retire', message: 'The delay can’t be negative.' });
  }
  if (d.dayResets < 0 || d.dayResets >= 1440) out.push({ section: 'time', message: 'The day must reset at a time within the day.' });
  if (d.approver.trim() && !/^p_[a-z2-7]{26}$/.test(d.approver.trim())) {
    out.push({ section: 'retire', message: 'An approver is a person id: p_ followed by 26 letters and digits.' });
  }
  return out;
}

/**
 * Where an error message from the service belongs in the form. The service
 * reports `Rule::validate` and parse errors as plain text, so this matches
 * on the words it uses.
 */
export function sectionForMessage(message: string): Section {
  const m = message.toLowerCase();
  if (m.includes('action')) return 'actions';
  if (m.includes('exit') || m.includes('unless')) return 'exit';
  if (m.includes('day_resets') || m.includes('zone')) return 'time';
  if (m.includes('silence')) return 'silence';
  if (m.includes('retire') || m.includes('approver') || m.includes('not_before')) return 'retire';
  if (m.includes('target') || m.includes('matcher')) return 'target';
  if (m.includes('schedule') || m.includes('between') || m.includes('aggregate') || m.includes('threshold') || m.includes('condition') || m.includes('when')) {
    return 'when';
  }
  return 'rule';
}
