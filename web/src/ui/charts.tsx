// Charts drawn with plain elements and inline SVG. Ink on the page for data,
// sun for what is highlighted, pink for now on the day line.

import type { ComponentChildren, RefObject } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { Condition, Interval, RuleState, TimeMs } from '../api/types';
import { clock, duration } from '../lib/format';
import { HOUR, localParts } from '../lib/time';
import { focusPoint, useTooltip } from './common';

export interface BarRow {
  key: string;
  name: ComponentChildren;
  /** Plain text for labels and tooltips. */
  text: string;
  seconds: number;
  /** A comparison value drawn as a thin mark. */
  mark?: number;
}

/** Horizontal bars with direct labels and an optional comparison mark. */
export function Bars({
  rows,
  selected,
  onSelect,
  markLabel,
  label,
}: {
  rows: BarRow[];
  selected?: string | null;
  onSelect?: (key: string | null) => void;
  markLabel?: string;
  label: string;
}) {
  const max = Math.max(1, ...rows.map((r) => Math.max(r.seconds, r.mark ?? 0)));
  return (
    <ul class={`bars${selected !== null && selected !== undefined ? ' has-selection' : ''}`} aria-label={label}>
      {rows.map((r) => {
        const on = selected === r.key;
        const markText = r.mark !== undefined && markLabel ? `, ${markLabel.toLowerCase()} ${duration(r.mark)}` : '';
        return (
          <li key={r.key} class={on ? 'on' : ''}>
            {onSelect ? (
              <button
                type="button"
                class="name"
                aria-pressed={on}
                title={r.text}
                onClick={() => onSelect(on ? null : r.key)}
                aria-label={`${r.text}: ${duration(r.seconds)}${markText}`}
              >
                {r.name}
              </button>
            ) : (
              <span class="name" title={r.text}>
                {r.name}
              </span>
            )}
            <span class="track" aria-hidden="true">
              <span class="fill" style={{ width: `${(r.seconds / max) * 100}%` }} />
              {r.mark !== undefined && r.mark > 0 && <span class="mark" style={{ left: `calc(${(r.mark / max) * 100}% - 1px)` }} />}
            </span>
            <span class="value">{duration(r.seconds)}</span>
          </li>
        );
      })}
    </ul>
  );
}

