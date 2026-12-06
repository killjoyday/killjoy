// Charts drawn with plain elements and inline SVG. One neutral hue for data,
// the accent for what is chosen, labels written next to the marks.

import type { ComponentChildren, RefObject } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { TimeMs } from '../api/types';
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
    <ul class="bars" aria-label={label}>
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
        {now > from && now < to && <line class="now" x1={x(now)} x2={x(now)} y1={top - 6} y2={height} />}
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
  /** The part belonging to the chosen group, drawn in the accent. */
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
              <rect class="bar" x={cx - barW / 2} y={y(c.total)} width={barW} height={Math.max(0, y(0) - y(c.total))} rx={2} pointer-events="none" />
              {c.part !== undefined && c.part > 0 && (
                <rect class="bar on" x={cx - barW / 2} y={y(c.part)} width={barW} height={Math.max(0, y(0) - y(c.part))} rx={2} pointer-events="none" />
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
