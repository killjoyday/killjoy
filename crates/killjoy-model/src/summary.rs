//! Transforms for reading usage: the ones ActivityWatch's queries use, for
//! the summaries, the interval lists and the dashboard's history.
//!
//! [`crate::observe`] turns observations into usage; this module shapes that
//! usage for people. Each transform is pure, and none adds time that wasn't
//! counted unless a caller asks it to (only [`flood`] with a gap can), so a
//! total built from these can still be explained interval by interval.
//! See `docs/engine.md`, "Summaries".

use std::collections::BTreeMap;

use crate::observe::Interval;
use crate::TimeMs;

/// ActivityWatch's flood: closes gaps of at most `gap_ms` between
/// consecutive intervals of one timeline.
///
/// `intervals` must be sorted by start and must not overlap (one device's
/// intervals). Where the gap between an interval and the next is at most
/// `gap_ms`, two intervals with equal data become one, and otherwise the
/// earlier one is extended to where the next starts. With `gap_ms == 0`
/// nothing is extended: intervals with equal data that touch are joined,
/// and the time covered stays exactly the same.
///
/// Killjoy's summaries flood with no gap. Observation already floods: the
/// heartbeat merge joins reports less than a merge window apart
/// (`observe::merge_heartbeat`), so the gaps left between derived pieces
/// are idle, locked or asleep time, and filling them would count time the
/// rules don't.
pub fn flood<K: PartialEq>(intervals: Vec<Interval<K>>, gap_ms: i64) -> Vec<Interval<K>> {
    flood_with(intervals, gap_ms, |last, next| last == next)
}

/// [`flood`], with `join` deciding whether two intervals' data are the
/// same. `join(last, next)` returns `true` to make them one interval,
/// having folded `next` into `last` (to sum counts, say), or `false` to
/// keep them apart, leaving `last` as it was.
pub fn flood_with<K>(
    intervals: Vec<Interval<K>>,
    gap_ms: i64,
    mut join: impl FnMut(&mut K, &K) -> bool,
) -> Vec<Interval<K>> {
    let mut out: Vec<Interval<K>> = Vec::with_capacity(intervals.len());
    for next in intervals {
        if let Some(last) = out.last_mut() {
            let gap = next.start.since(last.end);
            if (0..=gap_ms).contains(&gap) {
                if join(&mut last.data, &next.data) {
                    last.end = last.end.max(next.end);
                    continue;
                }
                last.end = next.start;
            }
        }
        out.push(next);
    }
    out
}

/// ActivityWatch's period intersection: the parts of `intervals` that fall
/// inside `periods`, each keeping its data.
///
/// `periods` may be in any order and may overlap; where they overlap, time
/// is still counted once. An interval that crosses the edge of a period is
/// cut at it, so one interval can give several pieces. Zero-length results
/// are dropped. The output is ordered by start, then by input order.
pub fn intersect<K: Clone>(
    intervals: &[Interval<K>],
    periods: &[(TimeMs, TimeMs)],
) -> Vec<Interval<K>> {
    let periods = union(periods);
    let mut out = Vec::new();
    for iv in intervals {
        // `periods` is sorted and disjoint: skip those ending before `iv`.
        let first = periods.partition_point(|&(_, end)| end <= iv.start);
        for &(start, end) in &periods[first..] {
            if start >= iv.end {
                break;
            }
            let (a, b) = (start.max(iv.start), end.min(iv.end));
            if a < b {
                out.push(Interval {
                    start: a,
                    end: b,
                    data: iv.data.clone(),
                });
            }
        }
    }
    out.sort_by_key(|iv| iv.start);
    out
}

