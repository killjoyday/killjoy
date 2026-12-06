//! The observation model: what a device saw, as intervals built from
//! heartbeats, and the rule for turning those intervals into usage.
//!
//! An observer says "this is the state now", again and again. Reports with
//! the same data that keep arriving within a merge window (the "pulse") of
//! each other become one interval; anything else starts a new one. This is
//! ActivityWatch's heartbeat rule, adopted unchanged. See `docs/node.md`,
//! "Observation".
//!
//! Everything here is pure: no clock, no I/O, so every device, the engine and
//! the summaries reach the same answer from the same intervals.

use crate::TimeMs;

/// A stretch of time `[start, end)` with the data observed throughout it.
/// `end == start` is a zero-length interval: one report that nothing has
/// extended yet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Interval<T> {
    pub start: TimeMs,
    pub end: TimeMs,
    pub data: T,
}

impl<T> Interval<T> {
    /// A single report at `at`, of no length.
    pub fn at(at: TimeMs, data: T) -> Self {
        Self {
            start: at,
            end: at,
            data,
        }
    }

    pub fn len_ms(&self) -> i64 {
        self.end.since(self.start).max(0)
    }
}

/// ActivityWatch's heartbeat merge, exactly.
///
/// `beat` merges into `last` when their data are equal and `beat` starts
/// within `last`, or no more than `pulse_ms` after `last` ends:
/// `last.start <= beat.start <= last.end + pulse_ms`, both ends inclusive.
/// The merged interval keeps `last`'s start and ends at the later of the two
/// ends, so a report inside an interval changes nothing. Returns `None` when
/// they don't merge, in which case `beat` starts a new interval. A `beat`
/// that starts before `last` never merges.
pub fn merge_heartbeat<T: PartialEq + Clone>(
    last: &Interval<T>,
    beat: &Interval<T>,
    pulse_ms: i64,
) -> Option<Interval<T>> {
    if last.data != beat.data {
        return None;
    }
    let window_end = last.end.plus(pulse_ms.max(0));
    if beat.start < last.start || beat.start > window_end {
        return None;
    }
    Some(Interval {
        start: last.start,
        end: last.end.max(beat.end),
        data: last.data.clone(),
    })
}

/// One stream of heartbeats, holding only its newest interval: everything
/// older is finished and has been handed back to the caller to record.
///
/// Reports are expected in time order. One that is earlier than the end of
/// the newest interval (the clock stepped back) is treated as arriving at
/// that end, so recorded intervals never overlap and time never runs
/// backwards in the record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Beats<T> {
    pulse_ms: i64,
    newest: Option<Interval<T>>,
}

impl<T: PartialEq + Clone> Beats<T> {
    pub fn new(pulse_ms: i64) -> Self {
        Self {
            pulse_ms,
            newest: None,
        }
    }

    /// Continues from an interval recorded earlier, such as the open one a
    /// restarted service saved.
    pub fn resume(pulse_ms: i64, newest: Interval<T>) -> Self {
        Self {
            pulse_ms,
            newest: Some(newest),
        }
    }

    pub fn pulse_ms(&self) -> i64 {
        self.pulse_ms
    }

    /// The interval still growing, if any.
    pub fn newest(&self) -> Option<&Interval<T>> {
        self.newest.as_ref()
    }

    /// Reports that `data` is the state at `at`. Returns the interval this
    /// report finished, if it started a new one.
    pub fn beat(&mut self, at: TimeMs, data: T) -> Option<Interval<T>> {
        let at = match &self.newest {
            Some(newest) => at.max(newest.end),
            None => at,
        };
        let beat = Interval::at(at, data);
        match &self.newest {
            Some(newest) => match merge_heartbeat(newest, &beat, self.pulse_ms) {
                Some(merged) => {
                    self.newest = Some(merged);
                    None
                }
                None => self.newest.replace(beat),
            },
            None => {
                self.newest = Some(beat);
                None
            }
        }
    }

