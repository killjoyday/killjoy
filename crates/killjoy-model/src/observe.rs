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

use crate::{PresenceState, TimeMs};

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

/// The merge window for foreground and presence heartbeats. A node reports
/// the state at least every 15 seconds while it runs, so a gap longer than
/// this means it wasn't running or the device slept, and isn't counted.
pub const PULSE_MS: i64 = 60_000;

/// No recorded interval is longer than this (`docs/protocol.md`,
/// "Observation intervals"): a device finishes one and begins the next once
/// it is this long. It bounds how far back a reader must look for an
/// interval reaching into a window, how much an unclean stop can lose, and
/// how long time can go unrecorded on the relay.
pub const LONGEST_INTERVAL_MS: i64 = TimeMs::HOUR;

// ---- usage, derived ----

/// Why a stretch of a foreground interval counted as use.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// The person was active.
    Active,
    /// The person was idle, but it was playing sound: passive watching or
    /// listening is still use.
    Audible,
    /// The person was idle, but a video they could plainly see was playing
    /// in it without sound: watching muted, with captions, is still use.
    Video,
    /// Nothing says whether the person was there, so it counts.
    Unobserved,
}

impl Basis {
    pub fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Audible => "audible",
            Self::Video => "video",
            Self::Unobserved => "unobserved",
        }
    }
}

/// What one stretch of a foreground interval was.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Status {
    Counted(Basis),
    /// Idle and silent: not use.
    Idle,
    /// Locked: not use, whatever was playing.
    Locked,
}

/// What was playing in what was in front, which decides whether idle time
/// in front of it counts. Sound wins over a silent video: a stretch that had
/// both counts as `audible`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Playing {
    #[default]
    Nothing,
    /// A video the person could see, without sound (`docs/browser.md`,
    /// "Muted video").
    Video,
    Sound,
}

impl Playing {
    /// From a foreground interval's two flags.
    pub fn of(audible: bool, video: bool) -> Self {
        if audible {
            Self::Sound
        } else if video {
            Self::Video
        } else {
            Self::Nothing
        }
    }

    /// Why idle time counted while this was playing, if it did.
    fn idle_basis(self) -> Option<Basis> {
        match self {
            Self::Nothing => None,
            Self::Video => Some(Basis::Video),
            Self::Sound => Some(Basis::Audible),
        }
    }
}

/// One stretch `[start, end)` of a foreground interval and what it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub start: TimeMs,
    pub end: TimeMs,
    pub status: Status,
}

/// Splits the foreground interval `[start, end)` by the presence intervals
/// that overlap it and says what each stretch was. This is the one rule for
/// what counts as use, shared by the engine, the node and the summaries:
///
/// - time an `active` presence covers counts, whatever else covers it;
/// - otherwise time a `locked` presence covers doesn't count;
/// - otherwise time an `idle` presence covers counts only if something was
///   playing in the foreground: sound, or a video the person could see;
/// - time no presence covers counts.
///
/// So missing or contradictory presence data never removes time: when in
/// doubt the time counts. Adjacent stretches with the same status are joined;
/// zero-length intervals have none. The order of `presence` doesn't matter.
pub fn segments(
    start: TimeMs,
    end: TimeMs,
    playing: Playing,
    presence: &[Interval<PresenceState>],
) -> Vec<Segment> {
    if end <= start {
        return Vec::new();
    }
    let covering: Vec<&Interval<PresenceState>> = presence
        .iter()
        .filter(|p| p.start < p.end && p.start < end && p.end > start)
        .collect();
    let mut edges: Vec<TimeMs> = vec![start, end];
    for p in &covering {
        edges.push(p.start.max(start));
        edges.push(p.end.min(end));
    }
    edges.sort_unstable();
    edges.dedup();
    let mut out: Vec<Segment> = Vec::new();
    for pair in edges.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        // Every presence edge is an edge here, so each presence covers a
        // stretch completely or not at all.
        let covers = |state: PresenceState| {
            covering
                .iter()
                .any(|p| p.data == state && p.start <= a && b <= p.end)
        };
        let status = if covers(PresenceState::Active) {
            Status::Counted(Basis::Active)
        } else if covers(PresenceState::Locked) {
            Status::Locked
        } else if covers(PresenceState::Idle) {
            playing.idle_basis().map_or(Status::Idle, Status::Counted)
        } else {
            Status::Counted(Basis::Unobserved)
        };
        match out.last_mut() {
            Some(last) if last.status == status && last.end == a => last.end = b,
            _ => out.push(Segment {
                start: a,
                end: b,
                status,
            }),
        }
    }
    out
}

