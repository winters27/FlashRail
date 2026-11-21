//! The right to take the foreground, handed on by name.
//!
//! The person's launch reaches the running app through two hops: the second `flashrail.exe`
//! (which the person started, so it may take the foreground) grants the right to this supervisor,
//! and this supervisor grants it to its app before the forward reaches it. Each hop names the one
//! process it grants to; a process that holds the right may hand it on until the person's next
//! input.

use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;

use crate::log;

/// Grants app `pid` the right to take the foreground, for `why`, and says what Windows answered.
pub fn grant(pid: Option<u32>, why: &str) {
    let Some(pid) = pid else {
        log::line(&format!("{why}: no app runs to hand the foreground to"));
        return;
    };
    match unsafe { AllowSetForegroundWindow(pid) } {
        Ok(()) => log::line(&format!("{why}: the foreground handed to app pid={pid}")),
        Err(e) => log::line(&format!(
            "{why}: the foreground could not be handed to app pid={pid}: {}",
            flashrail_supervisor::hresult(&e)
        )),
    }
}
