//! The launcher window's one subclass: what Flashrail hears before GPUI does.
//!
//! - **The loss of the keyboard**, at `WM_ACTIVATE` with `WA_INACTIVE`: the
//!   dismissal count is stamped at that moment and posted to the drain, which
//!   runs the blur guard between GPUI's updates. GPUI's own activation
//!   callback runs later, on its executor, by which time a dismissal may
//!   already have moved the count on. Who took it, a person or a program by
//!   itself, is read at the same moment (`leaving`).
//! - **The keyboard leaving this thread's windows for another thread's**, at
//!   `WM_ACTIVATEAPP` with a false `wParam`: stamped and posted the same way.
//!   When one of Flashrail's own windows (the tray menu's owner) had the
//!   keyboard, the launcher was already inactive and gets no `WM_ACTIVATE`
//!   as the person goes on to another program; this is how it hears of it.
//!   A direct loss posts both: the second finds the launcher hidden, or a
//!   stamp a dismissal has moved past; with dismissal off, a launcher
//!   already folded.
//! - **`WM_SYSCHAR`** is answered here and goes no further. GPUI has no arm
//!   for it and would hand it to `DefWindowProc`, which beeps, or opens the
//!   window menu, for an Alt chord nothing handled.
//! - **A new size or scale**, at `WM_SIZE`: the glass under the page
//!   (`host_backdrop`) is reshaped to the window, including its corner.
//! - **The window's end**, at `WM_NCDESTROY`: the drain is told, the glass
//!   is let go, and the subclass removes itself and frees what it held.
//!
//! Everything else goes straight on to the next procedure.

use std::sync::Arc;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    WA_INACTIVE, WM_ACTIVATE, WM_ACTIVATEAPP, WM_NCDESTROY, WM_SIZE, WM_SYSCHAR,
};

use crate::shell::{Command, Sender};
use crate::ui::brain::Brain;
use crate::ui::leaving::Acts;

/// Tells this subclass apart from the brain's on the same window.
const ID: usize = 0x5113;

/// What the procedure reaches, through the subclass's own data.
struct Held {
    send: Sender,
    brain: Arc<dyn Brain>,
    acts: Acts,
}

impl Held {
    /// The launcher `hwnd` lost the keyboard: the dismissal count and who took it, as they are
    /// now, posted to the drain.
    fn lost(&self, hwnd: HWND) {
        let stamp = self.brain.stamp();
        let taken = !self.acts.leaving(hwnd, stamp).by_the_person();
        self.send.send(Command::Blur { stamp, taken });
    }
}

/// Installs the subclass on the launcher's window `hwnd`, and answers whether it took.
///
/// Called on the thread that owns the window, which `SetWindowSubclass` requires.
pub fn install(hwnd: isize, send: Sender, brain: Arc<dyn Brain>) -> bool {
    let held = Box::into_raw(Box::new(Held {
        send,
        brain,
        acts: Acts::default(),
    }));
    // SAFETY: a window of this process on this thread; the data is a leaked
    // box the procedure frees at WM_NCDESTROY, and installing under one id
    // twice replaces the first.
    let installed = unsafe {
        SetWindowSubclass(
            HWND(hwnd as *mut core::ffi::c_void),
            Some(procedure),
            ID,
            held as usize,
        )
    }
    .as_bool();
    if !installed {
        // SAFETY: the box was never handed over, so it is still this function's.
        drop(unsafe { Box::from_raw(held) });
        flashrail_core::say!("the launcher's subclass could not be installed");
    }
    installed
}

/// Whether a `WM_ACTIVATE`'s `wParam` says the window is losing the keyboard.
pub fn is_deactivation(wparam: usize) -> bool {
    (wparam & 0xFFFF) as u32 == WA_INACTIVE
}

/// Whether a `WM_ACTIVATEAPP`'s `wParam` says this thread's windows are losing the keyboard to
/// another thread's.
pub fn is_app_deactivation(wparam: usize) -> bool {
    wparam == 0
}

unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    data: usize,
) -> LRESULT {
    crate::ui::guard::guard("the launcher's subclass", || {
        // SAFETY: `install` set the data to a live `Held`, which only
        // WM_NCDESTROY below frees, after its last use.
        let held = unsafe { &*(data as *const Held) };
        match message {
            WM_ACTIVATE if is_deactivation(wparam.0) => held.lost(hwnd),
            WM_ACTIVATEAPP if is_app_deactivation(wparam.0) => held.lost(hwnd),
            WM_SIZE => crate::ui::host_backdrop::resized(hwnd.0 as isize),
            // Answered: nothing below this window acts on an Alt character.
            WM_SYSCHAR => return LRESULT(0),
            WM_NCDESTROY => {
                crate::ui::host_backdrop::detach(hwnd.0 as isize);
                held.send.send(Command::Destroyed {
                    hwnd: hwnd.0 as isize,
                });
                // SAFETY: removing this subclass from the window it was installed on.
                let _ = unsafe { RemoveWindowSubclass(hwnd, Some(procedure), ID) };
                // SAFETY: the subclass is gone, so nothing reaches `held` again.
                drop(unsafe { Box::from_raw(data as *mut Held) });
            }
            _ => held.acts.saw(message, wparam.0, || held.brain.stamp()),
        }
        // SAFETY: the arguments are the ones Windows handed in, unchanged.
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    })
}

#[cfg(test)]
mod tests {
    use super::is_deactivation;

    #[test]
    fn inactive_is_a_deactivation_whatever_the_high_word() {
        assert!(is_deactivation(0));
        assert!(is_deactivation(0x0001_0000));
    }

    #[test]
    fn a_false_activateapp_is_the_app_losing_the_keyboard() {
        assert!(super::is_app_deactivation(0));
        assert!(!super::is_app_deactivation(1));
    }

    #[test]
    fn active_and_click_active_are_not() {
        assert!(!is_deactivation(1));
        assert!(!is_deactivation(2));
    }
}
