//! Reference-counted Win32 handles per volume (design 3.7, 8, platform m3).
//!
//! Every handle opened on a volume (root handles, listing handles, extents/bus probe handles,
//! extent disk handles) is tracked in that volume's [`VolumeHandles`] slot:
//! - Opening or borrowing a handle takes a count; once a drain starts (`query-remove`,
//!   `remove-pending`, `remove-complete`, `GUID_IO_VOLUME_LOCK`, `GUID_IO_VOLUME_DISMOUNT`), new
//!   counts are refused immediately (`ERROR_NOT_READY`).
//! - [`VolumeHandles::drain`] calls `CancelIoEx` on every live handle in the slot, waits up to
//!   the caller's deadline (1 s) for active guards to drop and close their handles, and reports
//!   whether the slot drained cleanly.
//! - [`VolumeHandles::reopen`] clears the draining state after a failed remove, unlock, mount, or
//!   re-derivation past 5 s.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, ERROR_NOT_READY, HANDLE};
use windows::Win32::System::IO::CancelIoEx;

/// Outcome of draining a volume's counted handles.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrainOutcome {
    /// True when every active handle and operation count reached zero before the timeout.
    pub drained: bool,
    /// Number of still-outstanding handles or operations when the drain returned.
    pub remaining: usize,
    /// Number of real OS handles on which `CancelIoEx` was issued.
    pub cancelled: usize,
}

struct TrackedHandle {
    token: u64,
    /// Raw OS handle value (`0` for synthetic test handles).
    raw: isize,
}

struct Inner {
    draining: bool,
    next_token: u64,
    active_ops: usize,
    handles: Vec<TrackedHandle>,
}

/// Per-volume counted handle pool.
pub struct VolumeHandles {
    inner: Mutex<Inner>,
    idle: Condvar,
}

impl Default for VolumeHandles {
    fn default() -> Self {
        Self::new()
    }
}

