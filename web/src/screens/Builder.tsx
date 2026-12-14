import type { ComponentChildren } from 'preact';
import { useMemo, useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { Action, Cmp, Rule, RuleKind, Scope, SilencePolicy, WayThrough } from '../api/types';
import {
  addChild,
  addToRoot,
  draftIssues,
  draftToRule,
  emptyDraft,
  generateRuleId,
  item,
  move,
  newCondition,
  removeNode,
  replaceNode,
  ruleToDraft,
  sectionForMessage,
  unwrapNode,
  wrapNode,
  type CondKind,
  type CondNode,
  type Draft,
  type ExitKind,
  type Issue,
  type Item,
  type Section,
} from '../lib/builder';
import {
  ACTION_NAMES,
  actionText,
  conditionText,
  exitText,
  retireConsequence,
  retireText,
  ruleParagraph,
  ruleSentence,
  targetText,
} from '../lib/describe';
import { durationWords } from '../lib/format';
import { wayText } from '../lib/ways';
import { go, href } from '../lib/route';
import { browserZone, isZone, isoDateTime, parseIsoDateTime } from '../lib/time';
import { api, connection, ctx, currentNow, devices, refreshRules, rules, status, webApp, zone } from '../state/store';
import { Confirm, DurationInput, Field, Segmented, TimeOfDay, Days } from '../ui/common';
import { MatcherAdder, MatcherChips } from '../ui/matchers';
import { addProblem } from '../state/rights';
import { AddRuleNote } from '../ui/rights';

const COND_NAMES: Record<CondKind, string> = {
  always: 'Always',
  all: 'All of these',
  any: 'Any of these',
  not: 'Not',
  aggregate: 'Time or usage limit',
  schedule: 'Times and days',
  between: 'Specific dates and times',
  context: 'Device status (Wi-Fi, focus mode)',
  device: 'Device or platform',
  place: 'At a saved place',
};

const ADDABLE: CondKind[] = ['aggregate', 'schedule', 'between', 'place', 'device', 'context', 'all', 'any'];

// --------------------------------------------------------------- conditions

function ConditionEditor({
  node,
  onChange,
  issues,
  root,
  setRoot,
  depth = 0,
  target,
}: {
  node: CondNode;
  onChange: (n: CondNode) => void;
  issues: Issue[];
  root: CondNode;
  setRoot: (n: CondNode) => void;
  depth?: number;
  /** Whether "the target" means anything here (not in an exit, where it still does, but we say so). */
  target: string;
}) {
  const mine = issues.filter((i) => i.node === node.id);
  const head = (title: string, extra?: ComponentChildren) => (
    <div class="cond-head">
      <strong style={{ fontWeight: 600, fontSize: '14px' }}>{title}</strong>
      <span class="grow">{node.kind !== 'all' && node.kind !== 'any' && node.kind !== 'always' ? conditionText(toCondition(node), ctx.value) : ''}</span>
      {extra}
      {node.kind !== 'always' && (
        <>
          {node.kind !== 'not' && (
            <button type="button" class="button quiet small" onClick={() => setRoot(wrapNode(root, node.id, 'not'))} title="Turn this into its opposite">
              Invert
            </button>
          )}
          {(node.kind === 'not' || ((node.kind === 'all' || node.kind === 'any') && node.children.length === 1)) && (
            <button type="button" class="button quiet small" onClick={() => setRoot(unwrapNode(root, node.id))}>
              Simplify
            </button>
          )}
          {node.kind !== 'all' && node.kind !== 'any' && node.kind !== 'not' && (
            <button type="button" class="button quiet small" onClick={() => setRoot(wrapNode(root, node.id, 'any'))} title="Put this in an “any of” group to add alternatives">
              Add an alternative
            </button>
          )}
          <button type="button" class="button quiet small" aria-label={`Remove ${COND_NAMES[node.kind].toLowerCase()} condition`} onClick={() => setRoot(removeNode(root, node.id))}>
            Remove
          </button>
        </>
      )}
    </div>
  );
  const errors = mine.length > 0 && (
    <ul class="issues">
      {mine.map((i, k) => (
        <li key={k}>{i.message}</li>
      ))}
    </ul>
  );

  switch (node.kind) {
    case 'always':
      return (
        <div class="cond">
          <p class="muted">Always active (no conditions added).</p>
        </div>
      );
    case 'all':
    case 'any':
      return (
        <div class={`cond group-${node.kind}`} role="group" aria-label={COND_NAMES[node.kind]}>
          {head(
            node.kind === 'all' ? 'All of these hold' : 'Any one of these holds',
            <select
              aria-label="Group kind"
              value={node.kind}
              onChange={(e) => onChange({ ...node, kind: e.currentTarget.value as 'all' | 'any' })}
            >
              <option value="all">all of</option>
              <option value="any">any of</option>
            </select>,
          )}
          {node.children.map((child) => (
            <ConditionEditor
              key={child.id}
              node={child}
              onChange={(n) => setRoot(replaceNode(root, child.id, n))}
              issues={issues}
              root={root}
              setRoot={setRoot}
              depth={depth + 1}
              target={target}
            />
          ))}
          <AddCondition label={`Add to this group`} onAdd={(k) => setRoot(addChild(root, node.id, newCondition(k, currentNow())))} />
          {errors}
        </div>
      );
    case 'not':
      return (
        <div class="cond" role="group" aria-label="Not">
          {head('Not when')}
          <ConditionEditor node={node.child} onChange={(n) => setRoot(replaceNode(root, node.child.id, n))} issues={issues} root={root} setRoot={setRoot} depth={depth + 1} target={target} />
          {errors}
        </div>
      );
    case 'aggregate':
      return (
        <div class="cond">
          {head('Amount')}
          <AggregateFields node={node} onChange={onChange} target={target} />
          {errors}
        </div>
      );
    case 'schedule':
      return (
        <div class="cond">
          {head('Times and days')}
          <div class="fields">
            <Field label="From">
              <TimeOfDay label="From" value={node.start} onChange={(start) => onChange({ ...node, start })} />
            </Field>
            <Field label="Until">
              <TimeOfDay label="Until" value={node.end} onChange={(end) => onChange({ ...node, end })} />
            </Field>
            <Days label="On" value={node.days} onChange={(days) => onChange({ ...node, days })} />
          </div>
          <p class="help" style={{ marginTop: '6px' }}>
            In the rule’s time zone. An end before the start runs past midnight and belongs to the day it starts on. The same
            start and end means all day.
          </p>
          {errors}
        </div>
      );
    case 'between': {
      const tz = zone.value;
      return (
        <div class="cond">
          {head('A fixed window')}
          <div class="fields">
            <Field label="From">
              <input type="datetime-local" value={isoDateTime(node.from, tz)} onChange={(e) => onChange({ ...node, from: parseIsoDateTime(e.currentTarget.value, tz) ?? node.from })} />
            </Field>
            <Field label="Until">
              <input type="datetime-local" value={isoDateTime(node.to, tz)} onChange={(e) => onChange({ ...node, to: parseIsoDateTime(e.currentTarget.value, tz) ?? node.to })} />
            </Field>
          </div>
          <p class="help" style={{ marginTop: '6px' }}>
            Uses server time, so changing a device’s clock won’t shift this window.
          </p>
          {errors}
        </div>
      );
    }
    case 'context':
      return (
        <div class="cond">
          {head('Context')}
          <div class="fields">
            <Field label="What">
              <select
                value={['location', 'network', 'calendar', 'focus_mode', 'session_cause'].includes(node.key) ? node.key : 'other'}
                onChange={(e) => onChange({ ...node, key: e.currentTarget.value === 'other' ? '' : e.currentTarget.value })}
              >
                <option value="location">Location label</option>
                <option value="network">Network</option>
                <option value="calendar">Calendar state</option>
                <option value="focus_mode">Focus mode</option>
                <option value="session_cause">How the session started</option>
                <option value="other">Something else…</option>
              </select>
            </Field>
            {!['location', 'network', 'calendar', 'focus_mode', 'session_cause'].includes(node.key) && (
              <Field label="Key">
                <input type="text" value={node.key} onInput={(e) => onChange({ ...node, key: e.currentTarget.value })} spellcheck={false} />
              </Field>
            )}
            <Field label="Is">
              {node.key === 'session_cause' ? (
                <select value={node.is} onChange={(e) => onChange({ ...node, is: e.currentTarget.value })}>
                  <option value="notification">a notification</option>
                  <option value="link">a link</option>
                  <option value="launcher">the launcher</option>
                  <option value="unknown">unknown</option>
                </select>
              ) : (
                <input
                  type="text"
                  value={node.is}
                  placeholder={node.key === 'focus_mode' ? 'on' : node.key === 'location' ? 'work' : ''}
                  onInput={(e) => onChange({ ...node, is: e.currentTarget.value })}
                />
              )}
            </Field>
          </div>
          <p class="help" style={{ marginTop: '6px' }}>
            Holds while this device’s latest context report for it has this value.
          </p>
          {errors}
        </div>
      );
    case 'device': {
      const knownDevices = (devices.value ?? []).filter((d) => d.kind === 'device');
      const hasKnown = knownDevices.length > 0;
      const customId = node.mode === 'client' && node.value !== '' && !knownDevices.some((d) => d.id === node.value);
      return (
        <div class="cond">
          {head('Device or platform')}
          <div class="fields">
            <Field label="Match by">
              <select
                value={node.mode}
                onChange={(e) => {
                  const next = e.currentTarget.value as 'client' | 'platform';
                  onChange({
                    ...node,
                    mode: next,
                    value: next === 'platform' ? 'android' : (knownDevices[0]?.id ?? ''),
                  });
                }}
              >
                <option value="platform">Platform</option>
                <option value="client">Specific device</option>
              </select>
            </Field>
            <Field label={node.mode === 'platform' ? 'Platform' : 'Device'}>
              {node.mode === 'platform' ? (
                <select value={node.value} onChange={(e) => onChange({ ...node, value: e.currentTarget.value })}>
                  <option value="android">Android</option>
                  <option value="linux">Linux</option>
                  <option value="windows">Windows</option>
                  <option value="macos">macOS</option>
                  <option value="ios">iOS</option>
                </select>
              ) : hasKnown && !customId ? (
                <select value={node.value} onChange={(e) => onChange({ ...node, value: e.currentTarget.value })}>
                  <option value="">Choose a device…</option>
                  {knownDevices.map((d) => (
                    <option key={d.id} value={d.id}>
                      {d.name}
                    </option>
                  ))}
                </select>
              ) : (
                <input
                  type="text"
                  value={node.value}
                  placeholder="Device ID (c_…)"
                  onInput={(e) => onChange({ ...node, value: e.currentTarget.value })}
                  spellcheck={false}
                />
              )}
            </Field>
          </div>
          {errors}
        </div>
      );
    }
    case 'place':
      return (
        <div class="cond">
          {head('Place')}
          <div class="fields">
            <Field label="Place name">
              <input
                type="text"
                value={node.name}
                placeholder="Office"
                onInput={(e) => onChange({ ...node, name: e.currentTarget.value })}
              />
            </Field>
            <Field label="Location from">
              <select
                value={node.scope}
                onChange={(e) => onChange({ ...node, scope: e.currentTarget.value as 'local' | 'shared' })}
              >
                <option value="local">This device only</option>
                <option value="shared">Any of my devices (e.g. phone GPS)</option>
              </select>
            </Field>
          </div>
          <p class="help" style={{ marginTop: '6px' }}>
            Active while inside any area or Wi-Fi network for this place. Blocks by default if location isn’t available.{' '}
            <a href={href('places')}>View saved places</a>
          </p>
          {errors}
        </div>
      );
  }
}

function toCondition(node: CondNode) {
  // Reuse the draft conversion for the inline reading.
  return draftToRule({ ...emptyDraft('block'), when: node }).when ?? 'always';
}

function AddCondition({ onAdd, label }: { onAdd: (k: CondKind) => void; label: string }) {
  const [kind, setKind] = useState<CondKind>('aggregate');
  return (
    <div class="row" style={{ marginTop: '8px' }}>
      <select aria-label={`${label}: kind`} value={kind} onChange={(e) => setKind(e.currentTarget.value as CondKind)}>
        {ADDABLE.map((k) => (
          <option key={k} value={k}>
            {COND_NAMES[k]}
          </option>
        ))}
      </select>
      <button type="button" class="button small" onClick={() => onAdd(kind)}>
        {label}
      </button>
    </div>
  );
}

function AggregateFields({ node, onChange, target }: { node: Extract<CondNode, { kind: 'aggregate' }>; onChange: (n: CondNode) => void; target: string }) {
  const source = node.source;
  const isTime = source.kind === 'target_seconds';
  const clients = (devices.value ?? []).filter((d) => d.kind !== 'device' || !d.this_device);
  const local = node.window.kind === 'session' || node.window.kind === 'rolling';
  return (
    <div class="stack">
      <div class="fields">
        <Field label="Count">
          <select
            value={source.kind}
            onChange={(e) => {
              const k = e.currentTarget.value as typeof source.kind;
              const next = k === 'events' ? { kind: 'events' as const, type: 'app.focus/session', from: '', field: 'minutes', matching: [] } : { kind: k };
              onChange({ ...node, source: next, value: k === 'target_seconds' ? 3600 : k === 'events' ? 30 : 5 });
            }}
          >
            <option value="target_seconds">Time spent on {target}</option>
            <option value="target_opens">Times {target} was opened</option>
            <option value="target_items">Items scrolled in {target}</option>
            <option value="events">Events from an app or device</option>
          </select>
        </Field>
        <Field label="Is">
          <select value={node.cmp} onChange={(e) => onChange({ ...node, cmp: e.currentTarget.value as Cmp })}>
            <option value="over">more than</option>
            <option value="at_least">at least</option>
            <option value="under">less than</option>
          </select>
        </Field>
        <Field label="Amount">
          {isTime ? (
            <DurationInput label="Amount" value={node.value * 1000} onChange={(ms) => onChange({ ...node, value: Math.round(ms / 1000) })} units={['minutes', 'hours']} />
          ) : (
            <input type="number" min={0} step="any" value={node.value} onInput={(e) => onChange({ ...node, value: Number(e.currentTarget.value) })} />
          )}
        </Field>
        <Field label="Over">
          <select
            value={node.window.kind}
            onChange={(e) => {
              const k = e.currentTarget.value as 'day' | 'week' | 'hour' | 'session' | 'rolling';
              onChange({ ...node, window: k === 'rolling' ? { kind: 'rolling', ms: 10 * 60_000 } : { kind: k } });
            }}
          >
            <option value="day">today</option>
            <option value="week">this week</option>
            <option value="hour">this hour</option>
            <option value="session">this session (since unlocking)</option>
            <option value="rolling">a rolling window</option>
          </select>
        </Field>
        {node.window.kind === 'rolling' && (
          <Field label="Window length">
            <DurationInput
              label="Window length"
              value={node.window.ms}
              units={['minutes', 'hours', 'days']}
              onChange={(ms) => onChange({ ...node, window: { kind: 'rolling', ms } })}
            />
          </Field>
        )}
        {source.kind !== 'events' && !local && (
          <Field label="Counted">
            <select value={node.scope} onChange={(e) => onChange({ ...node, scope: e.currentTarget.value as Scope })}>
              <option value="shared">across all your devices</option>
              <option value="local">on each device separately</option>
            </select>
          </Field>
        )}
      </div>
      {local && source.kind !== 'events' && <p class="help">Sessions and rolling windows are counted on each device alone.</p>}
      {source.kind === 'events' && (
        <div class="fields">
          <Field label="Event type" help="Such as app.focus/session or core/attestation.">
            <input type="text" value={source.type} spellcheck={false} onInput={(e) => onChange({ ...node, source: { ...source, type: e.currentTarget.value } })} />
          </Field>
          <Field label="Add up the field" help="Leave empty to count events.">
            <input type="text" value={source.field} spellcheck={false} onInput={(e) => onChange({ ...node, source: { ...source, field: e.currentTarget.value } })} />
          </Field>
          <Field label="Only from">
            <select value={source.from} onChange={(e) => onChange({ ...node, source: { ...source, from: e.currentTarget.value } })}>
              <option value="">any app or device</option>
              {clients.map((d) => (
                <option key={d.id} value={d.id}>
                  {d.name} ({d.kind})
                </option>
              ))}
            </select>
          </Field>
          <Field label="Only where (field=value, comma separated)">
            <input
              type="text"
              value={source.matching.map(([k, v]) => `${k}=${v}`).join(', ')}
              spellcheck={false}
              onChange={(e) =>
                onChange({
                  ...node,
                  source: {
                    ...source,
                    matching: e.currentTarget.value
                      .split(',')
                      .map((p) => p.split('=').map((x) => x.trim()))
                      .filter((p): p is [string, string] => p.length === 2 && !!p[0]),
                  },
                })
              }
            />
          </Field>
        </div>
      )}
    </div>
  );
}

// ------------------------------------------------------------------ actions

const ACTION_DEFAULTS: Record<Action['do'], Action> = {
  inform: { do: 'inform' },
  wait: { do: 'wait', seconds: 30 },
  intent: { do: 'intent' },
  task: { do: 'task', kind: 'math' },
  grayscale: { do: 'grayscale' },
  slow_network: { do: 'slow_network', kbps: 150 },
  hide_section: { do: 'hide_section' },
  hold_notifications: { do: 'hold_notifications' },
  block: { do: 'block' },
  lock_out: { do: 'lock_out', allow: [{ service: 'phone' }] },
};

export function ActionList({ actions, onChange }: { actions: Item<Action>[]; onChange: (a: Item<Action>[]) => void }) {
  const [adding, setAdding] = useState<Action['do']>('block');
  const enforce = status.value?.capabilities.enforce ?? [];
  const set = (id: string, a: Action) => onChange(actions.map((x) => (x.id === id ? { ...x, value: a } : x)));
  return (
    <div>
      <ol class="action-list">
        {actions.map((a, i) => (
          <li key={a.id}>
            <div class="stack">
              <div class="row">
                <strong style={{ fontWeight: 550 }}>{ACTION_NAMES[a.value.do]}</strong>
                {!webApp.value && !enforce.includes(a.value.do) && (
                  <span class="tag" title="This device can’t enforce it; it falls through to the next action.">
                    not on this device
                  </span>
                )}
              </div>
              <ActionFields action={a.value} onChange={(v) => set(a.id, v)} />
              <p class="help">{actionText(a.value, ctx.value)}</p>
            </div>
            <div class="row" style={{ gap: '2px' }}>
              <button type="button" class="button quiet small" disabled={i === 0} aria-label={`Move ${ACTION_NAMES[a.value.do]} up`} onClick={() => onChange(move(actions, i, -1))}>
                Up
              </button>
              <button
                type="button"
                class="button quiet small"
                disabled={i === actions.length - 1}
                aria-label={`Move ${ACTION_NAMES[a.value.do]} down`}
                onClick={() => onChange(move(actions, i, 1))}
              >
                Down
              </button>
              <button type="button" class="button quiet small" aria-label={`Remove ${ACTION_NAMES[a.value.do]}`} onClick={() => onChange(actions.filter((x) => x.id !== a.id))}>
                Remove
              </button>
            </div>
          </li>
        ))}
      </ol>
      <div class="row" style={{ marginTop: '10px' }}>
        <select aria-label="Action to add" value={adding} onChange={(e) => setAdding(e.currentTarget.value as Action['do'])}>
          {Object.entries(ACTION_NAMES).map(([k, name]) => (
            <option key={k} value={k}>
              {name}
            </option>
          ))}
        </select>
        <button type="button" class="button small" onClick={() => onChange([...actions, item(ACTION_DEFAULTS[adding])])}>
          Add action
        </button>
      </div>
    </div>
  );
}

function ActionFields({ action, onChange }: { action: Action; onChange: (a: Action) => void }) {
  switch (action.do) {
    case 'wait':
      return (
        <Field label="Wait for">
          <DurationInput label="Wait for" value={action.seconds * 1000} units={['seconds', 'minutes']} onChange={(ms) => onChange({ ...action, seconds: Math.max(1, Math.round(ms / 1000)) })} />
        </Field>
      );
    case 'task':
      return (
        <Field label="Task">
          <select value={action.kind} onChange={(e) => onChange({ ...action, kind: e.currentTarget.value })}>
            <option value="math">Maths</option>
            <option value="typing">Typing</option>
          </select>
        </Field>
      );
    case 'slow_network':
      return (
        <Field label="Speed (kbps)">
          <input type="number" min={1} value={action.kbps} onInput={(e) => onChange({ ...action, kbps: Math.max(1, Math.round(Number(e.currentTarget.value))) })} />
        </Field>
      );
    case 'block':
      return (
        <label class="check">
          <input type="checkbox" checked={!!action.close} onChange={(e) => onChange({ ...action, close: e.currentTarget.checked })} />
          Also close the app (its state is lost)
        </label>
      );
    case 'lock_out': {
      const allow = (action.allow ?? []).map((m, i) => ({ id: String(i), value: m }));
      return (
        <div class="stack">
          <span class="field-label">Still usable during the lock-out</span>
          <MatcherChips items={allow} empty="Nothing; the whole device is locked." onRemove={(id) => onChange({ ...action, allow: (action.allow ?? []).filter((_, i) => String(i) !== id) })} />
          <MatcherAdder kinds={['service', 'app', 'category', 'domain']} label="Allow" onAdd={(m) => onChange({ ...action, allow: [...(action.allow ?? []), m] })} />
          <label class="check">
            <input type="checkbox" checked={!!action.screen_off} onChange={(e) => onChange({ ...action, screen_off: e.currentTarget.checked })} />
            Turn the screen off
          </label>
        </div>
      );
    }
    default:
      return null;
  }
}

// ------------------------------------------------------------------ builder

function Step({ id, title, help, issues, children }: { id: Section; title: string; help?: ComponentChildren; issues: Issue[]; children: ComponentChildren }) {
  const mine = issues.filter((i) => i.section === id && !i.node);
  return (
    <section class={`step ${mine.length ? 'has-error' : ''}`} id={`step-${id}`} aria-labelledby={`step-${id}-h`}>
      <h2 id={`step-${id}-h`}>{title}</h2>
      {help && <p class="help">{help}</p>}
      {children}
      {mine.length > 0 && (
        <ul class="issues" role="alert">
          {mine.map((i, k) => (
            <li key={k}>{i.message}</li>
          ))}
        </ul>
      )}
    </section>
  );
}

const ZONES: string[] = (() => {
  try {
    return (Intl as unknown as { supportedValuesOf?: (k: string) => string[] }).supportedValuesOf?.('timeZone') ?? [];
  } catch {
    return [];
  }
})();

export function Builder({ fromId }: { fromId: string | null }) {
  const original = fromId ? (rules.value ?? []).find((r) => r.rule.id === fromId) ?? null : null;
  const [draft, setDraft] = useState<Draft>(() => (original ? ruleToDraft(original.rule) : emptyDraft('block')));
  const [serverIssue, setServerIssue] = useState<Issue | null>(null);
  const [showIssues, setShowIssues] = useState(false);
  const [review, setReview] = useState(false);
  const [busy, setBusy] = useState(false);
  const [unconfirmed, setUnconfirmed] = useState<{ added: string; previous: string } | null>(null);
  const [retireOld, setRetireOld] = useState(!!original && original.retired === undefined);
  const c = ctx.value;

  const update = (change: Partial<Draft>) => {
    setDraft((d) => ({ ...d, ...change }));
    setServerIssue(null);
  };
  const local = useMemo(() => draftIssues(draft), [draft]);
  const issues = [...(showIssues ? local : []), ...(serverIssue ? [serverIssue] : [])];
  const rule = draftToRule(draft);
  const preview: Rule = { id: rule.id ?? 'r_preview', owner: c.person ?? 'p_you', subject: c.person ?? 'p_you', ...rule } as Rule;
  const previewWay: WayThrough | undefined =
    draft.kind === 'block' && draft.hasExit && (draft.exitKind === 'passes' || draft.exitKind === 'ask')
      ? {
          how: { kind: 'ask', wait_minutes: draft.exitKind === 'passes' ? 0 : draft.wayWaitMinutes },
          opens_minutes: draft.wayOpensMinutes,
          ...(draft.exitKind === 'passes' || draft.wayCapCount > 0
            ? { cap: { count: draft.wayCapCount, per: draft.wayCapPer } }
            : {}),
        }
      : undefined;
  // How the condition editor names the rule's own target: "Time spent on video".
  const targetWord = draft.targetMode === 'any' && draft.matchers.length === 0 ? 'the target' : targetText(rule.target, c);
  const offline = connection.value === 'offline';

  const startReview = () => {
    setShowIssues(true);
    if (local.length) {
      requestAnimationFrame(() => document.getElementById(`step-${local[0]!.section}`)?.scrollIntoView({ block: 'start' }));
      return;
    }
    setReview(true);
  };

  const save = async () => {
    setBusy(true);
    setServerIssue(null);
    try {
      const added = await api.addRule(rule);
      if (original && retireOld && original.retired === undefined) {
        try {
          await api.retireRule(original.rule.id);
        } catch {
          // Adding the replacement succeeded. Don't offer to submit it a second time.
          setUnconfirmed({ added: added.rule.id, previous: original.rule.id });
          setReview(false);
          await refreshRules();
          return;
        }
      }
      await refreshRules();
      setReview(false);
      go(`rules/${added.rule.id}`);
    } catch (e) {
      const message = e instanceof ApiError ? e.message : String(e);
      const section = sectionForMessage(message);
      setServerIssue({ section, message: `Couldn’t add this rule: ${message}` });
      setReview(false);
      setTimeout(() => document.getElementById(`step-${section}`)?.scrollIntoView({ block: 'start' }), 50);
    } finally {
      setBusy(false);
    }
  };

  if (unconfirmed) {
    return (
      <section class="state">
        <h2 role="alert">New rule saved</h2>
        <p>Killjoy couldn’t confirm removal of the old rule. Both rules may still apply. Check the old rule before requesting removal again.</p>
        <div class="actions">
          <a class="button primary" href={href(`rules/${unconfirmed.previous}`)}>Check old rule</a>
          <a class="button quiet" href={href(`rules/${unconfirmed.added}`)}>View new rule</a>
        </div>
      </section>
    );
  }

  const zoneValue = draft.zone;

  return (
    <div class="builder">
      <div>
        {serverIssue && serverIssue.section === 'rule' && (
          <p class="banner" role="alert">
            {serverIssue.message}
          </p>
        )}
        <Step id="kind" title="Block or allow" issues={issues} help="A block starts right away. An exception to an existing block has to wait until that block can be removed.">
          <div class="fields">
            <Segmented
              label="Kind"
              value={draft.kind}
              options={[
                ['block', 'Block'],
                ['allow', 'Allow'],
              ]}
              onChange={(k: RuleKind) => update({ kind: k, actions: k === 'block' && draft.actions.length === 0 ? [item<Action>({ do: 'block' })] : draft.actions, delayMs: k === 'block' && draft.delayMs === 0 ? 24 * 3600_000 : draft.delayMs })}
            />
            <Field label="Name">
              <input type="text" value={draft.name} placeholder={draft.kind === 'block' ? 'Evening video' : 'Maps, always'} onInput={(e) => update({ name: e.currentTarget.value })} />
            </Field>
          </div>
        </Step>

        <Step id="target" title="What it covers" issues={issues} help="Any level: a category, a service, an app, a website, a section inside an app, or a whole device.">
          <div class="stack">
            <Segmented
              label="Target"
              value={draft.targetMode}
              options={[
                ['any', 'These'],
                ['all_except', 'Everything except these'],
              ]}
              onChange={(m) => update({ targetMode: m })}
            />
            <MatcherChips
              items={draft.matchers}
              empty={draft.targetMode === 'any' ? 'Nothing chosen yet.' : 'No exceptions: everything.'}
              onRemove={(id) => update({ matchers: draft.matchers.filter((m) => m.id !== id) })}
            />
            <MatcherAdder onAdd={(m) => update({ matchers: [...draft.matchers, item(m)] })} />
          </div>
        </Step>

        <Step id="when" title="When it applies" issues={issues} help="Add limits, schedules, places, or device rules. Leave empty to apply all the time.">
          <ConditionEditor node={draft.when} onChange={(n) => update({ when: n })} issues={issues} root={draft.when} setRoot={(n) => update({ when: n })} target={targetWord} />
          <AddCondition label={draft.when.kind === 'always' ? 'Add a condition' : 'Add another condition'} onAdd={(k) => update({ when: addToRoot(draft.when, newCondition(k, currentNow())) })} />
        </Step>

        {draft.kind === 'block' && (
          <Step
            id="exit"
            title="A way through"
            issues={issues}
            help="Let yourself temporarily pause this block with passes, a short wait, or a custom condition."
          >
            <label class="check">
              <input
                type="checkbox"
                checked={draft.hasExit}
                onChange={(e) => {
                  const checked = e.currentTarget.checked;
                  update({
                    hasExit: checked,
                    ...(checked && (draft.exitKind === 'passes' || draft.exitKind === 'ask') && !draft.ruleId
                      ? { ruleId: generateRuleId() }
                      : {}),
                  });
                }}
              />
              Allow a temporary unlock
            </label>
            {draft.hasExit && (
              <div class="stack" style={{ marginTop: '12px' }}>
                <Segmented
                  label="Exit kind"
                  value={draft.exitKind}
                  options={[
                    ['passes', 'Passes'],
                    ['ask', 'Ask, then wait'],
                    ['custom', 'Custom condition'],
                  ]}
                  onChange={(k: ExitKind) =>
                    update({
                      exitKind: k,
                      ...((k === 'passes' || k === 'ask') && !draft.ruleId ? { ruleId: generateRuleId() } : {}),
                    })
                  }
                />
                {draft.exitKind === 'passes' && (
                  <div class="fields">
                    <Field label="Passes">
                      <input
                        type="number"
                        min={1}
                        step={1}
                        value={draft.wayCapCount}
                        onInput={(e) => update({ wayCapCount: Math.max(1, Math.round(Number(e.currentTarget.value) || 0)) })}
                      />
                    </Field>
                    <Field label="Per">
                      <select value={draft.wayCapPer} onChange={(e) => update({ wayCapPer: e.currentTarget.value as 'day' | 'week' })}>
                        <option value="day">day</option>
                        <option value="week">week</option>
                      </select>
                    </Field>
                    <Field label="Each pass opens for (minutes)">
                      <input
                        type="number"
                        min={1}
                        step={1}
                        value={draft.wayOpensMinutes}
                        onInput={(e) => update({ wayOpensMinutes: Math.max(1, Math.round(Number(e.currentTarget.value) || 0)) })}
                      />
                    </Field>
                  </div>
                )}
                {draft.exitKind === 'ask' && (
                  <div class="fields">
                    <Field label="Wait before opening (minutes)">
                      <input
                        type="number"
                        min={1}
                        step={1}
                        value={draft.wayWaitMinutes}
                        onInput={(e) => update({ wayWaitMinutes: Math.max(1, Math.round(Number(e.currentTarget.value) || 0)) })}
                      />
                    </Field>
                    <Field label="Opens for (minutes)">
                      <input
                        type="number"
                        min={1}
                        step={1}
                        value={draft.wayOpensMinutes}
                        onInput={(e) => update({ wayOpensMinutes: Math.max(1, Math.round(Number(e.currentTarget.value) || 0)) })}
                      />
                    </Field>
                    <Field label="Limit (0 for no cap)">
                      <input
                        type="number"
                        min={0}
                        step={1}
                        value={draft.wayCapCount}
                        onInput={(e) => update({ wayCapCount: Math.max(0, Math.round(Number(e.currentTarget.value) || 0)) })}
                      />
                    </Field>
                    {draft.wayCapCount > 0 && (
                      <Field label="Per">
                        <select value={draft.wayCapPer} onChange={(e) => update({ wayCapPer: e.currentTarget.value as 'day' | 'week' })}>
                          <option value="day">day</option>
                          <option value="week">week</option>
                        </select>
                      </Field>
                    )}
                  </div>
                )}
                {draft.exitKind === 'custom' && (
                  <>
                    <ConditionEditor node={draft.exit} onChange={(n) => update({ exit: n })} issues={issues} root={draft.exit} setRoot={(n) => update({ exit: n })} target={targetWord} />
                    <AddCondition label="Add an exit condition" onAdd={(k) => update({ exit: addToRoot(draft.exit, newCondition(k, currentNow())) })} />
                    <fieldset>
                      <legend class="field-label">Once it holds</legend>
                      <div class="row">
                        <label class="check">
                          <input type="radio" name="grant" checked={draft.grantsMs === null} onChange={() => update({ grantsMs: null })} />
                          Lift the rule only while it holds
                        </label>
                        <label class="check">
                          <input type="radio" name="grant" checked={draft.grantsMs !== null} onChange={() => update({ grantsMs: 30 * 60_000 })} />
                          Lift it for
                        </label>
                        {draft.grantsMs !== null && <DurationInput label="Lift for" value={draft.grantsMs} onChange={(ms) => update({ grantsMs: ms })} />}
                      </div>
                    </fieldset>
                  </>
                )}
              </div>
            )}
          </Step>
        )}

        {draft.kind === 'block' && (
          <Step id="actions" title="What happens" issues={issues} help="Listed in order of preference — each device uses the first action it supports.">
            <ActionList actions={draft.actions} onChange={(actions) => update({ actions })} />
          </Step>
        )}

        <details class="step" open={issues.some((i) => i.section === 'time' || i.section === 'silence') || undefined}>
          <summary>Day and offline settings</summary>
          <Step id="time" title="Time zone and day" issues={issues} help="Days, weeks, and schedules follow this time zone, and each day starts at the reset time.">
            <div class="fields">
              <Field label="Time zone">
                <select value={zoneValue === 'device' || ZONES.includes(zoneValue) ? zoneValue : '__custom'} onChange={(e) => update({ zone: e.currentTarget.value === '__custom' ? '' : e.currentTarget.value })}>
                  <option value="device">Each device’s own time zone</option>
                  <option value={status.value?.zone ?? browserZone()}>{(status.value?.zone ?? browserZone()).replace(/_/g, ' ')} (fixed)</option>
                  {ZONES.filter((z) => z !== (status.value?.zone ?? browserZone())).map((z) => (
                    <option key={z} value={z}>
                      {z.replace(/_/g, ' ')}
                    </option>
                  ))}
                  <option value="__custom">Other time zone…</option>
                </select>
              </Field>
              {zoneValue !== 'device' && !ZONES.includes(zoneValue) && (
                <Field label="Time zone name" error={zoneValue && !isZone(zoneValue) ? 'Unknown time zone — devices that don’t recognize it will block everything this rule covers.' : null}>
                  <input type="text" value={zoneValue} placeholder="Europe/Lisbon" onInput={(e) => update({ zone: e.currentTarget.value })} />
                </Field>
              )}
              <Field label="Day starts at">
                <TimeOfDay label="Day starts at" value={draft.dayResets} onChange={(m) => update({ dayResets: m })} />
              </Field>
            </div>
          </Step>

          <Step id="silence" title="If a device goes offline" issues={issues} help="A device that stops syncing could be hiding usage. Choose how to handle it. Server outages never count against you.">
            <div class="fields">
              <Field label="When a device stops syncing">
                <select value={draft.silence} onChange={(e) => update({ silence: e.currentTarget.value as SilencePolicy })}>
                  <option value="ignore">Do nothing</option>
                  <option value="count_as_usage">Count offline time as usage</option>
                  <option value="enforce">Activate this rule on all devices</option>
                </select>
              </Field>
              {draft.silence !== 'ignore' && (
                <Field label="After being offline for">
                  <DurationInput label="Offline after" value={draft.silenceAfterMs} onChange={(ms) => update({ silenceAfterMs: ms })} />
                </Field>
              )}
            </div>
          </Step>
        </details>

        {draft.kind === 'block' && (
          <Step id="retire" title="How it can be removed" issues={issues} help="You can’t change these terms later. They also apply to new exceptions.">
            <div class="fields">
              <Field label="Notice required">
                <DurationInput label="Notice required" value={draft.delayMs} onChange={(ms) => update({ delayMs: ms })} />
              </Field>
              <Field label="Earliest removal date">
                <span class="row" style={{ flexWrap: 'nowrap' }}>
                  <input
                    type="datetime-local"
                    value={draft.notBefore !== null ? isoDateTime(draft.notBefore, zone.value) : ''}
                    onChange={(e) => update({ notBefore: parseIsoDateTime(e.currentTarget.value, zone.value) })}
                  />
                  {draft.notBefore !== null && (
                    <button type="button" class="button quiet small" onClick={() => update({ notBefore: null })}>
                      Clear
                    </button>
                  )}
                </span>
              </Field>
              <Field label="Approval needed from" help="Optional: another person on your account who must approve removing this rule.">
                {Object.keys(c.people ?? {}).length > 0 && (!draft.approver || (c.people && draft.approver in c.people)) ? (
                  <select value={draft.approver} onChange={(e) => update({ approver: e.currentTarget.value })}>
                    <option value="">No one</option>
                    {Object.entries(c.people ?? {}).map(([pid, label]) => (
                      <option key={pid} value={pid}>
                        {label}
                      </option>
                    ))}
                  </select>
                ) : (
                  <input type="text" value={draft.approver} placeholder="Person ID (p_…)" spellcheck={false} onInput={(e) => update({ approver: e.currentTarget.value })} />
                )}
              </Field>
            </div>
          </Step>
        )}

        <details class="step">
          <summary>Advanced: compatibility</summary>
          <Field label="Minimum Killjoy version" help="Older devices that don’t understand newer features block everything this rule covers to stay safe.">
            <input type="number" min={1} value={draft.minVersion} onInput={(e) => update({ minVersion: Math.max(1, Math.round(Number(e.currentTarget.value) || 1)) })} />
          </Field>
        </details>
      </div>

      <aside class="aside" aria-label="Reading of the rule">
        <div class="section-head">
          <h2>As you’ve written it</h2>
        </div>
        <div class="reading" aria-live="polite">
          {draft.targetMode === 'any' && draft.matchers.length === 0 ? (
            <p>Choose what this rule covers to see how it will work.</p>
          ) : ruleParagraph(preview, c, previewWay).map((p, i) => (
            <p key={i} class={i ? 'secondary' : ''}>
              {p}
            </p>
          ))}
        </div>
        <div class="statement" style={{ marginTop: '20px' }}>
          <h3>Removing it later</h3>
          <p>{retireText(preview, c)}</p>
        </div>
        {showIssues && local.length > 0 && (
          <ul class="issues" style={{ marginTop: '14px' }}>
            {local.map((i, k) => (
              <li key={k}>
                <a href={`#step-${i.section}`} onClick={(e) => (e.preventDefault(), document.getElementById(`step-${i.section}`)?.scrollIntoView())}>
                  {i.message}
                </a>
              </li>
            ))}
          </ul>
        )}
        <div class="row" style={{ marginTop: '20px' }}>
          <button type="button" class="button primary" disabled={offline || addProblem(rule) !== null} onClick={startReview}>
            Review and add
          </button>
          <a class="button quiet" href={href('rules')}>
            Discard
          </a>
        </div>
        {offline && (
          <p class="help" style={{ marginTop: '6px' }}>
            {webApp.value ? 'You’re offline, so rules can’t be added right now.' : 'The Killjoy service isn’t running, so rules can’t be added now.'}
          </p>
        )}
        <AddRuleNote rule={rule} send={rule} />
      </aside>

      <Confirm
        open={review}
        title={draft.kind === 'block' ? 'Add this block?' : 'Add this allow?'}
        confirm={draft.kind === 'block' ? 'Add the block' : 'Add the allow'}
        busy={busy}
        onConfirm={save}
        onClose={() => setReview(false)}
      >
        <p>
          <strong style={{ fontWeight: 600 }}>{ruleSentence(preview, c)}</strong>
        </p>
        {draft.kind === 'block' ? (
          <p>Takes effect right away on every device on your account.</p>
        ) : (
          <p>Applies immediately against future blocks. Against existing blocks, it waits out each block’s removal delay first.</p>
        )}
        <p>{retireText(preview, c)}</p>
        {draft.hasExit && draft.kind === 'block' && (
          <p class="muted">{previewWay ? wayText(previewWay) : exitText(rule.unless!, c)}</p>
        )}
        {original && original.retired === undefined && (
          <label class="check" style={{ alignItems: 'flex-start' }}>
            <input type="checkbox" checked={retireOld} onChange={(e) => setRetireOld(e.currentTarget.checked)} style={{ marginTop: '4px' }} />
            <span>
              Also remove “{original.rule.name || 'the old rule'}”. Rules can’t be edited directly, so updating a rule adds the new one and starts removing the old one.{' '}
              {retireConsequence(original.rule, { ...c, now: currentNow() })}
            </span>
          </label>
        )}
        {draft.kind === 'block' && draft.delayMs >= 7 * 86_400_000 && (
          <p class="warn">That is a long wait: {durationWords(draft.delayMs)} after you ask before it comes off.</p>
        )}
      </Confirm>
    </div>
  );
}
