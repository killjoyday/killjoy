// Plain-language helpers for the proposals inbox.

import type { ProposalAccepted, ProposalItem, RetireStarted } from '../api/types';
import { type Context, ruleName } from './describe';
import { relative, when } from './format';

/** Short heading describing the kind of change a proposal suggests. */
export function proposalKindLabel(item: ProposalItem): string {
  if (item.add && item.retire) return 'Replace a rule';
  if (item.add) return item.add.kind === 'allow' ? 'Add an allow' : 'Add a block';
  if (item.retire) return 'Remove a rule';
  return 'Change a rule';
}

/** Plain-language timing for a retirement started by accepting a proposal. */
export function retirementTimingText(retired: RetireStarted, ruleLabel: string, ctx: Context): string {
  if (retired.at !== undefined && !retired.needs_approval) {
    if (retired.at <= ctx.now + 5_000) {
      return `${ruleLabel} stopped applying at once.`;
    }
    return `Retirement started for ${ruleLabel}: stops applying ${when(retired.at, ctx.zone, ctx.now)} (${relative(retired.at, ctx.now)}). You can cancel it until then.`;
  }
  if (retired.at !== undefined && retired.needs_approval) {
    return `Retirement started for ${ruleLabel}: stops applying ${when(retired.at, ctx.zone, ctx.now)} at the earliest, once its approver approves. You can cancel it until then.`;
  }
  return `Retirement started for ${ruleLabel}: stops applying once its approver approves. You can cancel it until then.`;
}

/** Plain-language sentences describing what accepting a proposal did. */
export function describeAcceptedProposal(
  accepted: ProposalAccepted,
  item: ProposalItem,
  ctx: Context,
): string[] {
  const lines: string[] = [];
  if (accepted.added) {
    const r = accepted.added.rule;
    const label = r.name || 'the new rule';
    if (r.kind === 'allow') {
      lines.push(
        `Added allow “${label}”. It wins against each existing block once it has stood for that block’s retirement terms.`,
      );
    } else {
      lines.push(`Added block “${label}”. It applies at once.`);
    }
  }
  if (accepted.retired) {
    const target = item.retire ? ruleName(item.retire, ctx) : 'the rule';
    lines.push(retirementTimingText(accepted.retired, target, ctx));
  }
  if (lines.length === 0) {
    lines.push('Proposal accepted.');
  }
  return lines;
}
