import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { RuleState } from '../api/types';
import {
  limitOf,
  retireConsequence,
  retireShort,
  retireText,
  ruleParagraph,
  ruleSentence,
  stateText,
  type Tone,
} from '../lib/describe';
import { duration, durationWords, list, relative, when } from '../lib/format';
import { href } from '../lib/route';
import { dayStart } from '../lib/time';
import { useDebounced, useLoad, useWatch } from '../state/hooks';
import { api, connection, ctx, now, refreshRules, rules, rulesError, zone } from '../state/store';
import { Confirm, Empty, Loading } from '../ui/common';
import { proposals, retireProblem } from '../state/rights';
import { RulesNote } from '../ui/rights';
import { categoryName, serviceName } from '../lib/catalog';

type Bucket = 'now' | 'standing' | 'retired';

function bucketOf(r: RuleState, t: number): Bucket {
  if (r.retired !== undefined && r.retired <= t) return 'retired';
  if (r.rule.kind === 'block' && (r.in_force || r.unreadable) && !r.lifted) return 'now';
  return 'standing';
}

export function Rules() {
  const all = rules.value;
  const t = now.value;
  const [showRetired, setShowRetired] = useState(false);

  if (!all) {
    return (
      <div class="page">
        <header class="page-head">
          <h1>Rules</h1>
        </header>
        {rulesError.value ? (
          <div class="state" role="alert">
            <h2>Can’t load rules</h2>
            <p>The service said: {rulesError.value}</p>
            <div class="actions">
              <button class="button" onClick={() => void refreshRules()}>
                Try again
              </button>
            </div>
          </div>
        ) : (
          <Loading what="Loading rules" />
        )}
      </div>
    );
  }

  const groups: Record<Bucket, RuleState[]> = { now: [], standing: [], retired: [] };
  for (const r of all) groups[bucketOf(r, t)].push(r);
  const byName = (a: RuleState, b: RuleState) => (a.rule.name ?? '').localeCompare(b.rule.name ?? '');
  groups.now.sort(byName);
  groups.standing.sort((a, b) => (a.rule.kind === b.rule.kind ? byName(a, b) : a.rule.kind === 'block' ? -1 : 1));
  groups.retired.sort((a, b) => (b.retired ?? 0) - (a.retired ?? 0));

  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>Rules</h1>
          <p>
            {groups.now.length} in force now, {groups.standing.length} more standing
            {groups.retired.length ? `, ${groups.retired.length} retired` : ''}.
          </p>
        </div>
        <a class="button primary" href={href('rules/new')}>
          New rule
        </a>
      </header>
      <RulesNote />

      {all.length === 0 ? (
        <Empty title="No rules yet">
          <p>
            Rules are commitments made ahead of time. A block applies the moment you add it, and comes off only on the terms
            you set when you made it. Start from a template, such as a daily limit or a bedtime.
          </p>
          <div class="actions">
            <a class="button primary" href={href('rules/new')}>
              Add your first rule
            </a>
          </div>
        </Empty>
      ) : (
        <>
          <RuleGroup title="In force now" note="Restricting something at this moment" rules={groups.now} empty="Nothing is being restricted right now." />
          <RuleGroup
            title="Standing"
            note="Waiting for their conditions, lifted for now, or allows"
            rules={groups.standing}
            empty="No other rules."
          />
          {groups.retired.length > 0 && (
            <section class="section">
              <div class="section-head">
                <h2>Retired</h2>
                <button class="button quiet small" type="button" aria-expanded={showRetired} onClick={() => setShowRetired(!showRetired)}>
                  {showRetired ? 'Hide' : `Show ${groups.retired.length}`}
                </button>
              </div>
              {showRetired && (
                <ul class="list">
                  {groups.retired.map((r) => (
                    <RuleRow key={r.rule.id} state={r} />
                  ))}
                </ul>
              )}
            </section>
          )}
        </>
      )}
    </div>
  );
}

function RuleGroup({ title, note, rules: list_, empty }: { title: string; note: string; rules: RuleState[]; empty: string }) {
  return (
    <section class="section">
      <div class="section-head">
        <h2>{title}</h2>
        <p>{note}</p>
      </div>
      {list_.length === 0 ? (
        <p class="faint">{empty}</p>
      ) : (
        <ul class="list">
          {list_.map((r) => (
            <RuleRow key={r.rule.id} state={r} />
          ))}
        </ul>
      )}
    </section>
  );
}

