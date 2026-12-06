//! Clocks: the device's own, and the node's estimate of the relay's.
//!
//! Delays in the rule model run on the relay's clock, so the node evaluates
//! at its estimate of the relay's time. With a relay that is the local clock
//! plus the offset measured from `GET /v1/time`. Standalone, the loopback is
//! the relay, and its clock runs on the monotonic clock from where it last
//! stood, so moving the wall clock back can't undo a delay.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;
use std::time::Instant;

use mast_model::TimeMs;

/// How far the clock may move unexplained before it counts as tampering.
pub const JUMP_LIMIT_MS: i64 = 2 * TimeMs::MINUTE;

/// The device's clocks. Tests use [`FakeClock`].
pub trait Clock: Send + Sync + 'static {
    /// Wall-clock time.
    fn now(&self) -> TimeMs;
    /// A clock that only moves forward, in milliseconds from any start.
    fn monotonic_ms(&self) -> i64;
}

/// The operating system's clocks.
#[derive(Debug)]
pub struct SystemClock {
    start: Instant,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            start: Instant::now(),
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

    fn monotonic_ms(&self) -> i64 {
        i64::try_from(self.start.elapsed().as_millis()).unwrap_or(i64::MAX)
    }
}

/// A clock tests move by hand. Clones share the same time.
#[derive(Debug, Clone)]
pub struct FakeClock {
    wall: Arc<AtomicI64>,
    monotonic: Arc<AtomicI64>,
}

impl FakeClock {
    pub fn new(start: TimeMs) -> Self {
        Self {
            wall: Arc::new(AtomicI64::new(start.0)),
            monotonic: Arc::new(AtomicI64::new(0)),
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
}

impl Clock for FakeClock {
    fn now(&self) -> TimeMs {
        TimeMs(self.wall.load(Ordering::SeqCst))
    }

    fn monotonic_ms(&self) -> i64 {
        self.monotonic.load(Ordering::SeqCst)
    }
}

/// What a check of the wall clock against the monotonic clock found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Jump {
    None,
    /// The wall clock moved ahead of the monotonic clock. A suspended device
    /// looks the same, so this alone is not tampering.
    Forward(i64),
    /// The wall clock moved back.
    Backward(i64),
}

/// The node's estimate of the relay's clock.
#[derive(Debug, Clone)]
pub(crate) struct TimeKeeper {
    standalone: bool,
    /// Relay mode: the relay's clock minus the local clock.
    offset: Option<i64>,
    /// Standalone: the loopback's time at `anchor_mono`.
    anchor_relay: TimeMs,
    anchor_mono: i64,
    anchor_wall: TimeMs,
}

impl TimeKeeper {
    /// `offset` is the last offset measured, if any. `high_water` is the
    /// latest loopback time this device has used, so a standalone clock never
    /// runs backwards across restarts.
    pub fn new(
        clock: &dyn Clock,
        standalone: bool,
        offset: Option<i64>,
        high_water: Option<TimeMs>,
    ) -> Self {
        let wall = clock.now();
        Self {
            standalone,
            offset,
            anchor_relay: high_water.map_or(wall, |h| h.max(wall)),
            anchor_mono: clock.monotonic_ms(),
            anchor_wall: wall,
        }
    }

    pub fn offset(&self) -> Option<i64> {
        self.offset
    }

    /// The relay's time now, as well as this device can tell.
    pub fn now(&self, clock: &dyn Clock) -> TimeMs {
        if self.standalone {
            self.anchor_relay
                .plus(clock.monotonic_ms().saturating_sub(self.anchor_mono))
        } else {
            clock.now().plus(self.offset.unwrap_or(0))
        }
    }

    /// Compares the wall clock with the monotonic clock since the last check
    /// and re-anchors. Standalone, a forward jump moves the loopback clock
    /// forward with it (the device may have slept), and a backward one doesn't
    /// move it back.
    pub fn check(&mut self, clock: &dyn Clock) -> Jump {
        let mono = clock.monotonic_ms();
        let wall = clock.now();
        let expected = self.anchor_wall.plus(mono.saturating_sub(self.anchor_mono));
        let drift = wall.since(expected);
        let relay = self.now(clock);
        let jump = if drift > JUMP_LIMIT_MS {
            Jump::Forward(drift)
        } else if drift < -JUMP_LIMIT_MS {
            Jump::Backward(-drift)
        } else {
            Jump::None
        };
        // Moving forward to the wall clock, not by the jump, means setting the
        // clock back and then forward again gains nothing.
        self.anchor_relay = match jump {
            Jump::Forward(_) if self.standalone => relay.max(wall),
            _ => relay,
        };
        self.anchor_mono = mono;
        self.anchor_wall = wall;
        jump
    }

    /// Takes a new offset measured from the relay. Returns how far it moved
    /// from the previous one when that is more than [`JUMP_LIMIT_MS`].
    pub fn set_offset(&mut self, offset: i64) -> Option<i64> {
        let moved = self
            .offset
            .map(|old| offset.saturating_sub(old))
            .filter(|moved| moved.abs() > JUMP_LIMIT_MS);
        self.offset = Some(offset);
        moved
    }

    /// Switches to relay mode, as account setup does.
    pub fn use_relay(&mut self, offset: Option<i64>) {
        self.standalone = false;
        self.offset = offset;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standalone_time_follows_the_monotonic_clock() {
        let start = TimeMs(10 * TimeMs::DAY);
        let clock = FakeClock::new(start);
        let mut keeper = TimeKeeper::new(&clock, true, None, Some(start.minus(1)));
        assert_eq!(keeper.now(&clock), start);
        clock.advance(5_000);
        let real = start.plus(5_000);
        assert_eq!(keeper.now(&clock), real);

        // Setting the wall clock back an hour doesn't move the loopback back.
        clock.set_wall(real.minus(TimeMs::HOUR));
        assert_eq!(keeper.check(&clock), Jump::Backward(TimeMs::HOUR));
        assert_eq!(keeper.now(&clock), real);

        // Setting it right again doesn't move it forward either.
        clock.set_wall(real);
        assert!(matches!(keeper.check(&clock), Jump::Forward(_)));
        assert_eq!(keeper.now(&clock), real);

        // A device that slept catches up with the wall clock.
        clock.set_wall(real.plus(TimeMs::HOUR));
        assert!(matches!(keeper.check(&clock), Jump::Forward(_)));
        assert_eq!(keeper.now(&clock), real.plus(TimeMs::HOUR));

        // A restart never starts before the last time used.
        let restarted = TimeKeeper::new(&clock, true, None, Some(real.plus(2 * TimeMs::HOUR)));
        assert_eq!(restarted.now(&clock), real.plus(2 * TimeMs::HOUR));
    }

    #[test]
    fn relay_time_is_local_time_plus_the_offset() {
        let clock = FakeClock::new(TimeMs(1_000_000));
        let mut keeper = TimeKeeper::new(&clock, false, Some(500), None);
        assert_eq!(keeper.now(&clock), TimeMs(1_000_500));
        assert_eq!(keeper.set_offset(700), None);
        assert_eq!(
            keeper.set_offset(700 + 3 * TimeMs::MINUTE),
            Some(3 * TimeMs::MINUTE)
        );
        assert_eq!(keeper.now(&clock), TimeMs(1_000_700 + 3 * TimeMs::MINUTE));
    }
}