impl VolumeHandles {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(Inner {
                draining: false,
                next_token: 1,
                active_ops: 0,
                handles: Vec::new(),
            }),
            idle: Condvar::new(),
        }
    }

    /// Whether the slot is currently draining (refusing new handles/operations).
    pub fn is_draining(&self) -> bool {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).draining
    }

    /// Number of currently tracked handles plus active borrowed operations.
    pub fn active_count(&self) -> usize {
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.handles.len() + g.active_ops
    }

    /// Registers a real OS `HANDLE` in this volume slot. If the slot is already draining, closes
    /// `handle` immediately and returns `Err(ERROR_NOT_READY.0)`.
    pub fn register(self: &Arc<Self>, handle: HANDLE) -> Result<CountedHandle, u32> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.draining {
            drop(g);
            if !handle.is_invalid() && !handle.0.is_null() {
                // SAFETY: caller transferred ownership of `handle` to `register`.
                unsafe {
                    let _ = CloseHandle(handle);
                }
            }
            return Err(ERROR_NOT_READY.0);
        }
        let token = g.next_token;
        g.next_token = g.next_token.wrapping_add(1).max(1);
        let raw = handle.0 as isize;
        g.handles.push(TrackedHandle { token, raw });
        Ok(CountedHandle {
            pool: Arc::clone(self),
            token,
            raw,
            closed: false,
        })
    }

    /// Registers a synthetic (non-OS) handle for deterministic unit tests of drain/reopen.
    pub fn register_synthetic(self: &Arc<Self>) -> Result<CountedHandle, u32> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.draining {
            return Err(ERROR_NOT_READY.0);
        }
        let token = g.next_token;
        g.next_token = g.next_token.wrapping_add(1).max(1);
        g.handles.push(TrackedHandle { token, raw: 0 });
        Ok(CountedHandle {
            pool: Arc::clone(self),
            token,
            raw: 0,
            closed: false,
        })
    }

    /// Borrows an operation count without opening a new handle (e.g., while reading through a
    /// kept root handle). Refuses if draining.
    pub fn acquire_op(self: &Arc<Self>) -> Result<OpGuard, u32> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if g.draining {
            return Err(ERROR_NOT_READY.0);
        }
        g.active_ops += 1;
        Ok(OpGuard {
            pool: Arc::clone(self),
        })
    }

    /// Cancels I/O on a single tracked handle (used when an abandonable probe hits its 2 s
    /// deadline, platform m3).
    pub fn cancel_handle(handle: HANDLE) {
        if !handle.is_invalid() && !handle.0.is_null() {
            // SAFETY: `CancelIoEx` with `None` cancels all pending I/O issued on `handle`.
            unsafe {
                let _ = CancelIoEx(handle, None);
            }
        }
    }

    /// Drains the slot: refuses new counts, issues `CancelIoEx` on every tracked OS handle, and
    /// waits up to `timeout` for all handles and operation counts to release.
    pub fn drain(&self, timeout: Duration) -> DrainOutcome {
        let to_cancel: Vec<isize> = {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.draining = true;
            g.handles
                .iter()
                .filter(|h| h.raw != 0)
                .map(|h| h.raw)
                .collect()
        };
        let cancelled = to_cancel.len();
        for raw in to_cancel {
            Self::cancel_handle(HANDLE(raw as *mut core::ffi::c_void));
        }

        let deadline = Instant::now() + timeout;
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let rem = g.handles.len() + g.active_ops;
            if rem == 0 {
                return DrainOutcome {
                    drained: true,
                    remaining: 0,
                    cancelled,
                };
            }
            let now = Instant::now();
            if now >= deadline {
                return DrainOutcome {
                    drained: false,
                    remaining: rem,
                    cancelled,
                };
            }
            let wait = deadline.saturating_duration_since(now);
            let (next, _) = self
                .idle
                .wait_timeout(g, wait)
                .unwrap_or_else(|e| e.into_inner());
            g = next;
        }
    }

    /// Re-enables handle acquisition after a drain was reversed or the volume returned.
    pub fn reopen(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.draining = false;
    }

    fn release_handle(&self, token: u64, raw: isize) {
        // Close the OS handle outside the mutex so a slow driver close never stalls drain callers.
        if raw != 0 {
            // SAFETY: `CountedHandle` owns this handle exclusively and calls `release_handle` once.
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut core::ffi::c_void));
            }
        }
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(pos) = g.handles.iter().position(|h| h.token == token) {
            g.handles.swap_remove(pos);
        }
        if g.handles.is_empty() && g.active_ops == 0 {
            self.idle.notify_all();
        }
    }

    fn release_op(&self) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.active_ops = g.active_ops.saturating_sub(1);
        if g.handles.is_empty() && g.active_ops == 0 {
            self.idle.notify_all();
        }
    }
}

/// Owned, reference-counted OS handle belonging to a [`VolumeHandles`] slot.
pub struct CountedHandle {
    pool: Arc<VolumeHandles>,
    token: u64,
    raw: isize,
    closed: bool,
}

// SAFETY: Win32 file/volume handles are kernel handles safe to transfer across threads; `Drop`
// closes the handle exactly once.
unsafe impl Send for CountedHandle {}
unsafe impl Sync for CountedHandle {}

impl CountedHandle {
    /// Raw Win32 `HANDLE`. Valid for the lifetime of this guard.
    pub fn raw(&self) -> HANDLE {
        HANDLE(self.raw as *mut core::ffi::c_void)
    }

    /// Cancels all pending overlapped I/O on this handle.
    pub fn cancel_io(&self) {
        if self.raw != 0 {
            VolumeHandles::cancel_handle(self.raw());
        }
    }

    /// Explicitly closes and releases this handle now.
    pub fn close(mut self) {
        if !self.closed {
            self.closed = true;
            self.pool.release_handle(self.token, self.raw);
        }
    }
}

impl Drop for CountedHandle {
    fn drop(&mut self) {
        if !self.closed {
            self.closed = true;
            self.pool.release_handle(self.token, self.raw);
        }
    }
}

/// Active operation count guard on a [`VolumeHandles`] slot.
pub struct OpGuard {
    pool: Arc<VolumeHandles>,
}

impl Drop for OpGuard {
    fn drop(&mut self) {
        self.pool.release_op();
    }
}
