//! A fake power source: battery saver set by the harness, a change reported once.

use crate::platform::PowerSource;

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
