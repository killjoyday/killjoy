import { useMemo, useState } from 'preact/hooks';
import type { GroupBy, Interval, RuleState, StoredEvent, TimeMs } from '../api/types';
import { clockNeedsWarning, clockWarning } from '../lib/clock';
import { conditionText, matcherText, progressText, ruleName, senderName, stateText } from '../lib/describe';
import { clock, count, date, duration, list, relative, when } from '../lib/format';
import { upcoming } from '../lib/next';
import { href } from '../lib/route';
import { addDays, dayStart } from '../lib/time';
import { basisNote, groupIntervals, groupKey, groupName, intervalSeconds, intervalTitle, totalSeconds, USAGE_TYPES } from '../lib/usage';
import { useDebounced, useLoad, useStoredState, useWatch } from '../state/hooks';
import { api, clientName, ctx, current, devices, now, rules, status, webApp, zone } from '../state/store';
import { Bars, DayLine, DayTimeline, hourlyTotals, scheduleBands, WeekBars, type TimelineLane, type WeekBarDay } from '../ui/charts';
import { Empty, ErrorState, Loading, Meter, Segmented, TotalFigure } from '../ui/common';
import { categoryName, serviceName } from '../lib/catalog';
import { DetailNote } from '../ui/rights';
import { MissingRulesNotice } from '../ui/missing';

/** This person's devices. Other people in the account have their own day. */
function myDevices() {
  const me = status.value?.person;
  return (devices.value ?? []).filter((d) => d.kind === 'device' && (me === undefined || d.person === me));
}

interface DayData {
  from: TimeMs;
  to: TimeMs;
  intervals: Interval[];
  sessions: StoredEvent[];
  notifications: StoredEvent[];
}

interface Week {
  /** Average seconds per group from the start of each of the last 7 days to the same time of day. */
  byNow: Map<string | null, number>;
  totalByNow: number;
  totalFullDay: number;
  opensByNow: number;
  notificationsByNow: number;
  /** The previous 6 days' totals, oldest first, for Android-style WeekBars. */
  daily: { start: TimeMs; seconds: number }[];
}

async function loadDay(from: TimeMs, to: TimeMs): Promise<DayData> {
  const [intervals, sessions, notifications] = await Promise.all([
    api.allIntervals({ from, to }),
    api.allEvents({ type: 'core/session', from, to }),
    api.allEvents({ type: 'core/notification', from, to }),
  ]);
  return { from, to, intervals, sessions, notifications };
}

async function loadWeek(today: TimeMs, elapsed: number, by: GroupBy, tz: string): Promise<Week> {
  const starts = Array.from({ length: 7 }, (_, i) => addDays(today, -(i + 1), tz));
  const weekFrom = starts[6]!;
  const [partial, full, sessions, notifications] = await Promise.all([
    Promise.all(starts.map((s) => api.usageSummary(s, s + elapsed, by))),
    Promise.all(starts.map((s) => api.usageSummary(s, addDays(s, 1, tz), 'category'))),
    api.allEvents({ type: 'core/session', from: weekFrom, to: today }),
    api.allEvents({ type: 'core/notification', from: weekFrom, to: today }),
  ]);
  const byNow = new Map<string | null, number>();
  for (const day of partial) for (const g of day.groups) byNow.set(g.key, (byNow.get(g.key) ?? 0) + g.seconds / 7);
  const sinceStart = (e: StoredEvent) => {
    const start = dayStart(e.time, tz);
    return e.time - start <= elapsed;
  };
  const daily = starts
    .slice(0, 6)
    .map((s, idx) => ({ start: s, seconds: full[idx]?.total_seconds ?? 0 }))
    .reverse();
  return {
    byNow,
    totalByNow: partial.reduce((a, d) => a + d.total_seconds, 0) / 7,
    totalFullDay: full.reduce((a, d) => a + d.total_seconds, 0) / 7,
    opensByNow: sessions.filter((e) => (e.data as { kind?: string }).kind === 'open' && sinceStart(e)).length / 7,
    notificationsByNow: notifications.filter(sinceStart).length / 7,
    daily,
  };
}

