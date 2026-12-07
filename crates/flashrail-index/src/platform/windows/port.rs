//! Windows I/O completion port for `flashrail-index` (design 9, 12.2): binds overlapped volume
//! handles, accepts cross-thread wake packets (`PostQueuedCompletionStatus`), and supports
//! alertable waits (`GetQueuedCompletionStatusEx(..., true)`) so the single waitable retry timer's
//! APC routine wakes the port thread with `WAIT_IO_COMPLETION` (192).

use std::sync::Arc;

use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ABANDONED_WAIT_0, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_IO_COMPLETION, WAIT_TIMEOUT,
};
use windows::Win32::System::IO::{
    CreateIoCompletionPort, GetQueuedCompletionStatusEx, PostQueuedCompletionStatus, OVERLAPPED,
    OVERLAPPED_ENTRY,
};

/// One completed packet dequeued from a [`CompletionPort`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    pub key: usize,
    pub bytes: u32,
    pub overlapped: usize,
}

/// Outcome of one [`CompletionPort::wait`] call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WaitResult {
    /// One or more queued I/O completions or posted packets arrived.
    Packets(Vec<Packet>),
    /// An alertable wait was woken by an APC completion routine (e.g. `WinClock`'s waitable timer,
    /// code `WAIT_IO_COMPLETION` = 192).
    Apc,
    /// The wait timed out (`WAIT_TIMEOUT` = 258).
    Timeout,
    /// The port was closed or returned another Win32 error code.
    Error(u32),
}

struct PortInner {
    handle: HANDLE,
}

// SAFETY: An I/O completion port handle is thread-safe for concurrent posts and waits.
unsafe impl Send for PortInner {}
unsafe impl Sync for PortInner {}

impl Drop for PortInner {
    fn drop(&mut self) {
        if !self.handle.is_invalid() {
            // SAFETY: `PortInner` exclusively owns this IOCP handle.
            unsafe {
                let _ = CloseHandle(self.handle);
            }
        }
    }
}

/// Cloneable handle to a Windows I/O completion port.
#[derive(Clone)]
pub struct CompletionPort {
    inner: Arc<PortInner>,
}

impl CompletionPort {
    /// Creates a new I/O completion port with `concurrency` (0 = number of logical processors).
    pub fn new(concurrency: u32) -> Result<Self, u32> {
        // SAFETY: passing `INVALID_HANDLE_VALUE` creates a brand new IOCP.
        let handle = unsafe { CreateIoCompletionPort(INVALID_HANDLE_VALUE, None, 0, concurrency) }
            .map_err(|_| unsafe { GetLastError().0 })?;
        Ok(Self {
            inner: Arc::new(PortInner { handle }),
        })
    }

    /// Associates an overlapped OS handle with this completion port under `key`.
    pub fn associate(&self, file_handle: HANDLE, key: usize) -> Result<(), u32> {
        // SAFETY: `self.inner.handle` is a valid IOCP and `file_handle` is a caller-owned handle.
        unsafe { CreateIoCompletionPort(file_handle, Some(self.inner.handle), key, 0) }
            .map(|_| ())
            .map_err(|_| unsafe { GetLastError().0 })
    }

    /// Posts a user packet onto the completion port from any thread.
    pub fn post(&self, key: usize, bytes: u32, overlapped: usize) -> Result<(), u32> {
        let ov = if overlapped == 0 {
            None
        } else {
            Some(overlapped as *const OVERLAPPED)
        };
        // SAFETY: `self.inner.handle` is a valid IOCP; `PostQueuedCompletionStatus` only stores
        // the `overlapped` pointer value without dereferencing it.
        unsafe { PostQueuedCompletionStatus(self.inner.handle, bytes, key, ov) }
            .map_err(|_| unsafe { GetLastError().0 })
    }

    /// Waits up to `timeout_ms` (`u32::MAX` for infinite) for up to `max_entries` packets.
    /// Pass `alertable = true` on the main index port thread so waitable-timer APC routines run
    /// (`WAIT_IO_COMPLETION` = 192).
    pub fn wait(&self, timeout_ms: u32, max_entries: usize, alertable: bool) -> WaitResult {
        let cap = max_entries.clamp(1, 256);
        let mut entries = vec![OVERLAPPED_ENTRY::default(); cap];
        let mut removed = 0u32;
        // SAFETY: `entries` is valid writable memory of length `cap`; `removed` receives the count.
        let ok = unsafe {
            GetQueuedCompletionStatusEx(
                self.inner.handle,
                &mut entries,
                &mut removed,
                timeout_ms,
                alertable,
            )
        };
        match ok {
            Ok(()) => {
                let packets = entries[..removed as usize]
                    .iter()
                    .map(|e| Packet {
                        key: e.lpCompletionKey,
                        bytes: e.dwNumberOfBytesTransferred,
                        overlapped: e.lpOverlapped as usize,
                    })
                    .collect();
                WaitResult::Packets(packets)
            }
            Err(_) => {
                // SAFETY: immediate `GetLastError` after failed Win32 call.
                let code = unsafe { GetLastError().0 };
                if code == WAIT_IO_COMPLETION.0 {
                    WaitResult::Apc
                } else if code == WAIT_TIMEOUT.0 {
                    WaitResult::Timeout
                } else if code == ERROR_ABANDONED_WAIT_0.0 {
                    WaitResult::Error(code)
                } else {
                    WaitResult::Error(code)
                }
            }
        }
    }
}