/** Measures an element's width, for SVGs that lay out to their container. */
export function useWidth<T extends Element>(): [RefObject<T>, number] {
  const ref = useRef<T>(null);
  const [width, setWidth] = useState(640);
  useEffect(() => {
    const el = ref.current;
    if (!el) return;
    const observer = new ResizeObserver(([entry]) => {
      if (entry) setWidth(Math.max(240, Math.round(entry.contentRect.width)));
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  return [ref, width];
}

export interface TimelineSpan {
  key: string;
  start: TimeMs;
  end: TimeMs;
  /** Shown in the tooltip. */
  title: string;
  detail: string;
  on: boolean;
}

export interface TimelineLane {
  key: string;
  label: string;
  spans: TimelineSpan[];
  /** Instants drawn as ticks under the lane: opens, notifications. */
  ticks?: { at: TimeMs; kind: 'open' | 'notification' }[];
}

/**
 * The day as lanes (one per device) of intervals along a 24-hour axis, with
 * the current time marked. Intervals are focusable for their details only
 * when there are few; a list view sits beside it for the rest.
 */
export function DayTimeline({
  lanes,
  from,
  to,
  now,
  zone,
  bands = [],
  label,
}: {
  lanes: TimelineLane[];
  from: TimeMs;
  to: TimeMs;
  now: TimeMs;
  zone: string;
  /** Shaded stretches, such as when a schedule applied. */
  bands?: { start: TimeMs; end: TimeMs; title: string }[];
  label: string;
}) {
  const [ref, width] = useWidth<HTMLDivElement>();
  const [tip, show] = useTooltip();
  const left = width < 500 ? 56 : 96;
  const right = 8;
  const laneH = 26;
  const tickH = 8;
  const gap = 14;
  const top = 18;
  const plot = width - left - right;
  const x = (t: TimeMs) => left + ((Math.min(Math.max(t, from), to) - from) / (to - from)) * plot;
  const height = top + lanes.length * (laneH + tickH + gap) + 4;
  const hours: TimeMs[] = [];
  const step = width < 500 ? 6 : 3;
  for (let t = from; t <= to; t += HOUR) {
    if (localParts(t, zone).hour % step === 0) hours.push(t);
  }
  return (
    <div ref={ref}>
      <svg class="chart" width={width} height={height} role="img" aria-label={label}>
        {bands.map((b, i) => (
          <rect key={i} class="band" x={x(b.start)} y={top - 4} width={Math.max(1, x(b.end) - x(b.start))} height={height - top}>
            <title>{b.title}</title>
          </rect>
        ))}
        {hours.map((t) => (
          <g key={t}>
            <line class="grid" x1={x(t)} x2={x(t)} y1={top - 4} y2={height} />
            <text x={x(t)} y={10} text-anchor="middle">
              {clock(t, zone)}
            </text>
          </g>
        ))}
        {lanes.map((lane, i) => {
          const y = top + i * (laneH + tickH + gap);
          return (
            <g key={lane.key}>
              <text class="label" x={0} y={y + laneH / 2 + 4}>
                {lane.label.length > (width < 500 ? 7 : 13) ? `${lane.label.slice(0, width < 500 ? 6 : 12)}…` : lane.label}
              </text>
              <line class="axis" x1={left} x2={left + plot} y1={y + laneH} y2={y + laneH} />
              {lane.spans.map((s) => (
                <g
                  key={s.key}
                  class="interval"
                  onMouseMove={(e) => show(<Tip title={s.title} detail={s.detail} />, e)}
                  onMouseLeave={() => show(null)}
                >
                  <rect
                    class={`seg ${s.on ? 'on' : ''}`}
                    x={x(s.start)}
                    y={y + 3}
                    width={Math.max(1.5, x(s.end) - x(s.start))}
                    height={laneH - 6}
                    rx={1.5}
                  />
                </g>
              ))}
              {(lane.ticks ?? []).map((t, j) => (
                <line
                  key={j}
                  class="tick"
                  x1={x(t.at)}
                  x2={x(t.at)}
                  y1={y + laneH + (t.kind === 'open' ? 2 : 5)}
                  y2={y + laneH + (t.kind === 'open' ? 6 : 9)}
                  opacity={t.kind === 'open' ? 0.9 : 0.5}
                />
              ))}
            </g>
          );
        })}
        {now > from && now < to && <line class="now-quiet" x1={x(now)} x2={x(now)} y1={top - 6} y2={height} />}
      </svg>
      {tip}
    </div>
  );
}

function Tip({ title, detail }: { title: string; detail: string }) {
  return (
    <>
      <strong style={{ fontWeight: 600 }}>{title}</strong>
      <div class="muted">{detail}</div>
    </>
  );
}

export interface Column {
  key: string;
  label: string;
  /** Full label for the tooltip. */
  title: string;
  total: number;
  /** The part belonging to the chosen group, drawn on top of the day total. */
  part?: number;
}

/** Daily columns with an optional highlighted part per column. */
export function Columns({ columns, label, onPick }: { columns: Column[]; label: string; onPick?: (key: string) => void }) {
  const [ref, width] = useWidth<HTMLDivElement>();
  const [tip, show] = useTooltip();
  const height = 180;
  const left = 44;
  const bottom = 22;
  const top = 8;
  const max = Math.max(3600, ...columns.map((c) => c.total));
  const scaleMax = Math.ceil(max / 3600) * 3600;
  const plot = width - left;
  const slot = plot / Math.max(1, columns.length);
  const barW = Math.max(3, Math.min(28, slot - Math.max(2, slot * 0.28)));
  const y = (s: number) => top + (1 - s / scaleMax) * (height - top - bottom);
  const gridStep = scaleMax <= 4 * 3600 ? 3600 : scaleMax <= 12 * 3600 ? 2 * 3600 : 4 * 3600;
  const grid: number[] = [];
  for (let s = 0; s <= scaleMax; s += gridStep) grid.push(s);
  const every = Math.ceil(columns.length / Math.max(1, Math.floor(plot / 44)));
  return (
    <div ref={ref}>
      <svg class="chart" width={width} height={height} role="img" aria-label={label}>
        {grid.map((s) => (
          <g key={s}>
            <line class={s === 0 ? 'axis' : 'grid'} x1={left} x2={width} y1={y(s)} y2={y(s)} />
            <text x={left - 8} y={y(s) + 4} text-anchor="end">
              {s === 0 ? '0' : `${s / 3600}h`}
            </text>
          </g>
        ))}
        {columns.map((c, i) => {
          const cx = left + slot * i + slot / 2;
          const text = c.part !== undefined ? `${duration(c.part)} of ${duration(c.total)}` : duration(c.total);
          return (
            <g key={c.key}>
              <rect
                class="hit"
                x={left + slot * i}
                y={top}
                width={slot}
                height={height - top - bottom}
                tabIndex={onPick ? 0 : -1}
                role={onPick ? 'button' : undefined}
                aria-label={`${c.title}: ${text}`}
                onMouseMove={(e) => show(<Tip title={c.title} detail={text} />, e)}
                onMouseLeave={() => show(null)}
                onFocus={(e) => show(<Tip title={c.title} detail={text} />, focusPoint(e))}
                onBlur={() => show(null)}
                onClick={() => onPick?.(c.key)}
                onKeyDown={(e) => (e.key === 'Enter' || e.key === ' ') && (e.preventDefault(), onPick?.(c.key))}
              />
              <rect class={`bar${c.part !== undefined ? ' muted-bar' : ''}`} x={cx - barW / 2} y={y(c.total)} width={barW} height={Math.max(0, y(0) - y(c.total))} rx={2} pointer-events="none" />
              {c.part !== undefined && c.part > 0 && (
                <rect class="bar" x={cx - barW / 2} y={y(c.part)} width={barW} height={Math.max(0, y(0) - y(c.part))} rx={2} pointer-events="none" />
              )}
              {i % every === 0 && (
                <text x={cx} y={height - 6} text-anchor="middle">
                  {c.label}
                </text>
              )}
            </g>
          );
        })}
      </svg>
      {tip}
    </div>
  );
}

/** A strip of small cells, one per day, shaded by amount. For table rows. */
export function Strip({ values, max, label }: { values: number[]; max: number; label: string }) {
  const w = 6;
  const g = 2;
  const h = 16;
  return (
    <svg class="chart" width={values.length * (w + g)} height={h} role="img" aria-label={label} style={{ display: 'inline-block', width: 'auto' }}>
      {values.map((v, i) => {
        const bh = v > 0 ? Math.max(1.5, (v / Math.max(1, max)) * h) : 0;
        return <rect key={i} class="bar" x={i * (w + g)} y={h - bh} width={w} height={bh} rx={1} />;
      })}
    </svg>
  );
}

// --------------------------------------------------- Android DayLine & WeekBars

export interface DayBand {
  from: number; // 0..1 fraction of day
  to: number;
}

/** Splits intervals into 24 hourly buckets (seconds, capped at 3600) starting at `dayStart`. */
export function hourlyTotals(intervals: Interval[], dayStartMs: TimeMs, dayEndMs: TimeMs): number[] {
  const buckets = new Array<number>(24).fill(0);
  const hourMs = Math.max(1, (dayEndMs - dayStartMs) / 24);
  for (const iv of intervals) {
    if (iv.over) continue;
    const s = Math.max(iv.start, dayStartMs);
    const e = Math.min(iv.end, dayEndMs);
    if (e <= s) continue;
    let cursor = s;
    while (cursor < e) {
      const idx = Math.min(23, Math.max(0, Math.floor((cursor - dayStartMs) / hourMs)));
      const slotEnd = dayStartMs + (idx + 1) * hourMs;
      const chunk = Math.min(e, slotEnd) - cursor;
      buckets[idx] = Math.min(3600, (buckets[idx] ?? 0) + chunk / 1000);
      cursor = Math.min(e, slotEnd);
    }
  }
  return buckets;
}

function collectSchedules(c: Condition | undefined, out: { days?: number[]; start: number; end: number }[]): void {
  if (!c || c === 'always') return;
  if ('schedule' in c) out.push(c.schedule);
  else if ('all' in c) c.all.forEach((child) => collectSchedules(child, out));
  else if ('any' in c) c.any.forEach((child) => collectSchedules(child, out));
}

function collectBetweens(c: Condition | undefined, out: { from: TimeMs; to: TimeMs }[]): void {
  if (!c || c === 'always') return;
  if ('between' in c) out.push(c.between);
  else if ('all' in c) c.all.forEach((child) => collectBetweens(child, out));
  else if ('any' in c) c.any.forEach((child) => collectBetweens(child, out));
}

/** Where scheduled and timed blocks fall in `[dayStartMs, dayEndMs)`, matching Android `bands()`. */
export function scheduleBands(rules: RuleState[], dayStartMs: TimeMs, dayEndMs: TimeMs, zone: string): DayBand[] {
  const DAY_MIN = 1440;
  const parts = localParts(dayStartMs, zone);
  const first = parts.hour * 60 + parts.minute;
  const dayLen = Math.max(1, dayEndMs - dayStartMs);
  const out: DayBand[] = [];
  const addMin = (fromMin: number, toMin: number) => {
    const f = Math.max(fromMin, first);
    const t = Math.min(toMin, first + DAY_MIN);
    if (t > f) out.push({ from: (f - first) / DAY_MIN, to: (t - first) / DAY_MIN });
  };

  for (const r of rules) {
    if (r.rule.kind !== 'block' || r.awaiting_acceptance || (r.retired !== undefined && r.retired <= dayStartMs)) continue;
    const betweens: { from: TimeMs; to: TimeMs }[] = [];
    collectBetweens(r.rule.when, betweens);
    for (const b of betweens) {
      const f = (Math.max(b.from, dayStartMs) - dayStartMs) / dayLen;
      const t = (Math.min(b.to, dayEndMs) - dayStartMs) / dayLen;
      if (t > f) out.push({ from: f, to: t });
    }
    const scheds: { days?: number[]; start: number; end: number }[] = [];
    collectSchedules(r.rule.when, scheds);
    for (const s of scheds) {
      const sMin = s.start;
      const eMin = s.end > sMin ? s.end : s.end + DAY_MIN;
      for (const offset of [-1, 0, 1]) {
        const probe = localParts(dayStartMs + offset * 86_400_000 + 12 * 3600_000, zone);
        const wd = probe.weekday;
        if (s.days && s.days.length > 0 && !s.days.includes(wd)) continue;
        addMin(offset * DAY_MIN + sMin, offset * DAY_MIN + eMin);
      }
    }
  }
  return out;
}

/**
 * The DayLine: 24 hourly bars from day reset (default 04:00) to next
 * reset, a 30 min guide, ruler ticks every hour with labels every 4 hours,
 * sun bands under the ruler for scheduled/timed blocks, and a pink `now` line.
 */
export function DayLine({
  hours,
  dayStartMs,
  dayEndMs,
  zone,
  bands = [],
  now,
  totalSeconds,
}: {
  hours: number[];
  dayStartMs: TimeMs;
  dayEndMs: TimeMs;
  zone: string;
  bands?: DayBand[];
  now?: TimeMs | null;
  totalSeconds: number;
}) {
  const [ref, width] = useWidth<HTMLDivElement>();
  const barsHeight = 96;
  const rulerY = barsHeight + 6;
  const bandY = rulerY + 28;
  const height = bands.length > 0 ? 142 : 124;
  const slot = width / 24;
  const gap = 2;
  const firstHour = localParts(dayStartMs, zone).hour;
  const nowAt = now != null ? Math.min(1, Math.max(0, (now - dayStartMs) / Math.max(1, dayEndMs - dayStartMs))) : null;

  return (
    <div ref={ref}>
      <svg
        class="chart"
        width={width}
        height={height}
        role="img"
        aria-label={`Daily usage chart, ${duration(totalSeconds)} total.`}
      >
        {/* 30 min half-hour guide */}
        <line class="grid" x1={0} x2={width} y1={barsHeight / 2} y2={barsHeight / 2} />
        <text x={width} y={barsHeight / 2 - 4} text-anchor="end">
          30 min
        </text>
        {hours.slice(0, 24).map((sec, idx) => {
          const left = idx * slot + gap / 2;
          const barW = Math.max(2, slot - gap);
          const bh = barsHeight * Math.min(1, Math.max(0, sec / 3600));
          const upcoming = nowAt !== null && idx / 24 >= nowAt;
          return (
            <g key={idx}>
              {!upcoming && <rect class="seg dim" x={left} y={barsHeight - 2} width={barW} height={2} rx={1} />}
              {bh > 0 && (
                <rect
                  class="seg"
                  x={left}
                  y={barsHeight - Math.max(bh, 3)}
                  width={barW}
                  height={Math.max(bh, 3)}
                  rx={2}
                />
              )}
            </g>
          );
        })}

        {/* Ruler: 1h short ticks, 4h long ticks with two-digit hour labels */}
        <line class="tick" x1={0} x2={width} y1={rulerY} y2={rulerY} />
        {Array.from({ length: 25 }, (_, h) => {
          const x = Math.min(width - 0.5, Math.max(0.5, h * slot));
          const long = h % 4 === 0;
          return (
            <g key={h}>
              <line class="tick" x1={x} x2={x} y1={rulerY} y2={rulerY + (long ? 7 : 4)} />
              {long && h < 24 && (
                <text x={x + 3} y={rulerY + 19} text-anchor="start">
                  {String((firstHour + h) % 24).padStart(2, '0')}
                </text>
              )}
            </g>
          );
        })}

        {/* Sun strip for scheduled / timed blocks */}
        {bands.map((b, i) => (
          <rect
            key={i}
            class="band"
            x={b.from * width}
            y={bandY}
            width={Math.max(3, (b.to - b.from) * width)}
            height={5}
            rx={2.5}
          />
        ))}

        {/* Current time indicator */}
        {nowAt !== null && (
          <line
            class="now"
            x1={nowAt * width}
            x2={nowAt * width}
            y1={0}
            y2={bands.length > 0 ? bandY + 5 : rulerY + 7}
          />
        )}
      </svg>
    </div>
  );
}

export interface WeekBarDay {
  start: TimeMs;
  shortLabel: string;
  fullLabel: string;
  seconds: number;
}

/** Seven daily columns to compare days and pick one (matching Android `WeekBars`). */
export function WeekBars({
  days,
  selectedStart,
  onSelect,
}: {
  days: WeekBarDay[];
  selectedStart: TimeMs | null;
  onSelect?: (start: TimeMs) => void;
}) {
  const max = Math.max(1800, ...days.map((d) => d.seconds));
  return (
    <div class="week-bars" role="tablist" aria-label="Last 7 days">
      {days.map((d) => {
        const isSelected = selectedStart === d.start;
        const pct = Math.min(100, Math.max(4.5, (d.seconds / max) * 100));
        return (
          <button
            key={d.start}
            type="button"
            role="tab"
            class="week-bar-btn"
            aria-selected={isSelected}
            aria-label={`${d.fullLabel}, ${duration(d.seconds)}`}
            onClick={() => onSelect?.(d.start)}
          >
            <span class="week-bar-col">
              <span class="week-bar-fill" style={{ height: `${pct}%` }} />
            </span>
            <span class="week-bar-label" aria-hidden="true">
              {d.shortLabel}
            </span>
          </button>
        );
      })}
    </div>
  );
}
