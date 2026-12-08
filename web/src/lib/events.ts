// Stored events in plain words, for the activity log. Only `core/*` types
// have known shapes; anything else is shown by type with its fields.

import type { Mapping, Rule, StoredEvent } from '../api/types';
import { labelText, serviceName } from './catalog';
import { type Context, matcherLabel, ruleName, ruleSentence } from './describe';
import { duration } from './format';

type Data = Record<string, unknown>;

function str(v: unknown): string | undefined {
  return typeof v === 'string' ? v : undefined;
}

function what(d: Data): string {
  const service = str(d.service);
  const where = str(d.domain) ?? str(d.app);
  if (service && where) return serviceName(service).toLowerCase() === where.toLowerCase() ? serviceName(service) : `${serviceName(service)} (${where})`;
  return service ? serviceName(service) : (where ?? 'something');
}

const RECEIPTS: Record<string, string> = {
  enforced: 'Enforced',
  attempt: 'Tried to open',
  exit_used: 'Exit used',
  unenforced: 'Couldn’t enforce',
  tamper: 'Interference',
};

const CAUSES: Record<string, string> = {
  notification: 'from a notification',
  link: 'from a link',
  launcher: 'from the launcher',
};

const PRESENCE: Record<string, string> = {
  active: 'Active',
  idle: 'Idle',
  locked: 'Locked',
};

/** A one-line summary of an event. */
export function eventText(e: StoredEvent, ctx: Context): string {
  const d = (e.data && typeof e.data === 'object' ? e.data : {}) as Data;
  switch (e.type) {
    case 'core/usage':
      return `${what(d)} for ${duration(Number(d.seconds) || 0)}${d.section ? `, ${String(d.section)}` : ''}`;
    case 'core/foreground':
      return `${what(d)} in front for ${duration((Number(d.duration_ms) || 0) / 1000)}${d.section ? `, ${String(d.section)}` : ''}${d.audible ? ', playing sound' : d.video ? ', playing a video in view' : ''}`;
    case 'core/floating': {
      const over = d.over && typeof d.over === 'object' ? ` over ${what(d.over as Data)}` : '';
      return `${what(d)} in a mini viewer${over} for ${duration((Number(d.duration_ms) || 0) / 1000)}`;
    }
    case 'core/presence': {
      const state = PRESENCE[str(d.state) ?? ''] ?? 'Presence';
      return `${state} for ${duration((Number(d.duration_ms) || 0) / 1000)}`;
    }
    case 'core/session': {
      const cause = CAUSES[str(d.cause) ?? ''];
      const base = d.kind === 'unlock' ? 'Unlocked' : `Opened ${what(d)}${d.section ? `, ${String(d.section)}` : ''}`;
      return cause ? `${base} ${cause}` : base;
    }
    case 'core/notification':
      return `Notification from ${what(d)}`;
    case 'core/context':
      return `${str(d.key) ?? 'Context'} is now ${str(d.value) ?? '?'}`;
    case 'core/receipt': {
      const kind = RECEIPTS[str(d.kind) ?? ''] ?? 'Receipt';
      const rule = str(d.rule) ? ` (${ruleName(String(d.rule), ctx)})` : '';
      const action = str(d.action) ? `: ${String(d.action).replace(/_/g, ' ')}` : '';
      const target = [str(d.app), str(d.detail)].filter(Boolean).join(', ');
      return `${kind}${action}${target ? ` on ${target}` : ''}${rule}`;
    }
    case 'core/report':
      if (d.kind === 'worth_it') return `Rated time on ${str(d.app) ?? 'it'} ${Number(d.value)} out of 5 for worth it`;
      return `Said: ${str(d.text) ?? str(d.kind) ?? 'something'}`;
    case 'core/total':
      return `Daily total for ${str(d.day) ?? 'a day'}: ${duration(Number(d.seconds) || 0)}`;
    case 'core/rule': {
      const rule = d as unknown as Rule;
      return `Added ${rule.kind === 'allow' ? 'an allow' : 'a block'}: ${rule.name ?? ruleSentence(rule, ctx)}`;
    }
    case 'core/retire':
      return `Requested removal of ${ruleName(str(d.rule) ?? '', ctx)}`;
    case 'core/cancel':
      return 'Cancelled a rule removal';
    case 'core/mapping': {
      const m = d as unknown as Mapping;
      return `${m.op === 'add' ? 'Added' : 'Removed'} ${matcherLabel(m.member, ctx)} ${m.op === 'add' ? 'to' : 'from'} ${labelText(m.label)}`;
    }
    case 'core/place': {
      const op = d.op === 'remove' ? 'Removed a zone from' : 'Added a zone to';
      return `${op} ${str(d.name) ?? 'a place'}`;
    }
    case 'core/location':
      return typeof d.lat === 'number' && typeof d.lon === 'number'
        ? `Location fix (${d.lat.toFixed(4)}, ${d.lon.toFixed(4)})`
        : 'Location unavailable';
    case 'core/contribution':
      return `Counted ${Number(d.value) || 0} toward ${ruleName(str(d.rule) ?? '', ctx)}`;
    case 'core/heartbeat':
      return `Synced from ${str(d.platform) ?? 'a device'}`;
    case 'core/capabilities':
      return `Reported capabilities on ${str(d.platform) ?? 'a device'}`;
    case 'core/attestation':
      return `Recorded ${str(d.kind) ?? 'an unlock'}${str(d.detail) ? `: ${String(d.detail)}` : ''}`;
    case 'core/proposal':
      return `Suggested ${d.retire ? `removing ${ruleName(String(d.retire), ctx)}` : 'a new rule'}${str(d.reason) ? `: ${String(d.reason)}` : ''}`;
    case 'core/snapshot':
      return 'Saved a snapshot of the rules';
    default: {
      const fields = Object.entries(d)
        .filter(([, v]) => typeof v !== 'object' || v === null)
        .slice(0, 4)
        .map(([k, v]) => `${k} ${String(v)}`);
      return fields.length ? fields.join(', ') : 'No readable fields';
    }
  }
}

/** Event types worth offering as filters, grouped as the spec groups them. */
export const EVENT_TYPES: [string, string][] = [
  ['core/foreground', 'Active app or site'],
  ['core/floating', 'Mini viewers'],
  ['core/presence', 'Active and idle'],
  ['core/usage', 'Usage (legacy)'],
  ['core/session', 'Opens and unlocks'],
  ['core/notification', 'Notifications'],
  ['core/context', 'Context'],
  ['core/receipt', 'Blocks enforced'],
  ['core/report', 'Reports'],
  ['core/rule', 'Rules'],
  ['core/retire', 'Rule removals'],
  ['core/cancel', 'Cancellations'],
  ['core/mapping', 'Category changes'],
  ['core/proposal', 'Requests'],
  ['core/attestation', 'Unlocks & passes'],
  ['core/heartbeat', 'Device check-ins'],
  ['core/contribution', 'Shared limit updates'],
];
