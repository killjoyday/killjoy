//! Idle and active, worked out from how long ago the last input was.
//!
//! Windows doesn't announce that the person has gone idle; it only answers
//! "when was the last keyboard or mouse input in this session". The observer
//! asks twice a second and feeds the answer to [`IdleTracker`], which reports
//! the two transitions.

/// The default time without input after which the person counts as idle.
pub const DEFAULT_IDLE_TIMEOUT_MS: u32 = 60_000;

/// A change in whether the person is using the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdleChange {
    Idle,
    Active,
}

/// How long ago the last input was, from two readings of the system's
/// millisecond tick counter. The counter wraps after about 49.7 days, so the
/// subtraction wraps with it.
pub fn idle_for_ms(tick_now: u32, last_input_tick: u32) -> u32 {
    tick_now.wrapping_sub(last_input_tick)
}

/// Turns "milliseconds since the last input" samples into transitions.
#[derive(Debug)]
pub struct IdleTracker {
    timeout_ms: u32,
    idle: bool,
}

impl IdleTracker {
    /// Starts in the active state. A timeout under one second is raised to one.
    pub fn new(timeout_ms: u32) -> Self {
        Self {
            timeout_ms: timeout_ms.max(1_000),
            idle: false,
        }
    }

    pub fn is_idle(&self) -> bool {
        self.idle
    }

    /// Takes one sample and says whether the state changed.
    pub fn sample(&mut self, idle_for_ms: u32) -> Option<IdleChange> {
        let idle = idle_for_ms >= self.timeout_ms;
        if idle == self.idle {
            return None;
        }
        self.idle = idle;
        Some(if idle {
            IdleChange::Idle
        } else {
            IdleChange::Active
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_each_transition_once() {
        let mut tracker = IdleTracker::new(5_000);
        assert_eq!(tracker.sample(0), None);
        assert_eq!(tracker.sample(4_999), None);
        assert_eq!(tracker.sample(5_000), Some(IdleChange::Idle));
        assert!(tracker.is_idle());
        assert_eq!(tracker.sample(5_500), None);
        assert_eq!(tracker.sample(60_000), None);
        assert_eq!(tracker.sample(120), Some(IdleChange::Active));
        assert_eq!(tracker.sample(620), None);
        assert_eq!(tracker.sample(9_000), Some(IdleChange::Idle));
    }

    #[test]
    fn the_timeout_is_at_least_a_second() {
        let mut tracker = IdleTracker::new(0);
        assert_eq!(tracker.sample(999), None);
        assert_eq!(tracker.sample(1_000), Some(IdleChange::Idle));
    }

    #[test]
    fn the_tick_counter_wrapping_does_not_look_like_idleness() {
        // Last input just before the counter wrapped, sampled just after.
        assert_eq!(idle_for_ms(200, u32::MAX - 99), 300);
        assert_eq!(idle_for_ms(1_000, 400), 600);
        assert_eq!(idle_for_ms(7, 7), 0);
    }
}
