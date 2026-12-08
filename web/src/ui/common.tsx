import type { ComponentChildren, JSX } from 'preact';
import { useEffect, useRef, useState } from 'preact/hooks';
import type { ApiError } from '../api/client';
import { duration } from '../lib/format';
import { webApp } from '../state/store';

let ids = 0;
export function useId(prefix = 'f'): string {
  const ref = useRef<string>('');
  if (!ref.current) ref.current = `${prefix}${++ids}`;
  return ref.current;
}

// ------------------------------------------------------------------ states

/** Shown only if loading takes longer than a moment, so fast loads don't flash. */
export function Loading({ what = 'Loading' }: { what?: string }) {
  const [shown, setShown] = useState(false);
  useEffect(() => {
    const t = setTimeout(() => setShown(true), 250);
    return () => clearTimeout(t);
  }, []);
  return (
    <p class="loading" role="status" aria-live="polite">
      {shown ? `${what}…` : ''}
    </p>
  );
}

export function ErrorState({ error, retry, what }: { error: ApiError; retry?: () => void; what: string }) {
  if (error.kind === 'offline') {
    return (
      <div class="state" role="alert">
        <h2>Can’t load {what}</h2>
        <p>
          {webApp.value
            ? 'Can’t reach Killjoy right now. This page will update automatically once you’re back online.'
            : 'The Killjoy service isn’t answering. This page will fill in again when it is back.'}
        </p>
      </div>
    );
  }
  return (
    <div class="state" role="alert">
      <h2>Can’t load {what}</h2>
      <p>{webApp.value ? error.message : `The service said: ${error.message}`}</p>
      {retry && (
        <div class="actions">
          <button class="button" onClick={retry}>
            Try again
          </button>
        </div>
      )}
    </div>
  );
}

export function Empty({ title, children }: { title: string; children?: ComponentChildren }) {
  return (
    <div class="state">
      <h2>{title}</h2>
      {children}
    </div>
  );
}

// --------------------------------------------------------------- controls

export function Segmented<T extends string>({
  label,
  value,
  options,
  onChange,
  hideLabel = true,
}: {
  label: string;
  value: T;
  options: [T, string][];
  onChange: (v: T) => void;
  hideLabel?: boolean;
}) {
  const name = useId('seg');
  return (
    <fieldset class="segmented-wrap">
      <legend class={hideLabel ? 'visually-hidden' : 'field-label'}>{label}</legend>
      <div class="segmented">
        {options.map(([v, text]) => (
          <label key={v}>
            <input type="radio" name={name} value={v} checked={v === value} onChange={() => onChange(v)} />
            <span>{text}</span>
          </label>
        ))}
      </div>
    </fieldset>
  );
}

/**
 * A modal confirmation using the native dialog, which traps focus and closes
 * on Escape. `children` says what will happen.
 */
export function Confirm({
  open,
  title,
  confirm,
  danger,
  busy,
  error,
  onConfirm,
  onClose,
  children,
}: {
  open: boolean;
  title: string;
  confirm: string;
  danger?: boolean;
  busy?: boolean;
  error?: string | null;
  onConfirm: () => void;
  onClose: () => void;
  children: ComponentChildren;
}) {
  const ref = useRef<HTMLDialogElement>(null);
  const headingId = useId('dialog');
  useEffect(() => {
    const d = ref.current;
    if (!d) return;
    if (open && !d.open) d.showModal();
    if (!open && d.open) d.close();
  }, [open]);
  return (
    <dialog ref={ref} onClose={onClose} aria-labelledby={headingId}>
      <h2 id={headingId}>{title}</h2>
      <div class="stack">{children}</div>
      {error && (
        <p class="error-text" role="alert" style={{ marginTop: '12px' }}>
          {error}
        </p>
      )}
      <div class="actions">
        <button class="button" type="button" onClick={onClose} autofocus>
          Cancel
        </button>
        <button class={`button ${danger ? 'danger' : 'primary'}`} type="button" disabled={busy} onClick={onConfirm}>
          {busy ? 'Working…' : confirm}
        </button>
      </div>
    </dialog>
  );
}

// ----------------------------------------------------------------- inputs

const UNITS: [string, number][] = [
  ['seconds', 1000],
  ['minutes', 60_000],
  ['hours', 3_600_000],
  ['days', 86_400_000],
];

function bestUnit(ms: number, allowed: number[]): number {
  for (let i = allowed.length - 1; i >= 0; i -= 1) {
    const size = allowed[i]!;
    if (ms >= size && ms % size === 0) return size;
  }
  return allowed[0]!;
}

