//! Clocks: the device's own, and the node's estimate of the relay's.
//!
//! Delays in the rule model run on the relay's clock, so the node evaluates
//! at its estimate of the relay's time. The estimate is an anchor (the relay's
//! time when last measured, or when last saved) plus the time elapsed since
//! then on a clock nobody can set: the boot-time clock, which counts suspend.
//! The wall clock never moves it, so setting the device's clock ahead doesn't
//! shorten a wait (`docs/security.md`, finding 1).
//!
//! - **Across restarts** the estimate resumes from the time saved before and
//!   counts only time the device was running (decision A). Standalone, that is
//!   the whole story: a device that is often off takes longer to wait out a
//!   delay.
//! - **A measurement of the relay's clock** may move the estimate back as far
//!   as it likes, which is stricter, but forward beyond the elapsed time only
//!   by a small allowance for the two clocks running at different rates, plus
//!   the time this device couldn't count: how long it was off, by the wall
//!   clock at the restart (decision C). A relay that is ahead by more is not
//!   followed, and that is recorded as tampering. A relay that lies, even one
//!   the bound person runs, gains no more than this.
//! - **A stamp** far ahead of what the device can account for is refused.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;

use mast_model::TimeMs;
use serde::{Deserialize, Serialize};

/// How far the clock may move unexplained before it counts as tampering.
pub const JUMP_LIMIT_MS: i64 = 2 * TimeMs::MINUTE;

/// How far ahead of the relay time this device can account for an event's
/// `received` stamp may be. The same margin the relay client allows.
pub const STAMP_LIMIT_MS: i64 = 5 * TimeMs::MINUTE;

/// Between two measurements of the relay's clock, the estimate may gain on
/// the running clock one millisecond in this many, for the two clocks
/// running at slightly different rates (real ones differ by far less).
const DRIFT_DIVISOR: i64 = 50;

/// The device's clocks. Tests use [`FakeClock`].
pub trait Clock: Send + Sync + 'static {
    /// Wall-clock time. A person can set it.
    fn now(&self) -> TimeMs;
    /// A clock that only moves forward, in milliseconds from any start, and
    /// that nobody can set. It should count time spent suspended.
    fn monotonic_ms(&self) -> i64;
    /// Whether [`Clock::monotonic_ms`] counts time spent suspended. If it
    /// doesn't, a wall clock that runs ahead of it may be a device waking
    /// from sleep, and that time is treated like time switched off.
    fn counts_suspend(&self) -> bool {
        true
    }
}

