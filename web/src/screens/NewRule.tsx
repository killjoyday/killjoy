import type { ComponentChildren } from 'preact';
import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { Action, Approver, Matcher, NewRule as NewRuleBody, RetireTerms, Source, Target, Template, TemplateName, WayCap } from '../api/types';
import { item, type Item } from '../lib/builder';
import { retireText, ruleParagraph, ruleSentence } from '../lib/describe';
import { durationWords } from '../lib/format';
import { go, href, route } from '../lib/route';
import { TEMPLATES, previewRule } from '../lib/templates';
import { isoDateTime, parseIsoDateTime } from '../lib/time';
import { api, connection, ctx, currentNow, devices, refreshRules, status, zone } from '../state/store';
import { Confirm, Days, DurationInput, Field, Segmented, TimeOfDay } from '../ui/common';
import { MatcherAdder, MatcherChips } from '../ui/matchers';
import { ActionList, Builder } from './Builder';
import { addProblem } from '../state/rights';
import { AddRuleNote } from '../ui/rights';

export function NewRule({ template }: { template: string | null }) {
  if (template === 'build') {
    const from = route.value.query.get('from');
    return (
      <div class="page">
        <p class="small" style={{ marginBottom: '8px' }}>
          <a href={href('rules')}>Rules</a> / <a href={href('rules/new')}>New rule</a>
        </p>
        <header class="page-head">
          <div>
            <h1>{from ? 'Change a rule' : 'Build a rule'}</h1>
            <p>
              {from
                ? 'Rules can’t be edited directly once active. This creates an updated rule and lets you start removing the old one.'
                : 'Set what to block or allow, when it applies, any ways to unlock, and how long it takes to remove.'}
            </p>
          </div>
        </header>
        <Builder key={from ?? 'new'} fromId={from} />
      </div>
    );
  }
  if (template === 'json') {
    return (
      <div class="page">
        <p class="small" style={{ marginBottom: '8px' }}>
          <a href={href('rules')}>Rules</a> / <a href={href('rules/new')}>New rule</a>
        </p>
        <header class="page-head">
          <div>
            <h1>JSON rule</h1>
            <p>Write a rule directly in JSON for advanced options not in the editor. ID, owner, and subject are filled in automatically.</p>
          </div>
        </header>
        <JsonRuleForm />
      </div>
    );
  }
  const known = TEMPLATES.find((t) => t.name === template);
  if (known) {
    return (
      <div class="page">
        <p class="small" style={{ marginBottom: '8px' }}>
          <a href={href('rules')}>Rules</a> / <a href={href('rules/new')}>New rule</a>
        </p>
        <header class="page-head">
          <div>
            <h1>{known.title}</h1>
            <p>{known.blurb}</p>
          </div>
        </header>
        <TemplateForm name={known.name} key={known.name} />
      </div>
    );
  }
  return (
    <div class="page">
      <p class="small" style={{ marginBottom: '8px' }}>
        <a href={href('rules')}>Rules</a>
      </p>
      <header class="page-head">
        <div>
          <h1>New rule</h1>
          <p>Start from a template, or build a custom rule.</p>
        </div>
      </header>
      <div class="templates">
        {TEMPLATES.map((t) => (
          <a key={t.name} href={href(`rules/new/${t.name}`)}>
            <strong>{t.title}</strong>
            <span>{t.blurb}</span>
          </a>
        ))}
        <a href={href('rules/new/build')}>
          <strong>Build your own</strong>
          <span>Combine limits, schedules, places, ways to unlock, and removal delays.</span>
        </a>
      </div>
      <p class="small muted" style={{ marginTop: '20px' }}>
        Need an option not in the editor? <a href={href('rules/new/json')}>Write a rule in JSON</a>.
      </p>
    </div>
  );
}

const STARTER_JSON = JSON.stringify(
  {
    kind: 'block',
    name: 'No video on weekday mornings',
    target: { any: [{ category: 'video' }] },
    when: { schedule: { days: [1, 2, 3, 4, 5], start: 360, end: 720 } },
    action: [{ do: 'block', close: false }],
    retire: { delay_ms: 3_600_000 },
  },
  null,
  2,
);