/// The union of `periods`, sorted, with overlapping and touching periods
/// joined and empty ones dropped.
pub fn union(periods: &[(TimeMs, TimeMs)]) -> Vec<(TimeMs, TimeMs)> {
    let mut sorted: Vec<(TimeMs, TimeMs)> =
        periods.iter().copied().filter(|(a, b)| a < b).collect();
    sorted.sort_unstable();
    let mut out: Vec<(TimeMs, TimeMs)> = Vec::with_capacity(sorted.len());
    for (a, b) in sorted {
        match out.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

/// Time spent on one key, from [`merge_by_key`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Total<K> {
    pub key: K,
    /// The summed length of the intervals with this key, in milliseconds.
    pub ms: i64,
    /// How many intervals went into it.
    pub intervals: usize,
}

/// ActivityWatch's merge by key: one total per key, summing the lengths of
/// the intervals that have it. Ordered by key; see [`sort_by_duration`].
pub fn merge_by_key<K: Ord>(intervals: impl IntoIterator<Item = Interval<K>>) -> Vec<Total<K>> {
    let mut totals: BTreeMap<K, (i64, usize)> = BTreeMap::new();
    for iv in intervals {
        let ms = iv.len_ms();
        let entry = totals.entry(iv.data).or_default();
        entry.0 += ms;
        entry.1 += 1;
    }
    totals
        .into_iter()
        .map(|(key, (ms, intervals))| Total { key, ms, intervals })
        .collect()
}

/// ActivityWatch's sort by duration: the longest first. Equal totals keep
/// key order, so the result doesn't depend on how the input was ordered.
pub fn sort_by_duration<K: Ord>(totals: &mut [Total<K>]) {
    totals.sort_by(|a, b| b.ms.cmp(&a.ms).then_with(|| a.key.cmp(&b.key)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::observe::{usage_pieces, Basis, Playing};
    use crate::PresenceState;

    fn iv(start: i64, end: i64, data: &'static str) -> Interval<&'static str> {
        Interval {
            start: TimeMs(start),
            end: TimeMs(end),
            data,
        }
    }

    fn p(a: i64, b: i64) -> (TimeMs, TimeMs) {
        (TimeMs(a), TimeMs(b))
    }

    #[test]
    fn flood_joins_equal_neighbours_and_fills_gaps_up_to_the_limit() {
        let input = vec![
            iv(0, 10, "a"),
            iv(15, 20, "a"),
            iv(22, 30, "b"),
            iv(100, 110, "b"),
        ];
        assert_eq!(
            flood(input.clone(), 5),
            vec![iv(0, 22, "a"), iv(22, 30, "b"), iv(100, 110, "b")]
        );
        // With no gap allowed, only intervals that touch join.
        assert_eq!(
            flood(vec![iv(0, 10, "a"), iv(10, 20, "a"), iv(20, 30, "b")], 0),
            vec![iv(0, 20, "a"), iv(20, 30, "b")]
        );
        assert_eq!(flood(input.clone(), 0), input);
    }

    #[test]
    fn intersect_cuts_at_period_edges_and_counts_overlapping_periods_once() {
        let out = intersect(
            &[iv(0, 100, "a"), iv(150, 200, "b")],
            &[p(50, 80), p(70, 160), p(190, 300)],
        );
        assert_eq!(
            out,
            vec![iv(50, 100, "a"), iv(150, 160, "b"), iv(190, 200, "b")]
        );
        assert!(intersect(&[iv(0, 10, "a")], &[p(10, 20)]).is_empty());
    }

    #[test]
    fn merge_and_sort_give_the_longest_first() {
        let mut totals = merge_by_key(vec![
            iv(0, 10, "b"),
            iv(10, 15, "a"),
            iv(20, 30, "b"),
            iv(30, 50, "c"),
        ]);
        sort_by_duration(&mut totals);
        assert_eq!(
            totals,
            vec![
                Total {
                    key: "b",
                    ms: 20,
                    intervals: 2
                },
                Total {
                    key: "c",
                    ms: 20,
                    intervals: 1
                },
                Total {
                    key: "a",
                    ms: 5,
                    intervals: 1
                },
            ]
        );
    }

    mod properties {
        use super::*;
        use proptest::prelude::*;

        /// Disjoint intervals in order: (gap before, length, which data).
        fn timeline() -> impl Strategy<Value = Vec<Interval<u8>>> {
            proptest::collection::vec((0i64..20, 0i64..30, 0u8..3), 0..20).prop_map(|steps| {
                let mut at = 0;
                steps
                    .into_iter()
                    .map(|(gap, len, data)| {
                        let start = at + gap;
                        at = start + len;
                        Interval {
                            start: TimeMs(start),
                            end: TimeMs(at),
                            data,
                        }
                    })
                    .collect()
            })
        }

        fn periods() -> impl Strategy<Value = Vec<(TimeMs, TimeMs)>> {
            proptest::collection::vec((0i64..500, 0i64..80), 0..8)
                .prop_map(|ps| ps.into_iter().map(|(a, len)| p(a, a + len)).collect())
        }

        fn covered(ivs: &[Interval<u8>], t: i64) -> Option<u8> {
            ivs.iter()
                .find(|iv| iv.start.0 <= t && t < iv.end.0)
                .map(|iv| iv.data)
        }

        proptest! {
            #[test]
            fn flooding_with_no_gap_covers_the_same_time_with_the_same_data(ivs in timeline()) {
                let flooded = flood(ivs.clone(), 0);
                for t in 0..700 {
                    prop_assert_eq!(covered(&flooded, t), covered(&ivs, t));
                }
                // And nothing that could join is left apart.
                for pair in flooded.windows(2) {
                    prop_assert!(!(pair[0].end == pair[1].start && pair[0].data == pair[1].data));
                }
            }

            #[test]
            fn flooding_only_fills_gaps_no_longer_than_allowed(ivs in timeline(), gap in 0i64..15) {
                let flooded = flood(ivs.clone(), gap);
                for t in 0..700 {
                    match (covered(&ivs, t), covered(&flooded, t)) {
                        (Some(_), None) => prop_assert!(false, "flood lost time at {}", t),
                        (Some(a), Some(b)) => prop_assert_eq!(a, b, "flood changed data at {}", t),
                        (None, Some(_)) => {
                            // Filled: the gap around t was at most `gap` long.
                            let before = ivs.iter().filter(|iv| iv.end.0 <= t).map(|iv| iv.end.0).max();
                            let after = ivs.iter().filter(|iv| iv.start.0 > t).map(|iv| iv.start.0).min();
                            prop_assert!(matches!((before, after), (Some(b), Some(a)) if a - b <= gap));
                        }
                        (None, None) => {}
                    }
                }
            }

            #[test]
            fn intersection_is_what_both_cover(ivs in timeline(), ps in periods()) {
                let out = intersect(&ivs, &ps);
                for t in 0..700 {
                    let in_period = ps.iter().any(|&(a, b)| a.0 <= t && t < b.0);
                    let expected = covered(&ivs, t).filter(|_| in_period);
                    prop_assert_eq!(covered(&out, t), expected, "at {}", t);
                }
                let total: i64 = out.iter().map(Interval::len_ms).sum();
                let expected: i64 = (0..700).filter(|&t| covered(&out, t).is_some()).count() as i64;
                prop_assert_eq!(total, expected, "time inside overlapping periods counted once");
            }

            /// Usage counted as active is the foreground intersected with
            /// the active periods: `usage_pieces` is ActivityWatch's
            /// intersection with non-idle time, with Killjoy's rules for the
            /// rest (sound, gaps).
            #[test]
            fn active_usage_is_the_intersection_with_active_periods(
                fg in (0i64..300, 0i64..300),
                playing in prop_oneof![Just(Playing::Nothing), Just(Playing::Video), Just(Playing::Sound)],
                presence in proptest::collection::vec((0i64..400, 0i64..120, 0u8..3), 0..6),
            ) {
                let (start, end) = (TimeMs(fg.0), TimeMs(fg.0 + fg.1));
                let presence: Vec<Interval<PresenceState>> = presence
                    .into_iter()
                    .map(|(a, len, s)| Interval {
                        start: TimeMs(a),
                        end: TimeMs(a + len),
                        data: [PresenceState::Active, PresenceState::Idle, PresenceState::Locked][s as usize],
                    })
                    .collect();
                let active: Vec<(TimeMs, TimeMs)> = presence
                    .iter()
                    .filter(|p| p.data == PresenceState::Active)
                    .map(|p| (p.start, p.end))
                    .collect();
                let from_pieces: Vec<(TimeMs, TimeMs)> = usage_pieces(start, end, playing, 0, &presence)
                    .into_iter()
                    .filter(|piece| piece.basis == Basis::Active)
                    .map(|piece| (piece.start, piece.end))
                    .collect();
                let from_intersection: Vec<(TimeMs, TimeMs)> =
                    intersect(&[Interval { start, end, data: () }], &active)
                        .into_iter()
                        .map(|iv| (iv.start, iv.end))
                        .collect();
                prop_assert_eq!(union(&from_pieces), union(&from_intersection));
            }
        }
    }
}
