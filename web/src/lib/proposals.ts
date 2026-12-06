// Plain-language helpers for the proposals inbox.

import type { Mapping, MappingEffect, NamedRule, ProposalAccepted, ProposalItem, RetireStarted } from '../api/types';
import { categoryName, labelText, serviceName } from './catalog';
import { type Context, matcherText, ruleName } from './describe';
import { durationWords, list, relative, when } from './format';

/** Short heading describing the kind of change a proposal suggests. */
export function proposalKindLabel(item: ProposalItem): string {
  const ruleChange = item.add !== undefined || item.retire !== undefined;
  if (item.mapping && ruleChange) return 'Change rules and categories';
  if (item.mapping) {
    const what = 'category' in item.mapping.label ? 'category' : 'service';
    return item.mapping.op === 'add' ? `Add to a ${what}` : `Take out of a ${what}`;
  }
  if (item.add && item.retire) return 'Replace a rule';
  if (item.add) return item.add.kind === 'allow' ? 'Add an allow' : 'Add a block';
  if (item.retire) return 'Remove a rule';
  return 'Change a rule';
}

/** A mapping as a sentence: “Put chess.example.org under Games.” */
export function mappingSentence(mapping: Mapping, ctx: Context): string {
  const member = matcherText(mapping.member, ctx);
  const label = labelText(mapping.label);
  return mapping.op === 'add' ? `Put ${member} under ${label}.` : `Take ${member} out of ${label}.`;
}

function quoted(rules: NamedRule[]): string {
  return list(rules.map((r) => `“${r.name || 'an unnamed block'}”`));
}

/**
 * What a proposed mapping would do, in plain words: what the thing counts as
 * now, and which blocks it would come under or leave, and when.
 */
export function mappingEffectLines(mapping: Mapping, effect: MappingEffect | undefined, ctx: Context): string[] {
  const lines: string[] = [];
  const member = matcherText(mapping.member, ctx);
  if ('app' in mapping.member || 'domain' in mapping.member) {
    const now: string[] = [];
    if (effect?.category) now.push(categoryName(effect.category));
    if (effect?.service) now.push(serviceName(effect.service));
    lines.push(now.length > 0 ? `It now counts as ${list(now)}.` : 'It is in no category now.');
  }
  if (!effect) return lines;
  if (effect.brings_under.length > 0) {
    lines.push(`It would come under ${quoted(effect.brings_under)} as soon as you accept.`);
  }
  for (const rule of effect.takes_out_of) {
    lines.push(
      rule.delay_ms > 0
        ? `It would stop counting towards “${rule.name || 'an unnamed block'}” ${durationWords(rule.delay_ms)} after you accept, that block’s retirement delay.`
        : `It would stop counting towards “${rule.name || 'an unnamed block'}” as soon as you accept.`,
    );
  }
  if (effect.brings_under.length === 0 && effect.takes_out_of.length === 0) {
    lines.push(
      mapping.op === 'add'
        ? `None of your blocks would change for ${member}: none of them covers ${labelText(mapping.label)} without already covering it.`
        : `None of your blocks would change for ${member}.`,
    );
  }
  return lines;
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
  if (accepted.mapped && item.mapping) {
    const m = item.mapping;
    const member = matcherText(m.member, ctx);
    const label = labelText(m.label);
    lines.push(
      m.op === 'add'
        ? `Put ${member} under ${label}. Blocks that now cover it apply at once.`
        : `Took ${member} out of ${label}. It leaves each block once that block’s retirement delay has passed.`,
    );
  }
  if (lines.length === 0) {
    lines.push('Proposal accepted.');
  }
  return lines;
}