    /// Ends the stream: returns the newest interval, now finished.
    pub fn finish(&mut self) -> Option<Interval<T>> {
        self.newest.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iv(start: i64, end: i64, data: &'static str) -> Interval<&'static str> {
        Interval {
            start: TimeMs(start),
            end: TimeMs(end),
            data,
        }
    }

    const PULSE: i64 = 60_000;

    #[test]
    fn a_report_exactly_at_the_edge_of_the_window_merges() {
        let last = iv(0, 10_000, "a");
        let edge = iv(70_000, 70_000, "a");
        assert_eq!(
            merge_heartbeat(&last, &edge, PULSE),
            Some(iv(0, 70_000, "a"))
        );
    }

    #[test]
    fn a_report_a_millisecond_past_the_window_does_not() {
        let last = iv(0, 10_000, "a");
        let past = iv(70_001, 70_001, "a");
        assert_eq!(merge_heartbeat(&last, &past, PULSE), None);
    }

    #[test]
    fn different_data_never_merges() {
        assert_eq!(
            merge_heartbeat(&iv(0, 10_000, "a"), &iv(5_000, 5_000, "b"), PULSE),
            None
        );
    }

    #[test]
    fn a_report_inside_an_interval_changes_nothing() {
        let last = iv(0, 10_000, "a");
        assert_eq!(
            merge_heartbeat(&last, &iv(4_000, 4_000, "a"), PULSE),
            Some(last.clone())
        );
        // A report with a length that ends inside also changes nothing, and
        // one at the very start is still inside.
        assert_eq!(
            merge_heartbeat(&last, &iv(0, 3_000, "a"), PULSE),
            Some(last.clone())
        );
    }

    #[test]
    fn a_report_with_a_length_extends_to_its_own_end() {
        let last = iv(0, 10_000, "a");
        assert_eq!(
            merge_heartbeat(&last, &iv(9_000, 25_000, "a"), PULSE),
            Some(iv(0, 25_000, "a"))
        );
    }

    #[test]
    fn a_report_before_the_interval_starts_is_out_of_order_and_does_not_merge() {
        assert_eq!(
            merge_heartbeat(&iv(10_000, 20_000, "a"), &iv(9_999, 9_999, "a"), PULSE),
            None
        );
    }

    #[test]
    fn zero_length_intervals_merge_like_any_other() {
        // Two reports of the same thing, the second exactly a pulse later.
        let first = iv(5_000, 5_000, "a");
        assert_eq!(
            merge_heartbeat(&first, &iv(65_000, 65_000, "a"), PULSE),
            Some(iv(5_000, 65_000, "a"))
        );
        // The same instant twice is one zero-length interval.
        assert_eq!(merge_heartbeat(&first, &first, PULSE), Some(first.clone()));
        // A zero-length window merges only at the same instant.
        assert_eq!(
            merge_heartbeat(&first, &iv(5_000, 5_000, "a"), 0),
            Some(first.clone())
        );
        assert_eq!(merge_heartbeat(&first, &iv(5_001, 5_001, "a"), 0), None);
    }

    #[test]
    fn beats_extend_while_reports_keep_coming() {
        let mut beats = Beats::new(PULSE);
        assert_eq!(beats.beat(TimeMs(0), "a"), None);
        assert_eq!(beats.beat(TimeMs(15_000), "a"), None);
        assert_eq!(beats.beat(TimeMs(75_000), "a"), None);
        assert_eq!(beats.newest(), Some(&iv(0, 75_000, "a")));
        // One millisecond past the window: the old interval is finished
        // where the last report left it, and the gap isn't counted.
        assert_eq!(beats.beat(TimeMs(135_001), "a"), Some(iv(0, 75_000, "a")));
        assert_eq!(beats.newest(), Some(&iv(135_001, 135_001, "a")));
        assert_eq!(beats.finish(), Some(iv(135_001, 135_001, "a")));
        assert_eq!(beats.newest(), None);
    }

    #[test]
    fn a_change_of_data_finishes_the_interval() {
        let mut beats = Beats::new(PULSE);
        beats.beat(TimeMs(0), "a");
        beats.beat(TimeMs(10_000), "a");
        assert_eq!(beats.beat(TimeMs(10_000), "b"), Some(iv(0, 10_000, "a")));
        assert_eq!(beats.newest(), Some(&iv(10_000, 10_000, "b")));
    }

    #[test]
    fn a_clock_that_steps_back_cannot_make_intervals_overlap() {
        let mut beats = Beats::new(PULSE);
        beats.beat(TimeMs(100_000), "a");
        beats.beat(TimeMs(130_000), "a");
        // The clock went back 50 s. The same data: nothing changes.
        assert_eq!(beats.beat(TimeMs(80_000), "a"), None);
        assert_eq!(beats.newest(), Some(&iv(100_000, 130_000, "a")));
        // Different data reported "in the past" starts where the record ends.
        assert_eq!(
            beats.beat(TimeMs(90_000), "b"),
            Some(iv(100_000, 130_000, "a"))
        );
        assert_eq!(beats.newest(), Some(&iv(130_000, 130_000, "b")));
        // Time catching up extends it as usual.
        beats.beat(TimeMs(140_000), "b");
        assert_eq!(beats.newest(), Some(&iv(130_000, 140_000, "b")));
    }

    #[test]
    fn a_resumed_stream_carries_on_from_the_saved_interval() {
        let mut beats = Beats::resume(PULSE, iv(0, 30_000, "a"));
        assert_eq!(beats.beat(TimeMs(45_000), "a"), None);
        assert_eq!(beats.newest(), Some(&iv(0, 45_000, "a")));
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        /// Reports as (milliseconds since the previous one, which data).
        fn reports() -> impl Strategy<Value = Vec<(i64, u8)>> {
            proptest::collection::vec((0i64..150_000, 0u8..3), 0..40)
        }

        /// The intervals the rule should make, worked out the obvious way:
        /// a run of reports with the same data, each within the pulse of the
        /// one before, is one interval from the first report to the last.
        fn oracle(times: &[(TimeMs, u8)], pulse: i64) -> Vec<Interval<u8>> {
            let mut out: Vec<Interval<u8>> = Vec::new();
            for &(at, data) in times {
                match out.last_mut() {
                    Some(last) if last.data == data && at.since(last.end) <= pulse => {
                        last.end = at;
                    }
                    _ => out.push(Interval::at(at, data)),
                }
            }
            out
        }

        proptest! {
            #[test]
            fn in_order_reports_merge_exactly_as_the_rule_says(
                gaps in reports(),
                pulse in prop_oneof![Just(0i64), Just(1), Just(60_000), 0i64..120_000],
            ) {
                let mut at = TimeMs(1_000_000);
                let mut times = Vec::new();
                for (gap, data) in gaps {
                    at = at.plus(gap);
                    times.push((at, data));
                }
                let mut beats = Beats::new(pulse);
                let mut made = Vec::new();
                for &(at, data) in &times {
                    made.extend(beats.beat(at, data));
                }
                made.extend(beats.finish());
                prop_assert_eq!(made, oracle(&times, pulse));
            }

            #[test]
            fn reports_in_any_order_never_overlap_or_run_backwards(
                times in proptest::collection::vec((0i64..400_000, 0u8..3), 0..40),
                pulse in 0i64..120_000,
            ) {
                let mut beats = Beats::new(pulse);
                let mut made = Vec::new();
                for &(at, data) in &times {
                    made.extend(beats.beat(TimeMs(at), data));
                }
                made.extend(beats.finish());
                for interval in &made {
                    prop_assert!(interval.start <= interval.end);
                }
                for pair in made.windows(2) {
                    prop_assert!(pair[0].end <= pair[1].start);
                }
                // Every report is inside an interval with its data, at its
                // time or, if the clock had stepped back, where the record
                // had reached.
                let mut reached = TimeMs(i64::MIN);
                for &(at, data) in &times {
                    let at = TimeMs(at).max(reached);
                    prop_assert!(made.iter().any(|i| i.data == data && i.start <= at && at <= i.end));
                    reached = at;
                }
            }

            #[test]
            fn merging_is_the_window_test_and_nothing_else(
                start in 0i64..100_000,
                len in 0i64..100_000,
                offset in -10_000i64..200_000,
                beat_len in 0i64..50_000,
                pulse in 0i64..100_000,
            ) {
                let last = Interval { start: TimeMs(start), end: TimeMs(start + len), data: 1u8 };
                let beat = Interval { start: TimeMs(start + offset), end: TimeMs(start + offset + beat_len), data: 1u8 };
                let merged = merge_heartbeat(&last, &beat, pulse);
                let inside = offset >= 0 && offset <= len + pulse;
                prop_assert_eq!(merged.is_some(), inside);
                if let Some(merged) = merged {
                    prop_assert_eq!(merged.start, last.start);
                    prop_assert_eq!(merged.end, last.end.max(beat.end));
                }
            }
        }
    }
}
