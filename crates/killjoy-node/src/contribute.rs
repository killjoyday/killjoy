//! When this device sends its count toward a shared limit.
//!
//! A device's `core/contribution` for a shared aggregate tells the subject's
//! other devices how much it has counted, and they add it to their own count.
//! Sending one each time the count grows would cost an event a tick; sending
//! once a minute let a limit shared by two devices be passed by a minute on
//! each. [`plan`] sends when it matters: when the count crosses the limit,
//! when this device's unsent part is large next to what is left of the limit,
//! when counting stops, and otherwise at most once a minute. The bound this
//! gives is worked out in `docs/node.md`, "Shared limits".

use killjoy_model::{Cmp, TimeMs};

/// The longest a changed count waits to be sent.
pub(crate) const MAX_WAIT_MS: i64 = 60_000;
/// The smallest unsent part that goes out on its own account: seconds for a
/// seconds aggregate. It is also the shortest time between two sends while
/// counting, since a device counts at most a second a second.
pub(crate) const MIN_STEP_SECONDS: f64 = 5.0;
/// The same for opens and items.
pub(crate) const MIN_STEP_COUNT: f64 = 1.0;
/// After counting stops, the count goes out this long after the previous send
/// at the soonest.
pub(crate) const STOPPED_WAIT_MS: i64 = 5_000;

/// What was last sent for one aggregate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Sent {
    pub window_start: TimeMs,
    pub value: f64,
    pub at: TimeMs,
}

/// What this device knows of one shared aggregate now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Reading {
    pub now: TimeMs,
    pub window_start: TimeMs,
    /// This device's own count.
    pub value: f64,
    /// The sum of the other devices' latest contributions for this window.
    pub others: f64,
    pub limit: f64,
    pub cmp: Cmp,
    /// How many of the subject's devices may be counting, this one included.
    pub devices: usize,
    /// Whether the count is in seconds, which grow at most a second a second
    /// on one device. Opens and items come in steps nobody can foresee.
    pub seconds: bool,
    /// For a count still growing, the time `value` was measured at (the end
    /// of the interval the tracker is still growing). `None` when nothing is
    /// being counted on this device now.
    pub growing: Option<TimeMs>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Plan {
    /// Send the contribution now.
    pub send: bool,
    /// Otherwise, when to look again: when it may have to go out, or when
    /// this device's own count would reach the limit.
    pub wake: Option<TimeMs>,
}

impl Plan {
    const SEND: Plan = Plan {
        send: true,
        wake: None,
    };
}

fn holds(cmp: Cmp, value: f64, threshold: f64) -> bool {
    match cmp {
        Cmp::Over => value > threshold,
        Cmp::AtLeast => value >= threshold,
        Cmp::Under => value < threshold,
    }
}

fn after(at: TimeMs, seconds: f64) -> TimeMs {
    // Rounded up, so the count has reached the mark when the device wakes.
    let ms = (seconds * 1000.0).ceil();
    at.plus(if ms.is_finite() {
        ms.clamp(0.0, 1e15) as i64
    } else {
        i64::MAX / 4
    })
}

/// When a growing seconds count reaches the comparison boundary. A strict
/// "over" needs one more millisecond than "at least" or "under".
pub(crate) fn crossing(at: TimeMs, remaining: f64, cmp: Cmp) -> TimeMs {
    let boundary = after(at, remaining);
    if cmp == Cmp::Over {
        boundary.plus(1)
    } else {
        boundary
    }
}

