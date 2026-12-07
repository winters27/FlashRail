//! Windows in-page mapping fault handler (design 9, revision 6 3.12): a process-wide vectored
//! exception handler matching `EXCEPTION_IN_PAGE_ERROR` against up to 256 lock-free registered
//! mapped ranges, recording `(range_id, ntstatus)` into an atomic breadcrumb.

use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::OnceLock;

use windows::Win32::Foundation::EXCEPTION_IN_PAGE_ERROR;
use windows::Win32::System::Diagnostics::Debug::{
    AddVectoredExceptionHandler, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};

use crate::platform::{MappingFaults, RangeId};

/// Maximum simultaneously registered mapped ranges (design 9, revision 6 3.12).
pub const MAX_RANGES: usize = 256;

struct RangeSlot {
    id: AtomicU32,
    start: AtomicUsize,
    end: AtomicUsize,
}

impl RangeSlot {
    const fn empty() -> Self {
        Self {
            id: AtomicU32::new(0),
            start: AtomicUsize::new(0),
            end: AtomicUsize::new(0),
        }
    }
}

static SLOTS: [RangeSlot; MAX_RANGES] = [const { RangeSlot::empty() }; MAX_RANGES];
static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static BREADCRUMB_ID: AtomicU32 = AtomicU32::new(0);
static BREADCRUMB_STATUS: AtomicU32 = AtomicU32::new(0);
static INSTALLED: OnceLock<()> = OnceLock::new();

/// Installs the vectored exception handler once per process.
fn ensure_handler_installed() {
    INSTALLED.get_or_init(|| {
        // SAFETY: `in_page_handler` uses only lock-free atomic loads/stores and returns
        // `EXCEPTION_CONTINUE_SEARCH`.
        unsafe {
            let _ = AddVectoredExceptionHandler(1, Some(in_page_handler));
        }
    });
}

/// Checks whether `addr` falls inside a registered mapped range; if so, writes `(id, status)` to
/// the process-wide breadcrumb and returns `Some(id)`.
pub fn record_fault_for_address(addr: usize, status: u32) -> Option<RangeId> {
    for slot in &SLOTS {
        let id = slot.id.load(Ordering::Acquire);
        if id == 0 {
            continue;
        }
        let start = slot.start.load(Ordering::Relaxed);
        let end = slot.end.load(Ordering::Relaxed);
        if addr >= start && addr < end {
            // Re-check id to avoid racing with a concurrent clear/reuse.
            if slot.id.load(Ordering::Acquire) == id {
                BREADCRUMB_STATUS.store(status, Ordering::Relaxed);
                BREADCRUMB_ID.store(id, Ordering::Release);
                return Some(id);
            }
        }
    }
    None
}

unsafe extern "system" fn in_page_handler(info: *mut EXCEPTION_POINTERS) -> i32 {
    if info.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    let record = (*info).ExceptionRecord;
    if record.is_null() {
        return EXCEPTION_CONTINUE_SEARCH;
    }
    if (*record).ExceptionCode == EXCEPTION_IN_PAGE_ERROR && (*record).NumberParameters >= 3 {
        let fault_addr = (*record).ExceptionInformation[1];
        let ntstatus = (*record).ExceptionInformation[2] as u32;
        let _ = record_fault_for_address(fault_addr, ntstatus);
    }
    EXCEPTION_CONTINUE_SEARCH
}

/// Windows `MappingFaults` registrar backed by the 256-slot lock-free table and VEH.
#[derive(Debug, Default)]
pub struct WinMappingFaults {
    /// Range ids registered by this instance, cleared automatically on `Drop`.
    owned: Vec<RangeId>,
}

impl WinMappingFaults {
    pub fn new() -> Self {
        ensure_handler_installed();
        Self { owned: Vec::new() }
    }

    /// Clears the global breadcrumb (used between independent tests or after handling a fault).
    pub fn clear_breadcrumb() {
        BREADCRUMB_ID.store(0, Ordering::Release);
        BREADCRUMB_STATUS.store(0, Ordering::Relaxed);
    }

    /// Reads the current breadcrumb without needing a `WinMappingFaults` handle.
    pub fn last_breadcrumb() -> Option<(RangeId, u32)> {
        let id = BREADCRUMB_ID.load(Ordering::Acquire);
        if id == 0 {
            None
        } else {
            Some((id, BREADCRUMB_STATUS.load(Ordering::Relaxed)))
        }
    }
}

impl MappingFaults for WinMappingFaults {
    fn register(&mut self, start: usize, len: usize) -> Option<RangeId> {
        ensure_handler_installed();
        if len == 0 {
            return None;
        }
        let end = start.checked_add(len)?;
        // Allocate a non-zero id (skip 0 on wrap-around).
        let id = loop {
            let candidate = NEXT_ID.fetch_add(1, Ordering::Relaxed);
            if candidate != 0 {
                break candidate;
            }
        };
        for slot in &SLOTS {
            if slot
                .id
                .compare_exchange(0, u32::MAX, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                slot.start.store(start, Ordering::Relaxed);
                slot.end.store(end, Ordering::Relaxed);
                slot.id.store(id, Ordering::Release);
                self.owned.push(id);
                return Some(id);
            }
        }
        None
    }

    fn clear(&mut self, range: RangeId) {
        if range == 0 {
            return;
        }
        for slot in &SLOTS {
            if slot.id.load(Ordering::Acquire) == range {
                slot.start.store(0, Ordering::Relaxed);
                slot.end.store(0, Ordering::Relaxed);
                slot.id.store(0, Ordering::Release);
                break;
            }
        }
        if BREADCRUMB_ID.load(Ordering::Acquire) == range {
            BREADCRUMB_ID.store(0, Ordering::Release);
        }
        self.owned.retain(|&id| id != range);
    }

    fn breadcrumb(&self) -> Option<(RangeId, u32)> {
        Self::last_breadcrumb()
    }
}

impl Drop for WinMappingFaults {
    fn drop(&mut self) {
        let owned = std::mem::take(&mut self.owned);
        for id in owned {
            self.clear(id);
        }
    }
}
