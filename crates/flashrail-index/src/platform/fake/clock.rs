//! A fake clock: milliseconds that move only when the harness moves them, and the one timer the
//! index asked for, which the harness reads to know when to wake it next.

use crate::platform::Clock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FakeClock {
    pub millis: u64,
    /// The wake the index asked for, if any.
    pub timer: Option<u64>,
}

impl FakeClock {
    pub fn advance(&mut self, millis: u64) {
        self.millis += millis;
    }

    /// Moves the clock to `millis`, never back.
    pub fn advance_to(&mut self, millis: u64) {
        self.millis = self.millis.max(millis);
    }

    /// Seconds since the epoch, as entries' times are.
    pub fn seconds(&self) -> u32 {
        (self.millis / 1000) as u32
    }
}

impl Clock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.millis
    }

    fn set_timer(&mut self, at_ms: Option<u64>) {
        self.timer = at_ms;
    }
}
