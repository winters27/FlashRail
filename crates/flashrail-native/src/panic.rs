//! The app's panic hook.
//!
//! Every panic is written to the log and the crash file first, waiting at
//! most 100 ms for the log, so a panic while the log is held still ends the
//! process rather than waiting on it. A panic on the UI thread outside every
//! guarded callback has nothing left to catch it before it unwinds through
//! GPUI's frames, so the hook closes the log and ends the process with 101,
//! which the supervisor answers with a fresh app. Inside a guard, the guard
//! takes it; on any other thread, the thread's own catch does.

use std::thread::ThreadId;
use std::time::Duration;

/// How long the hook waits for the log.
pub const LOG_BOUND: Duration = Duration::from_millis(100);

/// Whether a panic on `thread`, inside `depth` guards, ends the process here.
pub fn ends_here(thread: ThreadId, ui: ThreadId, depth: u32) -> bool {
    thread == ui && depth == 0
}

/// Installs the hook, after whatever hook was there. `ui` is the UI thread.
pub fn install(ui: ThreadId) {
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        previous(info);
        flashrail_core::log::record_panic(info, LOG_BOUND);
        if ends_here(std::thread::current().id(), ui, crate::ui::guard::depth()) {
            flashrail_core::log::close();
            flashrail_supervisor::self_exit(flashrail_supervisor::code::PANIC);
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_ui_thread_panic_outside_every_guard_ends_the_process_here() {
        let ui = std::thread::current().id();
        let other = std::thread::spawn(|| std::thread::current().id())
            .join()
            .expect("the thread");
        assert!(ends_here(ui, ui, 0));
        assert!(!ends_here(ui, ui, 1), "a guard takes it");
        assert!(!ends_here(other, ui, 0), "the thread's own catch takes it");
    }
}
