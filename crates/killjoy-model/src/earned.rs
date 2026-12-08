//! Earned time as a rule's way through (`docs/node.md`, "Ways through"):
//! the exit that counts claims of it, and the form the Android build before
//! December 2026 wrote it in, read as today's.
//!
//! The rest of the ways through are built in `killjoy_view::ways`. Earned time
//! is here because the engine reads the earlier form as it reads a rule, so
//! a phone upgraded from that build keeps its way through.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{Aggregate, Attestation, Cmp, Condition, Exit, RuleId, Scope, Source, Window};

/// How long after a use of a way through its exit can still fire. It fires
/// when the node next evaluates, which is at once on a device that is awake.
pub const WAY_TRIGGER_MS: u64 = 60_000;

const ATTESTATION: &str = "core/attestation";

/// What earns a rule's way through, as a claim of it states it. The claim
/// names what earned it, so the rule reads back as the same way through and
/// a claim made under different terms doesn't count.
#[derive(Serialize)]
struct EarnSpec<'a> {
    minutes: u32,
    apps: &'a [String],
    categories: &'a [String],
}

/// The `detail` of a claim of earned time: JSON, in a fixed field order.
pub fn earn_detail(apps: &[String], categories: &[String], minutes: u32) -> String {
    let spec = EarnSpec {
        minutes,
        apps,
        categories,
    };
    // Serialising strings and a number can't fail.
    serde_json::to_string(&spec).unwrap_or_default()
}

fn attested(kind: &str, rule: &RuleId, detail: Option<String>) -> Source {
    let mut matching = BTreeMap::from([
        ("kind".to_owned(), kind.to_owned()),
        ("subject".to_owned(), rule.to_string()),
    ]);
    if let Some(detail) = detail {
        matching.insert("detail".into(), detail);
    }
    Source::Events {
        kind: ATTESTATION.into(),
        from: None,
        from_person: None,
        field: None,
        matching,
    }
}

fn aggregate(source: &Source, window: Window, cmp: Cmp, value: f64) -> Condition {
    Condition::Aggregate(Aggregate {
        source: source.clone(),
        target: None,
        window,
        scope: Scope::Local,
        cmp,
        value,
    })
}

/// The exit for earned time on `rule`: a claim made within the last
/// minute opens the rule for `opens_ms`, at most once in the rule's day.
/// The node checks the earning before it records a claim.
pub fn earned_exit(
    rule: &RuleId,
    apps: &[String],
    categories: &[String],
    minutes: u32,
    opens_ms: u64,
) -> Exit {
    let claims = attested(
        Attestation::EARNED,
        rule,
        Some(earn_detail(apps, categories, minutes)),
    );
    Exit {
        when: Condition::All(vec![
            aggregate(
                &claims,
                Window::RollingMs(WAY_TRIGGER_MS),
                Cmp::AtLeast,
                1.0,
            ),
            // The claim that opens it is counted too.
            aggregate(&claims, Window::Day, Cmp::Under, 2.0),
        ]),
        grants_ms: Some(opens_ms),
        label: None,
        url: None,
    }
}

