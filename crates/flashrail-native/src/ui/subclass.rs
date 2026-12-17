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
//! - **Another window in front while the launcher is on the screen**, from a
//!   foreground hook held only while the window is shown (armed and let go at
//!   `WM_WINDOWPOSCHANGED`): a launcher that is up but not the active window of
//!   its thread hears no activation message as the keyboard goes elsewhere, so
//!   the hook's word is stamped and posted the same way, once the launcher is
//!   seen to be shown and not in front. The summon asks the same question once
//!   its window is up ([`hear_front`]), for a foreground that never moved to it.
//!   Every loss reaches the blur guard by this one route.
//! - **The keyboard back**, at `WM_ACTIVATE` with an active `wParam`: the
//!   brain is told, so work a launcher kept up away from the keyboard let go of
//!   resumes.
//! - **`WM_SYSCHAR`** is answered here and goes no further. GPUI has no arm
//!   for it and would hand it to `DefWindowProc`, which beeps, or opens the
//!   window menu, for an Alt chord nothing handled.
//! - **A new size or scale**, at `WM_SIZE`: the glass under the page
//!   (`host_backdrop`) is reshaped to the window, including its corner.
//! - **The window's end**, at `WM_NCDESTROY`: the drain is told, the glass
//!   is let go, the foreground hook with it, and the subclass removes itself
//!   and frees what it held.
//!
//! Everything else goes straight on to the next procedure.

use std::cell::Cell;
use std::sync::{Arc, OnceLock};

use windows::core::w;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible, PostMessageW,
    RegisterWindowMessageW, EVENT_SYSTEM_FOREGROUND, SWP_HIDEWINDOW, SWP_SHOWWINDOW, WA_INACTIVE,
    WINDOWPOS, WINEVENT_OUTOFCONTEXT, WM_ACTIVATE, WM_ACTIVATEAPP, WM_NCDESTROY, WM_SIZE,
    WM_SYSCHAR, WM_WINDOWPOSCHANGED,
};

use crate::shell::{Command, Sender};
use crate::ui::brain::Brain;
use crate::ui::leaving::Acts;

/// Tells this subclass apart from the brain's on the same window.
const ID: usize = 0x5113;

thread_local! {
    /// The launcher the foreground hook speaks for, while one is shown: the hook's callback has
    /// no data of its own.
    static WATCHED: Cell<isize> = const { Cell::new(0) };
}

/// What the procedure reaches, through the subclass's own data.
struct Held {
    send: Sender,
    brain: Arc<dyn Brain>,
    acts: Acts,
    /// The foreground hook, held from the window being shown to its being hidden.
    watch: Cell<Option<HWINEVENTHOOK>>,
}

impl Held {
    /// The launcher `hwnd` lost the keyboard: the dismissal count and who took it, as they are
    /// now, posted to the drain.
    fn lost(&self, hwnd: HWND) {
        let stamp = self.brain.stamp();
        let taken = !self.acts.leaving(hwnd, stamp).by_the_person();
        self.send.send(Command::Blur { stamp, taken });
    }

    /// The window in front may have changed: a launcher `hwnd` that is shown with another
    /// program's window in front has lost the keyboard, said or not; one in front without being
    /// the active window of its thread takes the keyboard.
    fn heard_front(&self, hwnd: HWND) {
        // SAFETY: reads of this window and of the window in front.
        let (shown, front) = unsafe { (IsWindowVisible(hwnd).as_bool(), GetForegroundWindow()) };
        if !shown {
            return;
        }
        if front == hwnd {
            flashrail_core::summon::take_the_keyboard_in_front(hwnd);
        } else if !is_own_window(front) {
            self.lost(hwnd);
        }
    }

    /// `hwnd` was shown or hidden by `pos`: the foreground hook is held exactly while it is up.
    fn placed(&self, hwnd: HWND, pos: &WINDOWPOS) {
        if pos.flags.0 & SWP_SHOWWINDOW.0 != 0 {
            self.watch(hwnd);
        } else if pos.flags.0 & SWP_HIDEWINDOW.0 != 0 {
            self.unwatch();
        }
    }