function Comparison({ today, usual, unit }: { today: number; usual: number; unit: 'time' | 'count' }) {
  if (usual <= 0 && today <= 0) return <span class="note">Nothing yet, as usual.</span>;
  const diff = today - usual;
  if (unit === 'time') {
    if (Math.abs(diff) < 5 * 60) return <span class="note">About usual for this time of day</span>;
    return (
      <span class="note">
        {duration(Math.abs(diff))} {diff > 0 ? 'more' : 'less'} than usual by now
      </span>
    );
  }
  if (Math.abs(diff) < Math.max(2, usual * 0.1)) return <span class="note">About usual for this time of day</span>;
  return (
    <span class="note">
      {count(Math.abs(diff))} {diff > 0 ? 'more' : 'fewer'} than usual by now
    </span>
  );
}

function friendlyRelayError(raw: string): string {
  const lower = raw.toLowerCase();
  if (lower.includes('transport error') || lower.includes('dns') || lower.includes('failed to fetch')) {
    return 'Couldn’t reach the relay. Check your connection and relay address.';
  }
  return raw;
}

export function Today() {
  const tz = zone.value;
  const t = now.value;
  const today = dayStart(t, tz);
  const [by, setBy] = useStoredState<GroupBy>('today.by', 'category');
  const [device, setDevice] = useStoredState<string>('today.device', 'all');
  const [selected, setSelected] = useState<string | null>(null);
  const [pickedDay, setPickedDay] = useState<TimeMs | null>(null);

  const activeDay = pickedDay !== null && pickedDay < today ? pickedDay : today;
  const isToday = activeDay === today;
  const dayEnd = addDays(activeDay, 1, tz);

  // Reload when the day changes, not on every tick of the clock.
  // And every minute: the interval in front grows without an event for it.
  const minute = Math.floor(t / 60_000);
  const day = useLoad(() => loadDay(activeDay, dayEnd), [activeDay, dayEnd, tz, isToday ? minute : 0]);
  const elapsed = Math.max(60_000, t - today);
  // The comparison moves slowly; refresh it every quarter hour of the day.
  const quarter = Math.floor(elapsed / (15 * 60_000));
  const week = useLoad(() => loadWeek(today, elapsed, by, tz), [today, tz, by, quarter]);

  const reloadDay = useDebounced(day.reload, 1500);
  useWatch((m) => {
    if (isToday && m.kind === 'event' && [...USAGE_TYPES, 'core/session', 'core/notification'].includes(m.event.type) && m.event.time >= today) reloadDay();
  });

  const s = status.value;
  const deviceList = myDevices();
  const multiDevice = deviceList.length > 1;
  const forDevice = <T extends { device?: string; sender?: string }>(items: T[]) =>
    device === 'all' ? items : items.filter((i) => (i.device ?? i.sender) === device);

  const data = day.data;
  const intervals = data ? forDevice(data.intervals) : [];
  const sessions = data ? forDevice(data.sessions) : [];
  const notifications = data ? forDevice(data.notifications) : [];
  const total = totalSeconds(intervals);
  const opens = sessions.filter((e) => (e.data as { kind?: string }).kind === 'open');
  const groups = useMemo(() => groupIntervals(intervals, by), [intervals, by]);

  const scopeDevices =
    device === 'all'
      ? deviceList.length > 0
        ? deviceList
        : s
          ? [{ capabilities: s.capabilities }]
          : []
      : deviceList.filter((d) => d.id === device);
  const reportsNotifications =
    notifications.length > 0 ||
    (week.data?.notificationsByNow ?? 0) > 0 ||
    scopeDevices.some((d) => d.capabilities?.observe.includes('notification'));
  const reportsOpens =
    opens.length > 0 ||
    (week.data?.opensByNow ?? 0) > 0 ||
    scopeDevices.some((d) => d.capabilities?.observe.includes('session'));
  const showDailyAvg = Boolean(week.data && device === 'all' && (week.data.totalFullDay > 0 || multiDevice));
  const showSecondary = reportsOpens || reportsNotifications || showDailyAvg;

  const screenTimeLabel =
    device !== 'all'
      ? `Screen time on ${clientName(device)}`
      : multiDevice
        ? 'Screen time across devices'
        : total === 0 && isToday
          ? 'No screen time yet today.'
          : isToday
            ? 'Screen time today.'
            : 'Screen time.';

  const showSyncNotice = Boolean(isToday && s?.account && !s.account.revoked && !s.account.connected && s.relay_error);
  const showClockNotice = Boolean(isToday && s && !webApp.value && clockNeedsWarning(s));

  const hours = useMemo(() => hourlyTotals(intervals, activeDay, dayEnd), [intervals, activeDay, dayEnd]);
  const bands = useMemo(
    () => (isToday ? scheduleBands(rules.value ?? [], activeDay, dayEnd, tz) : []),
    [isToday, rules.value, activeDay, dayEnd, tz],
  );
  const weekDays: WeekBarDay[] = useMemo(() => {
    const shortFmt = new Intl.DateTimeFormat(undefined, { weekday: 'short', timeZone: tz });
    const fullFmt = new Intl.DateTimeFormat(undefined, { weekday: 'long', timeZone: tz });
    const prior = week.data?.daily ?? Array.from({ length: 6 }, (_, i) => ({ start: addDays(today, -(6 - i), tz), seconds: 0 }));
    const all = [...prior, { start: today, seconds: isToday ? total : (prior.find((d) => d.start === today)?.seconds ?? 0) }];
    return all.map((d) => {
      const probe = new Date(d.start + 12 * 3600_000);
      return {
        start: d.start,
        shortLabel: shortFmt.format(probe).slice(0, 2),
        fullLabel: fullFmt.format(probe),
        seconds: d.seconds,
      };
    });
  }, [week.data, today, isToday, total, tz]);

  const deviceOptions: [string, string][] = [['all', 'All devices'], ...deviceList.map((d) => [d.id, d.name] as [string, string])];

  return (
    <div class="page">
      <header class="page-head">
        <div>
          <h1>Today</h1>
          <p>{date(isToday ? t : activeDay + 12 * 3600_000, tz, t)}</p>
        </div>
        {deviceList.length > 1 && <Segmented label="Device" value={device} options={deviceOptions} onChange={setDevice} />}
      </header>
      <MissingRulesNotice />
      {showSyncNotice && s?.relay_error && (
        <div class="today-notice" role="status" data-testid="sync-error-notice">
          <div class="today-notice-title warn">Not syncing</div>
          <p class="small">{friendlyRelayError(s.relay_error)}</p>
          <p class="small">
            <a href={href('devices')}>View devices</a>
          </p>
        </div>
      )}
      {showClockNotice && s && (
        <div class="today-notice" role="status" data-testid="clock-behind-notice">
          <div class="today-notice-title warn">Killjoy’s clock is behind</div>
          <p class="small">{clockWarning(s)}</p>
          <p class="small">
            <a href={href('settings')}>Fix clock</a>
          </p>
        </div>
      )}
      <DetailNote />

      {day.error && !data ? (
        <ErrorState error={day.error} retry={day.reload} what="today’s usage" />
      ) : !data ? (
        <Loading what="Loading today" />
      ) : (
        <>
          <section class="section" aria-label="Totals">
            <div class="today-totals">
              <div class="figure figure-hero">
                <TotalFigure seconds={total} />
                <div class={`label${!multiDevice && device === 'all' ? ' day-sentence' : ''}`}>{screenTimeLabel}</div>
                {week.data && device === 'all' && isToday && (week.data.totalByNow > 0 || multiDevice) && (
                  <Comparison today={total} usual={week.data.totalByNow} unit="time" />
                )}
              </div>
              {showSecondary && (
                <div class="figures-secondary">
                  {reportsOpens && (
                    <div class="figure">
                      <div class="value small-value">{count(opens.length)}</div>
                      <div class="label">Opens</div>
                      {week.data && device === 'all' && isToday && (week.data.opensByNow > 0 || multiDevice) && (
                        <Comparison today={opens.length} usual={week.data.opensByNow} unit="count" />
                      )}
                    </div>
                  )}
                  {reportsNotifications && (
                    <div class="figure">
                      <div class="value small-value">{count(notifications.length)}</div>
                      <div class="label">Notifications</div>
                      {week.data && device === 'all' && isToday && (
                        <Comparison today={notifications.length} usual={week.data.notificationsByNow} unit="count" />
                      )}
                    </div>
                  )}
                  {showDailyAvg && week.data && (
                    <div class="figure">
                      <div class="value small-value">{duration(week.data.totalFullDay)}</div>
                      <div class="label">Daily average, last 7 days</div>
                    </div>
                  )}
                </div>
              )}
            </div>
            <div style={{ marginTop: '20px' }}>
              <DayLine
                hours={hours}
                dayStartMs={activeDay}
                dayEndMs={dayEnd}
                zone={tz}
                bands={bands}
                now={isToday ? t : null}
                totalSeconds={total}
              />
              <WeekBars
                days={weekDays}
                selectedStart={activeDay}
                onSelect={(start) => setPickedDay(start === today ? null : start)}
              />
              {!isToday && (
                <p style={{ marginTop: '10px' }}>
                  <button type="button" class="link-button small" onClick={() => setPickedDay(null)}>
                    Back to today
                  </button>
                </p>
              )}
            </div>
          </section>

          <div class="cols-wide section">
            <section aria-labelledby="where-h">
              <div class="section-head">
                <h2 id="where-h">Where the time went</h2>
                <Segmented
                  label="Group by"
                  value={by}
                  options={[
                    ['category', 'Category'],
                    ['service', 'Service'],
                    ['app', 'App'],
                  ]}
                  onChange={(v) => {
                    setBy(v);
                    setSelected(null);
                  }}
                />
              </div>
              {groups.length === 0 ? (
                <Empty title="Nothing recorded yet today">
                  <p>Time appears here as you use {device === 'all' ? 'your devices' : clientName(device)}.</p>
                </Empty>
              ) : (
                <>
                  <Bars
                    label={`Time today by ${by}`}
                    rows={groups.slice(0, 12).map((g) => ({
                      key: String(g.key),
                      name: groupName(g.key, by),
                      text: groupName(g.key, by),
                      seconds: g.seconds,
                      mark: device === 'all' ? week.data?.byNow.get(g.key) ?? 0 : undefined,
                    }))}
                    selected={selected}
                    onSelect={setSelected}
                    markLabel={device === 'all' ? 'Usual by now' : undefined}
                  />
                  {groups.length > 12 && (
                    <p class="help" style={{ marginTop: '6px' }}>
                      And {groups.length - 12} more, {duration(groups.slice(12).reduce((a, g) => a + g.seconds, 0))} in all.{' '}
                      <a href={href('history', { by, range: '1' })}>See all in History</a>
                    </p>
                  )}
                  {device === 'all' && (
                    <div class="legend" aria-hidden="true">
                      <span>
                        <span class="key" />
                        Today so far
                      </span>
                      <span>
                        <span class="key markkey" />
                        Usual by this time (average of the last 7 days)
                      </span>
                    </div>
                  )}
                </>
              )}
            </section>
            <NowPanel />
          </div>

          <section class="section" aria-labelledby="day-h">
            <div class="section-head">
              <h2 id="day-h">The day</h2>
              <p>
                {selected ? `${groupName(selected === 'null' ? null : selected, by)} highlighted. ` : 'Choose a row above to highlight it. '}
                {reportsNotifications
                  ? 'Ticks below each line: opens (short) and notifications (faint).'
                  : 'Ticks below each line: opens.'}
              </p>
            </div>
            <Timeline data={{ ...data, intervals, sessions, notifications }} by={by} selected={selected} device={device} />
          </section>

          {device === 'all' && multiDevice && (
            <section class="section" aria-labelledby="devices-h">
              <div class="section-head">
                <h2 id="devices-h">By device</h2>
              </div>
              <DeviceTable data={data} showNotifications={reportsNotifications} />
            </section>
          )}

          {(reportsNotifications || opens.length > 0) && (
            <section class="section" aria-labelledby="notif-h">
              <div class="section-head">
                <h2 id="notif-h">{reportsNotifications ? 'Opens and notifications' : 'Opens'}</h2>
                <p>{reportsNotifications ? 'What pulled you in today' : 'Site and app opens today'}</p>
              </div>
              <Pulls sessions={sessions} notifications={notifications} showNotifications={reportsNotifications} />
            </section>
          )}
        </>
      )}
    </div>
  );
}