/// Earned time as the Android build before December 2026 wrote it, as the
/// exit [`earned_exit`] builds for the same terms; `None` for any other
/// exit.
///
/// That build counted the person's `core/usage` events in the rule's day
/// and opened the rule on a `pass` asked for once they were enough.
/// Devices no longer record `core/usage`, so read as written the exit could
/// never be earned again, and the block would hold for good with no way
/// through. Read this way, the node judges the earning from derived usage
/// when it is claimed, as for a rule made today. The earning counts only
/// this device's use from then on, where it counted every device's.
pub fn earlier_earned_exit(exit: &Exit, rule: &RuleId) -> Option<Exit> {
    let opens_ms = exit.grants_ms?;
    let Condition::All(parts) = &exit.when else {
        return None;
    };
    let [earning, asked, capped] = parts.as_slice() else {
        return None;
    };
    let asks = attested(Attestation::PASS, rule, None);
    if *asked != aggregate(&asks, Window::RollingMs(WAY_TRIGGER_MS), Cmp::AtLeast, 1.0)
        || *capped != aggregate(&asks, Window::Day, Cmp::Under, 2.0)
    {
        return None;
    }
    let ways: Vec<&Condition> = match earning {
        Condition::Any(ways) => ways.iter().collect(),
        one => vec![one],
    };
    let mut apps = Vec::new();
    let mut categories = Vec::new();
    let mut seconds = None;
    for way in ways {
        let Condition::Aggregate(Aggregate {
            source:
                Source::Events {
                    kind,
                    from: None,
                    from_person: None,
                    field: Some(field),
                    matching,
                },
            target: None,
            window: Window::Day,
            scope: Scope::Local,
            cmp: Cmp::AtLeast,
            value,
        }) = way
        else {
            return None;
        };
        if kind != "core/usage" || field != "seconds" || matching.len() != 1 {
            return None;
        }
        if seconds.is_some_and(|s| s != *value) {
            return None;
        }
        seconds = Some(*value);
        match matching.iter().next() {
            Some((key, app)) if key == "app" => apps.push(app.clone()),
            Some((key, category)) if key == "category" => categories.push(category.clone()),
            _ => return None,
        }
    }
    let seconds = seconds?;
    if seconds <= 0.0 || seconds % 60.0 != 0.0 || seconds > f64::from(u32::MAX) * 60.0 {
        return None;
    }
    // Whole minutes, checked above.
    let minutes = (seconds / 60.0) as u32;
    Some(earned_exit(rule, &apps, &categories, minutes, opens_ms))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule() -> RuleId {
        RuleId::parse("r_abcdefghijklmnopqrstuvwxyz").unwrap()
    }

    /// Exits as the Android build at `f8f7746` wrote them for "5 minutes of
    /// Clock earns 10 minutes" and for an app or a category.
    const EARLIER_ONE: &str = r#"{"when":{"all":[{"aggregate":{"source":{"events":{"type":"core/usage","field":"seconds","matching":{"app":"com.google.android.deskclock"}}},"window":"day","scope":"local","cmp":"at_least","value":300.0}},{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":{"rolling_ms":60000},"scope":"local","cmp":"at_least","value":1.0}},{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":"day","scope":"local","cmp":"under","value":2.0}}]},"grants_ms":600000}"#;
    const EARLIER_TWO: &str = r#"{"when":{"all":[{"any":[{"aggregate":{"source":{"events":{"type":"core/usage","field":"seconds","matching":{"app":"com.example.reader"}}},"window":"day","scope":"local","cmp":"at_least","value":1800.0}},{"aggregate":{"source":{"events":{"type":"core/usage","field":"seconds","matching":{"category":"work"}}},"window":"day","scope":"local","cmp":"at_least","value":1800.0}}]},{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":{"rolling_ms":60000},"scope":"local","cmp":"at_least","value":1.0}},{"aggregate":{"source":{"events":{"type":"core/attestation","matching":{"kind":"pass","subject":"r_abcdefghijklmnopqrstuvwxyz"}}},"window":"day","scope":"local","cmp":"under","value":2.0}}]},"grants_ms":1200000}"#;

    #[test]
    fn earlier_earned_time_reads_as_todays() {
        let exit: Exit = serde_json::from_str(EARLIER_ONE).unwrap();
        assert_eq!(
            earlier_earned_exit(&exit, &rule()),
            Some(earned_exit(
                &rule(),
                &["com.google.android.deskclock".into()],
                &[],
                5,
                600_000
            ))
        );
        let exit: Exit = serde_json::from_str(EARLIER_TWO).unwrap();
        assert_eq!(
            earlier_earned_exit(&exit, &rule()),
            Some(earned_exit(
                &rule(),
                &["com.example.reader".into()],
                &["work".into()],
                30,
                1_200_000
            ))
        );
    }

    #[test]
    fn nothing_else_is_read_as_earned_time() {
        // Today's form, another rule's asks, and a pass with no earning.
        let today = earned_exit(&rule(), &["com.example.reader".into()], &[], 30, 600_000);
        assert_eq!(earlier_earned_exit(&today, &rule()), None);
        let exit: Exit = serde_json::from_str(EARLIER_ONE).unwrap();
        let other = RuleId::parse("r_zzzzzzzzzzzzzzzzzzzzzzzzzz").unwrap();
        assert_eq!(earlier_earned_exit(&exit, &other), None);
        let mut passes = exit.clone();
        if let Condition::All(parts) = &mut passes.when {
            parts.remove(0);
        }
        assert_eq!(earlier_earned_exit(&passes, &rule()), None);
        let mut sooner = exit;
        sooner.grants_ms = None;
        assert_eq!(earlier_earned_exit(&sooner, &rule()), None);
    }
}