/// Whether to send a contribution now, and if not, when to look again.
///
/// With `u` the unsent part (`value` minus what was last sent), `H` the
/// headroom this device sees (the limit less its own count and the others'),
/// and `n` the devices that may be counting, a changed count is sent when:
///
/// - its window is new, or nothing has been sent;
/// - the aggregate's comparison comes out differently with the unsent part
///   than without it: this device's count took the total across the limit,
///   so the others are over too;
/// - `u >= max(MIN_STEP, H / n)`: the unsent part is large next to what is
///   left of the limit. If every device keeps its unsent part under `H / n`
///   of its own view, no device can be more than one step behind the others
///   when the total reaches the limit (`docs/node.md`, "Shared limits");
/// - counting stopped on this device (the interval that counted ended, the
///   person went idle or locked) and `STOPPED_WAIT_MS` has passed since the
///   last send;
/// - `MAX_WAIT_MS` has passed since the last send.
pub(crate) fn plan(sent: Option<&Sent>, r: &Reading) -> Plan {
    let Some(sent) = sent.filter(|s| s.window_start == r.window_start) else {
        return Plan::SEND;
    };
    let unsent = r.value - sent.value;
    let changed = unsent != 0.0;
    if changed
        && holds(r.cmp, sent.value + r.others, r.limit) != holds(r.cmp, r.value + r.others, r.limit)
    {
        return Plan::SEND;
    }
    let n = r.devices.max(1) as f64;
    let min_step = if r.seconds {
        MIN_STEP_SECONDS
    } else {
        MIN_STEP_COUNT
    };
    let headroom = r.limit - (r.value + r.others);
    // Alone, nobody needs the count before it crosses.
    let shared = r.devices > 1;
    let step = if shared && headroom >= 0.0 {
        Some(min_step.max(headroom / n))
    } else {
        None
    };
    let stopped = r.growing.is_none();
    let since = r.now.since(sent.at);
    if changed
        && (step.is_some_and(|step| unsent.abs() >= step)
            || since >= MAX_WAIT_MS
            || (r.seconds && stopped && since >= STOPPED_WAIT_MS))
    {
        return Plan::SEND;
    }

    let mut wakes = Vec::new();
    if changed || !stopped {
        wakes.push(sent.at.plus(MAX_WAIT_MS));
    }
    if changed && r.seconds && stopped {
        wakes.push(sent.at.plus(STOPPED_WAIT_MS));
    }
    if let (true, Some(at), true) = (r.seconds, r.growing, headroom >= 0.0) {
        if shared {
            // Growing a second a second from `at`: after `x` seconds the
            // unsent part is `u + x` and the headroom `H - x`. It must go
            // out once `u + x >= max(MIN_STEP, (H - x) / n)`.
            let x = (min_step - unsent).max((headroom - n * unsent) / (n + 1.0));
            wakes.push(after(at, x));
        }
        // And this device reaches the limit on its own after `H`: wake then
        // so it blocks on time and the crossing goes out.
        wakes.push(crossing(at, headroom, r.cmp));
    }
    Plan {
        send: false,
        // A mark already passed is looked at again shortly, never in a loop.
        wake: wakes.into_iter().min().map(|w| w.max(r.now.plus(1))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: TimeMs = TimeMs(1_000_000);

    fn sent(value: f64, at: TimeMs) -> Sent {
        Sent {
            window_start: TimeMs(0),
            value,
            at,
        }
    }

    fn reading(now: TimeMs, value: f64, others: f64, limit: f64) -> Reading {
        Reading {
            now,
            window_start: TimeMs(0),
            value,
            others,
            limit,
            cmp: Cmp::Over,
            devices: 2,
            seconds: true,
            growing: Some(now),
        }
    }

    #[test]
    fn a_new_window_or_a_first_count_goes_out_at_once() {
        let r = reading(T0, 1.0, 0.0, 3600.0);
        assert!(plan(None, &r).send);
        let old = Sent {
            window_start: TimeMs(-1),
            ..sent(1.0, T0)
        };
        assert!(plan(Some(&old), &r).send);
    }

    #[test]
    fn far_from_the_limit_a_growing_count_goes_out_once_a_minute() {
        let s = sent(0.0, T0);
        let r = reading(T0.plus(30_000), 30.0, 0.0, 3600.0);
        let p = plan(Some(&s), &r);
        assert!(!p.send);
        assert_eq!(p.wake, Some(T0.plus(MAX_WAIT_MS)));
        assert!(plan(Some(&s), &reading(T0.plus(60_000), 60.0, 0.0, 3600.0)).send);
    }

    #[test]
    fn near_the_limit_a_growing_count_goes_out_when_its_unsent_part_reaches_its_share() {
        // 100 s left of the limit between two devices: send after half of
        // what is left, here when u + x = (100 - x) / 2, at x = 33.3 s.
        let s = sent(500.0, T0);
        let r = reading(T0, 500.0, 0.0, 600.0);
        let p = plan(Some(&s), &r);
        assert!(!p.send);
        assert_eq!(p.wake, Some(T0.plus(33_334)));
        let later = reading(T0.plus(33_334), 533.334, 0.0, 600.0);
        assert!(plan(Some(&s), &later).send);
        // Close to the limit the step floors at five seconds.
        let s = sent(595.0, T0);
        let p = plan(Some(&s), &reading(T0.plus(4_000), 597.0, 0.0, 600.0));
        assert!(!p.send);
        // Wake when the unsent part reaches five seconds, 3 s on, just
        // before this device alone would take the total over (3 s and a ms).
        assert_eq!(p.wake, Some(T0.plus(7_000)));
        let s = sent(597.0, T0);
        let p = plan(Some(&s), &reading(T0, 597.0, 0.0, 600.0));
        assert_eq!(p.wake, Some(T0.plus(3_001)));
    }

    #[test]
    fn crossing_the_limit_goes_out_at_once() {
        let s = sent(5.0, T0);
        assert!(plan(Some(&s), &reading(T0.plus(1_000), 6.0, 2.5, 8.0)).send);
        // Not crossing yet: wait.
        assert!(!plan(Some(&s), &reading(T0.plus(1_000), 5.4, 2.5, 8.0)).send);
        // Already over before: nothing to tell beyond the minute.
        let s = sent(9.0, T0);
        assert!(!plan(Some(&s), &reading(T0.plus(1_000), 10.0, 0.0, 8.0)).send);
    }

    #[test]
    fn another_device_coming_close_brings_the_send_forward() {
        let s = sent(100.0, T0);
        // 20 s unsent; alone, far from the limit of 1000.
        let r = reading(T0.plus(20_000), 120.0, 0.0, 1000.0);
        assert!(!plan(Some(&s), &r).send);
        // Another device says it has counted 850: 30 s left, a share of 15.
        let r = reading(T0.plus(20_000), 120.0, 850.0, 1000.0);
        assert!(plan(Some(&s), &r).send);
    }

    #[test]
    fn when_counting_stops_the_count_goes_out_promptly() {
        let s = sent(0.0, T0);
        let stopped = Reading {
            growing: None,
            ..reading(T0.plus(3_000), 3.0, 0.0, 3600.0)
        };
        let p = plan(Some(&s), &stopped);
        assert!(!p.send);
        assert_eq!(p.wake, Some(T0.plus(STOPPED_WAIT_MS)));
        let stopped = Reading {
            now: T0.plus(STOPPED_WAIT_MS),
            ..stopped
        };
        assert!(plan(Some(&s), &stopped).send);
        // Nothing changed and nothing counting: nothing to do.
        let idle = Reading {
            growing: None,
            ..reading(T0.plus(3_000), 0.0, 0.0, 3600.0)
        };
        assert_eq!(
            plan(Some(&s), &idle),
            Plan {
                send: false,
                wake: None
            }
        );
    }

    #[test]
    fn a_device_alone_sends_only_on_crossing_stopping_and_the_minute() {
        let alone = |now, value| Reading {
            devices: 1,
            ..reading(now, value, 0.0, 100.0)
        };
        let s = sent(60.0, T0);
        // 30 s from the limit with 20 s unsent: no share to keep.
        let p = plan(Some(&s), &alone(T0.plus(10_000), 70.0));
        assert!(!p.send);
        // It wakes when it would cross, 30 s on (and a ms, for `over`).
        assert_eq!(p.wake, Some(T0.plus(40_001)));
        assert!(plan(Some(&s), &alone(T0.plus(40_001), 100.001)).send);
    }

    #[test]
    fn opens_go_out_on_reaching_their_share() {
        let opens = |now, value, others| Reading {
            seconds: false,
            growing: None,
            ..reading(now, value, others, 10.0)
        };
        let s = sent(2.0, T0);
        // 3 of 10 with nothing from the other device: a share is 3.5.
        assert!(!plan(Some(&s), &opens(T0.plus(1), 3.0, 0.0)).send);
        // With the other at 5, 2 are left and each open goes out.
        assert!(plan(Some(&s), &opens(T0.plus(1), 3.0, 5.0)).send);
    }
}
