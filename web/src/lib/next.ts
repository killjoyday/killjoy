// What will change next and when, taken directly from the service's RuleState
// (`in_force_until`, `next_start`, `lifted_until`, `retiring`, `retired`).

import type { RuleState, TimeMs } from '../api/types';
import { DAY } from './time';

export interface Change {
  at: TimeMs;
  rule: RuleState;
  /** "starts", "ends", "retires", "applies again". */
  what: string;
}

/** Upcoming changes within `horizon` of `now`, soonest first. */
export function upcoming(rules: RuleState[], now: TimeMs, horizon = DAY): Change[] {
  const out: Change[] = [];
  for (const state of rules) {
    if (state.retired !== undefined && state.retired <= now) continue;

    const retireTimes = new Set<number>();
    if (state.retired !== undefined) {
      out.push({ at: state.retired, rule: state, what: 'is removed' });
      retireTimes.add(state.retired);
    }
    for (const r of state.retiring ?? []) {
      if (r.at !== undefined) {
        out.push({ at: r.at, rule: state, what: 'is removed' });
        retireTimes.add(r.at);
      }
    }
    if (state.lifted && state.lifted_until !== undefined) {
      out.push({ at: state.lifted_until, rule: state, what: 'applies again' });
    }
    if (state.rule.kind !== 'block') continue;

    if (state.in_force && !state.lifted && state.in_force_until !== undefined) {
      // Avoid listing the same moment twice when a pending retirement ends the block.
      if (!retireTimes.has(state.in_force_until)) {
        out.push({ at: state.in_force_until, rule: state, what: 'ends' });
      }
    } else if (!state.in_force && !state.lifted && state.next_start !== undefined) {
      out.push({ at: state.next_start, rule: state, what: 'starts' });
    }
  }
  return out.filter((c) => c.at > now && c.at <= now + horizon).sort((a, b) => a.at - b.at);
}
