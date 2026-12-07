//! The tray icon's menu, until Flashrail draws its own: two items, "Open Flashrail" and "Quit Flashrail".
//!
//! A native Windows popup, shown by a hidden window of its own, on a private
//! message the drain posts, never by the drain itself: a popup menu runs a
//! modal loop until it closes, and that loop must not run inside the drain.
//! GPUI's own messages are dispatched by that loop meanwhile, so the drain
//! keeps running, and a summon that arrives while the menu is up closes it
//! first.
//!
//! The menu returns its choice directly (`TPM_RETURNCMD`), so no menu event
//! handler is installed anywhere. The owner window lives as long as the app,
//! so the menu still opens when the launcher's own window could not be made,
//! and the person can still quit.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use flashrail_core::presenter::Summon;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, EndMenu,
    GetWindowLongPtrW, PostMessageW, RegisterClassW, SetForegroundWindow, SetWindowLongPtrW,
    TrackPopupMenu, GWLP_USERDATA, MF_SEPARATOR, MF_STRING, TPM_BOTTOMALIGN, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, WINDOW_EX_STYLE, WM_APP, WM_NCDESTROY, WM_NULL, WNDCLASSW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

use crate::shell::{Command, Sender};

/// The private message that shows the menu; `lParam` carries the point.
pub const SHOW: u32 = WM_APP + 0x51;

/// The menu items' ids.
const OPEN: usize = 1;
const QUIT: usize = 2;
const SETTINGS: usize = 3;

/// What the owner's procedure reaches, through the window's own data.
struct Held {
    send: Sender,
    open: Arc<AtomicBool>,
}

/// The menu's owner: a hidden tool window that is never shown.
pub struct Owner {
    hwnd: isize,
    open: Arc<AtomicBool>,
}

impl Owner {
    /// Makes the owner window, on the UI thread. `send` is where a choice goes.
    pub fn new(send: Sender) -> Result<Owner, String> {
        let open = Arc::new(AtomicBool::new(false));
        // SAFETY: plain Win32 calls with values owned by this frame; the class
        // is this module's, its procedure defers everything it does not own,
        // and the window's data is a leaked box its WM_NCDESTROY frees.
        unsafe {
            let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let class = w!("FlashrailTrayMenuOwner");
            let description = WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            };
            // A second registration in one process fails; the class is already there.
            RegisterClassW(&description);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0),
                class,
                PCWSTR::null(),
                WS_POPUP,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .map_err(|e| e.to_string())?;
            let held = Box::into_raw(Box::new(Held {
                send,
                open: open.clone(),
            }));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, held as isize);
            Ok(Owner {
                hwnd: hwnd.0 as isize,
                open,
            })
        }
    }

    /// Asks the owner to show the menu at `at`, a point on the screen. Returns at once.
    pub fn show(&self, at: (i32, i32)) {
        // SAFETY: posts to a window this module made; a window that has gone refuses.
        let _ = unsafe {
            PostMessageW(
                Some(HWND(self.hwnd as *mut core::ffi::c_void)),
                SHOW,
                WPARAM(0),
                LPARAM(pack(at)),
            )
        };
    }

    /// Whether the menu is on the screen.
    pub fn is_open(&self) -> bool {
        self.open.load(Ordering::SeqCst)
    }

    /// The owner window, for a case that finds the menu by it.
    pub fn hwnd(&self) -> isize {
        self.hwnd
    }

    /// Closes the menu if it is open, choosing nothing.
    pub fn close(&self) {
        if self.is_open() {
            // SAFETY: takes nothing; ends the menu this thread is tracking.
            let _ = unsafe { EndMenu() };
        }
    }
}

/// A screen point as a `SHOW` message's `lParam` carries it.
pub fn pack(at: (i32, i32)) -> isize {
    (((at.1 as u32 & 0xFFFF) << 16) | (at.0 as u32 & 0xFFFF)) as i32 as isize
}

/// The screen point a `SHOW` message's `lParam` carries.
pub fn unpack(lparam: isize) -> (i32, i32) {
    let raw = lparam as u32;
    (
        (raw & 0xFFFF) as u16 as i16 as i32,
        (raw >> 16) as u16 as i16 as i32,
    )
}

/// What a choice asks of the app.
pub fn chosen(id: usize) -> Option<Command> {
    match id {
        OPEN => Some(Command::Summon(Summon::Show {
            pressed_at: Instant::now(),
        })),
        SETTINGS => Some(Command::OpenSettings(None)),
        QUIT => Some(Command::Quit { restart: false }),
        _ => None,
    }
}

unsafe extern "system" fn procedure(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    crate::ui::guard::guard("the tray menu", || {
        // SAFETY: the window's data is 0 or the `Held` `Owner::new` set.
        let data = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Held;
        if message == WM_NCDESTROY && !data.is_null() {
            // SAFETY: the window is ending, so nothing reaches its data again.
            unsafe {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                drop(Box::from_raw(data));
            }
        }
        if message != SHOW || data.is_null() {
            // SAFETY: the arguments are the ones Windows handed in, unchanged.
            return unsafe { DefWindowProcW(hwnd, message, wparam, lparam) };
        }
        // SAFETY: set by `Owner::new`, freed only at WM_NCDESTROY above.
        let held = unsafe { &*data };
        let (x, y) = unpack(lparam.0);
        // SAFETY: a menu this frame makes and destroys, tracked on this thread
        // for this window, which has to be in front for a click elsewhere to close it.
        let id = unsafe {
            let Ok(menu) = CreatePopupMenu() else {
                return LRESULT(0);
            };
            let _ = AppendMenuW(menu, MF_STRING, OPEN, w!("Open FlashRail"));
            let _ = AppendMenuW(menu, MF_STRING, SETTINGS, w!("Settings..."));
            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            let _ = AppendMenuW(menu, MF_STRING, QUIT, w!("Quit FlashRail"));
            let _ = SetForegroundWindow(hwnd);
            held.open.store(true, Ordering::SeqCst);
            let chose = TrackPopupMenu(
                menu,
                TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
                x,
                y,
                None,
                hwnd,
                None,
            );
            held.open.store(false, Ordering::SeqCst);
            let _ = DestroyMenu(menu);
            // As the tray crate does after its own menu: lets the next click on the icon through.
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            chose.0 as usize
        };
        if let Some(command) = chosen(id) {
            held.send.send(command);
        }
        LRESULT(0)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_survives_the_message() {
        for at in [(0, 0), (1919, 1079), (-1280, 400), (3839, -10)] {
            assert_eq!(unpack(pack(at)), at);
        }
    }

    #[test]
    fn open_summons_and_quit_quits() {
        assert!(matches!(
            chosen(OPEN),
            Some(Command::Summon(Summon::Show { .. }))
        ));
        assert!(matches!(
            chosen(SETTINGS),
            Some(Command::OpenSettings(None))
        ));
        assert!(matches!(
            chosen(QUIT),
            Some(Command::Quit { restart: false })
        ));
        assert!(
            chosen(0).is_none(),
            "a menu closed without a choice did something"
        );
    }
}
