// Rules in plain words: what a rule covers, when it applies, what it does,
// how it can be removed, and what state it is in.

import type {
  Action,
  Aggregate,
  ClientId,
  Condition,
  Exit,
  Matcher,
  Retirement,
  Rule,
  RuleProgress,
  RuleState,
  Silence,
  Source,
  Target,
  TimeMs,
  WayThrough,
  Window,
} from '../api/types';
import { categoryName, sectionName, serviceName } from './catalog';
import { days, duration, durationWords, list, minuteClock, number, relative, when } from './format';
import { wayText } from './ways';

export interface Context {
  /** The zone times are shown in: the device's. */
  zone: string;
  now: TimeMs;
  /** Client ids to names. */
  clients?: Record<string, string>;
  /** Rule ids to names. */
  rules?: Record<string, string>;
  /** This device's person, to say "you". */
  person?: string;
  /** Other people's ids to how to call them, from their devices' names. */
  people?: Record<string, string>;
}

function clientName(id: string, ctx: Context): string {
  return ctx.clients?.[id] ?? `client ${id.slice(0, 8)}…`;
}

export function personName(id: string, ctx: Context): string {
  return id === ctx.person ? 'you' : (ctx.people?.[id] ?? `person ${id.slice(0, 8)}…`);
}

function ownerRetires(rule: Rule): string {
  if (rule.kind === 'allow') return ', and it stops at once when they do';
  const delay = rule.retire?.delay_ms ?? 0;
  return delay > 0 ? `, and it keeps applying for ${durationWords(delay)} after they ask` : ', and it stops as soon as they ask';
}

/** Whether a rule waits for this device's person to accept it. */
export function awaitsMe(state: RuleState, ctx: Context): boolean {
  return state.awaiting_acceptance === true && state.rule.subject === ctx.person;
}

/** What accepting a rule about you means, for the confirmation and the rule's page. */
export function acceptText(state: RuleState, ctx: Context): string[] {
  const owner = personName(state.rule.owner, ctx);
  return [
    `Once you accept, it counts from then on, on all your devices, as if you had added it yourself.`,
    `An acceptance can’t be withdrawn. Only ${owner} can retire the rule${ownerRetires(state.rule)}.`,
  ];
}

export function ruleName(id: string, ctx: Context): string {
  return ctx.rules?.[id] || `rule ${id.slice(0, 10)}…`;
}

// ---------------------------------------------------------------------------
// Targets

export function matcherText(m: Matcher, ctx: Context): string {
  if ('category' in m) return categoryName(m.category).toLowerCase();
  if ('service' in m) return serviceName(m.service);
  if ('app' in m) return `the app ${m.app}`;
  if ('domain' in m) return m.domain;
  if ('section' in m) return sectionName(m.section.service, m.section.section);
  if ('device' in m) return `anything on ${clientName(m.device, ctx)}`;
  return `a selection made on ${clientName(m.local.device, ctx)}`;
}

/** Short label for chips and pickers: `Category: video`. */
export function matcherLabel(m: Matcher, ctx: Context): string {
  if ('category' in m) return `${categoryName(m.category)}`;
  if ('service' in m) return serviceName(m.service);
  if ('app' in m) return m.app;
  if ('domain' in m) return m.domain;
  if ('section' in m) return sectionName(m.section.service, m.section.section);
  if ('device' in m) return clientName(m.device, ctx);
  return `Selection on ${clientName(m.local.device, ctx)}`;
}

export function matcherKind(m: Matcher): string {
  return Object.keys(m)[0] ?? 'matcher';
}

export function targetText(target: Target, ctx: Context): string {
  if ('any' in target) {
    if (target.any.length === 0) return 'nothing';
    return list(target.any.map((m) => matcherText(m, ctx)));
  }
  if (target.all_except.length === 0) return 'everything';
  return `everything except ${list(target.all_except.map((m) => matcherText(m, ctx)))}`;
}

// ---------------------------------------------------------------------------
// Conditions