function Timeline({ data, by, selected, device }: { data: DayData; by: GroupBy; selected: string | null; device: string }) {
  const tz = zone.value;
  const deviceIds = device === 'all' ? [...new Set([...data.intervals.map((i) => i.device), ...myDevices().map((d) => d.id)])] : [device];
  const lanes: TimelineLane[] = deviceIds.map((id) => ({
    key: id,
    label: clientName(id).replace(' (this device)', ''),
    spans: data.intervals
      .filter((i) => i.device === id)
      .map((i) => ({
        key: `${i.event}@${i.start}`,
        start: i.start,
        end: i.end,
        title: intervalTitle(i),
        detail: `${clock(i.start, tz)}–${clock(i.end, tz)}, ${duration(intervalSeconds(i))}${i.category ? `, ${categoryName(i.category).toLowerCase()}` : ''}${basisNote(i)}`,
        on: selected !== null && String(groupKey(i, by)) === selected,
      })),
    ticks: [
      ...data.sessions.filter((e) => e.sender === id && (e.data as { kind?: string }).kind === 'open').map((e) => ({ at: e.time, kind: 'open' as const })),
      ...data.notifications.filter((e) => e.sender === id).map((e) => ({ at: e.time, kind: 'notification' as const })),
    ],
  }));
  if (data.intervals.length === 0) return <p class="faint">No activity yet today.</p>;
  return (
    <>
      <DayTimeline lanes={lanes} from={data.from} to={data.to} now={now.value} zone={tz} label={`Timeline of today’s activity on ${list(lanes.map((l) => l.label))}`} />
      <details style={{ marginTop: '12px' }}>
        <summary>All activity today as a list</summary>
        <IntervalTable intervals={data.intervals} />
      </details>
    </>
  );
}

