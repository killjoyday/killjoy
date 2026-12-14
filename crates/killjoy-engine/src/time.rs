//! Calendar arithmetic: days, weeks, hours and schedules in a time zone.
//!
//! Everything here maps between instants (`TimeMs`, on the relay's clock) and
//! local wall-clock times in an IANA zone, using the time zone database
//! bundled into `chrono-tz` so it works the same on every target.

use chrono::{
    DateTime, Datelike, Days, LocalResult, NaiveDate, NaiveDateTime, NaiveTime, TimeDelta,
    TimeZone, Timelike,
};
use chrono_tz::Tz;
use killjoy_model::{RuleTime, Schedule, TimeMs, Zone};

use crate::EngineError;

/// Phase of a one-off block. Also used by a suspended device’s monitor,
/// which has only the fixed interval and no access to the account.
#[derive(Debug, PartialEq, Eq)]
pub enum IntervalPhase {
    Upcoming,
    Active,
    Ended,
}

pub fn interval_phase(from: TimeMs, to: TimeMs, now: TimeMs) -> IntervalPhase {
    if now < from {
        IntervalPhase::Upcoming
    } else if now < to {
        IntervalPhase::Active
    } else {
        IntervalPhase::Ended
    }
}

pub(crate) fn parse_zone(name: &str) -> Option<Tz> {
    name.parse().ok()
}

/// The zone a rule's calendar follows: its own, or the device's.
pub(crate) fn rule_zone(time: &RuleTime, device_zone: Option<Tz>) -> Option<Tz> {
    match &time.zone {
        Zone::Device => device_zone,
        Zone::Fixed(name) => parse_zone(name),
    }
}

fn local(tz: Tz, t: TimeMs) -> NaiveDateTime {
    DateTime::from_timestamp_millis(t.0)
        .unwrap_or(DateTime::UNIX_EPOCH)
        .with_timezone(&tz)
        .naive_local()
}

fn add_days(date: NaiveDate, days: i64) -> NaiveDate {
    let shifted = if days >= 0 {
        date.checked_add_days(Days::new(days.unsigned_abs()))
    } else {
        date.checked_sub_days(Days::new(days.unsigned_abs()))
    };
    shifted.unwrap_or(date)
}

/// The instant at which `minute` of `date` happens in `tz`.
///
/// A wall-clock time skipped by a daylight-saving change resolves to the
/// moment the clocks jump past it. A time that happens twice resolves to its
/// first occurrence.
pub(crate) fn instant(tz: Tz, date: NaiveDate, minute: u16) -> TimeMs {
    let time = NaiveTime::from_hms_opt(u32::from(minute / 60) % 24, u32::from(minute % 60), 0)
        .unwrap_or(NaiveTime::MIN);
    let mut naive = date.and_time(time);
    // Gaps are at most a few hours, so this finds a valid time well within a day.
    for _ in 0..=24 * 60 {
        match tz.from_local_datetime(&naive) {
            LocalResult::Single(at) => return TimeMs(at.timestamp_millis()),
            LocalResult::Ambiguous(first, _) => return TimeMs(first.timestamp_millis()),
            LocalResult::None => match naive.checked_add_signed(TimeDelta::minutes(1)) {
                Some(next) => naive = next,
                None => break,
            },
        }
    }
    TimeMs(naive.and_utc().timestamp_millis())
}

/// The day containing `t`: `[start, end)`, where a day starts at minute
/// `resets` of the local date.
pub(crate) fn day_window(tz: Tz, resets: u16, t: TimeMs) -> (TimeMs, TimeMs) {
    let date = day_date(tz, resets, t);
    (
        instant(tz, date, resets),
        instant(tz, add_days(date, 1), resets),
    )
}

/// The rule-day an attestation says it speaks for, from the `day` in its
/// data: the day in `tz` that contains the stated time, as `[start, end)`.
/// `None` if it states no day, which older claims don't, so they count
/// whenever they arrive. A `day` that isn't a whole number of milliseconds
/// gives an empty day, in which nothing counts.
pub(crate) fn stated_day(
    tz: Tz,
    resets: u16,
    data: &serde_json::Value,
) -> Option<(TimeMs, TimeMs)> {
    let day = data.get("day")?;
    Some(match day.as_i64() {
        Some(day) => day_window(tz, resets, TimeMs(day)),
        None => (TimeMs(0), TimeMs(0)),
    })
}

/// Whether `at` falls within the rule's day that contains `day`, in the
/// rule's zone (or `device_zone` if the rule follows the device): whether a
/// claim earned for `day` and received at `at` counts.
pub fn on_its_day(
    time: &RuleTime,
    device_zone: &str,
    day: TimeMs,
    at: TimeMs,
) -> Result<bool, EngineError> {
    let (start, end) = day_window(zone_for(time, device_zone)?, time.day_resets, day);
    Ok(start <= at && at < end)
}