function StateWord({ tone, children }: { tone: Tone; children: string }) {
  return <span class={`state-word ${tone}`}>{children}</span>;
}

function RuleRow({ state }: { state: RuleState }) {
  const c = ctx.value;
  const s = stateText(state, c);
  const retired = state.retired !== undefined && state.retired <= c.now;
  return (
    <li class="rule">
      <div class="title">
        <h3>
          <a href={href(`rules/${state.rule.id}`)}>{state.rule.name || 'Unnamed rule'}</a>
        </h3>
        <span class="tag">{state.rule.kind}</span>
        <StateWord tone={s.tone}>{s.label}</StateWord>
      </div>
      <p class="sentence">{ruleSentence(state.rule, c)}</p>
      <p class="state">
        {retired ? s.detail[0] : retireShort(state.rule, c)}
        <Progress state={state} />
      </p>
      {!retired && (
        <div class="controls">
          <RetireControls state={state} compact />
        </div>
      )}
    </li>
  );
}

/** For a limit on time today: how much is used, from the usage summary. */
function Progress({ state }: { state: RuleState }) {
  const limit = limitOf(state.rule);
  const target = state.rule.target;
  const single = 'any' in target && target.any.length === 1 ? target.any[0]! : null;
  const by = single && 'category' in single ? 'category' : single && 'service' in single ? 'service' : null;
  const key = single ? ('category' in single ? single.category : 'service' in single ? single.service : null) : null;
  const tz = zone.value;
  const reset = state.rule.time?.day_resets ?? 240;
  const ruleZone = state.rule.time?.zone && state.rule.time.zone !== 'device' ? state.rule.time.zone : tz;
  const from = dayStart(now.value, ruleZone, reset);
  const enabled = !!limit && limit.window === 'day' && !!by && !!key && state.retired === undefined;
  const used = useLoad(async () => {
    if (!enabled) return null;
    const summary = await api.usageSummary(from, now.value + 1, by!);
    return summary.groups.find((g) => g.key === key)?.seconds ?? 0;
  }, [enabled, from, by, key]);
  const reload = useDebounced(used.reload, 2000);
  useWatch((m) => {
    if (enabled && m.kind === 'event' && m.event.type === 'core/usage') reload();
  });
  if (!enabled || used.data === null || used.data === undefined) return null;
  const name = by === 'category' ? categoryName(key!).toLowerCase() : serviceName(key!);
  const left = limit!.seconds - used.data;
  return (
    <>
      {' · '}
      {duration(used.data)} of {duration(limit!.seconds)} {name} used today{left > 0 ? `, ${duration(left)} left` : ''}
    </>
  );
}