export function windowText(window: Window): string {
  if (window === 'day') return 'today';
  if (window === 'week') return 'this week';
  if (window === 'hour') return 'this hour';
  if (window === 'session') return 'this session';
  return `in the last ${durationWords(window.rolling_ms)}`;
}

function cmpText(cmp: Aggregate['cmp']): string {
  return cmp === 'over' ? 'more than' : cmp === 'at_least' ? 'at least' : 'less than';
}

function sourceAmount(source: Source, value: number, ctx: Context): string {
  if (source === 'target_seconds') return `${durationWords(value * 1000)} of use`;
  if (source === 'target_opens') return `${number(value)} ${value === 1 ? 'open' : 'opens'}`;
  if (source === 'target_items') return `${number(value)} ${value === 1 ? 'item' : 'items'} scrolled`;
  const e = source.events;
  const from = e.from
    ? ` from ${clientName(e.from, ctx)}`
    : e.from_person
      ? ` from ${personName(e.from_person, ctx)}`
      : '';
  const matching = Object.entries(e.matching ?? {})
    .map(([k, v]) => `${k} ${v}`)
    .join(', ');
  const which = `${e.type} events${from}${matching ? ` with ${matching}` : ''}`;
  return e.field ? `${number(value)} ${e.field} in ${which}` : `${number(value)} ${which}`;
}

function scopeText(a: Aggregate): string {
  if (typeof a.source === 'object') return '';
  if (a.window === 'session' || (typeof a.window === 'object' && 'rolling_ms' in a.window)) return ' on one device';
  return (a.scope ?? 'shared') === 'shared' ? ' across your devices' : ' on any one device';
}

export function aggregateText(a: Aggregate, ctx: Context): string {
  return `${cmpText(a.cmp)} ${sourceAmount(a.source, a.value, ctx)} ${windowText(a.window)}${scopeText(a)}`;
}

const CONTEXT_KEYS: Record<string, string> = {
  location: 'the location',
  network: 'the network',
  calendar: 'the calendar',
  focus_mode: 'focus mode',
  session_cause: 'the session was started by',
};

export function contextText(key: string, is: string): string {
  const subject = CONTEXT_KEYS[key] ?? `context “${key}”`;
  if (key === 'session_cause') return `the session was started by ${is}`;
  return `${subject} is ${is}`;
}

export function scheduleText(s: { days?: number[]; start: number; end: number }): string {
  const overnight = s.end <= s.start;
  const span = s.start === s.end ? 'all day' : `${minuteClock(s.start)} to ${minuteClock(s.end)}${overnight ? ' (overnight)' : ''}`;
  return `${span}, ${days(s.days)}`;
}

/** A condition as one phrase. Nested groups are bracketed with dashes. */
export function conditionText(c: Condition, ctx: Context, depth = 0): string {
  if (c === 'always') return 'always';
  if ('all' in c) {
    if (c.all.length === 0) return 'always';
    const parts = c.all.map((p) => conditionText(p, ctx, depth + 1));
    return wrap(list(parts, 'and'), depth);
  }
  if ('any' in c) {
    if (c.any.length === 0) return 'never';
    const parts = c.any.map((p) => conditionText(p, ctx, depth + 1));
    return wrap(`either ${list(parts, 'or')}`, depth);
  }
  if ('not' in c) return `not ${conditionText(c.not, ctx, depth + 1)}`;
  if ('aggregate' in c) return `after ${aggregateText(c.aggregate, ctx)}`;
  if ('schedule' in c) return scheduleText(c.schedule);
  if ('between' in c) return `from ${when(c.between.from, ctx.zone, ctx.now)} until ${when(c.between.to, ctx.zone, ctx.now)}`;
  if ('device' in c) {
    if ('client' in c.device) return `on ${clientName(c.device.client, ctx)}`;
    return `on ${c.device.platform}`;
  }
  if ('place' in c) return `at ${c.place.name}`;
  return `while ${contextText(c.context.key, c.context.is)}`;
}

function wrap(text: string, depth: number): string {
  return depth > 0 ? `(${text})` : text;
}

// ---------------------------------------------------------------------------
// Actions

