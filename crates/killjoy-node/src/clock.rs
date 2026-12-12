//! Clocks: the device's own, and the node's estimate of the relay's.
//!
//! Delays in the rule model run on the relay's clock, so the node evaluates
//! at its estimate of the relay's time. The estimate is an anchor (the relay's
//! time when last measured, or when last saved) plus the time elapsed since
//! then on a clock nobody can set: the boot-time clock, which counts suspend.
//! The wall clock never moves it, so setting the device's clock ahead doesn't
//! shorten a wait (`docs/security.md`, finding 1).
//!
//! - **Across restarts** the estimate resumes from the time saved before,
//!   plus whatever the running clock can vouch for since (decision A). A
//!   restart within the same boot loses nothing: the running clock kept
//!   counting. After a reboot the running clock counts from the boot, so the
//!   time from the save to the boot is lost; that is time this device
//!   couldn't count.
//! - **A measurement of the relay's clock** may move the estimate back as far
//!   as it likes, which is stricter, but forward beyond the elapsed time only
//!   by a small allowance for the two clocks running at different rates, plus
//!   the time this device couldn't count: how long it was off, by the wall
//!   clock at the restart (decision C). A relay that is ahead by more is not
//!   followed, and that is recorded as tampering. A relay that lies, even one
//!   the bound person runs, gains no more than this. A device with no account
//!   may measure a relay the same way, under the same bounds, if the person
//!   turns that on. Without one it measures the time the operating system
//!   has itself fetched from the network ([`Clock::network_time`]), where
//!   there is such a thing, again under the same bounds. Where there is
//!   neither, nothing makes up the time it couldn't count.
//! - **A stamp** far ahead of what the device can account for is refused.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;

use killjoy_model::TimeMs;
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
    /// Something that names this boot of the device and changes when it
    /// reboots, if the platform offers one. With it, a restart can tell
    /// whether [`Clock::monotonic_ms`] still counts from the same start.
    fn boot_id(&self) -> Option<String> {
        None
    }
    /// The time the operating system has itself fetched from the network,
    /// if it keeps that apart from the wall clock, so that setting the
    /// device's clock doesn't change it (Android's network time clock).
    /// `None` where there is no such clock, or while it has no reading.
    ///
    /// It is a measurement, not a clock to run on: a device with no account
    /// takes it under the same bounds as a relay's time
    /// ([`TimeKeeper::measure`]), since someone who controls the network or
    /// the system's time server can make it say anything.
    fn network_time(&self) -> Option<TimeMs> {
        None
    }
}

/// The operating system's clocks. On Linux and Android the monotonic clock
/// is `CLOCK_BOOTTIME`, which counts suspend, and the boot is named by
/// `/proc/sys/kernel/random/boot_id` where that can be read. On iOS, Darwin’s
/// CLOCK_MONOTONIC counts sleep and has no boot ID. Elsewhere the
/// monotonic clock is [`Instant`] counted from when this value was made,
/// which may not count suspend, and there is no boot id: every start of the
/// process counts from zero, so a restart there is treated like a reboot.
///
/// [`Instant`]: std::time::Instant
#[derive(Debug)]
pub struct SystemClock {
    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "ios")))]
    start: killjoy_sync::runtime::MonotonicInstant,
    boot: Option<String>,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "ios")))]
            start: killjoy_sync::runtime::MonotonicInstant::now(),
            boot: Self::read_boot_id(),
        }
    }

    #[cfg(any(target_os = "linux", target_os = "android"))]
    fn read_boot_id() -> Option<String> {
        std::fs::read_to_string("/proc/sys/kernel/random/boot_id")
            .ok()
            .map(|id| id.trim().to_owned())
            .filter(|id| !id.is_empty())
    }

    #[cfg(not(any(target_os = "linux", target_os = "android")))]
    fn read_boot_id() -> Option<String> {
        None
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> TimeMs {
        killjoy_platform::now_ms()
    }

    #[cfg(any(target_os = "linux", target_os = "android", target_os = "ios"))]
    fn monotonic_ms(&self) -> i64 {
        #[cfg(target_os = "ios")]
        let id = rustix::time::ClockId::Monotonic;
        #[cfg(not(target_os = "ios"))]
        let id = rustix::time::ClockId::Boottime;
        let t = rustix::time::clock_gettime(id);
        t.tv_sec
            .saturating_mul(1000)
            .saturating_add(t.tv_nsec / 1_000_000)
    }

    #[cfg(not(any(target_os = "linux", target_os = "android", target_os = "ios")))]
    fn monotonic_ms(&self) -> i64 {
        i64::try_from(self.start.elapsed().as_millis()).unwrap_or(i64::MAX)
    }

    fn counts_suspend(&self) -> bool {
        cfg!(any(
            target_os = "linux",
            target_os = "android",
            target_os = "ios"
        ))
    }

    fn boot_id(&self) -> Option<String> {
        self.boot.clone()
    }
}