/** Retire, or cancel a pending retirement, each confirmed with what will happen. */
export function RetireControls({ state, compact = false }: { state: RuleState; compact?: boolean }) {
  const c = ctx.value;
  const [dialog, setDialog] = useState<'retire' | 'cancel' | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [done, setDone] = useState<string | null>(null);
  const pending = state.retiring?.[0];
  const offline = connection.value === 'offline';
  const name = state.rule.name || 'this rule';
  // In the web app, the grant may not allow retiring; a device can be asked instead.
  const barred = retireProblem();
  const ask = barred !== null && proposals.retire !== null;

  const act = async () => {
    setBusy(true);
    setError(null);
    try {
      if (dialog === 'retire' && ask) {
        await proposals.retire!(state.rule.id);
        setDone('Asked. A device will ask whether to retire it.');
      } else if (dialog === 'retire') {
        const r = await api.retireRule(state.rule.id);
        setDone(
          r.at !== undefined
            ? r.at <= Date.now() + 5000
              ? 'Retired.'
              : `Retiring ${when(r.at, c.zone, Date.now())}.`
            : r.needs_approval
              ? 'Retirement requested; waiting for approval.'
              : 'Retirement requested.',
        );
      } else if (dialog === 'cancel' && pending) {
        await api.cancelRetirement(pending.event);
        setDone('Retirement cancelled.');
      }
      setDialog(null);
      void refreshRules();
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  return (
    <>
      {pending ? (
        <button class="button small" type="button" disabled={offline || barred !== null} title={barred ?? undefined} onClick={() => (setError(null), setDialog('cancel'))}>
          Cancel retirement
        </button>
      ) : (
        <button class={`button small ${compact ? 'quiet' : ''}`} type="button" disabled={offline || (barred !== null && !ask)} title={barred ?? undefined} onClick={() => (setError(null), setDialog('retire'))}>
          Retire…
        </button>
      )}
      {done && (
        <span class="small muted" role="status">
          {done}
        </span>
      )}
      <Confirm
        open={dialog === 'retire'}
        title={`Retire ${name}?`}
        confirm={ask ? 'Ask a device' : state.rule.kind === 'allow' ? 'Retire now' : 'Ask to retire'}
        danger
        busy={busy}
        error={error}
        onConfirm={act}
        onClose={() => setDialog(null)}
      >
        {ask && <p>{barred} You can ask instead: a device shows the request, and the retirement starts only if it’s accepted there.</p>}
        <p>{retireConsequence(state.rule, { ...c, now: Date.now() })}</p>
        {state.rule.kind === 'block' && (state.rule.retire?.delay_ms ?? 0) > 0 && (
          <p class="muted">
            This wait is the one you chose when you made the rule ({durationWords(state.rule.retire!.delay_ms!)}), so that a
            moment’s impulse can’t undo it.
          </p>
        )}
      </Confirm>
      <Confirm
        open={dialog === 'cancel'}
        title={`Keep ${name}?`}
        confirm="Cancel the retirement"
        busy={busy}
        error={error}
        onConfirm={act}
        onClose={() => setDialog(null)}
      >
        <p>
          The pending retirement is withdrawn at once and {name} carries on as before.
          {pending?.at !== undefined && ` It would otherwise have stopped ${when(pending.at, c.zone, c.now)}.`}
        </p>
        <p class="muted">If you change your mind later, retiring it again starts the full wait from the beginning.</p>
      </Confirm>
    </>
  );
}

export function RuleDetail({ id }: { id: string }) {
  const all = rules.value;
  const c = ctx.value;
  if (!all) return <Loading what="Loading rule" />;
  const state = all.find((r) => r.rule.id === id);
  if (!state) {
    return (
      <div class="page">
        <Empty title="No such rule">
          <p>
            This device doesn’t know a rule with the id <code>{id}</code>. <a href={href('rules')}>Back to all rules</a>
          </p>
        </Empty>
      </div>
    );
  }
  const s = stateText(state, c);
  const retired = state.retired !== undefined && state.retired <= c.now;
  const rule = state.rule;
  return (
    <div class="page">
      <p class="small" style={{ marginBottom: '8px' }}>
        <a href={href('rules')}>Rules</a>
      </p>
      <header class="page-head">
        <div>
          <h1>{rule.name || 'Unnamed rule'}</h1>
          <p>
            A {rule.kind}, added {state.received ? when(state.received, c.zone, c.now) : 'here and not yet sent'}.
          </p>
        </div>
        <div class="row">
          {!retired && <RetireControls state={state} />}
          <a class="button" href={href('rules/new/build', { from: rule.id })}>
            {retired ? 'Use as a starting point' : 'Change…'}
          </a>
        </div>
      </header>

      <div class="cols-wide">
        <section>
          <div class="reading">
            {ruleParagraph(rule, c).map((p, i) => (
              <p key={i} class={i ? 'secondary' : ''}>
                {p}
              </p>
            ))}
          </div>
          <div class="section">
            <div class="section-head">
              <h2>Removing it</h2>
            </div>
            <p>{retireText(rule, c)}</p>
          </div>
        </section>
        <section>
          <div class="section-head">
            <h2>State</h2>
            <span class={`state-word ${s.tone}`}>{s.label}</span>
          </div>
          <div class="stack">
            {s.detail.map((d, i) => (
              <p key={i}>{d}</p>
            ))}
            {state.wins_against && state.wins_against.length > 0 && (
              <p class="muted">
                Overrides:{' '}
                {list(
                  state.wins_against.map((w) => c.rules?.[w] ?? w),
                )}
                .
              </p>
            )}
            {(state.retiring ?? []).map((r) => (
              <p key={r.event} class="muted small">
                Retirement requested {r.requested ? relative(r.requested, c.now) : 'here, not yet sent'}.
              </p>
            ))}
          </div>
          <details class="section">
            <summary>The rule as stored</summary>
            <pre class="json">{JSON.stringify(rule, null, 2)}</pre>
          </details>
        </section>
      </div>
    </div>
  );
}
