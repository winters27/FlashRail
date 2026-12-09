//! Keeps Windows awake during active recording parts using `PowerCreateRequest` / `PowerSetRequest`
//! (`PowerRequestExecutionRequired`) without any module-global static state (`PartsLive` lives on
//! `Core::recording`).

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

/// Shared live-part counter held on `Core::recording`.
#[derive(Debug, Default)]
pub struct PartsLive(AtomicU32);

impl PartsLive {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn count(&self) -> u32 {
        self.0.load(Ordering::SeqCst)
    }

    pub fn enter(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }

    pub fn leave(&self) {
        let _ = self
            .0
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |v| v.checked_sub(1));
    }
}

/// Windows execution power request active while parts are running.
pub struct Awake {
    #[cfg(windows)]
    request: Option<isize>,
    pub set: bool,
}

impl Default for Awake {
    fn default() -> Self {
        Self::new()
    }
}

impl Awake {
    pub fn new() -> Self {
        Self {
            #[cfg(windows)]
            request: create_execution_request(),
            set: false,
        }
    }

    pub fn has_request(&self) -> bool {
        #[cfg(windows)]
        {
            self.request.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }

    pub fn part_started(&mut self, parts_live: &PartsLive) {
        parts_live.enter();
        if !self.set {
            #[cfg(windows)]
            if let Some(h) = self.request {
                use windows::Win32::Foundation::HANDLE;
                use windows::Win32::System::Power::{PowerRequestExecutionRequired, PowerSetRequest};
                let ok = unsafe {
                    PowerSetRequest(HANDLE(h as *mut core::ffi::c_void), PowerRequestExecutionRequired)
                }
                .is_ok();
                self.set = ok;
            }
        }
    }

    pub fn part_ended(&mut self, parts_live: &PartsLive) {
        parts_live.leave();
        if self.set && parts_live.count() == 0 {
            #[cfg(windows)]
            if let Some(h) = self.request {
                use windows::Win32::Foundation::HANDLE;
                use windows::Win32::System::Power::{PowerClearRequest, PowerRequestExecutionRequired};
                let _ = unsafe {
                    PowerClearRequest(HANDLE(h as *mut core::ffi::c_void), PowerRequestExecutionRequired)
                };
            }
            self.set = false;
        }
    }
}

impl Drop for Awake {
    fn drop(&mut self) {
        #[cfg(windows)]
        if let Some(h) = self.request.take() {
            use windows::Win32::Foundation::{CloseHandle, HANDLE};
            use windows::Win32::System::Power::{PowerClearRequest, PowerRequestExecutionRequired};
            let handle = HANDLE(h as *mut core::ffi::c_void);
            if self.set {
                let _ = unsafe { PowerClearRequest(handle, PowerRequestExecutionRequired) };
                self.set = false;
            }
            let _ = unsafe { CloseHandle(handle) };
        }
    }
}

#[cfg(windows)]
fn create_execution_request() -> Option<isize> {
    use windows::core::PWSTR;
    use windows::Win32::System::Power::PowerCreateRequest;
    use windows::Win32::System::Threading::{
        POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0,
    };
    const POWER_REQUEST_CONTEXT_VERSION: u32 = 0;

    let mut reason: Vec<u16> = "FlashRail screen recording in progress\0"
        .encode_utf16()
        .collect();
    let ctx = REASON_CONTEXT {
        Version: POWER_REQUEST_CONTEXT_VERSION,
        Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
        Reason: REASON_CONTEXT_0 {
            SimpleReasonString: PWSTR(reason.as_mut_ptr()),
        },
    };
    unsafe { PowerCreateRequest(&ctx) }
        .ok()
        .map(|h| h.0 as isize)
}

/// Holds execution sleep suppression for a bounded test window or cleanup grace period.
pub fn hold_sleep_for_part(duration: Duration) {
    let start = Instant::now();
    while start.elapsed() < duration {
        let left = duration.saturating_sub(start.elapsed());
        std::thread::sleep(left.min(Duration::from_millis(25)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn part_holds_and_releases_power_request_cleanly() {
        let live = PartsLive::new();
        let mut awake = Awake::new();
        awake.part_started(&live);
        assert_eq!(live.count(), 1);
        #[cfg(windows)]
        assert!(awake.has_request() && awake.set);
        let at = Instant::now();
        hold_sleep_for_part(Duration::from_millis(40));
        assert!(at.elapsed() >= Duration::from_millis(35));
        awake.part_ended(&live);
        assert_eq!(live.count(), 0);
        assert!(!awake.set);
        awake.part_started(&live);
        assert_eq!(live.count(), 1);
        awake.part_ended(&live);
        assert_eq!(live.count(), 0);
    }
}