/// The operating system's clocks. On Linux and Android the monotonic clock
/// is `CLOCK_BOOTTIME`, which counts suspend; elsewhere it is [`Instant`],
/// which may not.
///
/// [`Instant`]: std::time::Instant
#[derive(Debug)]
pub struct SystemClock {
    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    start: std::time::Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            #[cfg(not(any(target_os = "linux", target_os = "android")))]
            start: std::time::Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> TimeMs {
        mast_platform::now_ms()
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn monotonic_ms(&self) -> i64 {
        let t = rustix::time::clock_gettime(rustix::time::ClockId::Boottime);
        t.tv_sec
            .saturating_mul(1000)
            .saturating_add(t.tv_nsec / 1_000_000)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn monotonic_ms(&self) -> i64 {
        i64::try_from(self.start.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    fn counts_suspend(&self) -> bool {
        cfg!(any(target_os = "linux", target_os = "android"))
    }
}

/// A clock tests move by hand. Clones share the same time.
#[derive(Debug, Clone)]
pub struct FakeClock {
    wall: Arc<AtomicI64>,
    monotonic: Arc<AtomicI64>,
    counts_suspend: Arc<AtomicBool>,
}

impl FakeClock {
    pub fn new(start: TimeMs) -> Self {
        Self {
            wall: Arc::new(AtomicI64::new(start.0)),
            monotonic: Arc::new(AtomicI64::new(0)),
            counts_suspend: Arc::new(AtomicBool::new(true)),
        }
    }

    /// Moves both clocks forward, as time passing does.
    pub fn advance(&self, ms: i64) {
        self.wall.fetch_add(ms, Ordering::SeqCst);
        self.monotonic.fetch_add(ms, Ordering::SeqCst);
    }

    /// Sets the wall clock alone, as a person changing the clock does.
    pub fn set_wall(&self, time: TimeMs) {
        self.wall.store(time.0, Ordering::SeqCst);
    }

    /// Restarts the monotonic clock from zero, as rebooting the device does.
    pub fn reboot(&self) {
        self.monotonic.store(0, Ordering::SeqCst);
    }

    /// Makes the monotonic clock one that doesn't count suspend.
    pub fn without_suspend(self) -> Self {
        self.counts_suspend.store(false, Ordering::SeqCst);
        self
    }
}

impl Clock for FakeClock {
    fn now(&self) -> TimeMs {
        TimeMs(self.wall.load(Ordering::SeqCst))
    }

    fn monotonic_ms(&self) -> i64 {
        self.monotonic.load(Ordering::SeqCst)
    }

    fn counts_suspend(&self) -> bool {
        self.counts_suspend.load(Ordering::SeqCst)
    }
}

/// What a check of the wall clock against the monotonic clock found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Jump {
    None,
    /// The wall clock moved ahead of the monotonic clock.
    Forward(i64),
    /// The wall clock moved back.
    Backward(i64),
}

/// What the node saves of its time, so a restart resumes from it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SavedTime {
    /// The estimate of the relay's time when saved.
    pub time: TimeMs,
    /// The wall clock then, never earlier than the previous save's wall
    /// clock plus the running time since, so setting the clock back before a
    /// restart doesn't make the device look as if it had been off.
    pub wall: TimeMs,
    /// Time this device couldn't count and a measurement hasn't yet made up.
    /// `None` until the relay has been measured on a new account.
    pub uncounted: Option<i64>,
}

/// What a measurement of the relay's clock did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Measured {
    /// The relay's time less the estimate before the measurement.
    pub gap: i64,
    /// How much of a forward gap was not followed.
    pub refused: i64,
}

/// The node's estimate of the relay's clock.
#[derive(Debug, Clone)]
pub(crate) struct TimeKeeper {
    standalone: bool,
    /// The relay's time at `anchor_mono`.
    anchor: TimeMs,
    anchor_mono: i64,
    /// The wall clock at `wall_mono`, to notice when it is moved.
    wall: TimeMs,
    wall_mono: i64,
    /// The monotonic clock at the last measurement, if any since the start.
    measured_mono: Option<i64>,
    /// See [`SavedTime::uncounted`].
    uncounted: Option<i64>,
    /// The `wall` of the last save and the monotonic clock then.
    saved_wall: Option<(TimeMs, i64)>,
}

impl TimeKeeper {
    /// Starts from what was saved before a restart, or from the wall clock
    /// on the first start, when there is nothing yet to protect. The time
    /// between the save and now by the wall clock is what this device
    /// couldn't count; a measurement may make it up, standalone nothing does.
    pub fn new(clock: &dyn Clock, standalone: bool, saved: Option<SavedTime>) -> Self {
        let wall = clock.now();
        let mono = clock.monotonic_ms();
        let (anchor, uncounted) = match saved {
            None => (wall, None),
            Some(saved) => {
                let off = wall.since(saved.wall).max(0);
                (saved.time, saved.uncounted.map(|u| u.saturating_add(off)))
            }
        };
        Self {
            standalone,
            anchor,
            anchor_mono: mono,
            wall,
            wall_mono: mono,
            measured_mono: None,
            uncounted,
            saved_wall: saved.map(|s| (s.wall, mono)),
        }
    }

    /// The relay's time now, as well as this device can tell.
    pub fn now(&self, clock: &dyn Clock) -> TimeMs {
        self.anchor
            .plus(clock.monotonic_ms().saturating_sub(self.anchor_mono).max(0))
    }

    /// The latest `received` stamp this device can account for: a relay that
    /// stamps an event later than this is not believed.
    pub fn latest_stamp(&self, clock: &dyn Clock) -> TimeMs {
        match self.uncounted {
            None => TimeMs(i64::MAX),
            Some(uncounted) => self
                .now(clock)
                .plus(uncounted.saturating_add(STAMP_LIMIT_MS)),
        }
    }

    /// What to save, so a restart resumes from here.
    pub fn save(&mut self, clock: &dyn Clock) -> SavedTime {
        let mono = clock.monotonic_ms();
        let mut wall = clock.now();
        if let Some((saved, at)) = self.saved_wall {
            wall = wall.max(saved.plus(mono.saturating_sub(at).max(0)));
        }
        self.saved_wall = Some((wall, mono));
        SavedTime {
            time: self.now(clock),
            wall,
            uncounted: self.uncounted,
        }
    }

    /// Compares the wall clock with the monotonic clock since the last check.
    /// Neither direction moves the estimate. If the monotonic clock doesn't
    /// count suspend, a forward jump may be sleep, so it counts as time this
    /// device couldn't count.
    pub fn check(&mut self, clock: &dyn Clock) -> Jump {
        let mono = clock.monotonic_ms();
        let wall = clock.now();
        let expected = self.wall.plus(mono.saturating_sub(self.wall_mono));
        let drift = wall.since(expected);
        let jump = if drift > JUMP_LIMIT_MS {
            Jump::Forward(drift)
        } else if drift < -JUMP_LIMIT_MS {
            Jump::Backward(-drift)
        } else {
            Jump::None
        };
        if let (Jump::Forward(ms), false) = (jump, clock.counts_suspend()) {
            self.uncounted = self.uncounted.map(|u| u.saturating_add(ms));
        }
        self.wall = wall;
        self.wall_mono = mono;
        jump
    }

