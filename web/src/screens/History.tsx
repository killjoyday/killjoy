import { useMemo } from 'preact/hooks';
import type { GroupBy, Interval, TimeMs, UsageSummary } from '../api/types';
import { date, duration, percent } from '../lib/format';
import { route, setQuery } from '../lib/route';
import { addDays, dayStart, isoDate, localParts, parseIsoDate } from '../lib/time';
import { detailFilter, groupKey, groupName, USAGE_TYPES } from '../lib/usage';
import { useDebounced, useLoad, useWatch } from '../state/hooks';
import { api, clientName, now, webApp, zone } from '../state/store';
import { Columns, Strip } from '../ui/charts';
import { Empty, ErrorState, Loading, Segmented } from '../ui/common';
import { IntervalTable } from './Today';
import { DetailNote } from '../ui/rights';

const RANGES: [string, string][] = [
  ['1', 'Today'],
  ['7', '7 days'],
  ['14', '14 days'],
  ['30', '30 days'],
  ['90', '90 days'],
  ['custom', 'Dates'],
];

const GROUP_LABELS: Record<GroupBy, string> = {
  category: 'Category',
  service: 'Service',
  app: 'App',
  domain: 'Site',
  section: 'Section',
  device: 'Device',
};

interface Loaded {
  days: TimeMs[];
  summaries: UsageSummary[];
}