/** A duration as a number and a unit. `value` is in milliseconds. */
export function DurationInput({
  value,
  onChange,
  label,
  min = 0,
  units = ['minutes', 'hours', 'days'],
  id,
}: {
  value: number;
  onChange: (ms: number) => void;
  label: string;
  min?: number;
  units?: string[];
  id?: string;
}) {
  const allowed = UNITS.filter(([n]) => units.includes(n));
  const [unit, setUnit] = useState(() => bestUnit(value, allowed.map(([, s]) => s)));
  const [text, setText] = useState(() => String(+(value / unit).toFixed(2)));
  // Follow outside changes without fighting the person typing.
  useEffect(() => {
    if (Math.round(Number(text) * unit) !== value) {
      const best = bestUnit(value, allowed.map(([, s]) => s));
      setUnit(best);
      setText(String(+(value / best).toFixed(2)));
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value]);
  return (
    <span class="row" style={{ gap: '6px', flexWrap: 'nowrap' }}>
      <input
        id={id}
        type="number"
        min={min}
        step="any"
        aria-label={`${label}, number of ${UNITS.find(([, s]) => s === unit)?.[0]}`}
        value={text}
        onInput={(e) => {
          const t = e.currentTarget.value;
          setText(t);
          const n = Number(t);
          if (t !== '' && Number.isFinite(n)) onChange(Math.round(n * unit));
        }}
      />
      <select
        aria-label={`${label}, unit`}
        value={unit}
        onChange={(e) => {
          const next = Number(e.currentTarget.value);
          setUnit(next);
          const n = Number(text);
          if (Number.isFinite(n)) onChange(Math.round(n * next));
        }}
      >
        {allowed.map(([name, size]) => (
          <option key={name} value={size}>
            {name}
          </option>
        ))}
      </select>
    </span>
  );
}

/** A time of day; `value` is minutes since midnight. */
export function TimeOfDay({ value, onChange, label, id }: { value: number; onChange: (m: number) => void; label: string; id?: string }) {
  const text = `${String(Math.floor(value / 60)).padStart(2, '0')}:${String(value % 60).padStart(2, '0')}`;
  return (
    <input
      id={id}
      type="time"
      aria-label={label}
      value={text}
      onChange={(e) => {
        const [h, m] = e.currentTarget.value.split(':').map(Number);
        if (Number.isFinite(h) && Number.isFinite(m)) onChange(h! * 60 + m!);
      }}
    />
  );
}

const DAY_NAMES = ['Mon', 'Tue', 'Wed', 'Thu', 'Fri', 'Sat', 'Sun'];

/** ISO weekdays; none chosen means every day. */
export function Days({ value, onChange, label }: { value: number[]; onChange: (days: number[]) => void; label: string }) {
  return (
    <fieldset>
      <legend class="field-label">{label}</legend>
      <div class="days">
        {DAY_NAMES.map((name, i) => {
          const day = i + 1;
          const on = value.includes(day);
          return (
            <label key={day}>
              <input
                type="checkbox"
                checked={on}
                onChange={() => onChange(on ? value.filter((d) => d !== day) : [...value, day].sort())}
              />
              <span>{name}</span>
            </label>
          );
        })}
      </div>
      <p class="help" style={{ marginTop: '4px' }}>
        {value.length === 0 || value.length === 7 ? 'Every day.' : 'Only on the days chosen.'}
      </p>
    </fieldset>
  );
}

export function Field({ label, help, children, error }: { label: string; help?: ComponentChildren; error?: string | null; children: ComponentChildren }) {
  return (
    <label class="field">
      <span>{label}</span>
      {children}
      {help && <span class="help">{help}</span>}
      {error && <span class="error-text">{error}</span>}
    </label>
  );
}

/** Follows the pointer with a small box of text. */
export function useTooltip(): [JSX.Element | null, (text: ComponentChildren | null, e?: { clientX: number; clientY: number }) => void] {
  const [tip, setTip] = useState<{ text: ComponentChildren; x: number; y: number } | null>(null);
  const show = (text: ComponentChildren | null, e?: { clientX: number; clientY: number }) => {
    if (text === null || !e) setTip(null);
    else setTip({ text, x: e.clientX, y: e.clientY });
  };
  const el = tip ? (
    <div
      class="tooltip"
      role="tooltip"
      style={{ left: `${Math.min(tip.x + 14, window.innerWidth - 290)}px`, top: `${tip.y + 16}px` }}
    >
      {tip.text}
    </div>
  ) : null;
  return [el, show];
}

/** Position for a tooltip shown from the keyboard: below the focused element. */
export function focusPoint(e: { currentTarget: EventTarget | null }): { clientX: number; clientY: number } {
  const el = e.currentTarget as Element | null;
  const r = el?.getBoundingClientRect();
  return { clientX: r ? r.left : 0, clientY: r ? r.bottom : 0 };
}

// ------------------------------------------------ Android-matched primitives

/**
 * The day's total, set large and condensed: "2 h 14 min" (matching Android `TotalFigure`).
 */
export function TotalFigure({
  seconds,
  compact = false,
}: {
  seconds: number;
  compact?: boolean;
}) {
  const whole = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(whole / 3600);
  const minutes = Math.floor((whole % 3600) / 60);
  // Spoken with its seconds, as Android's TotalFigure is: the figure itself
  // shows whole minutes.
  const aria = duration(seconds);
  return (
    <div
      class={`hero-figure${compact ? ' compact' : ''}`}
      aria-label={aria}
    >
      {hours > 0 && (
        <>
          <span class="hero-num">{hours}</span>
          <span class="hero-unit">h</span>
        </>
      )}
      <span class="hero-num">{minutes}</span>
      <span class="hero-unit">min</span>
    </div>
  );
}

/** A thin 4px pill showing how much of a limit is used (matching Android `Meter`). */
export function Meter({ fraction, holding = false }: { fraction: number; holding?: boolean }) {
  const pct = Math.min(100, Math.max(0, fraction * 100));
  return (
    <div class="progress-track" aria-hidden="true">
      <div class={`progress-fill${holding ? ' over' : ''}`} style={{ width: `${pct}%` }} />
    </div>
  );
}

/** A label and right-aligned tabular value on one line (matching Android `Fact`). */
export function Fact({
  label,
  value,
  tone,
}: {
  label: string;
  value: ComponentChildren;
  tone?: 'ink' | 'sun' | 'pink';
}) {
  return (
    <div class="fact-row">
      <span class="fact-label">{label}</span>
      <span class={`fact-value${tone ? ` ${tone}` : ''}`}>{value}</span>
    </div>
  );
}

const HOLD_MS = 1100;

/**
 * A button that has to be held down for 1.1 s to fire, matching Android's
 * `HoldButton`. A sun fill sweeps across the ink background while held.
 * Keyboard users hold Space or Enter (or activate directly via double-click / Enter release fallback if assistive tech clicks).
 */
export function HoldButton({
  text,
  disabled = false,
  holdMs = HOLD_MS,
  onDone,
}: {
  text: string;
  disabled?: boolean;
  holdMs?: number;
  onDone: () => void;
}) {
  const [pct, setPct] = useState(0);
  const rafRef = useRef<number | null>(null);
  const startRef = useRef<number | null>(null);
  const doneRef = useRef(onDone);
  const firedRef = useRef(false);
  doneRef.current = onDone;

  const stop = () => {
    if (rafRef.current !== null) {
      cancelAnimationFrame(rafRef.current);
      rafRef.current = null;
    }
    startRef.current = null;
    setPct(0);
  };

  useEffect(() => () => stop(), []);

  const begin = () => {
    if (disabled || startRef.current !== null) return;
    firedRef.current = false;
    startRef.current = performance.now();
    const tick = (now: number) => {
      if (startRef.current === null) return;
      const frac = Math.min(1, (now - startRef.current) / holdMs);
      setPct(frac * 100);
      if (frac >= 1) {
        firedRef.current = true;
        stop();
        doneRef.current();
        return;
      }
      rafRef.current = requestAnimationFrame(tick);
    };
    rafRef.current = requestAnimationFrame(tick);
  };

  return (
    <button
      type="button"
      class="hold-button"
      disabled={disabled}
      aria-label={text}
      onPointerDown={(e) => {
        if (e.button !== 0 && e.pointerType === 'mouse') return;
        e.currentTarget.setPointerCapture?.(e.pointerId);
        begin();
      }}
      onPointerUp={() => stop()}
      onPointerCancel={() => stop()}
      onKeyDown={(e) => {
        if ((e.key === ' ' || e.key === 'Enter') && !e.repeat) {
          e.preventDefault();
          begin();
        }
      }}
      onKeyUp={(e) => {
        if (e.key === ' ' || e.key === 'Enter') {
          e.preventDefault();
          stop();
        }
      }}
      onBlur={() => stop()}
    >
      <span class="hold-fill" style={{ width: `${pct}%` }} aria-hidden="true" />
      <span class="hold-label">{text}</span>
      {pct > 0 && (
        <span
          class="hold-label-on-sun"
          style={{ clipPath: `inset(0 ${100 - pct}% 0 0)` }}
          aria-hidden="true"
        >
          {text}
        </span>
      )}
    </button>
  );
}
