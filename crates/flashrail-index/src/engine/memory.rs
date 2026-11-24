//! The one memory state (design 9, F1-D70): the state and the Low level in one atomic;
//! `read()` takes one `MemoryProbe` reading and advances the hysteresis by compare-and-swap,
//! so the build thread's boundaries, a hide and every other reader see one transition
//! sequence.
//!
//! The rules, per platform:
//!
//! | | Critical at | Pressure at | Leaves Critical at | Calm again at |
//! | --- | --- | --- | --- | --- |
//! | Windows (revision 6 3.12) | Low signaled, available under 256 MB, or available commit under 5 % of the limit | load at or over 90 %, or available commit under 10 % | 512 MB available and 8 % commit, Low cleared | load at or under 85 % and 15 % commit |
//! | Linux (design 9) | `MemAvailable` under 256 MB, PSI `full avg10` at or over 10, or (mode 2 only) commit under 5 % | `MemAvailable` under 10 % of `MemTotal`, PSI `some avg10` at or over 20, or (mode 2 only) commit under 10 % | 512 MB available, `full avg10` under 10, (mode 2) 8 % commit | 15 % available, `some avg10` under 10, (mode 2) 15 % commit |
//! | macOS (design 9) | the dispatch source's `CRITICAL`, or `kern.memorystatus_level` under 10 | `WARN`, or the level under 25 | neither, and the level at 15 or over | neither, and the level at 30 or over |
//!
//! The commit rules apply on Linux only when `vm.overcommit_memory` is 2: in modes 0 and 1
//! `Committed_AS` routinely passes `CommitLimit` with memory to spare, so the probe reports no
//! commit there (`linux_reading`). macOS's leaving margins are this card's choice (the design
//! gives the entering levels only): five points above each, as Windows leaves with margin.

use std::sync::atomic::{AtomicU32, Ordering};

use crate::platform::{Commit, MemoryProbe, OsLevel, Reading};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum State {
    Calm,
    Pressure,
    Critical,
}

impl State {
    fn bits(self) -> u32 {
        match self {
            State::Calm => 0,
            State::Pressure => 1,
            State::Critical => 2,
        }
    }

    fn from_bits(bits: u32) -> Self {
        match bits & 3 {
            0 => State::Calm,
            1 => State::Pressure,
            _ => State::Critical,
        }
    }
}

/// Whose rules a reading is judged by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rules {
    Windows,
    Linux,
    Darwin,
}

const MB: u64 = 1024 * 1024;
const LOW: u32 = 4;

/// The one memory state.
#[derive(Debug)]
pub struct MemoryState {
    word: AtomicU32,
    rules: Rules,
}

impl MemoryState {
    pub fn new(rules: Rules) -> Self {
        Self {
            word: AtomicU32::new(State::Calm.bits()),
            rules,
        }
    }

    /// The state as last advanced, with no reading.
    pub fn state(&self) -> State {
        State::from_bits(self.word.load(Ordering::Acquire))
    }

    /// Sets the Low level from the core's watcher (Windows: set at `on_low`, cleared at
    /// `on_high`).
    pub fn set_low(&self, low: bool) {
        if low {
            self.word.fetch_or(LOW, Ordering::AcqRel);
        } else {
            self.word.fetch_and(!LOW, Ordering::AcqRel);
        }
    }

    /// One reading, and the state it advances to.
    pub fn read(&self, probe: &dyn MemoryProbe) -> State {
        let reading = probe.read();
        let mut word = self.word.load(Ordering::Acquire);
        loop {
            let low = word & LOW != 0;
            let next = next(self.rules, State::from_bits(word), low, &reading);
            let new = next.bits() | (word & LOW);
            match self
                .word
                .compare_exchange(word, new, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => return next,
                Err(seen) => word = seen,
            }
        }
    }
}

/// Available commit as a percentage of the limit.
fn commit_percent(commit: Option<Commit>) -> Option<u64> {
    commit.map(|commit| commit.available.saturating_mul(100) / commit.limit.max(1))
}

