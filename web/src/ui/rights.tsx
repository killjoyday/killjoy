// Notes that say what this page can't see or do, in the web app. In the
// dashboard a device serves they render nothing (`rights` is null there).

import { useState } from 'preact/hooks';
import type { NewRule, RuleState, Template } from '../api/types';
import { countedPerDevice, firstAggregate } from '../lib/describe';
import { href } from '../lib/route';
import { addProblem, proposals, rights } from '../state/rights';
import { devices } from '../state/store';

/**
 * Said where usage is shown: which devices' usage this browser can't read,
 * and that time a device is still recording isn't here yet. Usage is in
 * each device's detail stream, which a grant names device by device, so a
 * device added after this browser joined isn't readable. A device sends an
 * interval once it is finished (`docs/protocol.md`, "Observation
 * intervals"), so what is in front on it now arrives later.
 */
export function DetailNote() {
  const r = rights.value;
  if (!r) return null;
  const all = (devices.value ?? []).filter((d) => d.kind === 'device' && d.valid);
  const hidden = all.filter((d) => !r.detail.includes(d.id));
  return (
    <p class="notice" role="note">
      {r.detail.length === 0 ? (
        <>
          This browser may not read what devices were used for, so time spent isn’t shown here. Rules and what is in
          force still are.
        </>
      ) : (
        <>
          {hidden.length > 0 && (
            <>This browser may not read usage from {hidden.map((d) => d.name).join(', ')}, so its time isn’t counted here. </>
          )}
          Time on a device shows here once the device sends it: when what’s in front changes, or after an hour at most.
        </>
      )}{' '}
      <a href={href('browser')}>What this browser may do</a>
    </p>
  );
}

/**
 * Said on the Proposals screen: only a device's answer to a proposal
 * counts, so they are answered there, and which proposals this browser can
 * see at all.
 */
export function ProposalsNote() {
  const r = rights.value;
  if (!r) return null;
  return (
    <p class="notice" role="note">
      Proposals are accepted or declined on a device: a device adds the rule with its own rights, and only a device’s
      answer counts.{' '}
      {r.readOthers
        ? ''
        : 'This browser may read only its own requests, so those from apps and agents aren’t listed here. '}
      {!r.readState && 'It can’t read devices’ answers either, so a request may still be listed after one was answered. '}
      <a href={href('browser')}>What this browser may do</a>
    </p>
  );
}

/**
 * Said on a rule counted on each device on its own: such a rule's count is
 * worked out from each device's usage, so this browser shows it only for
 * devices whose usage it may read. `short` is for a rule's row in a list.
 * Null on a device's dashboard, and when nothing is missing.
 */
export function perDeviceGap(state: RuleState, short = false): string | null {
  const r = rights.value;
  const agg = firstAggregate(state.rule.when);
  if (!r || !agg || !countedPerDevice(agg) || state.awaiting_acceptance || state.retired !== undefined) return null;
  const theirs = (devices.value ?? []).filter((d) => d.kind === 'device' && d.valid && d.person === state.rule.subject);
  const hidden = theirs.filter((d) => !r.detail.includes(d.id));
  if (!state.progress) {
    return short
      ? 'progress not shown: this browser may not read the usage it counts'
      : 'Each device counts this rule from its own usage. This browser may not read usage from any device it applies to, so its progress isn’t shown here.';
  }
  if (short || hidden.length === 0) return null;
  return `Each device counts this rule from its own usage. This browser may not read usage from ${hidden.map((d) => d.name).join(', ')}, so ${hidden.length === 1 ? 'that device isn’t' : 'those devices aren’t'} listed.`;
}

/** Said where rules are shown, when this browser can't read them. */
export function RulesNote() {
  const r = rights.value;
  if (!r || r.readRules) return null;
  return (
    <p class="notice" role="note">
      This browser may not read the account’s rules, so none are shown. <a href={href('browser')}>What this browser may do</a>
    </p>
  );
}

/**
 * Under a rule being made: what stops this browser adding it, and the offer
 * to ask the person on a device instead.
 */
export function AddRuleNote({ rule, send }: { rule: Pick<NewRule, 'kind' | 'retire'>; send: NewRule | Template }) {
  const [state, setState] = useState<'idle' | 'busy' | 'sent' | string>('idle');
  const problem = addProblem(rule);
  if (!problem) return null;
  const propose = proposals.rule;
  return (
    <div class="notice" role="note" style={{ marginTop: '12px' }}>
      <p>{problem}</p>
      {propose ? (
        state === 'sent' ? (
          <p>Sent. A device will ask whether to add it.</p>
        ) : (
          <>
            <p>You can ask for it instead: a device shows the request, and the rule is added only if it’s accepted there.</p>
            <div class="row" style={{ marginTop: '8px' }}>
              <button
                type="button"
                class="button"
                disabled={state === 'busy'}
                onClick={() => {
                  setState('busy');
                  propose(send).then(
                    () => setState('sent'),
                    (e: unknown) => setState(e instanceof Error ? e.message : String(e)),
                  );
                }}
              >
                Ask a device to add it
              </button>
            </div>
            {state !== 'idle' && state !== 'busy' && <p class="error-text">{state}</p>}
          </>
        )
      ) : (
        <p>Add it on a device instead.</p>
      )}
    </div>
  );
}