/// The local date whose reset starts the day containing `t`.
fn day_date(tz: Tz, resets: u16, t: TimeMs) -> NaiveDate {
    let date = local(tz, t).date();
    if instant(tz, date, resets) > t {
        add_days(date, -1)
    } else {
        date
    }
}

/// The week containing `t`, starting at the day reset on Monday.
pub(crate) fn week_window(tz: Tz, resets: u16, t: TimeMs) -> (TimeMs, TimeMs) {
    let date = day_date(tz, resets, t);
    let monday = add_days(date, -i64::from(date.weekday().num_days_from_monday()));
    (
        instant(tz, monday, resets),
        instant(tz, add_days(monday, 7), resets),
    )
}

/// The local clock hour containing `t`.
pub(crate) fn hour_window(tz: Tz, t: TimeMs) -> (TimeMs, TimeMs) {
    let here = local(tz, t);
    let into_hour = i64::from(here.minute()) * TimeMs::MINUTE
        + i64::from(here.second()) * TimeMs::SECOND
        + i64::from(here.nanosecond() / 1_000_000);
    let start = t.minus(into_hour);
    (start, start.plus(TimeMs::HOUR))
}

/// Whether `now` falls in one of the schedule's windows. Calls `boundary`
/// with every window start and end from yesterday to eight days ahead, so the
/// caller can learn when the answer next changes.
pub(crate) fn schedule_holds(
    tz: Tz,
    schedule: &Schedule,
    now: TimeMs,
    mut boundary: impl FnMut(TimeMs),
) -> bool {
    let today = local(tz, now).date();
    let mut holds = false;
    for offset in -1..=8 {
        let date = add_days(today, offset);
        let weekday = date.weekday().number_from_monday();
        if !schedule.days.is_empty() && !schedule.days.iter().any(|d| u32::from(*d) == weekday) {
            continue;
        }
        let start = instant(tz, date, schedule.start);
        // A window whose end isn't after its start crosses midnight and
        // belongs to the day it starts on.
        let end_date = if schedule.end > schedule.start {
            date
        } else {
            add_days(date, 1)
        };
        let end = instant(tz, end_date, schedule.end);
        if start <= now && now < end {
            holds = true;
        }
        boundary(start);
        boundary(end);
    }
    holds
}

/// The first step in `1..=limit` at which `holds` differs from `now`, for a
/// comparison that changes at most once as the steps go up.
pub(crate) fn first_change(now: bool, limit: i64, holds: impl Fn(i64) -> bool) -> Option<i64> {
    if limit < 1 || holds(limit) == now {
        return None;
    }
    let (mut same, mut changed) = (0, limit);
    while changed - same > 1 {
        let middle = same + (changed - same) / 2;
        if holds(middle) == now {
            same = middle;
        } else {
            changed = middle;
        }
    }
    Some(changed)
}

fn zone_for(time: &RuleTime, device_zone: &str) -> Result<Tz, EngineError> {
    match &time.zone {
        Zone::Device => {
            parse_zone(device_zone).ok_or_else(|| EngineError::UnknownZone(device_zone.into()))
        }
        Zone::Fixed(name) => parse_zone(name).ok_or_else(|| EngineError::UnknownZone(name.clone())),
    }
}

/// When the rule's day containing `at` started, in the rule's zone (or
/// `device_zone` if the rule follows the device), honouring `day_resets`.
pub fn day_start(time: &RuleTime, device_zone: &str, at: TimeMs) -> Result<TimeMs, EngineError> {
    Ok(day_window(zone_for(time, device_zone)?, time.day_resets, at).0)
}