export function IntervalTable({ intervals, showDate = false }: { intervals: Interval[]; showDate?: boolean }) {
  const tz = zone.value;
  const [limit, setLimit] = useState(200);
  const shown = intervals.slice(-limit).reverse();
  return (
    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th>{showDate ? 'When' : 'Start'}</th>
            <th class="r">Length</th>
            <th>What</th>
            <th>Category</th>
            <th>Device</th>
          </tr>
        </thead>
        <tbody>
          {shown.map((i) => (
            <tr key={`${i.event}@${i.start}`}>
              <td class="num">{showDate ? when(i.start, tz, now.value) : clock(i.start, tz)}</td>
              <td class="r num">{duration(intervalSeconds(i))}</td>
              <td>
                {intervalTitle(i)}
                {i.basis && i.basis !== 'active' && <span class="faint small">{basisNote(i)}</span>}
                {i.title && <div class="faint small">{i.title}</div>}
              </td>
              <td>{i.category ? categoryName(i.category) : <span class="faint">none</span>}</td>
              <td>{clientName(i.device).replace(' (this device)', '')}</td>
            </tr>
          ))}
        </tbody>
      </table>
      {intervals.length > limit && (
        <p style={{ marginTop: '10px' }}>
          <button class="button" type="button" onClick={() => setLimit(limit + 500)}>
            Show more ({count(intervals.length - limit)} earlier)
          </button>
        </p>
      )}
    </div>
  );
}

