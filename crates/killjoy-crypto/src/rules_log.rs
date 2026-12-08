//! The running hash a heartbeat carries over the events its sender has sent
//! to the `rules` stream. See [`killjoy_model::RulesLog`].

use killjoy_model::{EventId, RulesLog, TimeMs};
use sha2::{Digest, Sha256};

use crate::encoding::b64;

/// The context string that starts every step of the hash.
pub const RULES_LOG_CONTEXT: &str = "killjoy/rules-log/v1\n";

/// One event as a [`RulesLog`] counts it: its id and the relay's `received`.
pub type Logged = (EventId, TimeMs);

/// The [`RulesLog`] of `events`, given in the order of their `seq`. The
/// `received` stamps are part of the hash, so a relay can't hand another
/// device a backdated copy of an event it held back.
pub fn rules_log<'a>(events: impl IntoIterator<Item = &'a Logged>) -> RulesLog {
    let mut hash = [0u8; 32];
    let mut count = 0;
    for (id, received) in events {
        let mut step = Sha256::new();
        step.update(RULES_LOG_CONTEXT.as_bytes());
        step.update(hash);
        step.update(id.as_str().as_bytes());
        step.update(b"\n");
        step.update(received.0.to_string().as_bytes());
        hash = step.finalize().into();
        count += 1;
    }
    RulesLog {
        count,
        hash: b64(&hash),
    }
}

/// Whether `held`, this device's copies of one sender's events counted by
/// a [`RulesLog`] in the order of their `seq`, include everything `log`
/// counts: at least as many, and the first `log.count` of them hash the same.
pub fn holds_rules_log(held: &[Logged], log: &RulesLog) -> bool {
    usize::try_from(log.count)
        .ok()
        .and_then(|count| held.get(..count))
        .is_some_and(|first| rules_log(first).hash == log.hash)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: u32) -> Logged {
        (
            EventId::new_unchecked(format!("01J{n:023}")),
            TimeMs(i64::from(n) * 1000),
        )
    }

    #[test]
    fn the_empty_log_is_the_hash_of_nothing() {
        let empty = rules_log([]);
        assert_eq!(empty.count, 0);
        assert_eq!(empty.hash, b64(&[0u8; 32]));
        assert!(holds_rules_log(&[], &empty));
    }

    #[test]
    fn a_device_holds_a_log_only_with_the_same_events_in_the_same_order() {
        let sent = [id(1), id(2), id(3)];
        let log = rules_log(&sent);
        assert_eq!(log.count, 3);
        assert!(holds_rules_log(&sent, &log));
        // Holding more, sent since, is fine.
        assert!(holds_rules_log(&[id(1), id(2), id(3), id(4)], &log));
        // Missing one is not, nor holding a later one in its place.
        assert!(!holds_rules_log(&[id(1), id(3)], &log));
        assert!(!holds_rules_log(&[id(1), id(3), id(4)], &log));
        assert!(!holds_rules_log(&[id(2), id(1), id(3)], &log));
        // Nor a copy with another `received`.
        let backdated = (id(2).0, TimeMs(0));
        assert!(!holds_rules_log(&[id(1), backdated, id(3)], &log));
    }

    #[test]
    fn the_hash_is_fixed() {
        // A vector for other implementations.
        let log = rules_log(&[(
            EventId::new_unchecked("01JEF3K8Q2ZZZZZZZZZZZZZZZZ"),
            TimeMs(1_796_500_000_000),
        )]);
        assert_eq!(log.count, 1);
        assert_eq!(log.hash, RULES_LOG_VECTOR);
    }

    const RULES_LOG_VECTOR: &str = "5bIJt80yfTrjfCDXvfoZesXXLa5FSoBZMSQf9r_3Wrg";
}