    fn watch(&self, hwnd: HWND) {
        if self.watch.get().is_some() {
            return;
        }
        WATCHED.set(hwnd.0 as isize);
        // SAFETY: an out-of-context hook on this thread, which pumps messages; `unwatch` removes
        // it, and the window's end does.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(front_changed),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        if hook.is_invalid() {
            flashrail_core::say!(
                "the launcher's foreground hook could not be set; it hears of a lost keyboard \
                 only from its own messages"
            );
            return;
        }
        self.watch.set(Some(hook));
    }

    fn unwatch(&self) {
        if let Some(hook) = self.watch.take() {
            // SAFETY: removes the hook `watch` set.
            let _ = unsafe { UnhookWinEvent(hook) };
        }
        WATCHED.set(0);
    }
}

/// Whether `window` belongs to this process: its tray menu, the capture overlay, any window
/// Flashrail made. No window (nothing in front) belongs to nobody.
pub(crate) fn is_own_window(window: HWND) -> bool {
    if window.0.is_null() {
        return false;
    }
    let mut owner = 0u32;
    // SAFETY: a read of the window's process id into a local; a window that has gone leaves 0.
    unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
    // SAFETY: takes nothing and returns this process's id.
    owner != 0 && owner == unsafe { GetCurrentProcessId() }
}

/// The message the launcher `raw` reads as "look at the window in front": the hook's, and the
/// summon's own once its window is up.
fn front_message() -> u32 {
    static MESSAGE: OnceLock<u32> = OnceLock::new();
    // SAFETY: registers, or finds, a message by a constant name.
    *MESSAGE.get_or_init(|| unsafe { RegisterWindowMessageW(w!("FlashrailLauncherFront")) })
}

/// Asks the launcher `raw` to look at the window in front, after whatever it is handling now: a
/// launcher shown without it has lost the keyboard, as any other loss. Any thread.
pub fn hear_front(raw: isize) {
    // SAFETY: posts to a window handle; one that has gone fails, which is nothing to do.
    let _ = unsafe {
        PostMessageW(
            Some(HWND(raw as *mut core::ffi::c_void)),
            front_message(),
            WPARAM(0),
            LPARAM(0),
        )
    };
}

unsafe extern "system" fn front_changed(
    _hook: HWINEVENTHOOK,
    _event: u32,
    front: HWND,
    _object: i32,
    _child: i32,
    _thread: u32,
    _time: u32,
) {
    crate::ui::guard::guard("the launcher's foreground hook", || {
        let launcher = WATCHED.get();
        if launcher != 0 && front.0 as isize != launcher && !is_own_window(front) {
            hear_front(launcher);
        }
    });
}

/// Installs the subclass on the launcher's window `hwnd`, and answers whether it took.
///
/// Called on the thread that owns the window, which `SetWindowSubclass` requires.
pub fn install(hwnd: isize, send: Sender, brain: Arc<dyn Brain>) -> bool {
    let held = Box::into_raw(Box::new(Held {
        send,
        brain,
        acts: Acts::default(),
        watch: Cell::new(None),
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
            WM_ACTIVATE => {
                held.brain.regained();
                held.acts.saw(message, wparam.0, || held.brain.stamp());
            }
            WM_ACTIVATEAPP if is_app_deactivation(wparam.0) => held.lost(hwnd),
            // SAFETY: a WM_WINDOWPOSCHANGED's lParam points at the WINDOWPOS it describes.
            WM_WINDOWPOSCHANGED => held.placed(hwnd, unsafe { &*(lparam.0 as *const WINDOWPOS) }),
            WM_SIZE => crate::ui::host_backdrop::resized(hwnd.0 as isize),
            // Answered: nothing below this window acts on an Alt character.
            WM_SYSCHAR => return LRESULT(0),
            front if front == front_message() => {
                held.heard_front(hwnd);
                return LRESULT(0);
            }
            WM_NCDESTROY => {
                held.unwatch();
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