/// A clock tests move by hand. Clones share the same time.
#[derive(Debug, Clone)]
pub struct FakeClock {
    wall: Arc<AtomicI64>,
    monotonic: Arc<AtomicI64>,
    counts_suspend: Arc<AtomicBool>,
    /// The number of reboots, which names the boot; negative for a clock
    /// with no boot id.
    boot: Arc<AtomicI64>,
    /// How far the time the system has from the network is ahead of the
    /// wall clock, or `NO_NETWORK_TIME` if it has none.
    network_ahead: Arc<AtomicI64>,
}

/// What [`FakeClock`] holds while the system has no time from the network.
const NO_NETWORK_TIME: i64 = i64::MIN;

impl FakeClock {
    pub fn new(start: TimeMs) -> Self {
        Self {
            wall: Arc::new(AtomicI64::new(start.0)),
            monotonic: Arc::new(AtomicI64::new(0)),
            counts_suspend: Arc::new(AtomicBool::new(true)),
            boot: Arc::new(AtomicI64::new(0)),
            network_ahead: Arc::new(AtomicI64::new(NO_NETWORK_TIME)),
        }
    }

    /// Moves both clocks forward, as time passing does.
    pub fn advance(&self, ms: i64) {
        self.wall.fetch_add(ms, Ordering::SeqCst);
        self.monotonic.fetch_add(ms, Ordering::SeqCst);
    }

    /// Sets the wall clock alone, as a person changing the clock does. The
    /// time the system has from the network stays what it was.
    pub fn set_wall(&self, time: TimeMs) {
        let network = self.network_time();
        self.wall.store(time.0, Ordering::SeqCst);
        self.set_network_time(network);
    }

    /// Sets the time the system has from the network, or takes it away. It
    /// then moves on with [`FakeClock::advance`].
    pub fn set_network_time(&self, time: Option<TimeMs>) {
        let ahead = time.map_or(NO_NETWORK_TIME, |t| t.since(self.now()));
        self.network_ahead.store(ahead, Ordering::SeqCst);
    }