function DeviceTable({ data, showNotifications }: { data: DayData; showNotifications: boolean }) {
  const total = totalSeconds(data.intervals);
  const list_ = myDevices();
  return (
    <div class="table-wrap">
      <table>
        <thead>
          <tr>
            <th>Device</th>
            <th class="r">Time</th>
            <th class="r hide-narrow">Share</th>
            <th class="r">Opens</th>
            {showNotifications && <th class="r hide-narrow">Notifications</th>}
            <th>Last synced</th>
          </tr>
        </thead>
        <tbody>
          {list_.map((d) => {
            const seconds = totalSeconds(data.intervals.filter((i) => i.device === d.id));
            const opens = data.sessions.filter((e) => e.sender === d.id && (e.data as { kind?: string }).kind === 'open').length;
            const notes = data.notifications.filter((e) => e.sender === d.id).length;
            return (
              <tr key={d.id}>
                <td>
                  {d.name}
                  {d.this_device && <span class="faint hide-narrow"> · this device</span>}
                </td>
                <td class="r num">{duration(seconds)}</td>
                <td class="r num hide-narrow">{total ? `${Math.round((seconds / total) * 100)}%` : '–'}</td>
                <td class="r num">{count(opens)}</td>
                {showNotifications && <td class="r num hide-narrow">{count(notes)}</td>}
                <td>{d.last_heartbeat ? relative(d.last_heartbeat, now.value) : <span class="faint">never</span>}</td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}

function Pulls({
  sessions,
  notifications,
  showNotifications,
}: {
  sessions: StoredEvent[];
  notifications: StoredEvent[];
  showNotifications: boolean;
}) {
  const opens = sessions.filter((e) => (e.data as { kind?: string }).kind === 'open');
  const fromNotification = opens.filter((e) => (e.data as { cause?: string }).cause === 'notification').length;
  const byApp = new Map<string, number>();
  for (const n of notifications) {
    const d = n.data as { app: string; service?: string };
    const key = d.service ? serviceName(d.service) : d.app;
    byApp.set(key, (byApp.get(key) ?? 0) + 1);
  }
  const top = [...byApp.entries()].sort((a, b) => b[1] - a[1]).slice(0, 6);
  const unlocks = sessions.filter((e) => (e.data as { kind?: string }).kind === 'unlock').length;
  if (opens.length === 0 && notifications.length === 0) return <p class="faint">No opens or notifications recorded yet today.</p>;
  return (
    <div class="cols">
      <div>
        <p>
          {count(opens.length)} {opens.length === 1 ? 'open' : 'opens'}
          {unlocks ? ` after ${count(unlocks)} unlocks` : ''}.
          {showNotifications && opens.length > 0 && (
            <>
              {' '}
              {count(fromNotification)} ({Math.round((fromNotification / opens.length) * 100)}%) started from a notification.
            </>
          )}
        </p>
      </div>
      <div>
        {top.length > 0 && (
          <ul class="list tight">
            {top.map(([name, n]) => (
              <li key={name} class="spread">
                <span>{name}</span>
                <span class="num muted">
                  {count(n)} notification{n === 1 ? '' : 's'}
                </span>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

function NowPanel() {
  const all = rules.value;
  const c = ctx.value;
  const t = now.value;
  const tz = zone.value;
  const live = current.value;
  const inForce = (all ?? []).filter((r) => r.rule.kind === 'block' && r.retired === undefined && (r.in_force || r.unreadable) && !r.lifted);
  const lifted = (all ?? []).filter((r) => r.rule.kind === 'block' && r.lifted && r.retired === undefined);
  const next = all ? upcoming(all, t).slice(0, 6) : [];
  return (
    <section aria-labelledby="now-h">
      <div class="section-head">
        <h2 id="now-h">Right now</h2>
        <a class="small" href={href('rules')}>
          All rules
        </a>
      </div>
      {live && (
        <p style={{ marginBottom: '14px' }}>
          Currently open: <strong>{live.activity.service ? serviceName(live.activity.service) : live.activity.domain ?? live.activity.app ?? 'unknown'}</strong>
          {live.activity.domain && live.activity.service ? <span class="muted"> ({live.activity.domain})</span> : null}.{' '}
          {live.decision.allowed ? (
            <span class="muted">Not blocked.</span>
          ) : (
            <span>Blocked by {list(live.decision.restrictions.map((r) => ruleName(r.rule, c)))}.</span>
          )}
        </p>
      )}
      {!all ? (
        <Loading what="Loading rules" />
      ) : inForce.length === 0 && lifted.length === 0 ? (
        <p class="muted">Nothing is blocked right now.</p>
      ) : (
        <ul class="list">
          {inForce.map((r) => (
            <BlockNow key={r.rule.id} state={r} />
          ))}
          {lifted.map((r) => {
            const prog = r.progress ? progressText(r.rule, r.progress, c) : null;
            return (
              <li key={r.rule.id}>
                <a href={href(`rules/${r.rule.id}`)}>{r.rule.name || 'Unnamed rule'}</a>
                <div class="small muted">{stateText(r, c).label}. It would otherwise apply to {matcherSummary(r)}.</div>
                {prog && r.progress && (
                  <div style={{ marginTop: '6px' }}>
                    <div class="small faint num" style={{ marginBottom: '4px' }}>
                      {prog.inline}
                    </div>
                    <Meter fraction={r.progress.limit > 0 ? r.progress.value / r.progress.limit : 1} holding={false} />
                  </div>
                )}
              </li>
            );
          })}
        </ul>
      )}
      <h3 style={{ marginTop: '24px', marginBottom: '6px' }}>Coming up</h3>
      {next.length === 0 ? (
        <p class="muted small">Nothing scheduled to change in the next day.</p>
      ) : (
        <ul class="list tight">
          {next.map((n, i) => (
            <li key={i} class="spread">
              <span>
                <a href={href(`rules/${n.rule.rule.id}`)}>{n.rule.rule.name || 'Unnamed rule'}</a> {n.what}
              </span>
              <span class="num muted small" title={when(n.at, tz, t)}>
                {clock(n.at, tz)}
              </span>
            </li>
          ))}
        </ul>
      )}
      <div class="quick-actions">
        <a class="button small" href={href('rules/new/focus_session')}>
          Focus session
        </a>
        <a class="button small" href={href('rules/new/lock_now')}>
          Lock now
        </a>
        <a class="button quiet small" href={href('rules/new')}>
          Add a rule
        </a>
      </div>
    </section>
  );
}

function matcherSummary(r: RuleState): string {
  const t = r.rule.target;
  if ('any' in t) return list(t.any.map((m) => matcherText(m, ctx.value))) || 'nothing';
  return t.all_except.length ? `everything except ${list(t.all_except.map((m) => matcherText(m, ctx.value)))}` : 'everything';
}

function BlockNow({ state }: { state: RuleState }) {
  const c = ctx.value;
  const tz = zone.value;
  const t = now.value;
  const why = state.unreadable
    ? `${webApp.value ? 'This browser' : 'This device'} can’t read all of this rule’s settings, so it blocks everything it covers.`
    : `${conditionText(state.rule.when ?? 'always', c).replace(/^\w/, (ch) => ch.toUpperCase())}.`;
  const prog = state.progress ? progressText(state.rule, state.progress, c) : null;
  const by = senderName(state.sender, c);
  return (
    <li>
      <div class="spread">
        <a href={href(`rules/${state.rule.id}`)}>
          <strong style={{ fontWeight: 550 }}>{state.rule.name || 'Unnamed rule'}</strong>
        </a>
        <span class="tag active">active</span>
      </div>
      <div class="small">
        Blocks {matcherSummary(state)}.
        {state.in_force_until !== undefined && (
          <span class="muted"> Until {when(state.in_force_until, tz, t)}.</span>
        )}
      </div>
      <div class="small muted">{why}</div>
      {prog && state.progress && (
        <div style={{ marginTop: '6px' }}>
          <div class="small faint num" style={{ marginBottom: '4px' }}>
            {prog.inline}
          </div>
          <Meter fraction={state.progress.limit > 0 ? state.progress.value / state.progress.limit : 1} holding />
        </div>
      )}
      {by && <div class="small faint">Added by {by}</div>}
      {state.retiring?.[0]?.at !== undefined && <div class="small muted">Removing {relative(state.retiring[0].at, t)}.</div>}
    </li>
  );
}