/// When the rule's week containing `at` started: the day reset on Monday.
pub fn week_start(time: &RuleTime, device_zone: &str, at: TimeMs) -> Result<TimeMs, EngineError> {
    Ok(week_window(zone_for(time, device_zone)?, time.day_resets, at).0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(s: &str) -> TimeMs {
        TimeMs(DateTime::parse_from_rfc3339(s).unwrap().timestamp_millis())
    }

    fn tz(name: &str) -> Tz {
        parse_zone(name).unwrap()
    }

    #[test]
    fn day_starts_at_reset_in_zone() {
        let lisbon = tz("Europe/Lisbon");
        // 03:59 local on 6 December belongs to the day that started on the 5th.
        let (start, end) = day_window(lisbon, 240, utc("2026-12-06T03:59:00Z"));
        assert_eq!(start, utc("2026-12-05T04:00:00Z"));
        assert_eq!(end, utc("2026-12-06T04:00:00Z"));
        let (start, _) = day_window(lisbon, 240, utc("2026-12-06T04:00:00Z"));
        assert_eq!(start, utc("2026-12-06T04:00:00Z"));
    }

    #[test]
    fn spring_forward_day_is_23_hours() {
        let london = tz("Europe/London");
        // Clocks go from 01:00 to 02:00 on 29 March 2026.
        let (start, end) = day_window(london, 0, utc("2026-03-29T12:00:00Z"));
        assert_eq!(start, utc("2026-03-29T00:00:00Z"));
        assert_eq!(end, utc("2026-03-29T23:00:00Z"));
        assert_eq!(end.since(start), 23 * TimeMs::HOUR);
    }

    #[test]
    fn a_skipped_reset_happens_when_the_clocks_jump() {
        let london = tz("Europe/London");
        // 01:30 doesn't exist on 29 March 2026; the day starts at the jump, 01:00 UTC.
        let (start, _) = day_window(london, 90, utc("2026-03-29T12:00:00Z"));
        assert_eq!(start, utc("2026-03-29T01:00:00Z"));
    }

    #[test]
    fn a_repeated_reset_uses_the_first_occurrence() {
        let london = tz("Europe/London");
        // 01:30 happens twice on 25 October 2026: at 00:30 and 01:30 UTC.
        let (start, end) = day_window(london, 90, utc("2026-10-25T12:00:00Z"));
        assert_eq!(start, utc("2026-10-25T00:30:00Z"));
        assert_eq!(end, utc("2026-10-26T01:30:00Z"));
    }

    #[test]
    fn week_starts_on_monday_reset() {
        let utc_zone = tz("Etc/UTC");
        // 6 December 2026 is a Sunday.
        let (start, end) = week_window(utc_zone, 240, utc("2026-12-06T12:00:00Z"));
        assert_eq!(start, utc("2026-11-30T04:00:00Z"));
        assert_eq!(end, utc("2026-12-07T04:00:00Z"));
        // Monday 02:00 is still the previous week's Sunday.
        let (start, _) = week_window(utc_zone, 240, utc("2026-12-07T02:00:00Z"));
        assert_eq!(start, utc("2026-11-30T04:00:00Z"));
    }

    #[test]
    fn hour_follows_half_hour_zones() {
        let kolkata = tz("Asia/Kolkata"); // UTC+05:30
        let (start, end) = hour_window(kolkata, utc("2026-12-06T10:10:00Z"));
        assert_eq!(start, utc("2026-12-06T09:30:00Z"));
        assert_eq!(end, utc("2026-12-06T10:30:00Z"));
    }

    #[test]
    fn overnight_schedule_belongs_to_its_start_day() {
        let utc_zone = tz("Etc/UTC");
        // 22:00 to 06:00, Fridays only. 6 December 2026 is a Sunday, 4th a Friday.
        let bedtime = Schedule {
            days: vec![5],
            start: 22 * 60,
            end: 6 * 60,
        };
        let holds = |s: &str| schedule_holds(utc_zone, &bedtime, utc(s), |_| {});
        assert!(holds("2026-12-04T23:00:00Z"));
        assert!(holds("2026-12-05T05:59:00Z"));
        assert!(!holds("2026-12-05T06:00:00Z"));
        assert!(!holds("2026-12-05T23:00:00Z"));
        assert!(!holds("2026-12-04T05:00:00Z"));
    }

    #[test]
    fn schedule_reports_its_boundaries() {
        let utc_zone = tz("Etc/UTC");
        let lunch = Schedule {
            days: vec![],
            start: 12 * 60,
            end: 13 * 60,
        };
        let now = utc("2026-12-06T10:00:00Z");
        let mut next: Option<TimeMs> = None;
        schedule_holds(utc_zone, &lunch, now, |t| {
            if t > now && next.is_none_or(|n| t < n) {
                next = Some(t);
            }
        });
        assert_eq!(next, Some(utc("2026-12-06T12:00:00Z")));
    }

    #[test]
    fn public_helpers_follow_rule_or_device_zone() {
        let device = RuleTime::default();
        let at = utc("2026-07-01T02:00:00Z");
        // New York is UTC-4 in July: 22:00 on 30 June, after that day's 04:00 reset.
        assert_eq!(
            day_start(&device, "America/New_York", at).unwrap(),
            utc("2026-06-30T08:00:00Z")
        );
        assert!(day_start(&device, "Mars/Olympus", at).is_err());
        let fixed = RuleTime {
            zone: Zone::Fixed("Etc/UTC".into()),
            day_resets: 0,
        };
        assert_eq!(
            day_start(&fixed, "nonsense", at).unwrap(),
            utc("2026-07-01T00:00:00Z")
        );
        assert_eq!(
            week_start(&fixed, "nonsense", at).unwrap(),
            utc("2026-06-29T00:00:00Z")
        );
    }
}