export function History() {
  const tz = zone.value;
  const q = route.value.query;
  const range = q.get('range') ?? '7';
  const by = (q.get('by') as GroupBy | null) ?? 'category';
  const active = q.get('count') === 'active';
  const selected = q.get('group');
  const today = dayStart(now.value, tz);

  // The days shown: the last N, ending today, or a chosen span.
  let first: TimeMs;
  let last: TimeMs; // start of the last day shown
  if (range === 'custom') {
    const from = parseIsoDate(q.get('from') ?? '', tz) ?? addDays(today, -6, tz);
    const to = parseIsoDate(q.get('to') ?? '', tz) ?? today;
    first = Math.min(from, to);
    last = Math.max(from, to);
  } else {
    const n = Math.max(1, Number(range) || 7);
    first = addDays(today, -(n - 1), tz);
    last = today;
  }
  const end = addDays(last, 1, tz);

  const loaded = useLoad<Loaded>(async () => {
    const days: TimeMs[] = [];
    for (let d = first; d < end && days.length < 400; d = addDays(d, 1, tz)) days.push(d);
    const summaries = await Promise.all(days.map((d) => api.usageSummary(d, addDays(d, 1, tz), by, active)));
    return { days, summaries };
  }, [first, end, by, tz, active]);
  // Usage a device sends while this is open, as on Today.
  const reload = useDebounced(loaded.reload, 1500);
  useWatch((m) => {
    if (m.kind === 'event' && USAGE_TYPES.includes(m.event.type) && m.event.time < end) reload();
  });

  const table = useMemo(() => {
    if (!loaded.data) return null;
    const totals = new Map<string, { key: string | null; name?: string; seconds: number; perDay: number[] }>();
    loaded.data.summaries.forEach((s, i) => {
      for (const g of s.groups) {
        const k = String(g.key);
        const row = totals.get(k) ?? { key: g.key, name: g.name, seconds: 0, perDay: new Array(loaded.data!.days.length).fill(0) };
        row.seconds += g.seconds;
        row.perDay[i] = g.seconds;
        totals.set(k, row);
      }
    });
    return [...totals.values()].sort((a, b) => b.seconds - a.seconds);
  }, [loaded.data]);

  const total = loaded.data?.summaries.reduce((a, s) => a + s.total_seconds, 0) ?? 0;
  const dayCount = loaded.data?.days.length ?? 1;
  const maxDay = Math.max(1, ...(table ?? []).flatMap((r) => r.perDay));
  const nameOf = (key: string | null, name?: string) => (by === 'device' ? name ?? (key ? clientName(key) : 'Unknown') : groupName(key, by));
  const chosen = table?.find((r) => String(r.key) === selected) ?? null;

  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>History</h1>
          <p>
            {dayCount === 1 ? date(first, tz) : `${date(first, tz)} to ${date(last, tz)}`}
          </p>
        </div>
      </header>
      <DetailNote />

      <div class="row" style={{ gap: '16px 24px', marginBottom: '28px' }}>
        <Segmented label="Range" value={range} options={RANGES} onChange={(v) => setQuery({ range: v, group: undefined })} />
        {range === 'custom' && (
          <div class="row">
            <label class="row" style={{ gap: '6px' }}>
              <span class="muted small">From</span>
              <input type="date" value={isoDate(first, tz)} max={isoDate(today, tz)} onChange={(e) => setQuery({ from: e.currentTarget.value })} />
            </label>
            <label class="row" style={{ gap: '6px' }}>
              <span class="muted small">to</span>
              <input type="date" value={isoDate(last, tz)} max={isoDate(today, tz)} onChange={(e) => setQuery({ to: e.currentTarget.value })} />
            </label>
          </div>
        )}
        <Segmented
          label="Group by"
          value={by}
          options={[
            ['category', 'Category'],
            ['service', 'Service'],
            ['app', 'App'],
            ['domain', 'Site'],
            ['section', 'Section'],
            ['device', 'Device'],
          ]}
          onChange={(v) => setQuery({ by: v, group: undefined })}
        />
        <Segmented
          label="Count"
          value={active ? 'active' : 'all'}
          options={[
            ['all', 'All use'],
            ['active', 'Active only'],
          ]}
          onChange={(v) => setQuery({ count: v === 'active' ? 'active' : undefined })}
        />
      </div>

      {loaded.error && !loaded.data ? (
        <ErrorState error={loaded.error} retry={loaded.reload} what="history" />
      ) : !loaded.data || !table ? (
        <Loading what="Loading history" />
      ) : total === 0 ? (
        <Empty title="Nothing recorded in these days">
          <p>
            {webApp.value
              ? 'Try a longer date range, or check that your devices have synced recently.'
              : 'Choose a longer range, or check that Killjoy is running on this device.'}
          </p>
        </Empty>
      ) : (
        <>
          <section class="section" aria-label="Totals">
            <div class="figures">
              <div class="figure">
                <div class="value">{duration(total)}</div>
                <div class="label">In all</div>
              </div>
              <div class="figure">
                <div class="value small-value">{duration(total / dayCount)}</div>
                <div class="label">A day on average</div>
              </div>
              {chosen && (
                <div class="figure">
                  <div class="value small-value">{duration(chosen.seconds / dayCount)}</div>
                  <div class="label">A day on {nameOf(chosen.key, chosen.name)}</div>
                </div>
              )}
            </div>
          </section>

          {dayCount > 1 && (
            <section class="section" aria-labelledby="daily-h">
              <div class="section-head">
                <h2 id="daily-h">Each day</h2>
                <p>{chosen ? `${nameOf(chosen.key, chosen.name)} highlighted` : 'Choose a row below to see its share of each day'}</p>
              </div>
              <Columns
                label={`Screen time per day${chosen ? `, with ${nameOf(chosen.key, chosen.name)}` : ''}`}
                columns={loaded.data.days.map((d, i) => {
                  const p = localParts(d + 12 * 3600_000, tz);
                  return {
                    key: String(d),
                    label: dayCount > 14 ? `${p.day}` : new Intl.DateTimeFormat(undefined, { timeZone: tz, weekday: 'short' }).format(d + 12 * 3600_000),
                    title: date(d, tz),
                    total: loaded.data!.summaries[i]!.total_seconds,
                    part: chosen ? chosen.perDay[i] : undefined,
                  };
                })}
                onPick={(key) => setQuery({ range: 'custom', from: isoDate(Number(key), tz), to: isoDate(Number(key), tz) })}
              />
              <p class="help" style={{ marginTop: '6px' }}>
                Choose a day to see it alone.
              </p>
            </section>
          )}

          <section class="section" aria-labelledby="groups-h">
            <div class="section-head">
              <h2 id="groups-h">By {GROUP_LABELS[by].toLowerCase()}</h2>
              <p>Select a row to see its activity</p>
            </div>
            <div class="table-wrap">
              <table>
                <thead>
                  <tr>
                    <th>{GROUP_LABELS[by]}</th>
                    {dayCount > 1 && <th>Each day</th>}
                    <th class="r">Total</th>
                    {dayCount > 1 && <th class="r">A day</th>}
                    <th class="r hide-narrow">Share</th>
                  </tr>
                </thead>
                <tbody>
                  {table.map((r) => {
                    const key = String(r.key);
                    const on = key === selected;
                    return (
                      <tr
                        key={key}
                        class={`selectable ${on ? 'selected' : ''}`}
                        onClick={() => setQuery({ group: on ? undefined : key })}
                      >
                        <td>
                          <button
                            type="button"
                            class="link-button"
                            aria-pressed={on}
                            onClick={(e) => {
                              e.stopPropagation();
                              setQuery({ group: on ? undefined : key });
                            }}
                          >
                            {nameOf(r.key, r.name)}
                          </button>
                        </td>
                        {dayCount > 1 && (
                          <td>
                            <Strip values={r.perDay} max={maxDay} label={`${nameOf(r.key, r.name)} each day`} />
                          </td>
                        )}
                        <td class="r num">{duration(r.seconds)}</td>
                        {dayCount > 1 && <td class="r num muted">{duration(r.seconds / dayCount)}</td>}
                        <td class="r num muted hide-narrow">{percent(r.seconds, total)}</td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </section>

          {active && (
            <p class="help">
              Active only leaves out idle time (such as audio or video playing while you’re away). Limits still count all use.
            </p>
          )}

          {chosen && <Intervals from={first} to={end} by={by} active={active} groupKey_={chosen.key} title={nameOf(chosen.key, chosen.name)} />}
        </>
      )}
    </div>
  );
}

function Intervals({ from, to, by, active, groupKey_, title }: { from: TimeMs; to: TimeMs; by: GroupBy; active: boolean; groupKey_: string | null; title: string }) {
  const loaded = useLoad<Interval[]>(async () => {
    const filter = detailFilter(groupKey_, by) ?? {};
    // Flooded: an interval split at the hour or by a restart shows as one row.
    const all = await api.allIntervals({ from, to, ...filter, active, flood: true });
    return all.filter((i) => groupKey(i, by) === groupKey_);
  }, [from, to, by, active, groupKey_]);
  return (
    <section class="section" aria-labelledby="intervals-h">
      <div class="section-head">
        <h2 id="intervals-h">{title} — activity</h2>
        {loaded.data && (
          <p>
            {loaded.data.length} {loaded.data.length === 1 ? 'entry' : 'entries'}, latest first
          </p>
        )}
      </div>
      {loaded.error ? (
        <ErrorState error={loaded.error} retry={loaded.reload} what="activity" />
      ) : !loaded.data ? (
        <Loading what="Loading activity" />
      ) : loaded.data.length === 0 ? (
        <p class="faint">None in this range.</p>
      ) : (
        <IntervalTable intervals={loaded.data} showDate />
      )}
    </section>
  );
}