    /// Takes a measurement of the relay's clock, `relay` being its time now.
    pub fn measure(&mut self, clock: &dyn Clock, relay: TimeMs) -> Measured {
        let mono = clock.monotonic_ms();
        let estimate = self.now(clock);
        let gap = relay.since(estimate);
        let step = match self.uncounted {
            // The first measurement on a new account: nothing to protect yet.
            None => gap,
            Some(uncounted) => {
                let drift = self
                    .measured_mono
                    .map_or(0, |at| mono.saturating_sub(at).max(0) / DRIFT_DIVISOR);
                let beyond = gap.saturating_sub(drift).clamp(0, uncounted);
                self.uncounted = Some(uncounted - beyond);
                gap.min(drift.saturating_add(beyond))
            }
        };
        self.uncounted = Some(self.uncounted.unwrap_or(0));
        self.anchor = estimate.plus(step);
        self.anchor_mono = mono;
        self.measured_mono = Some(mono);
        Measured {
            gap,
            refused: gap - step,
        }
    }

    /// Switches to relay mode, as account setup does. Coming from standalone,
    /// the next measurement is taken whole: a device can't set up an account
    /// while it holds blocks, so there is nothing yet to protect.
    pub fn use_relay(&mut self) {
        if self.standalone {
            self.uncounted = None;
        }
        self.standalone = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: TimeMs = TimeMs(10 * TimeMs::DAY);

    fn restarted(clock: &FakeClock, standalone: bool, saved: SavedTime) -> TimeKeeper {
        clock.reboot();
        TimeKeeper::new(clock, standalone, Some(saved))
    }

    #[test]
    fn standalone_time_follows_the_monotonic_clock() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        assert_eq!(keeper.now(&clock), START);
        clock.advance(5_000);
        let real = START.plus(5_000);
        assert_eq!(keeper.now(&clock), real);

        // Setting the wall clock back an hour doesn't move the loopback back.
        clock.set_wall(real.minus(TimeMs::HOUR));
        assert_eq!(keeper.check(&clock), Jump::Backward(TimeMs::HOUR));
        assert_eq!(keeper.now(&clock), real);

        // Setting it right again doesn't move it forward either.
        clock.set_wall(real);
        assert!(matches!(keeper.check(&clock), Jump::Forward(_)));
        assert_eq!(keeper.now(&clock), real);

        // A device that sleeps keeps counting: the clock counts suspend.
        clock.advance(TimeMs::HOUR);
        assert_eq!(keeper.check(&clock), Jump::None);
        assert_eq!(keeper.now(&clock), real.plus(TimeMs::HOUR));
    }

    /// Decision A: after a restart the device resumes from its saved time
    /// and counts only time it is running, whatever the wall clock says.
    #[test]
    fn a_restart_resumes_from_the_saved_time() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        clock.advance(TimeMs::HOUR);
        let saved = keeper.save(&clock);
        assert_eq!(saved.time, START.plus(TimeMs::HOUR));

        // Off for a day, by the wall clock, then a minute running.
        clock.set_wall(clock.now().plus(TimeMs::DAY));
        let keeper = restarted(&clock, true, saved);
        clock.advance(TimeMs::MINUTE);
        assert_eq!(
            keeper.now(&clock),
            START.plus(TimeMs::HOUR + TimeMs::MINUTE)
        );
    }

