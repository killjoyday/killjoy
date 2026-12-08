//! The end-user templates from section 3 of `docs/spec.md`. Each builds an
//! ordinary [`Rule`]; nothing about a template survives into evaluation.

use killjoy_model::{
    Action, Aggregate, Cmp, Condition, Exit, Matcher, PersonId, RetireTerms, Rule, RuleId,
    RuleKind, RuleTime, Schedule, Scope, Silence, Source, Target, TimeMs, Window,
};

/// What every template needs: the new rule's id, the person it is for (who
/// is both its owner and its subject), its calendar and its retirement terms.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Basics {
    pub id: RuleId,
    pub person: PersonId,
    pub time: RuleTime,
    pub retire: RetireTerms,
}

fn block(basics: Basics, name: &str, target: Target, when: Condition, action: Vec<Action>) -> Rule {
    Rule {
        id: basics.id,
        kind: RuleKind::Block,
        owner: basics.person.clone(),
        subject: basics.person,
        name: name.into(),
        target,
        when,
        unless: None,
        action,
        time: basics.time,
        on_silence: Silence::default(),
        min_version: 1,
        retire: basics.retire,
    }
}

fn seconds_today_over(limit_seconds: u32) -> Condition {
    Condition::Aggregate(Aggregate {
        source: Source::TargetSeconds,
        target: None,
        window: Window::Day,
        scope: Scope::Shared,
        cmp: Cmp::Over,
        value: f64::from(limit_seconds),
    })
}

fn lock_out(allow: Vec<Matcher>) -> Vec<Action> {
    vec![
        Action::LockOut {
            allow,
            screen_off: false,
        },
        Action::Block { close: true },
    ]
}

/// No more than `limit_seconds` of the target per day, summed across devices.
pub fn daily_limit(
    basics: Basics,
    target: Target,
    limit_seconds: u32,
    action: Vec<Action>,
) -> Rule {
    block(
        basics,
        "Daily limit",
        target,
        seconds_today_over(limit_seconds),
        action,
    )
}

/// Locks the device apart from `allow` between `start` and `end` (minutes of
/// the day; an end before the start runs past midnight) on `days` (ISO
/// weekdays, empty for every day).
pub fn bedtime(basics: Basics, days: Vec<u8>, start: u16, end: u16, allow: Vec<Matcher>) -> Rule {
    block(
        basics,
        "Bedtime",
        Target::AllExcept(allow.clone()),
        Condition::Schedule(Schedule { days, start, end }),
        lock_out(allow),
    )
}

/// Blocks the target from `from` until `to`. It can't be retired before `to`.
pub fn focus_session(basics: Basics, target: Target, from: TimeMs, to: TimeMs) -> Rule {
    let mut rule = block(
        basics,
        "Focus session",
        target,
        Condition::Between { from, to },
        vec![Action::Block { close: true }],
    );
    rule.retire.not_before = Some(rule.retire.not_before.map_or(to, |t| t.max(to)));
    rule
}

/// Blocks the target once it has been opened `opens` times within the last
/// `within_ms` on this device.
pub fn break_the_loop(
    basics: Basics,
    target: Target,
    opens: u32,
    within_ms: u64,
    action: Vec<Action>,
) -> Rule {
    block(
        basics,
        "Break the loop",
        target,
        Condition::Aggregate(Aggregate {
            source: Source::TargetOpens,
            target: None,
            window: Window::RollingMs(within_ms),
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value: f64::from(opens),
        }),
        action,
    )
}

/// A daily limit that lifts for `grants_ms` once `earned` reaches `at_least`
/// today, such as 30 minutes of focus recorded by a focus app.
pub fn earn_it(
    basics: Basics,
    target: Target,
    limit_seconds: u32,
    earned: Source,
    at_least: f64,
    grants_ms: u64,
) -> Rule {
    let mut rule = block(
        basics,
        "Earn it",
        target,
        seconds_today_over(limit_seconds),
        vec![Action::Block { close: false }],
    );
    rule.unless = Some(Exit {
        when: Condition::Aggregate(Aggregate {
            source: earned,
            target: None,
            window: Window::Day,
            scope: Scope::Shared,
            cmp: Cmp::AtLeast,
            value: at_least,
        }),
        grants_ms: Some(grants_ms),
        label: None,
        url: None,
    });
    rule
}

/// Locks the device apart from `allow` from `now` for `duration_ms`. It
/// can't be retired before the lock ends.
pub fn lock_now(basics: Basics, now: TimeMs, duration_ms: u64, allow: Vec<Matcher>) -> Rule {
    let to = now.plus(i64::try_from(duration_ms).unwrap_or(i64::MAX));
    let mut rule = block(
        basics,
        "Lock now",
        Target::AllExcept(allow.clone()),
        Condition::Between { from: now, to },
        lock_out(allow),
    );
    rule.retire.not_before = Some(rule.retire.not_before.map_or(to, |t| t.max(to)));
    rule
}

#[cfg(test)]
mod tests {
    use super::*;

    fn basics() -> Basics {
        Basics {
            id: RuleId::new_unchecked("r_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            person: PersonId::new_unchecked("p_aaaaaaaaaaaaaaaaaaaaaaaaaa"),
            time: RuleTime::default(),
            retire: RetireTerms {
                delay_ms: 3_600_000,
                ..RetireTerms::default()
            },
        }
    }

    fn video() -> Target {
        Target::Any(vec![Matcher::Category("video".into())])
    }

    #[test]
    fn every_template_validates() {
        let rules = [
            daily_limit(
                basics(),
                video(),
                2700,
                vec![Action::Block { close: false }],
            ),
            bedtime(
                basics(),
                vec![],
                22 * 60,
                6 * 60,
                vec![Matcher::App("dialer".into())],
            ),
            focus_session(basics(), video(), TimeMs(0), TimeMs(1000)),
            break_the_loop(
                basics(),
                video(),
                3,
                600_000,
                vec![Action::Wait { seconds: 30 }],
            ),
            earn_it(
                basics(),
                video(),
                1800,
                Source::Events {
                    kind: "app.focus/session".into(),
                    from: None,
                    from_person: None,
                    field: Some("minutes".into()),
                    matching: Default::default(),
                },
                30.0,
                1_800_000,
            ),
            lock_now(basics(), TimeMs(5000), 7_200_000, vec![]),
        ];
        for rule in rules {
            rule.validate().unwrap();
            assert_eq!(rule.owner, rule.subject);
        }
    }

    #[test]
    fn timed_locks_cannot_end_early() {
        let rule = lock_now(basics(), TimeMs(5000), 7_200_000, vec![]);
        assert_eq!(rule.retire.not_before, Some(TimeMs(7_205_000)));
        assert_eq!(
            rule.when,
            Condition::Between {
                from: TimeMs(5000),
                to: TimeMs(7_205_000)
            }
        );
    }
}
