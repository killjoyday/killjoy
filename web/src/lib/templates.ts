// The six templates, and a preview of the rule each builds so a form can
// read it back before saving. The service builds the real rule with
// killjoy_engine::templates; `templates.test.ts` checks this preview against
// rules Rust built from the same params (in fixtures.gen.ts).

import type { Action, Condition, Matcher, Rule, Template, TemplateName, Terms, TimeMs } from '../api/types';

export const TEMPLATES: { name: TemplateName; title: string; blurb: string }[] = [
  { name: 'daily_limit', title: 'Daily limit', blurb: 'Cap daily time for chosen apps or sites across all your devices.' },
  { name: 'bedtime', title: 'Bedtime', blurb: 'Lock everything except essentials overnight.' },
  { name: 'focus_session', title: 'Focus session', blurb: 'Block distractions for a set time. Can’t be turned off early.' },
  { name: 'break_the_loop', title: 'Break the loop', blurb: 'Step in after opening an app or site too many times in a row.' },
  { name: 'earn_it', title: 'Earn it', blurb: 'A daily limit that unlocks extra time after hitting a goal in a connected app.' },
  { name: 'lock_now', title: 'Lock now', blurb: 'Lock your devices right away, keeping only essentials usable.' },
  { name: 'ask_someone', title: 'Ask someone first', blurb: 'Stay blocked until another person or an approved helper grants a temporary unlock.' },
];

export const TEMPLATE_RULE_NAMES: Record<TemplateName, string> = {
  daily_limit: 'Daily limit',
  bedtime: 'Bedtime',
  focus_session: 'Focus session',
  break_the_loop: 'Break the loop',
  earn_it: 'Earn it',
  lock_now: 'Lock now',
  ask_someone: 'Ask someone first',
  block_when: 'Block when',
};

const MODEL_VERSION = 1;

function lockOut(allow: Matcher[]): Action[] {
  return [{ do: 'lock_out', allow, screen_off: false }, { do: 'block', close: true }];
}

function secondsTodayOver(limit: number): Condition {
  return { aggregate: { source: 'target_seconds', window: 'day', scope: 'shared', cmp: 'over', value: limit } };
}

/** What `POST /rules/from-template` would record for `template`, given `now`. */
export function previewRule(template: Template, id: string, person: string, now: TimeMs): Rule {
  const p = template.params as Terms;
  const base = (name: string, target: Rule['target'], when: Condition, action: Action[]): Rule => ({
    id,
    kind: 'block',
    owner: person,
    subject: person,
    name,
    target,
    when,
    action,
    time: { zone: p.time?.zone ?? 'device', day_resets: p.time?.day_resets ?? 240 },
    on_silence: { policy: 'ignore', after_ms: 900_000 },
    min_version: MODEL_VERSION,
    retire: {
      delay_ms: p.retire?.delay_ms ?? 0,
      ...(p.retire?.not_before !== undefined ? { not_before: p.retire.not_before } : {}),
      ...(p.retire?.approver ? { approver: p.retire.approver } : {}),
      ...(p.retire?.or_event ? { or_event: p.retire.or_event } : {}),
    },
  });
  const notBefore = (rule: Rule, end: TimeMs): Rule => ({
    ...rule,
    retire: { ...rule.retire, not_before: Math.max(rule.retire?.not_before ?? end, end) },
  });
  const name = TEMPLATE_RULE_NAMES[template.template];
  switch (template.template) {
    case 'daily_limit': {
      const t = template.params;
      return base(name, t.target, secondsTodayOver(t.limit_seconds), t.action ?? [{ do: 'block', close: false }]);
    }
    case 'bedtime': {
      const t = template.params;
      const schedule = t.days?.length ? { days: t.days, start: t.start, end: t.end } : { start: t.start, end: t.end };
      return base(name, { all_except: t.allow ?? [] }, { schedule }, lockOut(t.allow ?? []));
    }
    case 'focus_session': {
      const t = template.params;
      const from = t.from ?? now;
      const to = from + t.duration_ms;
      return notBefore(base(name, t.target, { between: { from, to } }, [{ do: 'block', close: true }]), to);
    }
    case 'break_the_loop': {
      const t = template.params;
      return base(
        name,
        t.target,
        { aggregate: { source: 'target_opens', window: { rolling_ms: t.within_ms }, scope: 'local', cmp: 'at_least', value: t.opens } },
        t.action ?? [{ do: 'block', close: false }],
      );
    }
    case 'earn_it': {
      const t = template.params;
      return {
        ...base(name, t.target, secondsTodayOver(t.limit_seconds), [{ do: 'block', close: false }]),
        unless: {
          when: { aggregate: { source: t.earned, window: 'day', scope: 'shared', cmp: 'at_least', value: t.at_least } },
          grants_ms: t.grants_ms,
        },
      };
    }
    case 'lock_now': {
      const t = template.params;
      const to = now + t.duration_ms;
      return notBefore(base(name, { all_except: t.allow ?? [] }, { between: { from: now, to } }, lockOut(t.allow ?? [])), to);
    }
    case 'ask_someone': {
      const t = template.params;
      const source = {
        events: {
          type: 'core/unlock_answer',
          ...(t.approver.kind === 'client' ? { from: t.approver.client } : { from_person: t.approver.person }),
          matching: { rule: id, decision: 'grant' },
        },
      };
      const trigger: Condition = {
        aggregate: {
          source,
          window: { rolling_ms: t.opens_minutes * 60_000 },
          scope: 'local',
          cmp: 'at_least',
          value: 1,
        },
      };
      const when: Condition = t.cap
        ? {
            all: [
              trigger,
              {
                aggregate: {
                  source,
                  window: t.cap.per,
                  scope: 'local',
                  cmp: 'under',
                  value: t.cap.count + 1,
                },
              },
            ],
          }
        : trigger;
      const condition = t.condition?.trim();
      return {
        ...base(name, t.target, 'always', t.action ?? [{ do: 'block', close: true }]),
        min_version: 3,
        unless: {
          when,
          ...(condition ? { label: condition } : {}),
        },
      };
    }
    case 'block_when': {
      const t = template.params;
      return base(name, t.target, 'always', t.action ?? [{ do: 'block', close: true }]);
    }
  }
}
