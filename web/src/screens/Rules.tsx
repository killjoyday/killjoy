import { useState } from 'preact/hooks';
import { ApiError } from '../api/client';
import type { RuleState } from '../api/types';
import {
  awaitsMe,
  progressText,
  retireConsequence,
  retireShort,
  retireText,
  ruleParagraph,
  ruleSentence,
  senderName,
  stateText,
  type Tone,
} from '../lib/describe';
import { basisLabel, formatExplainValue, groupExplanation, type ExplainPiece, type ExplainUnit } from '../lib/explain';
import { clock, durationWords, list, relative, when } from '../lib/format';
import { href } from '../lib/route';
import { USAGE_TYPES } from '../lib/usage';
import { useDebounced, useLoad, useWatch } from '../state/hooks';
import { api, clientName, connection, ctx, currentNow, now, refreshRules, rules, rulesError, status, webApp } from '../state/store';
import { Confirm, Empty, Loading, Meter } from '../ui/common';
import { proposals, retireProblem } from '../state/rights';
import { RulesNote, perDeviceGap } from '../ui/rights';
import { wayNow, wayText, wayUse } from '../lib/ways';

type Bucket = 'waiting' | 'now' | 'standing' | 'retired';

function bucketOf(r: RuleState, t: number): Bucket {
  if (r.retired !== undefined && r.retired <= t) return 'retired';
  if (r.awaiting_acceptance) return 'waiting';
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

  const groups: Record<Bucket, RuleState[]> = { waiting: [], now: [], standing: [], retired: [] };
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
            {groups.retired.length ? `, ${groups.retired.length} retired` : ''}
            {groups.waiting.length ? `, ${groups.waiting.length} waiting for acceptance` : ''}.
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
          {groups.waiting.length > 0 && (
            <RuleGroup
              title="Waiting for acceptance"
              note="Made by one person about another. They don’t count until the person they’re about accepts them."
              rules={groups.waiting}
              empty=""
            />
          )}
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
  const prog = state.progress ? progressText(state.rule, state.progress, c) : null;
  const by = senderName(state.sender, c);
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
        {by && ` · added by ${by}`}
        {prog && ` · ${prog.inline}`}
        {!prog && perDeviceGap(state, true) && ` · ${perDeviceGap(state, true)}`}
      </p>
      {!retired && state.progress && state.progress.limit > 0 && (
        <div class="rule-meter">
          <Meter fraction={state.progress.value / state.progress.limit} holding={state.in_force || state.progress.value >= state.progress.limit} />
        </div>
      )}
      {!retired && state.way_through && (state.in_force || state.lifted) && <WayThrough state={state} compact />}
      {awaitsMe(state, c) ? (
        <div class="controls">
          <a class="button small" href={href('proposals')}>
            {webApp.value ? 'See it under Proposals' : 'Accept under Proposals'}
          </a>
        </div>
      ) : (
        !retired &&
        ownsIt(state) && (
          <div class="controls">
            <RetireControls state={state} compact />
          </div>
        )
      )}
    </li>
  );
}

/**
 * A block's way through, where it stands, and on a device the means to use
 * it, in the words of the phone's block screen. The web app shows it but
 * can't use it: a use counts only from a device of the person.
 */
function WayThrough({ state, compact = false }: { state: RuleState; compact?: boolean }) {
  const c = ctx.value;
  const way = state.way_through!;
  const [open, setOpen] = useState(false);
  const [note, setNote] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const device = !webApp.value;
  const at = wayNow(way, c.zone, c.now, device);
  const use = wayUse(way.way);
  const isApproval = way.way.how.kind === 'approval';
  const offline = connection.value === 'offline';
  const name = state.rule.name || 'this rule';

  const act = async () => {
    if (!use && !isApproval) return;
    setBusy(true);
    setError(null);
    try {
      if (isApproval) {
        const trimmed = note.trim();
        await api.requestUnlock(state.rule.id, trimmed ? { note: trimmed } : {});
        setNote('');
      } else if (use) {
        await api.useWay(state.rule.id, use);
      }
      setOpen(false);
      void refreshRules();
    } catch (e) {
      setError(e instanceof ApiError ? e.message : String(e));
    } finally {
      setBusy(false);
    }
  };

  const body = (
    <>
      {at.lines.map((line, i) => (
        <p key={i} class={i ? 'muted small' : compact ? 'state' : ''}>
          {line}
        </p>
      ))}
      {!device && !at.spent && way.way.how.kind !== 'tag' && <p class="muted small">It can be used on a device of yours, not here.</p>}
      {at.action && (
        <div class="controls">
          <button class="button small" type="button" disabled={offline} onClick={() => (setError(null), setOpen(true))}>
            {at.action}…
          </button>
        </div>
      )}
      <Confirm
        open={open}
        title={`${at.action ?? 'Use the way through'} for ${name}?`}
        confirm={at.action ?? 'Use it'}
        busy={busy}
        error={error}
        onConfirm={act}
        onClose={() => setOpen(false)}
      >
        <p>{wayText(way.way)}</p>
        {isApproval ? (
          <div style={{ marginTop: '12px' }}>
            <label class="field-label" for={`unlock-note-${state.rule.id}`}>
              Note for your approver (optional)
            </label>
            <input
              id={`unlock-note-${state.rule.id}`}
              type="text"
              maxLength={500}
              placeholder="e.g. Finished the chapter draft"
              value={note}
              onInput={(e) => setNote(e.currentTarget.value)}
            />
          </div>
        ) : (
          <p class="muted">It counts on every device, and the relay stamps the time, so changing a clock doesn’t change it.</p>
        )}
      </Confirm>
    </>
  );
  if (compact) return <div class="way-through">{body}</div>;
  return (
    <div class="section">
      <div class="section-head">
        <h2>A way through</h2>
      </div>
      <div class="stack">
        {!(state.in_force || state.lifted) && <p>{wayText(way.way)}</p>}
        {(state.in_force || state.lifted) && body}
      </div>
    </div>
  );
}

