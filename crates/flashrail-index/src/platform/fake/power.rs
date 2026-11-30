//! A fake power source: battery saver set by the harness, a change reported once; and the person
//! at the PC, as a marked rebuild asks about them.

use std::time::Duration;

use crate::platform::PowerSource;

/// What the person is doing, set by a test, and how often the engine asked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FakePerson {
    /// When they last touched anything, by the fake clock. A time in the future reads as no idle
    /// time.
    pub last_input_ms: u64,
    pub full_screen: bool,
    pub idle_asked: u32,
    pub full_screen_asked: u32,
}

impl FakePerson {
    pub fn idle_for(&mut self, now_ms: u64) -> Duration {
        self.idle_asked += 1;
        Duration::from_millis(now_ms.saturating_sub(self.last_input_ms))
    }

    pub fn full_screen(&mut self) -> bool {
        self.full_screen_asked += 1;
        self.full_screen
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FakePower {
    saver: bool,
    changed: bool,
}

impl FakePower {
    pub fn set(&mut self, saver: bool) {
        if self.saver != saver {
            self.saver = saver;
            self.changed = true;
        }
    }
}

impl PowerSource for FakePower {
    fn saver(&self) -> bool {
        self.saver
    }

    fn changed(&mut self) -> bool {
        std::mem::take(&mut self.changed)
    }
}