export function actionText(a: Action, ctx: Context): string {
  switch (a.do) {
    case 'inform':
      return 'show a notice and a running timer';
    case 'wait':
      return `make you wait ${durationWords(a.seconds * 1000)} first`;
    case 'intent':
      return 'ask what you mean to do first';
    case 'task':
      return `ask you to do a ${a.kind} task first`;
    case 'grayscale':
      return 'turn the screen grey';
    case 'slow_network':
      return `slow the network to ${number(a.kbps)} kbps`;
    case 'hide_section':
      return 'hide that section and leave the rest usable';
    case 'hold_notifications':
      return 'hold its notifications';
    case 'block':
      return a.close ? 'block it and close the app' : 'block it';
    case 'lock_out': {
      const allow = a.allow?.length ? ` except ${list(a.allow.map((m) => matcherText(m, ctx)))}` : '';
      return `lock the whole device${allow}${a.screen_off ? ' and turn the screen off' : ''}`;
    }
  }
}

export const ACTION_NAMES: Record<Action['do'], string> = {
  inform: 'Notice',
  wait: 'Wait',
  intent: 'State an intent',
  task: 'Task',
  grayscale: 'Greyscale',
  slow_network: 'Slow network',
  hide_section: 'Hide section',
  hold_notifications: 'Hold notifications',
  block: 'Block',
  lock_out: 'Lock out',
};

/** The action list in fallback order: "Slow the network…; where a device can't, block it." */
export function actionsText(actions: Action[], ctx: Context): string {
  if (actions.length === 0) return 'Does nothing (a block needs an action).';
  const [first, ...rest] = actions.map((a) => actionText(a, ctx));
  let text = capital(first!);
  for (const next of rest) text += `; where a device can’t, ${next}`;
  return `${text}.`;
}

// ---------------------------------------------------------------------------
// Exits, silence, time

export function exitText(exit: Exit, ctx: Context): string {
  const condition = conditionText(exit.when, ctx);
  if (exit.grants_ms) return `Lifted for ${durationWords(exit.grants_ms)} once ${stripAfter(condition)}.`;
  return `Lifted while ${stripAfter(condition)}.`;
}

/** "after more than 30 minutes…" reads badly after "once"; drop the "after". */
function stripAfter(text: string): string {
  return text.replace(/^after /, 'there have been ').replace(/^while /, '');
}

export function silenceText(silence: Silence | undefined): string | null {
  const policy = silence?.policy ?? 'ignore';
  const after = durationWords(silence?.after_ms ?? 15 * 60 * 1000);
  if (policy === 'count_as_usage') return `A device silent for ${after} counts its silent time as use.`;
  if (policy === 'enforce') return `While any device has been silent for ${after}, this rule is in force everywhere.`;
  return null;
}

export function timeText(rule: Rule): string {
  const zone = rule.time?.zone ?? 'device';
  const reset = rule.time?.day_resets ?? 240;
  const where = zone === 'device' ? 'each device’s time zone' : zone.replace(/_/g, ' ');
  return `Days run from ${minuteClock(reset)} in ${where}.`;
}

/** Whether the rule's conditions use days or weeks, so its reset matters. */
export function usesDays(c: Condition | undefined): boolean {
  if (!c || c === 'always') return false;
  if ('all' in c) return c.all.some(usesDays);
  if ('any' in c) return c.any.some(usesDays);
  if ('not' in c) return usesDays(c.not);
  if ('aggregate' in c) return c.aggregate.window === 'day' || c.aggregate.window === 'week';
  return false;
}

// ---------------------------------------------------------------------------
// Retirement

/**
 * How the rule can later be removed, in a sentence or two. This is what the
 * builder states before saving.
 */