/// The stretches of `[start, end)` that count as use, joined where they
/// touch.
pub fn counted(
    start: TimeMs,
    end: TimeMs,
    playing: Playing,
    presence: &[Interval<PresenceState>],
) -> Vec<(TimeMs, TimeMs)> {
    let mut out: Vec<(TimeMs, TimeMs)> = Vec::new();
    for s in segments(start, end, playing, presence) {
        if !matches!(s.status, Status::Counted(_)) {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.1 == s.start => last.1 = s.end,
            _ => out.push((s.start, s.end)),
        }
    }
    out
}

/// One piece of usage derived from a foreground interval.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Piece {
    pub start: TimeMs,
    pub end: TimeMs,
    /// Why it counted.
    pub basis: Basis,
    /// Items scrolled past. A foreground interval's items all go on a piece
    /// that starts where it starts: scrolling is itself evidence of use, so
    /// they count even if presence says idle. If no counted stretch starts
    /// there, they go on a zero-length piece at the start, with basis
    /// `Active`.
    pub items: u32,
}

/// The usage a foreground interval stands for: the stretches [`segments`]
/// counts, one piece per stretch, carrying its items as [`Piece::items`]
/// describes. What the engine counts and what the summaries show.
pub fn usage_pieces(
    start: TimeMs,
    end: TimeMs,
    playing: Playing,
    items: u32,
    presence: &[Interval<PresenceState>],
) -> Vec<Piece> {
    let mut pieces: Vec<Piece> = segments(start, end, playing, presence)
        .into_iter()
        .filter_map(|s| match s.status {
            Status::Counted(basis) => Some(Piece {
                start: s.start,
                end: s.end,
                basis,
                items: 0,
            }),
            Status::Idle | Status::Locked => None,
        })
        .collect();
    if items > 0 {
        match pieces.first_mut() {
            Some(first) if first.start == start => first.items = items,
            _ => pieces.insert(
                0,
                Piece {
                    start,
                    end: start,
                    basis: Basis::Active,
                    items,
                },
            ),
        }
    }
    pieces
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

    // ---- derivation ----

    fn p(start: i64, end: i64, state: PresenceState) -> Interval<PresenceState> {
        Interval {
            start: TimeMs(start),
            end: TimeMs(end),
            data: state,
        }
    }

    use PresenceState::{Active, Idle, Locked};

    fn spans(v: Vec<(TimeMs, TimeMs)>) -> Vec<(i64, i64)> {
        v.into_iter().map(|(a, b)| (a.0, b.0)).collect()
    }

    #[test]
    fn idle_time_is_taken_out_and_active_time_stays() {
        let presence = [p(0, 30, Active), p(30, 60, Idle), p(60, 100, Active)];
        assert_eq!(
            spans(counted(TimeMs(10), TimeMs(90), Playing::Nothing, &presence)),
            vec![(10, 30), (60, 90)]
        );
        let segs = segments(TimeMs(10), TimeMs(90), Playing::Nothing, &presence);
        assert_eq!(
            segs.iter().map(|s| s.status).collect::<Vec<_>>(),
            vec![
                Status::Counted(Basis::Active),
                Status::Idle,
                Status::Counted(Basis::Active)
            ]
        );
    }

    #[test]
    fn audible_idle_time_counts_but_locked_never_does() {
        let presence = [p(0, 50, Idle), p(50, 100, Locked)];
        assert_eq!(
            spans(counted(TimeMs(0), TimeMs(100), Playing::Sound, &presence)),
            vec![(0, 50)]
        );
        assert_eq!(
            segments(TimeMs(0), TimeMs(100), Playing::Sound, &presence)[0].status,
            Status::Counted(Basis::Audible)
        );
        assert!(counted(TimeMs(0), TimeMs(100), Playing::Nothing, &presence).is_empty());
    }

    #[test]
    fn a_visible_video_counts_idle_time_like_sound_with_its_own_basis() {
        let presence = [p(0, 50, Idle), p(50, 100, Locked)];
        assert_eq!(
            spans(counted(TimeMs(0), TimeMs(100), Playing::Video, &presence)),
            vec![(0, 50)]
        );
        assert_eq!(
            segments(TimeMs(0), TimeMs(100), Playing::Video, &presence)[0].status,
            Status::Counted(Basis::Video)
        );
        // Sound and a video at once is `audible`.
        assert_eq!(Playing::of(true, true), Playing::Sound);
        assert_eq!(Playing::of(false, true), Playing::Video);
        assert_eq!(Playing::of(false, false), Playing::Nothing);
    }

    #[test]
    fn no_presence_or_contradictory_presence_counts() {
        assert_eq!(
            spans(counted(TimeMs(0), TimeMs(100), Playing::Nothing, &[])),
            vec![(0, 100)]
        );
        // A gap in presence counts.
        assert_eq!(
            spans(counted(
                TimeMs(0),
                TimeMs(100),
                Playing::Nothing,
                &[p(20, 40, Idle)]
            )),
            vec![(0, 20), (40, 100)]
        );
        // Active and idle at once: active wins. Active and locked: active wins.
        assert_eq!(
            spans(counted(
                TimeMs(0),
                TimeMs(100),
                Playing::Nothing,
                &[p(0, 100, Idle), p(0, 100, Locked), p(10, 20, Active)]
            )),
            vec![(10, 20)]
        );
    }

    #[test]
    fn edges_are_exact_to_the_millisecond() {
        // An idle interval ending exactly where the foreground starts takes
        // nothing; one ending a millisecond in takes one millisecond.
        assert_eq!(
            spans(counted(
                TimeMs(100),
                TimeMs(200),
                Playing::Nothing,
                &[p(0, 100, Idle)]
            )),
            vec![(100, 200)]
        );
        assert_eq!(
            spans(counted(
                TimeMs(100),
                TimeMs(200),
                Playing::Nothing,
                &[p(0, 101, Idle)]
            )),
            vec![(101, 200)]
        );
        assert_eq!(
            spans(counted(
                TimeMs(100),
                TimeMs(200),
                Playing::Nothing,
                &[p(199, 300, Idle)]
            )),
            vec![(100, 199)]
        );
        assert_eq!(
            spans(counted(
                TimeMs(100),
                TimeMs(200),
                Playing::Nothing,
                &[p(200, 300, Idle)]
            )),
            vec![(100, 200)]
        );
        // Zero-length presence covers nothing; a zero-length foreground has
        // nothing to count.
        assert_eq!(
            spans(counted(
                TimeMs(100),
                TimeMs(200),
                Playing::Nothing,
                &[p(150, 150, Idle)]
            )),
            vec![(100, 200)]
        );
        assert!(segments(TimeMs(100), TimeMs(100), Playing::Nothing, &[]).is_empty());
    }

    #[test]
    fn items_go_at_the_start_even_when_idle() {
        let pieces = usage_pieces(
            TimeMs(0),
            TimeMs(100),
            Playing::Nothing,
            7,
            &[p(0, 50, Idle)],
        );
        assert_eq!(
            pieces,
            vec![
                Piece {
                    start: TimeMs(0),
                    end: TimeMs(0),
                    basis: Basis::Active,
                    items: 7
                },
                Piece {
                    start: TimeMs(50),
                    end: TimeMs(100),
                    basis: Basis::Unobserved,
                    items: 0
                },
            ]
        );
        let pieces = usage_pieces(TimeMs(0), TimeMs(100), Playing::Nothing, 7, &[]);
        assert_eq!(
            pieces,
            vec![Piece {
                start: TimeMs(0),
                end: TimeMs(100),
                basis: Basis::Unobserved,
                items: 7
            }]
        );
        // Pieces split where the reason changes.
        let pieces = usage_pieces(
            TimeMs(0),
            TimeMs(100),
            Playing::Sound,
            0,
            &[p(0, 50, Active), p(50, 100, Idle)],
        );
        let bases: Vec<Basis> = pieces.iter().map(|p| p.basis).collect();
        assert_eq!(bases, vec![Basis::Active, Basis::Audible]);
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
            fn derivation_agrees_with_a_millisecond_by_millisecond_reading(
                start in 0i64..60,
                len in 0i64..60,
                playing in prop_oneof![Just(Playing::Nothing), Just(Playing::Video), Just(Playing::Sound)],
                presence in proptest::collection::vec((0i64..130, 0i64..40, 0u8..3), 0..6),
            ) {
                let presence: Vec<_> = presence
                    .into_iter()
                    .map(|(s, l, k)| p(s, s + l, [Active, Idle, Locked][k as usize]))
                    .collect();
                let end = start + len;
                let made = segments(TimeMs(start), TimeMs(end), playing, &presence);
                // Each millisecond, read on its own.
                let mut expected: Vec<Status> = Vec::new();
                for ms in start..end {
                    let covers = |state| presence.iter().any(|q| q.data == state && q.start.0 <= ms && ms < q.end.0);
                    expected.push(if covers(Active) {
                        Status::Counted(Basis::Active)
                    } else if covers(Locked) {
                        Status::Locked
                    } else if covers(Idle) {
                        match playing {
                            Playing::Sound => Status::Counted(Basis::Audible),
                            Playing::Video => Status::Counted(Basis::Video),
                            Playing::Nothing => Status::Idle,
                        }
                    } else {
                        Status::Counted(Basis::Unobserved)
                    });
                }
                let mut got: Vec<Status> = Vec::new();
                for seg in &made {
                    prop_assert!(seg.start < seg.end);
                    for _ in seg.start.0..seg.end.0 {
                        got.push(seg.status);
                    }
                }
                prop_assert_eq!(&got, &expected);
                for pair in made.windows(2) {
                    prop_assert_eq!(pair[0].end, pair[1].start);
                    prop_assert!(pair[0].status != pair[1].status);
                }
                // Order of presence doesn't matter.
                let mut reversed = presence.clone();
                reversed.reverse();
                prop_assert_eq!(segments(TimeMs(start), TimeMs(end), playing, &reversed), made);
            }

            #[test]
            fn more_activity_never_counts_less_and_more_idleness_never_counts_more(
                start in 0i64..60,
                len in 0i64..60,
                playing in prop_oneof![Just(Playing::Nothing), Just(Playing::Video), Just(Playing::Sound)],
                presence in proptest::collection::vec((0i64..130, 0i64..40, 0u8..3), 0..6),
                extra in (0i64..130, 0i64..40, 0u8..3),
            ) {
                let make = |(s, l, k): (i64, i64, u8)| p(s, s + l, [Active, Idle, Locked][k as usize]);
                let presence: Vec<_> = presence.into_iter().map(make).collect();
                let total = |presence: &[Interval<PresenceState>]| -> i64 {
                    counted(TimeMs(start), TimeMs(start + len), playing, presence)
                        .iter()
                        .map(|(a, b)| b.since(*a))
                        .sum()
                };
                let before = total(&presence);
                prop_assert!(before <= len);
                let mut more = presence.clone();
                let extra = make(extra);
                more.push(extra.clone());
                let after = total(&more);
                match extra.data {
                    Active => prop_assert!(after >= before),
                    Idle | Locked => prop_assert!(after <= before),
                }
                // Something playing never counts less, and a video counts
                // exactly as much as sound.
                let with = |playing| counted(TimeMs(start), TimeMs(start + len), playing, &presence)
                    .iter().map(|(a, b)| b.since(*a)).sum::<i64>();
                prop_assert!(with(Playing::Sound) >= before);
                prop_assert_eq!(with(Playing::Video), with(Playing::Sound));
            }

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
