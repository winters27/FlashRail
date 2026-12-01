//! Before a rebuild and after one that failed (design 6.1): the free space it needs, the notice
//! after three refusals, and how long the next waits.

use super::build::PRESSURE_RUN;

/// Free bytes a rebuild needs for each entry: 205 of the build's own and 42.6 of its terms were
/// measured, 244 together.
pub const REBUILD_BYTES_PER_ENTRY: u64 = 245;

/// And beside them, whatever its size (design 6.1).
pub const PRECHECK_HEADROOM: u64 = 256 << 20;

/// How long the next waits after the first, the second, and every later failure in a row.
pub const REBUILD_BACKOFF_MS: [u64; 3] = [15 * 60 * 1_000, 30 * 60 * 1_000, 60 * 60 * 1_000];

/// How a rebuild ended without an install.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum End {
    /// Abandoned: the memory state was Critical.
    Memory,
    /// A caught panic, or a base that did not read back.
    Failed,
    /// The store refused it.
    Store,
}

/// What a person may be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Notice {
    DiskLow,
}

/// One unit's rebuilds. `next_rebuild_ms` is a gate: whether it is also a timer is the caller's.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RetryState {
    pub consecutive_refusals: u32,
    /// Rebuilds in a row that ended without an install, whatever ended them: the wait's length.
    pub ended: u32,
    /// Those that were a failure. Two make the next one a crawl.
    pub failures: u32,
    /// Those abandoned for memory. After one, the next runs at Pressure sizes.
    pub abandons: u32,
    pub next_rebuild_ms: Option<u64>,
    pub notice: Option<Notice>,
}

fn after(failures: u32, now_ms: u64) -> Option<u64> {
    let at = (failures.saturating_sub(1) as usize).min(REBUILD_BACKOFF_MS.len() - 1);
    Some(now_ms.saturating_add(REBUILD_BACKOFF_MS[at]))
}

impl RetryState {
    /// Whether `free` bytes hold a rebuild of `entries`. Too few is a refusal: the next waits,
    /// and the third in a row is worth a notice.
    pub fn precheck(&mut self, entries: u64, free: u64, now_ms: u64) -> bool {
        let need = entries
            .saturating_mul(REBUILD_BYTES_PER_ENTRY)
            .saturating_add(PRECHECK_HEADROOM);
        if free >= need {
            self.consecutive_refusals = 0;
            self.notice = None;
            return true;
        }
        self.consecutive_refusals = self.consecutive_refusals.saturating_add(1);
        if self.consecutive_refusals >= 3 {
            self.notice = Some(Notice::DiskLow);
        }
        self.next_rebuild_ms = after(self.consecutive_refusals, now_ms);
        false
    }

    /// A rebuild ended without an install: the next waits.
    pub fn ended(&mut self, why: End, now_ms: u64) {
        self.ended = self.ended.saturating_add(1);
        match why {
            End::Memory => self.abandons = self.abandons.saturating_add(1),
            End::Failed => self.failures = self.failures.saturating_add(1),
            End::Store => {}
        }
        self.next_rebuild_ms = after(self.ended, now_ms);
    }

    /// The run size of the next build's sorts, `full` with memory to spare.
    pub fn run_bytes(&self, full: usize) -> usize {
        if self.abandons > 0 {
            full.min(PRESSURE_RUN)
        } else {
            full
        }
    }

    /// Whether the next is a crawl, not a rebuild.
    pub fn wants_crawl(&self) -> bool {
        self.failures >= 2
    }

    /// A rebuild installed.
    pub fn installed(&mut self) {
        *self = RetryState::default();
    }

    pub fn may_rebuild(&self, now_ms: u64) -> bool {
        self.next_rebuild_ms.is_none_or(|at| now_ms >= at)
    }
}