export function retireText(rule: Pick<Rule, 'kind' | 'retire'>, ctx: Context): string {
  if (rule.kind === 'allow') {
    return 'You can retire this allow at any time and it stops at once.';
  }
  const r = rule.retire ?? {};
  const delay = r.delay_ms ?? 0;
  const parts: string[] = [];
  if (delay > 0) {
    parts.push(
      `To remove this block you ask to retire it, and it keeps applying for ${durationWords(delay)} after the relay receives that request`,
    );
  } else {
    parts.push('You can retire this block whenever you like, and it stops as soon as the relay receives the request');
  }
  if (r.not_before !== undefined) {
    parts.push(`it can’t stop before ${when(r.not_before, ctx.zone, ctx.now)}`);
  }
  if (r.approver) {
    parts.push(`${r.approver === ctx.person ? 'you' : personName(r.approver, ctx)} must also approve the retirement`);
  }
  let text = parts.join('; ') + '.';
  if (r.or_event) {
    text += ` Alternatively, a signed ${r.or_event.type} event from ${clientName(r.or_event.from, ctx)} retires it at once.`;
  }
  if (delay > 0 || r.not_before !== undefined || r.approver) {
    text += ' An allow that overrides it waits the same terms.';
  }
  return text;
}

/** Short form for lists: "24 h delay", "not before Tue 16:00", "no delay". */
export function retireShort(rule: Rule, ctx: Context): string {
  if (rule.kind === 'allow') return 'removable at once';
  const r = rule.retire ?? {};
  const parts: string[] = [];
  parts.push(r.delay_ms ? `${durationWords(r.delay_ms)} to retire` : 'retires at once');
  if (r.not_before !== undefined && r.not_before > ctx.now) parts.push(`not before ${when(r.not_before, ctx.zone, ctx.now)}`);
  if (r.approver) parts.push('needs approval');
  if (r.or_event) parts.push(`or ${r.or_event.type}`);
  return parts.join(', ');
}

// ---------------------------------------------------------------------------
// Whole rules

