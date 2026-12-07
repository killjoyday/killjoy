// A block's way through in plain words, as the Android block screen says it.

import type { WayState, WayThrough, WayUse } from '../api/types';
import { categoryName } from './catalog';
import { clock, durationWords, list } from './format';

const MINUTE = 60_000;

function times(count: number): string {
  return count === 1 ? 'once' : `${count} times`;
}

function capPer(per: 'day' | 'week'): string {
  return per === 'day' ? 'a day' : 'a week';
}

/** The way through as a sentence: "2 passes a day open it for 10 minutes each." */
export function wayText(way: WayThrough): string {
  const opens = durationWords(way.opens_minutes * MINUTE);
  const cap = way.cap;
  const capped = cap ? `, up to ${times(cap.count)} ${capPer(cap.per)}` : '';
  const how = way.how;
  switch (how.kind) {
    case 'ask':
      if (how.wait_minutes > 0) return `Asking opens it for ${opens} once you’ve waited ${durationWords(how.wait_minutes * MINUTE)}${capped}.`;
      if (!cap) return `Asking opens it for ${opens}.`;
      if (cap.count === 1) return `1 pass ${capPer(cap.per)} opens it for ${opens}.`;
      return `${cap.count} passes ${capPer(cap.per)} open it for ${opens} each.`;
    case 'tag':
      return `Scanning your tag opens it for ${opens}${capped}.`;
    case 'earn': {
      const by = [...(how.apps ?? []), ...(how.categories ?? []).map(categoryName)];
      const what = by.length ? list(by, 'or') : 'something you choose';
      const earn = durationWords(how.minutes * MINUTE);
      return `${earn.charAt(0).toUpperCase()}${earn.slice(1)} of ${what} earns ${opens} of it, once a day.`;
    }
    case 'approval': {
      const cond = how.condition ? ` (${how.condition})` : '';
      return `Approval opens it for ${opens}${capped}${cond}.`;
    }
  }
}

/** What using the way through now would be, if it can be used from here. */
export function wayUse(way: WayThrough): WayUse | null {
  const how = way.how;
  if (how.kind === 'ask') return how.wait_minutes === 0 ? 'pass' : 'ask';
  if (how.kind === 'earn') return 'claim';
  return null;
}

export interface WayNow {
  /** Where it stands, one or two sentences. */
  lines: string[];
  /** The button that uses it, if it can be used now. */
  action: string | null;
  /** Nothing more can be done with it for now. */
  spent: boolean;
}

/**
 * Where a way through stands at `now`, in the block screen's words, and the
 * action that would use it. `device` is false in the web app, which can show
 * a way through but not use one.
 */
