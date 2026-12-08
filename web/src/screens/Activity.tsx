import { useState } from 'preact/hooks';
import type { StoredEvent, StreamClass } from '../api/types';
import { EVENT_TYPES, eventText } from '../lib/events';
import { clock, date } from '../lib/format';
import { route, setQuery } from '../lib/route';
import { dayStart } from '../lib/time';
import { useLoad, useWatch } from '../state/hooks';
import { api, clientName, ctx, currentNow, devices, now, webApp, zone } from '../state/store';
import { Empty, ErrorState, Field, Loading, useId } from '../ui/common';
import { DetailNote } from '../ui/rights';

const PAGE = 200;

const CLASSES: [StreamClass, string][] = [
  ['detail', 'Usage, opens & blocks'],
  ['rules', 'Rules & categories'],
  ['state', 'Device sync & status'],
  ['summary', 'Daily summaries'],
  ['ext', 'Apps & agents'],
];

const TYPE_NAMES = Object.fromEntries(EVENT_TYPES);

/** Whether an event passes the filters, as GET /events would decide. */
export function matches(e: StoredEvent, f: { type?: string; stream_class?: string; sender?: string }): boolean {
  if (f.type) {
    if (f.type.endsWith('*') ? !e.type.startsWith(f.type.slice(0, -1)) : e.type !== f.type) return false;
  }
  if (f.stream_class && e.stream_class !== f.stream_class) return false;
  if (f.sender && e.sender !== f.sender) return false;
  return true;
}

export function Activity() {
  const q = route.value.query;
  const filters = {
    type: q.get('type') || undefined,
    stream_class: (q.get('class') as StreamClass | null) || undefined,
    sender: q.get('sender') || undefined,
  };
  const [paused, setPaused] = useState(false);
  const [live, setLive] = useState<StoredEvent[]>([]);
  const [held, setHeld] = useState<StoredEvent[]>([]);
  const [older, setOlder] = useState<StoredEvent[]>([]);
  const [more, setMore] = useState<'idle' | 'loading' | 'done'>('idle');
  const typeList = useId('types');

  const key = `${filters.type}|${filters.stream_class}|${filters.sender}`;
  const page = useLoad(async () => {
    setLive([]);
    setHeld([]);
    setOlder([]);
    setMore('idle');
    const r = await api.events({ ...filters, to: currentNow() + 60_000, limit: PAGE, order: 'desc' });
    if (r.events.length < PAGE) setMore('done');
    return r.events;
  }, [key]);

  useWatch((m) => {
    if (m.kind !== 'event' || !matches(m.event, filters)) return;
    if (paused) setHeld((h) => [m.event, ...h]);
    else setLive((l) => [m.event, ...l]);
  });

  const shown = dedupe([...live, ...(page.data ?? []), ...older]);

  const loadOlder = async () => {
    const last = shown[shown.length - 1];
    if (!last) return;
    setMore('loading');
    try {
      // `to` is exclusive; ask up to one past the oldest so events sharing
      // its time aren't skipped, and drop the ones already shown.
      const r = await api.events({ ...filters, to: last.time + 1, limit: PAGE, order: 'desc' });
      setOlder((o) => [...o, ...r.events]);
      setMore(r.events.length < PAGE ? 'done' : 'idle');
    } catch {
      setMore('idle');
    }
  };

  const resume = () => {
    setLive((l) => [...held, ...l]);
    setHeld([]);
    setPaused(false);
  };

  const senders = devices.value ?? [];
  const filtered = Boolean(filters.type || filters.stream_class || filters.sender);

  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>Activity</h1>
          <p>
            {webApp.value
              ? 'Recent activity synced from your devices, newest first.'
              : 'Everything recorded on this device, newest first. New items appear as they arrive.'}
          </p>
        </div>
        <div class="row">
          {paused ? (
            <button type="button" class="button" onClick={resume}>
              Resume{held.length ? ` (${held.length} new)` : ''}
            </button>
          ) : (
            <button type="button" class="button quiet" onClick={() => setPaused(true)}>
              Pause
            </button>
          )}
        </div>
      </header>
      <DetailNote />

      <form class="filters" role="search" aria-label="Filter events" onSubmit={(e) => e.preventDefault()}>
        <Field label="Type">
          <input
            type="search"
            list={typeList}
            spellcheck={false}
            placeholder="All types, or filter (e.g. app.*)"
            value={filters.type ?? ''}
            onChange={(e) => setQuery({ type: e.currentTarget.value.trim() || undefined })}
          />
        </Field>
        <datalist id={typeList}>
          {EVENT_TYPES.map(([t, name]) => (
            <option key={t} value={t}>
              {name}
            </option>
          ))}
          <option value="app.*">From apps</option>
        </datalist>
        <Field label="Source">
          <select value={filters.stream_class ?? ''} onChange={(e) => setQuery({ class: e.currentTarget.value || undefined })}>
            <option value="">All activity</option>
            {CLASSES.map(([c, name]) => (
              <option key={c} value={c}>
                {name}
              </option>
            ))}
          </select>
        </Field>
        <Field label="From">
          <select value={filters.sender ?? ''} onChange={(e) => setQuery({ sender: e.currentTarget.value || undefined })}>
            <option value="">Anyone</option>
            {senders.map((d) => (
              <option key={d.id} value={d.id}>
                {d.name}
              </option>
            ))}
          </select>
        </Field>
        {filtered && (
          <button type="button" class="button quiet" onClick={() => setQuery({ type: undefined, class: undefined, sender: undefined })}>
            Clear filters
          </button>
        )}
      </form>

      {page.error ? (
        <ErrorState error={page.error} retry={page.reload} what="events" />
      ) : !page.data ? (
        <Loading what="Loading events" />
      ) : shown.length === 0 ? (
        <Empty title={filtered ? 'No activity matches' : 'No activity yet'}>
          {filtered
            ? 'Try clearing a filter.'
            : webApp.value
              ? 'Activity appears here once your devices sync.'
              : 'Activity appears here as this device and your others record it.'}
        </Empty>
      ) : (
        <>
          <EventList events={shown} />
          <div style={{ marginTop: '16px' }}>
            {more === 'done' ? (
              <p class="muted small">That’s everything{filtered ? ' that matches' : ''}.</p>
            ) : (
              <button type="button" class="button" disabled={more === 'loading'} onClick={loadOlder}>
                {more === 'loading' ? 'Loading…' : 'Load older'}
              </button>
            )}
          </div>
        </>
      )}
    </div>
  );
}

