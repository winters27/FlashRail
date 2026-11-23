//! A fake clock: milliseconds that move only when the harness moves them.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FakeClock {
    pub millis: u64,
}

impl FakeClock {
    pub fn advance(&mut self, millis: u64) {
        self.millis += millis;
    }

    /// Seconds since the epoch, as entries' times are.
    pub fn seconds(&self) -> u32 {
        (self.millis / 1000) as u32
    }
}