export function wayNow(state: WayState, zone: string, now: number, device = true): WayNow {
  const way = state.way;
  const opens = durationWords(way.opens_minutes * MINUTE);
  const cap = way.cap;
  const left = state.used !== undefined && cap ? Math.max(0, cap.count - state.used) : undefined;
  const window = cap?.per === 'week' ? 'this week' : 'today';
  const reach = device ? 'once this device reaches the relay' : 'once the device reaches the relay';
  const how = way.how;
  const at = (t: number) => `at ${clock(t, zone)}`;

  if (state.waiting_for_relay) {
    let line: string;
    if (how.kind === 'ask' && how.wait_minutes === 0) line = `You’ve used a pass. It opens for ${opens} ${reach}.`;
    else if (how.kind === 'ask' && state.waiting_for_relay === 'ask')
      line = `You’ve asked. The ${durationWords(how.wait_minutes * MINUTE)} wait starts ${reach}, and then it opens for ${opens}.`;
    else if (how.kind === 'ask') line = `You’ve asked and the wait is over. It opens for ${opens} ${reach}.`;
    else if (how.kind === 'tag') line = `Your tag has been read. It opens for ${opens} ${reach}.`;
    else line = `You’ve asked for your earned time. It opens for ${opens} ${reach}.`;
    return { lines: [line], action: null, spent: true };
  }

  switch (how.kind) {
    case 'ask': {
      const passes = how.wait_minutes === 0;
      if (state.opens_at !== undefined) {
        return { lines: [`You asked. It opens ${at(state.opens_at)}, for ${opens}.`], action: null, spent: true };
      }
      if (left === 0) {
        return {
          lines: [passes ? `No passes left ${window}.` : `You’ve asked as often as this rule allows ${window}.`],
          action: null,
          spent: true,
        };
      }
      if (passes) {
        const count = cap?.count ?? 0;
        return {
          lines: [`${left ?? count} of ${count} ${count === 1 ? 'pass' : 'passes'} left ${window}. A pass opens it for ${opens}.`],
          action: device ? 'Use a pass' : null,
          spent: false,
        };
      }
      const note = left !== undefined ? ` You can ask ${times(left)} more ${window}.` : '';
      return {
        lines: [`Ask now and it opens ${at(now + how.wait_minutes * MINUTE)}, for ${opens}.${note}`],
        action: device ? 'Ask to open it' : null,
        spent: false,
      };
    }
    case 'tag':
      return {
        lines: [
          left === 0
            ? `The tag has been used as often as this rule allows ${window}.`
            : 'This rule opens with an NFC tag, which only the phone that made it can scan.',
        ],
        action: null,
        spent: left === 0,
      };
    case 'earn': {
      const result = earnNow(state, how.minutes, opens, device);
      if (state.arrived_late) result.lines.push(ARRIVED_LATE);
      return result;
    }
    case 'approval': {
      const lines: string[] = [];
      if (how.condition) lines.push(`Condition: ${how.condition}`);
      if (state.approver_valid === false) {
        lines.push('The approver on this rule no longer has access.');
        return { lines, action: null, spent: true };
      }
      if (state.open_request) {
        const who = state.open_request.approver_name ?? 'your approver';
        const waitLine =
          state.open_request.status === 'pending_sync'
            ? `Unlock request recorded. Waiting to reach the relay.`
            : `Waiting for ${who} (expires ${at(state.open_request.expires_at)}).`;
        lines.push(waitLine);
        return { lines, action: null, spent: true };
      }
      if (state.last_answer?.decision === 'decline') {
        lines.push(
          state.last_answer.note
            ? `Last request was declined: “${state.last_answer.note}”.`
            : 'Last request was declined.',
        );
      }
      if (state.retry_after !== undefined && state.retry_after > now) {
        lines.push(`You can ask again ${at(state.retry_after)}.`);
        return { lines, action: null, spent: true };
      }
      if (left === 0) {
        lines.push(`No unlocks left ${window}.`);
        return { lines, action: null, spent: true };
      }
      const leftText = left !== undefined && cap ? ` ${left} of ${cap.count} left ${window}.` : '';
      lines.push(`Approval opens it for ${opens}.${leftText}`);
      return { lines, action: device ? 'Ask for unlock' : null, spent: false };
    }
  }
}

/** Said under earned time when a claim reached the relay after its day. */
export const ARRIVED_LATE = 'This claim arrived too late to count: it reached the relay after the day it was earned for.';

function earnNow(state: WayState, minutes: number, opens: string, device: boolean): WayNow {
  const needed = minutes * 60;
  if ((state.used ?? 0) > 0) return { lines: ['Today’s earned time has been used.'], action: null, spent: true };
  if (state.earned_seconds === undefined) {
    return { lines: [wayText(state.way), 'It is earned and used on a device.'], action: null, spent: false };
  }
  if (state.earned_seconds >= needed) {
    return {
      lines: [`You’ve earned ${opens} of it today. It starts when you say.`],
      action: device ? 'Use it now' : null,
      spent: false,
    };
  }
  return {
    lines: [wayText(state.way), `${durationWords(Math.floor(state.earned_seconds / 60) * MINUTE)} so far today on this device.`],
    action: null,
    spent: false,
  };
}
