//! Where an ask stands against the relay: a way through opens the rule only
//! once the relay has stamped what this phone recorded (`docs/engine.md`,
//! "Exits"), so a phone that can't reach the relay must say so rather than
//! offer to ask again, which would start a waited ask over.

use crate::types::RelayWait;

/// From the relay's stamps on a rule's uses (asks, scans or claims) and on
/// the receipts that record it opening, each `None` while unsent: when a
/// waiting ask opens the rule, and what, if anything, waits on the relay.
/// `wait_ms` is the ask's wait (0 for anything else) and `good_for_ms` how
/// long a waited ask stays good once the wait is over.
pub(crate) fn ask_progress(
    uses: &[Option<i64>],
    receipts: &[Option<i64>],
    wait_ms: i64,
    good_for_ms: i64,
    now: i64,
) -> (Option<i64>, Option<RelayWait>) {
    // The wait runs from the relay's stamp, so until it has one it hasn't begun.
    if wait_ms > 0 && uses.iter().any(Option::is_none) {
        return (None, Some(RelayWait::Ask));
    }
    // The node recorded the rule opening and the relay hasn't taken it yet.
    if receipts.iter().any(Option::is_none) {
        return (None, Some(RelayWait::Use));
    }
    if wait_ms > 0 {
        if let Some(asked) = uses.iter().flatten().max() {
            let opens = asked + wait_ms;
            if now < opens {
                return (Some(opens), None);
            }
            // The wait is over and nothing has opened the rule since: the
            // node records that at its next evaluation, and the relay must
            // take it.
            let opened = receipts.iter().flatten().any(|at| *at >= opens);
            if now < opens + good_for_ms && !opened {
                return (None, Some(RelayWait::Use));
            }
        }
    }
    (None, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: i64 = 60_000;
    const WAIT: i64 = 30 * MINUTE;
    const GOOD: i64 = 60 * MINUTE;
    const ASKED: i64 = 1_000 * MINUTE;

    #[test]
    fn an_ask_waits_from_the_relays_stamp() {
        assert_eq!(
            ask_progress(&[None], &[], WAIT, GOOD, ASKED),
            (None, Some(RelayWait::Ask))
        );
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[], WAIT, GOOD, ASKED + MINUTE),
            (Some(ASKED + WAIT), None)
        );
    }

    #[test]
    fn a_wait_that_is_over_opens_once_the_relay_takes_the_opening() {
        let due = ASKED + WAIT + MINUTE;
        // The node hasn't recorded the opening yet, or has and can't send it.
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[], WAIT, GOOD, due),
            (None, Some(RelayWait::Use))
        );
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[None], WAIT, GOOD, due),
            (None, Some(RelayWait::Use))
        );
        // Once the relay has it the rule is open, and later shut again with
        // nothing waiting: the ask has been used.
        let opened = ASKED + WAIT + 2 * MINUTE;
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[Some(opened)], WAIT, GOOD, opened + MINUTE),
            (None, None)
        );
        // An ask that went unanswered past its time is gone.
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[], WAIT, GOOD, ASKED + WAIT + GOOD),
            (None, None)
        );
        // An opening from an earlier ask doesn't count for this one.
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[Some(ASKED - MINUTE)], WAIT, GOOD, due),
            (None, Some(RelayWait::Use))
        );
    }

    #[test]
    fn a_pass_waits_only_for_its_opening() {
        assert_eq!(ask_progress(&[None], &[], 0, GOOD, ASKED), (None, None));
        assert_eq!(
            ask_progress(&[None], &[None], 0, GOOD, ASKED),
            (None, Some(RelayWait::Use))
        );
        assert_eq!(
            ask_progress(&[Some(ASKED)], &[Some(ASKED)], 0, GOOD, ASKED),
            (None, None)
        );
    }
}