/** The rule's first sentence: "Block video after more than 45 minutes of use today across your devices." */
export function ruleSentence(rule: Pick<Rule, 'kind' | 'target' | 'when'>, ctx: Context): string {
  const verb = rule.kind === 'block' ? 'Block' : 'Allow';
  const what = targetText(rule.target, ctx);
  const cond = rule.when ?? 'always';
  const whenText = cond === 'always' ? 'at all times' : conditionText(cond, ctx);
  const joiner = /^(after|while|from|either|not|\()/.test(whenText) || whenText === 'at all times' ? ' ' : ', ';
  return `${verb} ${what}${joiner}${whenText}.`;
}

/**
 * Every sentence describing a rule, in reading order. `way` is the rule's
 * way through, when its exit is one, said in the phone's words.
 */
export function ruleParagraph(rule: Rule, ctx: Context, way?: WayThrough): string[] {
  const out = [ruleSentence(rule, ctx)];
  if (rule.kind === 'block') out.push(actionsText(rule.action ?? [], ctx));
  if (way) out.push(wayText(way));
  else if (rule.unless) out.push(exitText(rule.unless, ctx));
  const silence = silenceText(rule.on_silence);
  if (silence) out.push(silence);
  if (usesDays(rule.when) || (rule.unless && usesDays(rule.unless.when))) out.push(timeText(rule));
  if ((rule.min_version ?? 1) > 1) out.push(`Needs devices that understand rule model ${rule.min_version}; older ones apply it as a plain block.`);
  return out;
}

// ---------------------------------------------------------------------------
// State

export type Tone = 'active' | 'waiting' | 'quiet' | 'warning';

export interface StateText {
  /** A few words: "In force", "Lifted until 16:20", "Retired". */
  label: string;
  /** More detail, each a sentence. */
  detail: string[];
  tone: Tone;
}

function retirementText(r: Retirement, ctx: Context): string {
  if (r.at !== undefined) {
    return `Retiring ${when(r.at, ctx.zone, ctx.now)} (${relative(r.at, ctx.now)}). You can cancel this until then.`;
  }
  if (r.needs_approval) return 'Retirement requested; it waits for approval. You can cancel it.';
  return 'Retirement requested; it waits for the relay to receive it. You can cancel it.';
}

export function stateText(state: RuleState, ctx: Context): StateText {
  const { rule } = state;
  const detail: string[] = [];
  if (state.retired !== undefined) {
    return {
      label: state.retired <= ctx.now ? 'Retired' : `Retires ${when(state.retired, ctx.zone, ctx.now)}`,
      detail: [`Stopped applying ${when(state.retired, ctx.zone, ctx.now)}.`],
      tone: 'quiet',
    };
  }
  const retiring = state.retiring ?? [];
  if (state.awaiting_acceptance) {
    const mine = awaitsMe(state, ctx);
    return {
      label: mine ? 'Waiting for you to accept' : `Waiting for ${personName(state.rule.subject, ctx)} to accept`,
      detail: [
        mine
          ? `${capital(personName(state.rule.owner, ctx))} made this rule about you. It doesn’t count until you accept it on one of your devices.`
          : `This rule is about ${personName(state.rule.subject, ctx)}. It doesn’t count until they accept it on one of their devices.`,
      ],
      tone: 'waiting',
    };
  }
  if (state.unreadable) {
    detail.push(
      'This device can’t fully read this rule (it needs a newer version, or names a time zone this device doesn’t know), so it applies it as a plain block of its target, always.',
    );
    for (const r of retiring) detail.push(retirementText(r, ctx));
    return { label: 'Applied as a plain block', detail, tone: 'warning' };
  }
  if (rule.kind === 'allow') {
    const wins = state.wins_against ?? [];
    if (wins.length) detail.push(`Wins against ${list(wins.map((id) => ruleName(id, ctx)))} now.`);
    else detail.push('Doesn’t override any block yet.');
    detail.push('Against a block added before it, an allow only wins once it has stood for that block’s retirement terms.');
    return { label: state.in_force ? 'Standing' : 'Not standing', detail, tone: state.in_force ? 'active' : 'quiet' };
  }
  let label: string;
  let tone: Tone;
  if (state.lifted) {
    label = state.lifted_until !== undefined ? `Lifted until ${when(state.lifted_until, ctx.zone, ctx.now)}` : 'Lifted';
    detail.push(
      state.lifted_until !== undefined
        ? `Its exit was used; it applies again ${relative(state.lifted_until, ctx.now)} if its condition still holds.`
        : 'Its exit condition holds, so it doesn’t apply for now.',
    );
    tone = 'waiting';
  } else if (state.in_force) {
    label =
      state.in_force_until !== undefined
        ? `In force until ${when(state.in_force_until, ctx.zone, ctx.now)}`
        : 'In force';
    detail.push(
      state.in_force_until !== undefined
        ? `In force until ${when(state.in_force_until, ctx.zone, ctx.now)} (${relative(state.in_force_until, ctx.now)}) if nothing changes.`
        : `In force now: ${conditionText(rule.when ?? 'always', ctx)}.`,
    );
    tone = 'active';
  } else {
    label =
      state.next_start !== undefined ? `Starts ${when(state.next_start, ctx.zone, ctx.now)}` : 'Not in force now';
    detail.push(
      state.next_start !== undefined
        ? `Not in force now. Next starts ${when(state.next_start, ctx.zone, ctx.now)} (${relative(state.next_start, ctx.now)}).`
        : `Applies ${conditionText(rule.when ?? 'always', ctx)}.`,
    );
    tone = 'quiet';
  }
  if (retiring.length) {
    const first = retiring[0]!;
    label += first.at !== undefined ? ` · retiring ${relative(first.at, ctx.now)}` : ' · retiring';
    for (const r of retiring) detail.push(retirementText(r, ctx));
  }
  return { label, detail, tone };
}

/** What the person will wait if they retire this rule now. */
export function retireConsequence(rule: Rule, ctx: Context): string {
  if (rule.kind === 'allow') return 'The allow stops at once, and anything it was overriding is restricted again straight away.';
  const r = rule.retire ?? {};
  const delay = r.delay_ms ?? 0;
  const at = Math.max(ctx.now + delay, r.not_before ?? 0);
  const parts: string[] = [];
  if (delay === 0 && (r.not_before === undefined || r.not_before <= ctx.now)) {
    parts.push('The block stops as soon as the relay receives the request.');
  } else {
    parts.push(
      `The block keeps applying until about ${when(at, ctx.zone, ctx.now)} (${relative(at, ctx.now)}), counted from when the relay receives the request.`,
    );
  }
  if (r.approver) parts.push(`It also waits for ${personName(r.approver, ctx)} to approve.`);
  parts.push('You can cancel the retirement at any time before it takes effect, and the rule carries on as if nothing happened.');
  return parts.join(' ');
}

/**
 * Whether each device counts this aggregate from its own usage alone, rather
 * than adding up devices' contributions or counting events. Matches
 * `is_shared_aggregate` in `killjoy-view`.
 */
export function countedPerDevice(a: Aggregate): boolean {
  if (typeof a.source === 'object') return false;
  const sharedWindow = a.window === 'day' || a.window === 'week' || a.window === 'hour';
  return (a.scope ?? 'shared') !== 'shared' || !sharedWindow;
}

/** First aggregate condition in a rule, matching `first_aggregate` in the node. */
export function firstAggregate(c: Condition | undefined): Aggregate | null {
  if (!c || c === 'always') return null;
  if ('aggregate' in c) return c.aggregate;
  if ('all' in c) {
    for (const child of c.all) {
      const found = firstAggregate(child);
      if (found) return found;
    }
    return null;
  }
  if ('any' in c) {
    for (const child of c.any) {
      const found = firstAggregate(child);
      if (found) return found;
    }
    return null;
  }
  if ('not' in c) return firstAggregate(c.not);
  return null;
}

export interface ProgressReading {
  /** Compact summary: "48m of 45m used" or "2 of 4 opens". */
  summary: string;
  /** Remaining allowance when below limit, e.g. "13m left". */
  remaining?: string;
  /** Per-device breakdown for shared aggregates. */
  devices: { id: string; name: string; thisDevice: boolean; text: string; value: number }[];
  /** Inline combined reading: "48m of 45m used (laptop 29m, Pixel 8 19m)". */
  inline: string;
}

function formatProgressAmount(value: number, agg: Aggregate | null): string {
  if (!agg || agg.source === 'target_seconds') return duration(value);
  return number(value);
}

/** Plain-language reading of `RuleState.progress`, using the rule's first aggregate for units. */
export function progressText(rule: Rule, progress: RuleProgress, ctx: Context): ProgressReading {
  const agg = firstAggregate(rule.when);
  const val = formatProgressAmount(progress.value, agg);
  const lim = formatProgressAmount(progress.limit, agg);
  let summary: string;
  let remaining: string | undefined;
  if (!agg || agg.source === 'target_seconds') {
    summary = `${val} of ${lim} used`;
    if (progress.limit > progress.value) {
      remaining = `${duration(progress.limit - progress.value)} left`;
    }
  } else if (agg.source === 'target_opens') {
    summary = `${val} of ${lim} opens`;
  } else if (agg.source === 'target_items') {
    summary = `${val} of ${lim} items`;
  } else {
    const unit = agg.source.events.field ?? 'events';
    summary = `${val} of ${lim} ${unit}`;
  }

  const devices = (progress.by_device ?? []).map((d) => ({
    id: d.device,
    name: d.name ?? (ctx.clients?.[d.device]?.replace(' (this device)', '') || `${d.device.slice(0, 10)}…`),
    thisDevice: d.this_device,
    text: formatProgressAmount(d.value, agg),
    value: d.value,
  }));

  // Counted on each device on its own: the web app lists each device it can
  // read, highest first, and the value is the highest.
  const each = !progress.shared && devices.length > 0;
  if (each) summary += ` on ${devices[0]!.name}`;
  const parts = [summary];
  if (remaining) parts.push(remaining);
  let inline = parts.join(', ');
  if ((progress.shared && devices.length > 0) || devices.length > 1) {
    inline += ` (${devices.map((d) => `${d.name} ${d.text}`).join(', ')})`;
  }
  return { summary, remaining, devices, inline };
}

/** Display name of who added a rule, or null if unknown. */
export function senderName(sender: ClientId | undefined, ctx: Context): string | null {
  if (!sender) return null;
  return clientName(sender, ctx);
}

export function capital(text: string): string {
  return text.charAt(0).toUpperCase() + text.slice(1);
}

export { duration };
