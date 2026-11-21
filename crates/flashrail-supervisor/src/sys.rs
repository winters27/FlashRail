//! Small Win32 helpers the supervisor binary shares.

use std::ffi::c_void;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{
    CloseHandle, HANDLE, WAIT_ABANDONED_0, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::SystemInformation::GetSystemTime;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, MsgWaitForMultipleObjectsEx, PeekMessageW, TranslateMessage, MSG,
    MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT,
};

/// A handle that crosses threads. Windows handles are process-wide values.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct H(pub isize);

unsafe impl Send for H {}
unsafe impl Sync for H {}

impl H {
    pub fn of(h: HANDLE) -> H {
        H(h.0 as isize)
    }
    pub fn get(self) -> HANDLE {
        HANDLE(self.0 as *mut c_void)
    }
    pub fn close(self) {
        if self.0 != 0 && self.0 != -1 {
            unsafe {
                let _ = CloseHandle(self.get());
            }
        }
    }
}

/// What woke `wait_pumping`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wake {
    /// The handle at this index was signalled (a mutex counts as acquired, abandoned or not).
    Handle(usize),
    Timeout,
    /// A thread asked for the stop path (three panics in 10 s).
    Stop,
}

/// Waits on `handles` while dispatching this thread's messages, so the forward window keeps
/// answering peers and end-session messages during every wait of the main thread.
/// `None` waits without a limit. `stop_aware` returns `Wake::Stop` once a stop is asked for.
pub fn wait_pumping(handles: &[HANDLE], timeout: Option<Duration>, stop_aware: bool) -> Wake {
    let deadline = timeout.map(|t| Instant::now() + t);
    loop {
        if stop_aware && crate::state::sup().stop_requested.load(Ordering::SeqCst) {
            return Wake::Stop;
        }
        let ms = match deadline {
            None => u32::MAX,
            Some(d) => d
                .saturating_duration_since(Instant::now())
                .as_millis()
                .min(u32::MAX as u128 - 1) as u32,
        };
        let list = if handles.is_empty() {
            None
        } else {
            Some(handles)
        };
        let r = unsafe { MsgWaitForMultipleObjectsEx(list, ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
        let n = handles.len() as u32;
        if r.0 >= WAIT_OBJECT_0.0 && r.0 < WAIT_OBJECT_0.0 + n {
            return Wake::Handle((r.0 - WAIT_OBJECT_0.0) as usize);
        }
        if r.0 >= WAIT_ABANDONED_0.0 && r.0 < WAIT_ABANDONED_0.0 + n {
            return Wake::Handle((r.0 - WAIT_ABANDONED_0.0) as usize);
        }
        if r.0 == WAIT_OBJECT_0.0 + n {
            pump();
            continue;
        }
        if r == WAIT_TIMEOUT {
            return Wake::Timeout;
        }
        // WAIT_FAILED: never spin; treat as a timeout of the remaining time.
        std::thread::sleep(Duration::from_millis(10));
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Wake::Timeout;
        }
    }
}

/// Dispatches every message waiting for this thread.
pub fn pump() {
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// The time now in UTC, `2026-11-17T10:00:00Z`.
pub fn utc_now() -> String {
    let t = unsafe { GetSystemTime() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

/// Writes `text` to `path` through a temporary file and a rename.
pub fn write_replacing(path: &std::path::Path, text: &str) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}