/** Only a rule's owner retires it; for anyone else's rule the controls would only be refused. */
function ownsIt(state: RuleState): boolean {
  const me = ctx.value.person;
  return me === undefined || state.rule.owner === me;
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
        const t = currentNow();
        setDone(
          r.at !== undefined
            ? r.at <= t + 5000
              ? 'Retired.'
              : `Retiring ${when(r.at, c.zone, t)}.`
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
        <p>{retireConsequence(state.rule, { ...c, now: currentNow() })}</p>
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
  const by = senderName(state.sender, c);
  const prog = state.progress ? progressText(rule, state.progress, c) : null;
  const pct =
    state.progress && state.progress.limit > 0
      ? Math.min(100, Math.max(0, (state.progress.value / state.progress.limit) * 100))
      : 0;
  return (
    <div class="page">
      <p class="small" style={{ marginBottom: '8px' }}>
        <a href={href('rules')}>Rules</a>
      </p>
      <header class="page-head">
        <div>
          <h1>{rule.name || 'Unnamed rule'}</h1>
          <p>
            A {rule.kind}, added{by ? ` by ${by}` : ''}{' '}
            {state.received ? when(state.received, c.zone, c.now) : 'here and not yet sent'}.
          </p>
        </div>
        <div class="row">
          {awaitsMe(state, c) && (
            <a class="button primary" href={href('proposals')}>
              {webApp.value ? 'See it under Proposals' : 'Accept under Proposals'}
            </a>
          )}
          {!retired && ownsIt(state) && <RetireControls state={state} />}
          <a class="button" href={href('rules/new/build', { from: rule.id })}>
            {retired ? 'Use as a starting point' : 'Change…'}
          </a>
        </div>
      </header>

      <div class="cols-wide">
        <section>
          <div class="reading">
            {ruleParagraph(rule, c, state.way_through?.way).map((p, i) => (
              <p key={i} class={i ? 'secondary' : ''}>
                {p}
              </p>
            ))}
          </div>
          {!retired && state.way_through && <WayThrough state={state} />}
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
            {prog && state.progress && (
              <div class="progress-box stack">
                <div class="spread">
                  <span class="num">{prog.summary}</span>
                  {prog.remaining && <span class="muted small num">{prog.remaining}</span>}
                </div>
                <div class="progress-track" aria-hidden="true">
                  <div
                    class={`progress-fill${state.progress.value >= state.progress.limit ? ' over' : ''}`}
                    style={{ width: `${pct}%` }}
                  />
                </div>
                {prog.devices.length > (state.progress.shared ? 0 : 1) && (
                  <ul class="list tight">
                    {prog.devices.map((d) => (
                      <li key={d.id} class="spread small">
                        <span>
                          {d.name}
                          {d.thisDevice && <span class="faint"> · this device</span>}
                        </span>
                        <span class="num muted">{d.text}</span>
                      </li>
                    ))}
                  </ul>
                )}
              </div>
            )}
            {perDeviceGap(state) && (
              <p class="muted" role="note">
                {perDeviceGap(state)}
              </p>
            )}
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

      {!retired && !state.unreadable && <WhatCounted state={state} />}
    </div>
  );
}

function pieceTime(p: ExplainPiece, unit: ExplainUnit, multiDay: boolean, tz: string, nowMs: number): string {
  const start = multiDay ? when(p.start, tz, nowMs) : clock(p.start, tz);
  if (unit === 'opens' || p.end <= p.start) return start;
  return `${start}–${clock(p.end, tz)}`;
}

function WhatCounted({ state }: { state: RuleState }) {
  const c = ctx.value;
  const s = status.value;
  const progressValue = state.progress?.value;
  const explained = useLoad(() => api.explainRule(state.rule.id), [state.rule.id, progressValue]);
  const reload = useDebounced(explained.reload, 1000);
  useWatch((m) => {
    if (m.kind === 'rules') reload();
    if (m.kind === 'event' && [...USAGE_TYPES, 'core/session', 'core/contribution', 'core/mapping'].includes(m.event.type)) {
      reload();
    }
  });

  if (explained.error) {
    return (
      <section class="section" aria-labelledby="counted-h">
        <div class="section-head">
          <h2 id="counted-h">What counted</h2>
        </div>
        <p class="muted small">Couldn’t load the breakdown: {explained.error.message}</p>
      </section>
    );
  }
  if (!explained.data || explained.data.aggregates.length === 0) return null;

  const opts = {
    thisDeviceId: s?.device ?? '',
    thisDeviceName: s?.device_name ?? 'this device',
    webApp: webApp.value,
    clientName: (id: string) => clientName(id).replace(/ \((this device|this browser)\)$/, ''),
  };

  return (
    <section class="section explain" aria-labelledby="counted-h">
      <div class="section-head">
        <h2 id="counted-h">What counted</h2>
        <p>The pieces the rule counted in its current window.</p>
      </div>
      <div class="stack">
        {explained.data.aggregates.map((agg, idx) => {
          const grouped = groupExplanation(agg, opts);
          const multiDay = (agg.window_end ?? c.now) - agg.window_start > 26 * 3_600_000;
          return (
            <div key={agg.index} class="explain-aggregate">
              <div class="spread explain-window">
                <span class="small muted">
                  {explained.data!.aggregates.length > 1 ? `Limit ${idx + 1} · ` : ''}
                  Since {when(agg.window_start, c.zone, c.now)}
                </span>
                <span class="num small">
                  {formatExplainValue(grouped.total, grouped.unit)} of {formatExplainValue(agg.limit, grouped.unit)}
                </span>
              </div>
              {grouped.devices.length === 0 ? (
                <p class="muted small">Nothing has counted in this window yet.</p>
              ) : (
                <>
                  <div class="explain-devices">
                    {grouped.devices.map((dev) => (
                      <div key={dev.device} class="explain-device">
                        <div class="spread explain-device-head">
                          <h3>
                            {dev.name}
                            {dev.thisDevice && <span class="faint"> · this device</span>}
                          </h3>
                          <span class="num muted">{formatExplainValue(dev.total, grouped.unit)}</span>
                        </div>
                        {dev.activities.length === 0 ? (
                          <p class="small muted">
                            Reported from {dev.name}. Detailed intervals aren’t held here.
                          </p>
                        ) : (
                          <ul class="list tight explain-activities">
                            {dev.activities.map((act) => (
                              <li key={act.key}>
                                <div class="spread explain-activity-head">
                                  <span>
                                    {act.label}
                                    {act.detail && <span class="faint small mono"> {act.detail}</span>}
                                  </span>
                                  <span class="num">{formatExplainValue(act.total, grouped.unit)}</span>
                                </div>
                                <ul class="explain-pieces">
                                  {act.pieces.map((p) => {
                                    const basis = basisLabel(p.basis);
                                    return (
                                      <li key={`${p.event}@${p.start}`} class="explain-piece small">
                                        <span class="num muted">
                                          {pieceTime(p, grouped.unit, multiDay, c.zone, c.now)}
                                        </span>
                                        <span class="explain-basis faint">{basis ?? ''}</span>
                                        <span class="num muted r">
                                          {formatExplainValue(p.value, grouped.unit)}
                                        </span>
                                      </li>
                                    );
                                  })}
                                </ul>
                              </li>
                            ))}
                          </ul>
                        )}
                        {dev.activities.length > 0 && dev.unaccounted > 0 && (
                          <p class="small muted explain-unaccounted">
                            + {formatExplainValue(dev.unaccounted, grouped.unit)} reported by {dev.name}, not yet synced here.
                          </p>
                        )}
                        {dev.activities.length > 0 && dev.unaccounted < 0 && (
                          <p class="small muted explain-unaccounted">
                            {formatExplainValue(dev.piecesTotal, grouped.unit)} in synced intervals; {dev.name} last reported{' '}
                            {formatExplainValue(dev.total, grouped.unit)}.
                          </p>
                        )}
                      </div>
                    ))}
                  </div>
                  <div class="spread explain-total">
                    {/* Counted on each device on its own: the devices aren't added up. */}
                    <span>{!state.progress?.shared && grouped.devices.length > 1 ? 'Highest on one device' : 'Total counted'}</span>
                    <span class="num">{formatExplainValue(grouped.total, grouped.unit)}</span>
                  </div>
                </>
              )}
            </div>
          );
        })}
      </div>
    </section>
  );
}
