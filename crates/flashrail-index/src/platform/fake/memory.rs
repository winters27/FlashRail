//! A fake memory probe: the readings a test scripts, one per `read()`, the last repeated.

use std::cell::RefCell;
use std::collections::VecDeque;

use crate::platform::{MemoryProbe, Reading};

pub const GB: u64 = 1024 * 1024 * 1024;

/// A Windows-shaped reading with `load` percent of `total` in use and `commit` percent of the
/// commit limit free.
pub fn windows_reading(load: u64, commit: u64) -> Reading {
    let total = 32 * GB;
    Reading {
        total,
        available: total * (100 - load) / 100,
        load: Some(load as u32),
        commit: Some(crate::platform::Commit {
            limit: 64 * GB,
            available: 64 * GB * commit / 100,
        }),
        level: None,
    }
}

#[derive(Debug)]
pub struct FakeProbe {
    readings: RefCell<VecDeque<Reading>>,
    last: RefCell<Reading>,
}

impl FakeProbe {
    pub fn new(readings: Vec<Reading>) -> Self {
        let last = readings.first().copied().unwrap_or(windows_reading(50, 50));
        Self {
            readings: RefCell::new(readings.into()),
            last: RefCell::new(last),
        }
    }

    /// From now on every read answers `reading`.
    pub fn set(&self, reading: Reading) {
        self.readings.borrow_mut().clear();
        *self.last.borrow_mut() = reading;
    }
}

impl MemoryProbe for FakeProbe {
    fn read(&self) -> Reading {
        if let Some(next) = self.readings.borrow_mut().pop_front() {
            *self.last.borrow_mut() = next;
        }
        *self.last.borrow()
    }
}