    /// Finding 1: a measurement can't move the estimate faster than the
    /// running clock, beyond a small drift allowance.
    #[test]
    fn a_relay_ahead_of_the_running_clock_is_not_followed() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, false, None);
        assert_eq!(keeper.measure(&clock, START).gap, 0);

        clock.advance(TimeMs::HOUR);
        let claimed = START.plus(TimeMs::HOUR + TimeMs::DAY);
        let measured = keeper.measure(&clock, claimed);
        assert_eq!(measured.gap, TimeMs::DAY);
        let gained = keeper.now(&clock).since(START.plus(TimeMs::HOUR));
        assert_eq!(gained, TimeMs::HOUR / DRIFT_DIVISOR);
        assert_eq!(measured.refused, TimeMs::DAY - gained);

        // A relay behind the estimate is followed back, which is stricter.
        let behind = keeper.now(&clock).minus(TimeMs::HOUR);
        keeper.measure(&clock, behind);
        assert_eq!(keeper.now(&clock), behind);
    }

    /// Small honest differences are followed both ways.
    #[test]
    fn a_relay_close_to_the_estimate_is_followed() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, false, None);
        keeper.measure(&clock, START.plus(500));
        assert_eq!(keeper.now(&clock), START.plus(500));
        clock.advance(10 * TimeMs::MINUTE);
        let relay = START.plus(500 + 10 * TimeMs::MINUTE + 300);
        assert_eq!(keeper.measure(&clock, relay).refused, 0);
        assert_eq!(keeper.now(&clock), relay);
    }

    /// The time a device was off is made up by the relay's clock, but only
    /// as much of it as the wall clock says the device was off.
    #[test]
    fn a_relay_makes_up_the_time_a_device_was_off() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, false, None);
        keeper.measure(&clock, START);
        clock.advance(TimeMs::MINUTE);
        let saved = keeper.save(&clock);

        clock.set_wall(clock.now().plus(8 * TimeMs::HOUR));
        let mut keeper = restarted(&clock, false, saved);
        let truth = START.plus(TimeMs::MINUTE + 8 * TimeMs::HOUR);
        assert_eq!(keeper.now(&clock), START.plus(TimeMs::MINUTE));
        assert_eq!(keeper.measure(&clock, truth).refused, 0);
        assert_eq!(keeper.now(&clock), truth);

        // That allowance is spent: a second jump is not followed.
        clock.advance(TimeMs::MINUTE);
        let ahead = truth.plus(TimeMs::MINUTE + TimeMs::DAY);
        assert!(keeper.measure(&clock, ahead).refused > TimeMs::DAY - TimeMs::MINUTE);
    }

    /// Setting the clock back while running and forward across a restart
    /// doesn't make the device look as if it had been off.
    #[test]
    fn setting_the_clock_back_before_a_restart_gains_nothing() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, false, None);
        keeper.measure(&clock, START);
        keeper.save(&clock);
        clock.set_wall(START.minus(7 * TimeMs::DAY));
        clock.advance(TimeMs::MINUTE);
        let saved = keeper.save(&clock);
        assert_eq!(saved.wall, START.plus(TimeMs::MINUTE));

        clock.set_wall(START.plus(TimeMs::MINUTE));
        let mut keeper = restarted(&clock, false, saved);
        let refused = keeper
            .measure(&clock, START.plus(TimeMs::MINUTE + 7 * TimeMs::DAY))
            .refused;
        assert_eq!(refused, 7 * TimeMs::DAY);
    }

    /// A monotonic clock that doesn't count suspend: a wall clock that runs
    /// ahead may be sleep, which a measurement may then make up. Without a
    /// measurement the estimate doesn't move.
    #[test]
    fn without_suspend_a_forward_jump_counts_as_time_off() {
        let clock = FakeClock::new(START).without_suspend();
        let mut keeper = TimeKeeper::new(&clock, false, None);
        keeper.measure(&clock, START);
        clock.set_wall(START.plus(TimeMs::HOUR));
        assert_eq!(keeper.check(&clock), Jump::Forward(TimeMs::HOUR));
        assert_eq!(keeper.now(&clock), START);
        assert_eq!(keeper.measure(&clock, START.plus(TimeMs::HOUR)).refused, 0);
        assert_eq!(keeper.now(&clock), START.plus(TimeMs::HOUR));
    }

    #[test]
    fn stamps_far_ahead_of_the_estimate_are_not_believed() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, false, None);
        assert_eq!(keeper.latest_stamp(&clock), TimeMs(i64::MAX));
        keeper.measure(&clock, START);
        assert_eq!(keeper.latest_stamp(&clock), START.plus(STAMP_LIMIT_MS));
    }

    /// Finding of the security review (`docs/security.md`): "changing a
    /// device's clock doesn't shorten a wait". Between two measurements of
    /// the relay's clock, the estimate may only move as fast as the
    /// monotonic clock, or a person who goes offline and sets the clock a
    /// week ahead has waited out a week's delay.
    #[test]
    fn setting_the_wall_clock_ahead_does_not_move_relay_time() {
        let start = TimeMs(10 * TimeMs::DAY);
        let clock = FakeClock::new(start);
        let mut keeper = TimeKeeper::new(&clock, false, None);
        keeper.measure(&clock, start);
        clock.advance(5_000);
        clock.set_wall(start.plus(7 * TimeMs::DAY));
        let _ = keeper.check(&clock);
        assert!(keeper.now(&clock).since(start) < TimeMs::HOUR);
    }

    /// The same, standalone: nothing but the device's own clocks is known,
    /// and the wall clock is the one a person can set.
    #[test]
    fn setting_the_wall_clock_ahead_does_not_move_standalone_time() {
        let start = TimeMs(10 * TimeMs::DAY);
        let clock = FakeClock::new(start);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        clock.advance(5_000);
        clock.set_wall(start.plus(7 * TimeMs::DAY));
        let _ = keeper.check(&clock);
        assert!(keeper.now(&clock).since(start) < TimeMs::HOUR);
    }
}