function dedupe(events: StoredEvent[]): StoredEvent[] {
  const seen = new Set<string>();
  return events.filter((e) => (seen.has(e.id) ? false : (seen.add(e.id), true)));
}

function EventList({ events }: { events: StoredEvent[] }) {
  const z = zone.value;
  const t = now.value;
  const c = ctx.value;
  const days: [number, StoredEvent[]][] = [];
  for (const e of events) {
    const d = dayStart(e.time, z, 0);
    const last = days[days.length - 1];
    if (last && last[0] === d) last[1].push(e);
    else days.push([d, [e]]);
  }
  return (
    <div class="log" aria-live="off">
      {days.map(([day, es]) => (
        <section key={day} aria-label={date(day, z, t)}>
          <h2 class="label log-day">{date(day, z, t)}</h2>
          <ol>
            {es.map((e) => (
              <li key={e.id}>
                <details>
                  <summary>
                    <time class="num muted">{clock(e.time, z)}</time>
                    <span class="log-type">{TYPE_NAMES[e.type] ?? e.type}</span>
                    <span class="log-text">{eventText(e, c)}</span>
                    <span class="log-from muted">
                      {clientName(e.sender)}
                      {!e.trusted && <span title="Sent by an app or agent, not a device"> · app/agent</span>}
                    </span>
                  </summary>
                  <dl class="kv small">
                    <dt>Type</dt>
                    <dd class="mono">{e.type}</dd>
                    <dt>Source</dt>
                    <dd>{e.stream_class}</dd>
                    <dt>Synced</dt>
                    <dd>{e.received ? `${date(e.received, z, t)} ${clock(e.received, z)}` : 'Waiting to sync'}</dd>
                    <dt>ID</dt>
                    <dd class="mono">{e.id}</dd>
                  </dl>
                  <pre class="json">{JSON.stringify(e.data, null, 2)}</pre>
                </details>
              </li>
            ))}
          </ol>
        </section>
      ))}
    </div>
  );
}
