//! Windows wall-clock time and the index's one waitable retry timer (design 5.1, 6.1, 9,
//! F1-D78).
//!
//! When armed, the waitable timer queues an APC completion routine onto the thread that armed it,
//! waking `CompletionPort::wait_alertable` (`GetQueuedCompletionStatusEx(..., true)`) with
//! `WAIT_IO_COMPLETION` (192). Cancelling or dropping the clock cancels and closes the timer
//! handle cleanly.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Threading::{
    CancelWaitableTimer, CreateWaitableTimerExW, SetWaitableTimerEx,
    CREATE_WAITABLE_TIMER_MANUAL_RESET, TIMER_ALL_ACCESS,
};

use crate::platform::Clock;

/// Minimum tolerable delay in milliseconds when coalescing the retry timer (design 12.2: 10%
/// tolerable delay, clamped to at least 1 ms when non-zero).
fn tolerable_delay_ms(delta_ms: u64) -> u32 {
    let tenth = delta_ms / 10;
    u32::try_from(tenth.min(u64::from(u32::MAX))).unwrap_or(u32::MAX)
}

unsafe extern "system" fn timer_apc(arg: *const c_void, _low: u32, _high: u32) {
    if !arg.is_null() {
        let fired = &*(arg as *const AtomicBool);
        fired.store(true, Ordering::Release);
    }
}

/// Windows clock plus its single reusable waitable timer.
pub struct WinClock {
    timer: Option<HANDLE>,
    armed_at: Option<u64>,
    fired: Arc<AtomicBool>,
}

// SAFETY: `HANDLE` is an OS kernel handle; `WinClock` owns it exclusively and closes it on `Drop`.
unsafe impl Send for WinClock {}

impl Default for WinClock {
    fn default() -> Self {
        Self::new()
    }
}

impl WinClock {
    /// Creates a clock with one reusable waitable timer handle (created once and reused on every
    /// arm, so no second timer handle is ever allocated).
    pub fn new() -> Self {
        // SAFETY: null security attributes and null name create a private anonymous waitable timer.
        let handle = unsafe {
            CreateWaitableTimerExW(
                None,
                None,
                CREATE_WAITABLE_TIMER_MANUAL_RESET,
                TIMER_ALL_ACCESS.0,
            )
        }
        .ok()
        .filter(|h| !h.is_invalid());
        Self {
            timer: handle,
            armed_at: None,
            fired: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Milliseconds since the Unix epoch.
    pub fn epoch_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0)
    }

    /// The deadline currently armed, if any.
    pub fn armed_at(&self) -> Option<u64> {
        self.armed_at
    }

    /// Whether the waitable timer's APC completion routine has run since the last check; clears
    /// the flag.
    pub fn take_fired(&self) -> bool {
        self.fired.swap(false, Ordering::AcqRel)
    }

    /// Arms or cancels the waitable timer with an optional explicit tolerable delay in
    /// milliseconds. When `tolerable_ms` is `None`, uses 10% of the wait duration.
    pub fn set_timer_with_tolerance(&mut self, at_ms: Option<u64>, tolerable_ms: Option<u32>) {
        self.armed_at = at_ms;
        self.fired.store(false, Ordering::Release);
        let Some(handle) = self.timer else {
            return;
        };
        let Some(target) = at_ms else {
            // SAFETY: `handle` is a valid waitable timer owned by `self`.
            unsafe {
                let _ = CancelWaitableTimer(handle);
            }
            return;
        };
        let now = Self::epoch_ms();
        let delta_ms = target.saturating_sub(now);
        // Relative time in 100-nanosecond intervals (negative value). A 0-ms delta uses -1
        // (100 ns) so Windows queues the APC immediately on the next alertable wait.
        let due_100ns: i64 = if delta_ms == 0 {
            -1
        } else {
            -(delta_ms.saturating_mul(10_000).min(i64::MAX as u64) as i64)
        };
        let tol = tolerable_ms.unwrap_or_else(|| tolerable_delay_ms(delta_ms));
        let arg = Arc::as_ptr(&self.fired) as *const c_void;
        // SAFETY: `handle` is valid; `self.fired` stays alive until `Drop` cancels and closes the
        // timer before freeing the `Arc`.
        unsafe {
            let _ = SetWaitableTimerEx(
                handle,
                &due_100ns,
                0,
                Some(timer_apc),
                Some(arg),
                None,
                tol,
            );
        }
    }
}

impl Clock for WinClock {
    fn now_ms(&self) -> u64 {
        Self::epoch_ms()
    }

    fn set_timer(&mut self, at_ms: Option<u64>) {
        self.set_timer_with_tolerance(at_ms, None);
    }
}

impl Drop for WinClock {
    fn drop(&mut self) {
        if let Some(handle) = self.timer.take() {
            // SAFETY: cancel any pending APC before closing and dropping `self.fired`.
            unsafe {
                let _ = CancelWaitableTimer(handle);
                let _ = CloseHandle(handle);
            }
        }
    }
}