    /// Restarts the monotonic clock from zero, as rebooting the device does.
    pub fn reboot(&self) {
        self.monotonic.store(0, Ordering::SeqCst);
        let _ = self
            .boot
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |b| {
                Some(if b < 0 { b } else { b + 1 })
            });
    }

    /// Makes the monotonic clock one that doesn't count suspend.
    pub fn without_suspend(self) -> Self {
        self.counts_suspend.store(false, Ordering::SeqCst);
        self
    }

    /// Makes the clock one with no boot id, as on Windows and macOS.
    pub fn without_boot_id(self) -> Self {
        self.boot.store(-1, Ordering::SeqCst);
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

    fn boot_id(&self) -> Option<String> {
        let boot = self.boot.load(Ordering::SeqCst);
        (boot >= 0).then(|| format!("boot-{boot}"))
    }

    fn network_time(&self) -> Option<TimeMs> {
        let ahead = self.network_ahead.load(Ordering::SeqCst);
        (ahead != NO_NETWORK_TIME).then(|| self.now().plus(ahead))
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
    /// The boot the save was made in ([`Clock::boot_id`]), if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<String>,
    /// The monotonic clock when saved. Missing in state saved before it was
    /// added, which then resumes as it did then, counting nothing since.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mono: Option<i64>,
}

impl SavedTime {
    /// How much of the time since this save the monotonic clock, at `mono`
    /// now, can vouch for. Never more than really passed:
    ///
    /// - In the same boot the clock kept counting, so all of it.
    /// - In a later boot the clock counts from that boot, which came after
    ///   the save, so the time since the boot.
    /// - With no boot id to tell, a clock behind the saved one must have
    ///   started again after the save, so the time since it started; a clock
    ///   at or ahead of it gives the difference, which is all of it if this is
    ///   the same boot and less than really passed if it isn't.
    ///
    /// The wall clock plays no part, so setting it gains nothing.
    fn counted(&self, mono: i64, boot: Option<&str>) -> i64 {
        let Some(saved) = self.mono else {
            return 0;
        };
        let same_boot = match (self.boot.as_deref(), boot) {
            (Some(then), Some(now)) => Some(then == now),
            _ => None,
        };
        match same_boot {
            Some(true) => mono.saturating_sub(saved).max(0),
            Some(false) => mono.max(0),
            None if mono >= saved => mono.saturating_sub(saved),
            None => mono.max(0),
        }
    }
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
    /// on the first start, when there is nothing yet to protect. The saved
    /// time moves on by what the monotonic clock can vouch for since the save
    /// ([`SavedTime::counted`]); the rest of the time between the save and now
    /// by the wall clock is what this device couldn't count, which a
    /// measurement of a relay's clock may make up.
    ///
    /// A device with no account always keeps that count, so that keeping time
    /// with a relay, once turned on, can make up what it lost before. State
    /// saved before it kept one (`uncounted` missing) starts from how far the
    /// estimate is behind the wall clock now.
    pub fn new(clock: &dyn Clock, standalone: bool, saved: Option<SavedTime>) -> Self {
        let wall = clock.now();
        let mono = clock.monotonic_ms();
        let boot = clock.boot_id();
        let (anchor, uncounted, saved_wall) = match saved {
            None => (wall, None, None),
            Some(saved) => {
                let counted = saved.counted(mono, boot.as_deref());
                let anchor = saved.time.plus(counted);
                let off = wall.since(saved.wall).max(0).saturating_sub(counted).max(0);
                let uncounted = match saved.uncounted {
                    Some(uncounted) => Some(uncounted.saturating_add(off)),
                    None if standalone => Some(wall.since(anchor).max(0)),
                    None => None,
                };
                (anchor, uncounted, Some((saved.wall.plus(counted), mono)))
            }
        };
        let uncounted = if standalone {
            Some(uncounted.unwrap_or(0))
        } else {
            uncounted
        };
        Self {
            standalone,
            anchor,
            anchor_mono: mono,
            wall,
            wall_mono: mono,
            measured_mono: None,
            uncounted,
            saved_wall,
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
            boot: clock.boot_id(),
            mono: Some(mono),
        }
    }

    /// How far the wall clock is ahead of the estimate. Only for showing a
    /// person: the wall clock can be set, so nothing else may use this.
    pub fn wall_ahead(&self, clock: &dyn Clock) -> i64 {
        clock.now().since(self.now(clock))
    }

    /// Takes the next measurement whole, as the first one on a new account
    /// is. Only for a device with nothing to protect: no block in force.
    pub fn trust_next(&mut self) {
        self.uncounted = None;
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
    /// A device with no account measures its time relay this way, or the
    /// time the system has from the network ([`Clock::network_time`]).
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

    fn same_boot(clock: &FakeClock, standalone: bool, saved: SavedTime) -> TimeKeeper {
        TimeKeeper::new(clock, standalone, Some(saved))
    }

    /// A restart of the process within the same boot: the running clock kept
    /// counting while it was stopped, so nothing is lost, and setting the
    /// wall clock in between changes nothing.
    #[test]
    fn a_restart_within_the_same_boot_loses_nothing() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        clock.advance(TimeMs::HOUR);
        let saved = keeper.save(&clock);

        // Stopped for ten minutes, while someone sets the clock a day ahead.
        clock.advance(10 * TimeMs::MINUTE);
        clock.set_wall(clock.now().plus(TimeMs::DAY));
        let mut keeper = same_boot(&clock, true, saved);
        let truth = START.plus(TimeMs::HOUR + 10 * TimeMs::MINUTE);
        assert_eq!(keeper.now(&clock), truth);

        // The wall clock claims a day off, so a relay may make up as much as
        // that. Without the clock set ahead, the same restart leaves nothing
        // uncounted, and a relay an hour ahead is not followed.
        let mut honest = {
            let clock = FakeClock::new(START);
            let mut keeper = TimeKeeper::new(&clock, true, None);
            clock.advance(TimeMs::HOUR);
            let saved = keeper.save(&clock);
            clock.advance(10 * TimeMs::MINUTE);
            let keeper = same_boot(&clock, true, saved);
            (clock, keeper)
        };
        let measured = honest.1.measure(&honest.0, truth.plus(TimeMs::HOUR));
        assert_eq!(measured.refused, TimeMs::HOUR);
        assert_eq!(honest.1.now(&honest.0), truth);
        assert_eq!(keeper.measure(&clock, truth).refused, 0);
    }

    /// Several restarts in one boot add nothing to the lag.
    #[test]
    fn restarts_within_a_boot_do_not_add_up() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        for _ in 0..20 {
            clock.advance(TimeMs::MINUTE);
            let saved = keeper.save(&clock);
            clock.advance(7_000);
            keeper = same_boot(&clock, true, saved);
        }
        assert_eq!(keeper.wall_ahead(&clock), 0);
    }

    /// After a reboot the running clock counts from the boot, which came
    /// after the save, so the time since the boot counts and the time from
    /// the save to the boot doesn't. Standalone with no relay that stays lost.
    #[test]
    fn after_a_reboot_the_time_since_the_boot_counts() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        clock.advance(TimeMs::HOUR);
        let saved = keeper.save(&clock);

        // Off for eight hours, then five minutes from the boot to the start.
        clock.set_wall(clock.now().plus(8 * TimeMs::HOUR));
        clock.reboot();
        clock.advance(5 * TimeMs::MINUTE);
        let keeper = same_boot(&clock, true, saved);
        let saved_at = START.plus(TimeMs::HOUR);
        assert_eq!(keeper.now(&clock), saved_at.plus(5 * TimeMs::MINUTE));
        assert_eq!(keeper.wall_ahead(&clock), 8 * TimeMs::HOUR);
        assert_eq!(keeper.uncounted, Some(8 * TimeMs::HOUR));
    }

    /// With no boot id (Windows, macOS), a running clock that went back must
    /// have started again after the save, and one that didn't gives the
    /// difference, which is never more than really passed.
    #[test]
    fn without_a_boot_id_the_running_clock_still_counts() {
        let clock = FakeClock::new(START).without_boot_id();
        let mut keeper = TimeKeeper::new(&clock, true, None);
        clock.advance(TimeMs::HOUR);
        let saved = keeper.save(&clock);
        assert_eq!(saved.boot, None);

        // The same boot: all of it.
        clock.advance(10 * TimeMs::MINUTE);
        let mut keeper = same_boot(&clock, true, saved);
        assert_eq!(keeper.wall_ahead(&clock), 0);

        // A reboot, and a start two minutes later.
        let saved = keeper.save(&clock);
        clock.set_wall(clock.now().plus(TimeMs::HOUR));
        clock.reboot();
        clock.advance(2 * TimeMs::MINUTE);
        let mut keeper = same_boot(&clock, true, saved);
        assert_eq!(keeper.wall_ahead(&clock), TimeMs::HOUR);

        // A reboot whose running clock has passed the saved one by the
        // start: only the difference counts, less than really passed.
        let saved = keeper.save(&clock);
        clock.set_wall(clock.now().plus(TimeMs::HOUR));
        clock.reboot();
        clock.advance(3 * TimeMs::MINUTE);
        let keeper = same_boot(&clock, true, saved);
        assert_eq!(
            keeper.wall_ahead(&clock),
            2 * TimeMs::HOUR + 2 * TimeMs::MINUTE
        );
    }

    /// A standalone device with keeping time turned on measures a relay the
    /// way an account's device does: it makes up the time it was off, but
    /// no more than the wall clock moved while it was.
    #[test]
    fn a_standalone_device_makes_up_the_time_it_was_off() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        clock.advance(TimeMs::HOUR);
        let saved = keeper.save(&clock);

        clock.set_wall(clock.now().plus(8 * TimeMs::HOUR));
        let mut keeper = restarted(&clock, true, saved);
        let truth = START.plus(9 * TimeMs::HOUR);
        assert_eq!(keeper.now(&clock), START.plus(TimeMs::HOUR));
        assert_eq!(keeper.measure(&clock, truth).refused, 0);
        assert_eq!(keeper.now(&clock), truth);
        assert_eq!(keeper.wall_ahead(&clock), 0);

        // The allowance is spent: an hour more is not followed.
        assert_eq!(
            keeper.measure(&clock, truth.plus(TimeMs::HOUR)).refused,
            TimeMs::HOUR
        );
    }

    #[test]
    fn a_standalone_device_makes_up_no_more_than_the_wall_clock_moved() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        clock.advance(TimeMs::HOUR);
        let saved = keeper.save(&clock);

        clock.set_wall(clock.now().plus(8 * TimeMs::HOUR));
        let mut keeper = restarted(&clock, true, saved);
        let claimed = START.plus(10 * TimeMs::HOUR);
        assert_eq!(keeper.measure(&clock, claimed).refused, TimeMs::HOUR);
        assert_eq!(keeper.now(&clock), START.plus(9 * TimeMs::HOUR));
    }

    /// Setting the wall clock ahead, while running or while off, gains
    /// nothing from an honest relay: it answers the true time.
    #[test]
    fn setting_the_wall_clock_ahead_gains_nothing_from_an_honest_relay() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        clock.advance(TimeMs::MINUTE);
        let mut truth = START.plus(TimeMs::MINUTE);

        // While running.
        clock.set_wall(truth.plus(7 * TimeMs::DAY));
        assert!(matches!(keeper.check(&clock), Jump::Forward(_)));
        keeper.measure(&clock, truth);
        assert_eq!(keeper.now(&clock), truth);
        let saved = keeper.save(&clock);

        // While off for an hour, then a restart.
        clock.set_wall(clock.now().plus(TimeMs::HOUR));
        truth = truth.plus(TimeMs::HOUR);
        let mut keeper = restarted(&clock, true, saved);
        keeper.measure(&clock, truth);
        assert_eq!(keeper.now(&clock), truth);
        assert_eq!(keeper.wall_ahead(&clock), 7 * TimeMs::DAY);

        // Within a boot, with no reboot.
        let saved = keeper.save(&clock);
        clock.advance(TimeMs::MINUTE);
        truth = truth.plus(TimeMs::MINUTE);
        clock.set_wall(clock.now().plus(TimeMs::DAY));
        let mut keeper = same_boot(&clock, true, saved);
        assert_eq!(keeper.now(&clock), truth);
        keeper.measure(&clock, truth);
        assert_eq!(keeper.now(&clock), truth);
    }

    /// A relay that lies gains a standalone device no more than it gains an
    /// account's device: the same script gives the same estimate.
    #[test]
    fn a_lying_relay_gains_no_more_standalone_than_with_an_account() {
        fn script(standalone: bool) -> Vec<TimeMs> {
            let clock = FakeClock::new(START);
            let mut keeper = TimeKeeper::new(&clock, standalone, None);
            keeper.measure(&clock, START);
            let mut seen = Vec::new();
            let lie = |clock: &FakeClock| clock.now().plus(TimeMs::DAY);
            clock.advance(TimeMs::HOUR);
            keeper.measure(&clock, lie(&clock));
            seen.push(keeper.now(&clock));
            let saved = keeper.save(&clock);
            clock.set_wall(clock.now().plus(2 * TimeMs::HOUR));
            let mut keeper = restarted(&clock, standalone, saved);
            keeper.measure(&clock, lie(&clock));
            seen.push(keeper.now(&clock));
            clock.set_wall(clock.now().plus(TimeMs::DAY));
            let _ = keeper.check(&clock);
            keeper.measure(&clock, lie(&clock));
            seen.push(keeper.now(&clock));
            let saved = keeper.save(&clock);
            clock.advance(TimeMs::MINUTE);
            let mut keeper = same_boot(&clock, standalone, saved);
            keeper.measure(&clock, lie(&clock));
            seen.push(keeper.now(&clock));
            seen
        }
        let standalone = script(true);
        assert_eq!(standalone, script(false));
        // An hour running, 2% of it for drift, two hours off, a minute stopped.
        assert_eq!(
            *standalone.last().unwrap(),
            START.plus(
                TimeMs::HOUR + TimeMs::HOUR / DRIFT_DIVISOR + 2 * TimeMs::HOUR + TimeMs::MINUTE
            )
        );
    }

    /// A device with no block in force has nothing to protect, so it may
    /// take a measurement whole, as a new account's first one is.
    #[test]
    fn trusting_the_next_measurement_takes_it_whole() {
        let clock = FakeClock::new(START);
        let mut keeper = TimeKeeper::new(&clock, true, None);
        keeper.trust_next();
        assert_eq!(keeper.measure(&clock, START.plus(TimeMs::DAY)).refused, 0);
        assert_eq!(keeper.now(&clock), START.plus(TimeMs::DAY));
        assert_eq!(
            keeper.measure(&clock, START.plus(2 * TimeMs::DAY)).refused,
            TimeMs::DAY
        );
    }

    /// State saved before the boot id and running clock were saved still
    /// loads and resumes as it did. A standalone device then counts how far
    /// it is behind the wall clock as uncounted, so turning on keeping time
    /// can make up the lag it built up before.
    #[test]
    fn time_saved_before_still_loads() {
        let old: SavedTime = serde_json::from_str(&format!(
            r#"{{"time":{},"wall":{},"uncounted":null}}"#,
            START.0,
            START.plus(TimeMs::MINUTE).0
        ))
        .unwrap();
        assert_eq!((old.boot.clone(), old.mono), (None, None));

        let clock = FakeClock::new(START.plus(TimeMs::HOUR));
        clock.advance(TimeMs::HOUR);
        let mut keeper = TimeKeeper::new(&clock, true, Some(old.clone()));
        assert_eq!(keeper.now(&clock), START);
        assert_eq!(keeper.uncounted, Some(2 * TimeMs::HOUR));
        assert_eq!(
            keeper.measure(&clock, START.plus(2 * TimeMs::HOUR)).refused,
            0
        );

        let account = TimeKeeper::new(&clock, false, Some(old));
        assert_eq!(account.now(&clock), START);
        assert_eq!(account.uncounted, None);

        let measured: SavedTime = serde_json::from_str(&format!(
            r#"{{"time":{},"wall":{},"uncounted":5}}"#,
            START.0, START.0
        ))
        .unwrap();
        let account = TimeKeeper::new(&clock, false, Some(measured));
        assert_eq!(account.uncounted, Some(5 + 2 * TimeMs::HOUR));
    }
}
