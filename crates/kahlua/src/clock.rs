use std::time::{SystemTime, UNIX_EPOCH};

use crate::{Ctx, Lua};

/// The clock the state reads the time from. Kahlua calls `System.currentTimeMillis`; a fixed
/// clock replaces it with a counted sequence, so a run that prints or stores times repeats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Clock {
    #[default]
    Real,
    /// Reads `start_ms`, then advances by `step_ms` before the next read.
    Fixed { start_ms: i64, step_ms: i64 },
}

impl Clock {
    /// Nanoseconds as Java's `System.nanoTime` reads them, which `new Random()` mixes into its seed. The origin
    /// is arbitrary in Java and here, so only differences mean anything; a fixed clock makes even `newrandom()`
    /// repeat, which is the only way a test can pin a sequence it did not seed.
    pub fn now_nanos(&mut self) -> i64 {
        if let Self::Real = self {
            return match SystemTime::now().duration_since(UNIX_EPOCH) {
                Ok(since) => i64::try_from(since.as_nanos()).unwrap_or(i64::MAX),
                Err(_) => 0,
            };
        }
        self.now_ms().saturating_mul(1_000_000)
    }

    /// Milliseconds since the epoch, as Java's `System.currentTimeMillis`.
    pub fn now_ms(&mut self) -> i64 {
        match self {
            Self::Real => match SystemTime::now().duration_since(UNIX_EPOCH) {
                Ok(since) => i64::try_from(since.as_millis()).unwrap_or(i64::MAX),
                Err(before) => i64::try_from(before.duration().as_millis()).map_or(i64::MIN, |millis| -millis),
            },
            Self::Fixed { start_ms, step_ms } => {
                let now = *start_ms;
                *start_ms = now.saturating_add(*step_ms);
                now
            }
        }
    }
}

impl Lua {
    pub fn clock(&self) -> Clock {
        self.vm.clock
    }

    pub fn set_clock(&mut self, clock: Clock) {
        self.vm.clock = clock;
    }
}

impl Ctx<'_> {
    /// Milliseconds since the epoch from the state's clock. Advances a fixed clock by one step.
    pub fn now_ms(&mut self) -> i64 {
        self.vm.clock.now_ms()
    }

    /// Nanoseconds from the state's clock. Advances a fixed clock by one step.
    pub fn now_nanos(&mut self) -> i64 {
        self.vm.clock.now_nanos()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_fixed_clock_advances_one_step_per_read() {
        let mut clock = Clock::Fixed {
            start_ms: 1_225_440_000_000,
            step_ms: 250,
        };
        assert_eq!(clock.now_ms(), 1_225_440_000_000);
        assert_eq!(clock.now_ms(), 1_225_440_000_250);
        assert_eq!(clock.now_ms(), 1_225_440_000_500);

        let mut still = Clock::Fixed {
            start_ms: -1,
            step_ms: 0,
        };
        assert_eq!([still.now_ms(), still.now_ms()], [-1, -1]);
    }

    #[test]
    fn the_real_clock_is_the_default_and_moves_forward() {
        assert_eq!(Clock::default(), Clock::Real);
        let (mut clock, mut other) = (Clock::Real, Clock::Real);
        assert!(clock.now_ms() <= other.now_ms());
        // 2024-01-01 in milliseconds: this machine's clock is set at least that late.
        assert!(clock.now_ms() > 1_704_067_200_000);
    }
}