function JsonRuleForm() {
  const [text, setText] = useState(STARTER_JSON);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const offline = connection.value === 'offline';

  const submit = async () => {
    setError(null);
    let parsed: NewRuleBody;
    try {
      parsed = JSON.parse(text) as NewRuleBody;
    } catch (e) {
      setError(`Invalid JSON: ${e instanceof Error ? e.message : String(e)}`);
      return;
    }
    setBusy(true);
    try {
      const added = await api.addRule(parsed);
      await refreshRules();
      go(`rules/${added.rule.id}`);
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <div class="stack measure">
      <p class="small muted">Rules can’t be edited after they start.</p>
      <Field label="Rule JSON">
        <textarea
          class="mono"
          rows={14}
          spellcheck={false}
          value={text}
          onInput={(e) => {
            setText(e.currentTarget.value);
            setError(null);
          }}
        />
      </Field>
      {error && (
        <p class="error-text" role="alert">
          {error}
        </p>
      )}
      <div class="row">
        <button type="button" class="button primary" disabled={busy || offline} onClick={() => void submit()}>
          {busy ? 'Starting…' : 'Start rule'}
        </button>
        <a class="button quiet soft" href={href('rules/new')}>
          Back
        </a>
      </div>
    </div>
  );
}

// --------------------------------------------------------------- pieces

function TargetPicker({ mode, setMode, matchers, setMatchers, allowEverything = true }: {
  mode: 'any' | 'all_except';
  setMode: (m: 'any' | 'all_except') => void;
  matchers: Item<Matcher>[];
  setMatchers: (m: Item<Matcher>[]) => void;
  allowEverything?: boolean;
}) {
  return (
    <div class="stack">
      {allowEverything && (
        <Segmented
          label="Target"
          value={mode}
          options={[
            ['any', 'These'],
            ['all_except', 'Everything except these'],
          ]}
          onChange={setMode}
        />
      )}
      <MatcherChips items={matchers} empty={mode === 'any' ? 'Nothing chosen yet.' : 'No exceptions: everything.'} onRemove={(id) => setMatchers(matchers.filter((m) => m.id !== id))} />
      <MatcherAdder onAdd={(m) => setMatchers([...matchers, item(m)])} />
    </div>
  );
}

function targetOf(mode: 'any' | 'all_except', matchers: Item<Matcher>[]): Target {
  return mode === 'any' ? { any: matchers.map((m) => m.value) } : { all_except: matchers.map((m) => m.value) };
}

interface TermsState {
  delayMs: number;
  zone: string;
  dayResets: number;
}

function TermsFields({ terms, setTerms, fixedEnd, usesDay }: { terms: TermsState; setTerms: (t: TermsState) => void; fixedEnd?: string; usesDay: boolean }) {
  return (
    <section class="step" id="step-retire">
      <h2>How it can be removed</h2>
      <p class="help">
        {fixedEnd
          ? `Can’t be removed before it ends (${fixedEnd}). You can also add an extra wait after asking to remove it.`
          : 'Once added, this block stays active for this long after you ask to remove it. Pick a wait that outlasts a passing urge.'}
      </p>
      <div class="fields">
        <Field label="Wait before removal">
          <DurationInput label="Removal delay" value={terms.delayMs} onChange={(delayMs) => setTerms({ ...terms, delayMs })} />
        </Field>
      </div>
      {usesDay && (
        <details style={{ marginTop: '14px' }}>
          <summary>Time zone and when the day starts</summary>
          <div class="fields">
            <Field label="Time zone">
              <select value={terms.zone} onChange={(e) => setTerms({ ...terms, zone: e.currentTarget.value })}>
                <option value="device">Each device’s own zone</option>
                {status.value?.zone && <option value={status.value.zone}>{status.value.zone.replace(/_/g, ' ')} (fixed)</option>}
              </select>
            </Field>
            <Field label="Day starts at">
              <TimeOfDay label="Day starts at" value={terms.dayResets} onChange={(dayResets) => setTerms({ ...terms, dayResets })} />
            </Field>
          </div>
        </details>
      )}
    </section>
  );
}

function Step({ title, help, children }: { title: string; help?: string; children: ComponentChildren }) {
  return (
    <section class="step">
      <h2>{title}</h2>
      {help && <p class="help">{help}</p>}
      {children}
    </section>
  );
}

const ESSENTIALS: Matcher[] = [{ service: 'phone' }, { service: 'maps' }, { service: 'clock' }];

// ---------------------------------------------------------------- forms

export function TemplateForm({ name }: { name: TemplateName }) {
  const c = ctx.value;
  const [mode, setMode] = useState<'any' | 'all_except'>('any');
  const [matchers, setMatchers] = useState<Item<Matcher>[]>(name === 'focus_session' ? [item({ category: 'social' }), item({ category: 'video' })] : []);
  const [allow, setAllow] = useState<Item<Matcher>[]>(ESSENTIALS.map(item));
  const [limitMs, setLimitMs] = useState(name === 'earn_it' ? 30 * 60_000 : 60 * 60_000);
  const [actions, setActions] = useState<Item<Action>[]>([item<Action>({ do: 'block' })]);
  const [start, setStart] = useState(23 * 60);
  const [end, setEnd] = useState(6 * 60 + 30);
  const [days, setDays] = useState<number[]>([]);
  const [durationMs, setDurationMs] = useState(name === 'lock_now' ? 2 * 3600_000 : 50 * 60_000);
  const [startsNow, setStartsNow] = useState(true);
  const [from, setFrom] = useState(() => currentNow() + 3600_000);
  const [opens, setOpens] = useState(4);
  const [withinMs, setWithinMs] = useState(10 * 60_000);
  const [earnType, setEarnType] = useState('app.focus/session');
  const [earnField, setEarnField] = useState('minutes');
  const [earnFrom, setEarnFrom] = useState('');
  const [atLeast, setAtLeast] = useState(50);
  const [grantsMs, setGrantsMs] = useState(30 * 60_000);
  const [approverKey, setApproverKey] = useState('');
  const [condition, setCondition] = useState('');
  const [opensMinutes, setOpensMinutes] = useState(15);
  const [capEnabled, setCapEnabled] = useState(true);
  const [capCount, setCapCount] = useState(2);
  const [capPer, setCapPer] = useState<'day' | 'week'>('day');
  const [terms, setTerms] = useState<TermsState>({ delayMs: name === 'focus_session' || name === 'lock_now' ? 0 : 24 * 3600_000, zone: 'device', dayResets: 240 });
  const [review, setReview] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [tried, setTried] = useState(false);

  const target = targetOf(mode, matchers);
  const retire: RetireTerms = { delay_ms: terms.delayMs };
  const time = { zone: terms.zone, day_resets: terms.dayResets };
  const earned: Source = { events: { type: earnType.trim(), ...(earnField.trim() ? { field: earnField.trim() } : {}), ...(earnFrom ? { from: earnFrom } : {}) } };

  const validApprovers: Array<{ key: string; label: string; approver: Approver }> = (() => {
    const out: Array<{ key: string; label: string; approver: Approver }> = [];
    const seenPeople = new Set<string>();
    for (const d of devices.value ?? []) {
      if (!d.valid) continue;
      if (d.kind === 'agent' || d.kind === 'app') {
        out.push({ key: `client:${d.id}`, label: `${d.name || d.id} (${d.kind})`, approver: { kind: 'client', client: d.id } });
      } else if (d.kind === 'device' && c.person && d.person !== c.person && !seenPeople.has(d.person)) {
        seenPeople.add(d.person);
        out.push({
          key: `person:${d.person}`,
          label: c.people?.[d.person] ?? `Person ${d.person.slice(0, 10)}…`,
          approver: { kind: 'person', person: d.person },
        });
      }
    }
    return out;
  })();
  const selectedApprover = validApprovers.find((a) => a.key === approverKey) ?? validApprovers[0];
  const approvalCap: WayCap | undefined = capEnabled ? { count: Math.max(1, capCount), per: capPer } : undefined;

  const template: Template = (() => {
    switch (name) {
      case 'daily_limit':
        return { template: name, params: { target, limit_seconds: Math.round(limitMs / 1000), action: actions.map((a) => a.value), time, retire } };
      case 'bedtime':
        return { template: name, params: { start, end, days, allow: allow.map((a) => a.value), time, retire } };
      case 'focus_session':
        return { template: name, params: { target, duration_ms: durationMs, ...(startsNow ? {} : { from }), time, retire } };
      case 'break_the_loop':
        return { template: name, params: { target, opens, within_ms: withinMs, action: actions.map((a) => a.value), time, retire } };
      case 'earn_it':
        return { template: name, params: { target, limit_seconds: Math.round(limitMs / 1000), earned, at_least: atLeast, grants_ms: grantsMs, time, retire } };
      case 'lock_now':
        return { template: name, params: { duration_ms: durationMs, allow: allow.map((a) => a.value), time, retire } };
      case 'ask_someone':
        return {
          template: name,
          params: {
            target,
            approver: selectedApprover?.approver ?? { kind: 'client', client: 'c_aaaaaaaaaaaaaaaaaaaaaaaaaa' },
            ...(condition.trim() ? { condition: condition.trim() } : {}),
            opens_minutes: Math.max(1, opensMinutes),
            ...(approvalCap ? { cap: approvalCap } : {}),
            action: actions.map((a) => a.value),
            time,
            retire,
          },
        };
      case 'block_when':
        return { template: name, params: { target, action: actions.map((a) => a.value), time, retire } };
    }
  })();

  const preview = previewRule(template, 'r_preview', c.person ?? 'p_you', currentNow());
  const problems: string[] = [];
  const needsTarget = name !== 'bedtime' && name !== 'lock_now';
  if (needsTarget && mode === 'any' && matchers.length === 0) problems.push('Choose what this rule covers.');
  if ((name === 'focus_session' || name === 'lock_now') && durationMs <= 0) problems.push('The duration must be more than zero.');
  if (name === 'break_the_loop' && (opens < 1 || withinMs <= 0)) problems.push('Give a number of opens and a window longer than zero.');
  if ((name === 'daily_limit' || name === 'break_the_loop') && actions.length === 0) problems.push('Add at least one action.');
  if (name === 'earn_it' && !earnType.trim()) problems.push('Name the event that earns the exit.');
  if (name === 'ask_someone' && !selectedApprover) problems.push('Connect an app, agent, or another person on one of your devices first so there’s someone to approve unlocks.');
  if (name === 'ask_someone' && opensMinutes < 1) problems.push('Unlock duration must be at least 1 minute.');
  const offline = connection.value === 'offline';

  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      const added = await api.addFromTemplate(template);
      await refreshRules();
      setReview(false);
      go(`rules/${added.rule.id}`);
    } catch (e) {
      setError(e instanceof ApiError ? `Couldn’t add this rule: ${e.message}` : String(e));
    } finally {
      setBusy(false);
    }
  };

  const fixedEnd = name === 'focus_session' || name === 'lock_now';
  const clients = (devices.value ?? []).filter((d) => !d.this_device);

  return (
    <div class="builder">
      <div>
        {needsTarget && (
          <Step title={name === 'focus_session' ? 'What to block' : 'What it covers'}>
            <TargetPicker mode={mode} setMode={setMode} matchers={matchers} setMatchers={setMatchers} />
          </Step>
        )}

        {(name === 'daily_limit' || name === 'earn_it') && (
          <Step title="The limit" help="Counted across all your devices, each day.">
            <Field label="Up to">
              <DurationInput label="Daily limit" value={limitMs} units={['minutes', 'hours']} onChange={setLimitMs} />
            </Field>
          </Step>
        )}

        {name === 'bedtime' && (
          <Step title="When" help="An end earlier than the start runs past midnight.">
            <div class="fields">
              <Field label="From">
                <TimeOfDay label="From" value={start} onChange={setStart} />
              </Field>
              <Field label="Until">
                <TimeOfDay label="Until" value={end} onChange={setEnd} />
              </Field>
              <Days label="Nights starting on" value={days} onChange={setDays} />
            </div>
          </Step>
        )}

        {(name === 'focus_session' || name === 'lock_now') && (
          <Step title="How long">
            <div class="fields">
              <Field label="For">
                <DurationInput label="Duration" value={durationMs} onChange={setDurationMs} />
              </Field>
              {name === 'focus_session' && (
                <fieldset>
                  <legend class="field-label">Starting</legend>
                  <div class="row">
                    <label class="check">
                      <input type="radio" name="starts" checked={startsNow} onChange={() => setStartsNow(true)} />
                      Now
                    </label>
                    <label class="check">
                      <input type="radio" name="starts" checked={!startsNow} onChange={() => setStartsNow(false)} />
                      At
                    </label>
                    {!startsNow && (
                      <input
                        type="datetime-local"
                        aria-label="Starting at"
                        value={isoDateTime(from, zone.value)}
                        onChange={(e) => setFrom(parseIsoDateTime(e.currentTarget.value, zone.value) ?? from)}
                      />
                    )}
                  </div>
                </fieldset>
              )}
            </div>
          </Step>
        )}

        {(name === 'bedtime' || name === 'lock_now') && (
          <Step title="Still usable" help="Everything else is locked. Keep what you’d need in an emergency.">
            <div class="stack">
              <MatcherChips items={allow} empty="Nothing: the whole device locks." onRemove={(id) => setAllow(allow.filter((a) => a.id !== id))} />
              <MatcherAdder kinds={['service', 'app', 'category', 'domain']} label="Keep usable" onAdd={(m) => setAllow([...allow, item(m)])} />
            </div>
          </Step>
        )}

        {name === 'break_the_loop' && (
          <Step title="The loop" help="Counted on each device on its own.">
            <div class="fields">
              <Field label="Opened at least">
                <span class="row" style={{ flexWrap: 'nowrap' }}>
                  <input type="number" min={1} value={opens} onInput={(e) => setOpens(Math.round(Number(e.currentTarget.value)))} />
                  <span class="muted">times</span>
                </span>
              </Field>
              <Field label="Within">
                <DurationInput label="Within" value={withinMs} units={['minutes', 'hours']} onChange={setWithinMs} />
              </Field>
            </div>
          </Step>
        )}

        {name === 'earn_it' && (
          <Step title="How it’s earned" help="Each day, once you reach this goal, the limit pauses for the time you choose.">
            <div class="fields">
              <Field label="Event type" help="Sent by a connected app, e.g. app.focus/session.">
                <input type="text" value={earnType} spellcheck={false} onInput={(e) => setEarnType(e.currentTarget.value)} />
              </Field>
              <Field label="Field to add up" help="Leave blank to count each event as 1.">
                <input type="text" value={earnField} spellcheck={false} onInput={(e) => setEarnField(e.currentTarget.value)} />
              </Field>
              <Field label="From">
                <select value={earnFrom} onChange={(e) => setEarnFrom(e.currentTarget.value)}>
                  <option value="">any app or device</option>
                  {clients.map((d) => (
                    <option key={d.id} value={d.id}>
                      {d.name}
                    </option>
                  ))}
                </select>
              </Field>
              <Field label="At least">
                <input type="number" min={0} step="any" value={atLeast} onInput={(e) => setAtLeast(Number(e.currentTarget.value))} />
              </Field>
              <Field label="Then unlock for">
                <DurationInput label="Unlock for" value={grantsMs} onChange={setGrantsMs} />
              </Field>
            </div>
          </Step>
        )}

        {name === 'ask_someone' && (
          <Step
            title="Who approves"
            help="When blocked, you can send a request. The approver checks your condition and grants a temporary unlock."
          >
            <div class="fields">
              <Field label="Approver">
                {validApprovers.length === 0 ? (
                  <p class="muted small">No other people, apps, or agents are connected to your account yet.</p>
                ) : (
                  <select value={selectedApprover?.key ?? ''} onChange={(e) => setApproverKey(e.currentTarget.value)}>
                    {validApprovers.map((a) => (
                      <option key={a.key} value={a.key}>
                        {a.label}
                      </option>
                    ))}
                  </select>
                )}
              </Field>
              <Field label="What they should check" help="Shown to the approver whenever you ask for an unlock.">
                <input
                  type="text"
                  maxLength={500}
                  placeholder="e.g. Show 500 words written today"
                  value={condition}
                  onInput={(e) => setCondition(e.currentTarget.value)}
                />
              </Field>
              <Field label="Unlock duration (minutes)">
                <input
                  type="number"
                  min={1}
                  max={240}
                  value={opensMinutes}
                  onInput={(e) => setOpensMinutes(Math.max(1, Math.round(Number(e.currentTarget.value))))}
                />
              </Field>
              <Field label="Limit unlocks">
                <div class="row">
                  <label class="check">
                    <input type="checkbox" checked={capEnabled} onChange={(e) => setCapEnabled(e.currentTarget.checked)} />
                    Limit to
                  </label>
                  {capEnabled && (
                    <>
                      <input
                        type="number"
                        min={1}
                        max={20}
                        style={{ width: '72px' }}
                        value={capCount}
                        onInput={(e) => setCapCount(Math.max(1, Math.round(Number(e.currentTarget.value))))}
                      />
                      <select value={capPer} onChange={(e) => setCapPer(e.currentTarget.value as 'day' | 'week')}>
                        <option value="day">per day</option>
                        <option value="week">per week</option>
                      </select>
                    </>
                  )}
                </div>
              </Field>
            </div>
          </Step>
        )}

        {(name === 'daily_limit' || name === 'break_the_loop') && (
          <Step title="What happens" help="Listed in order of preference — each device uses the first action it supports.">
            <ActionList actions={actions} onChange={setActions} />
          </Step>
        )}

        <TermsFields
          terms={terms}
          setTerms={setTerms}
          usesDay={name === 'daily_limit' || name === 'earn_it' || name === 'bedtime'}
          fixedEnd={fixedEnd ? `${durationWords(durationMs)} after it starts` : undefined}
        />
      </div>

      <aside class="aside" aria-label="Reading of the rule">
        <div class="section-head">
          <h2>As you’ve set it</h2>
        </div>
        <div class="reading" aria-live="polite">
          {ruleParagraph(preview, c).map((p, i) => (
            <p key={i} class={i ? 'secondary' : ''}>
              {p}
            </p>
          ))}
        </div>
        <div class="statement" style={{ marginTop: '20px' }}>
          <h3>Removing it later</h3>
          <p>{retireText(preview, c)}</p>
        </div>
        {tried && problems.length > 0 && (
          <ul class="issues" role="alert">
            {problems.map((p) => (
              <li key={p}>{p}</li>
            ))}
          </ul>
        )}
        {error && (
          <p class="error-text" role="alert" style={{ marginTop: '12px' }}>
            {error}
          </p>
        )}
        <div class="row" style={{ marginTop: '20px' }}>
          <button
            type="button"
            class="button primary"
            disabled={offline || addProblem(preview) !== null}
            onClick={() => {
              setTried(true);
              if (problems.length === 0) setReview(true);
            }}
          >
            Review and add
          </button>
          <a class="button quiet" href={href('rules/new')}>
            Back
          </a>
        </div>
        <AddRuleNote rule={preview} send={template} />
      </aside>

      <Confirm open={review} title="Add this block?" confirm="Add the block" busy={busy} error={error} onConfirm={save} onClose={() => setReview(false)}>
        <p>
          <strong style={{ fontWeight: 600 }}>{ruleSentence(preview, c)}</strong>
        </p>
        <p>
          {name === 'focus_session' && !startsNow
            ? 'It is added now and applies from the time you chose, on every device on your account.'
            : 'It applies as soon as you add it, on every device on your account.'}
        </p>
        <p>{retireText(preview, c)}</p>
      </Confirm>
    </div>
  );
}