/// The state one reading moves `current` to.
pub fn next(rules: Rules, current: State, low: bool, reading: &Reading) -> State {
    let available = reading.available;
    let commit = commit_percent(reading.commit);
    let commit_under = |percent: u64| commit.is_some_and(|have| have < percent);
    let commit_at = |percent: u64| commit.is_none_or(|have| have >= percent);
    match rules {
        Rules::Windows => {
            // The OS's own load when the reading has it, as today's `memory_tight` reads it;
            // worked out from the bytes only when it does not.
            let load = reading.load.map(u64::from).unwrap_or_else(|| {
                100 - (available.saturating_mul(100) / reading.total.max(1)).min(100)
            });
            let critical = low || available < 256 * MB || commit_under(5);
            let pressure = load >= 90 || commit_under(10);
            match current {
                State::Calm if critical => State::Critical,
                State::Calm if pressure => State::Pressure,
                State::Calm => State::Calm,
                State::Pressure if critical => State::Critical,
                State::Pressure if load <= 85 && commit_at(15) => State::Calm,
                State::Pressure => State::Pressure,
                State::Critical if !low && available >= 512 * MB && commit_at(8) => State::Pressure,
                State::Critical => State::Critical,
            }
        }
        Rules::Linux => {
            let (some, full) = match reading.level {
                Some(OsLevel::Psi { some, full }) => (some, full),
                _ => (0.0, 0.0),
            };
            let share = available.saturating_mul(100) / reading.total.max(1);
            let critical = available < 256 * MB || full >= 10.0 || commit_under(5);
            let pressure = share < 10 || some >= 20.0 || commit_under(10);
            match current {
                State::Calm if critical => State::Critical,
                State::Calm if pressure => State::Pressure,
                State::Calm => State::Calm,
                State::Pressure if critical => State::Critical,
                State::Pressure if share >= 15 && some < 10.0 && commit_at(15) => State::Calm,
                State::Pressure => State::Pressure,
                State::Critical if available >= 512 * MB && full < 10.0 && commit_at(8) => {
                    State::Pressure
                }
                State::Critical => State::Critical,
            }
        }
        Rules::Darwin => {
            let (warn, critical_level, status) = match reading.level {
                Some(OsLevel::Darwin {
                    warn,
                    critical,
                    status,
                }) => (warn, critical, status),
                _ => (false, false, 100),
            };
            let critical = critical_level || status < 10;
            let pressure = warn || status < 25;
            match current {
                State::Calm if critical => State::Critical,
                State::Calm if pressure => State::Pressure,
                State::Calm => State::Calm,
                State::Pressure if critical => State::Critical,
                State::Pressure if !warn && status >= 30 => State::Calm,
                State::Pressure => State::Pressure,
                State::Critical if !critical_level && status >= 15 => State::Pressure,
                State::Critical => State::Critical,
            }
        }
    }
}

/// A Linux reading from `/proc/meminfo`, `vm.overcommit_memory` and `/proc/pressure/memory`:
/// the commit headroom only in mode 2.
pub fn linux_reading(meminfo: &str, overcommit: &str, pressure: Option<&str>) -> Reading {
    let field = |name: &str| -> u64 {
        meminfo
            .lines()
            .find_map(|line| {
                let rest = line.strip_prefix(name)?.strip_prefix(':')?;
                rest.split_whitespace().next()?.parse::<u64>().ok()
            })
            .unwrap_or(0)
            * 1024
    };
    let total = field("MemTotal");
    let available = field("MemAvailable");
    let commit = (overcommit.trim() == "2").then(|| {
        let limit = field("CommitLimit");
        Commit {
            limit,
            available: limit.saturating_sub(field("Committed_AS")),
        }
    });
    let level = pressure.map(|text| {
        let avg10 = |kind: &str| -> f32 {
            text.lines()
                .find(|line| line.starts_with(kind))
                .and_then(|line| {
                    line.split_whitespace()
                        .find_map(|part| part.strip_prefix("avg10="))
                        .and_then(|value| value.parse().ok())
                })
                .unwrap_or(0.0)
        };
        OsLevel::Psi {
            some: avg10("some"),
            full: avg10("full"),
        }
    });
    Reading {
        total,
        available,
        load: None,
        commit,
        level,
    }
}
