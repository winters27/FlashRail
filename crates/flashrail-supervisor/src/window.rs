//! The forward window: hidden and top-level, never message-only, so logoff messages reach it
//! (a message-only window gets none). Class `{id}-sic`, title `{id}-siw`, the names a second launch looks for (v0.4.8's single-instance plugin's scheme, under Flashrail's own identifier). Its
//! procedure only queues and marks: it never touches a pipe and never waits.
//! The body runs inside `catch_unwind`; a caught panic answers 0.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::Ordering;

use flashrail_supervisor::claim::{hands_the_foreground, only_lifecycle, parse_copydata};
use flashrail_supervisor::decide::foreground_for;
use flashrail_supervisor::frames::Origin;
use flashrail_supervisor::queue::Push;
use flashrail_supervisor::COPYDATA_ID;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::SetEvent;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WINDOW_EX_STYLE, WINDOW_STYLE,
    WM_APP, WM_CLOSE, WM_COPYDATA, WM_ENDSESSION, WM_QUERYENDSESSION, WNDCLASSW,
};

use crate::log;
use crate::state::{lock, maybe_panic, sup};

/// Posted by a thread whose third panic in 10 s asks for the stop path: to this window, or
/// to the main thread by its id when the window could not be created.
pub const WM_APP_STOP: u32 = WM_APP + 1;

/// Creates the window on the calling (main) thread. `None` when it cannot: the supervisor then runs
/// without forwards and says so in `Hello` (startup step 3).
pub fn create() -> Option<HWND> {
    // The test-only knob for the windowless path: a stop must then reach the main thread by its id.
    if sup().th.no_forward_window {
        return None;
    }
    let ident = &sup().ident;
    let class = HSTRING::from(ident.class_name());
    let title = HSTRING::from(ident.window_title());
    unsafe {
        let hinst = GetModuleHandleW(None).ok()?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(class.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            log::line("the forward window's class could not be registered");
            return None;
        }
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(class.as_ptr()),
            PCWSTR(title.as_ptr()),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?;
        sup().hwnd.store(hwnd.0 as isize, Ordering::SeqCst);
        Some(hwnd)
    }
}

pub fn destroy() {
    let h = sup().hwnd.swap(0, Ordering::SeqCst);
    if h != 0 {
        unsafe {
            let _ = DestroyWindow(HWND(h as *mut _));
        }
    }
}

unsafe extern "system" fn wndproc(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match m {
        WM_COPYDATA => {
            let r = catch_unwind(AssertUnwindSafe(|| on_copydata(lp)));
            match r {
                Ok(answer) => LRESULT(answer),
                Err(_) => {
                    log::line("a panic in the window procedure was caught: answered 0");
                    LRESULT(0)
                }
            }
        }
        WM_QUERYENDSESSION => {
            let _ = catch_unwind(|| {
                lock().ending = true;
                log::line(&format!("WM_QUERYENDSESSION lParam={:#x}: ending", lp.0));
            });
            LRESULT(1)
        }
        WM_ENDSESSION => {
            let _ = catch_unwind(|| {
                if wp.0 == 0 {
                    lock().ending = false;
                    log::line("WM_ENDSESSION wParam=0: the end was cancelled, ending cleared");
                } else {
                    log::line(&format!("WM_ENDSESSION wParam=1 lParam={:#x}: the session ends; the app quits by itself", lp.0));
                }
            });
            LRESULT(0)
        }
        WM_APP_STOP => {
            sup().stop_requested.store(true, Ordering::SeqCst);
            LRESULT(0)
        }
        // Nothing but the supervisor itself destroys this window.
        WM_CLOSE => LRESULT(0),
        _ => DefWindowProcW(h, m, wp, lp),
    }
}

/// 1 queued (or dropped as full, or dropped as lifecycle-only), 2 closing, 0 refused.
fn on_copydata(lp: LPARAM) -> isize {
    let pause = sup().th.pause_in_copydata;
    if !pause.is_zero() {
        std::thread::sleep(pause);
    }
    maybe_panic("wndproc");
    let cds = unsafe { &*(lp.0 as *const COPYDATASTRUCT) };
    if cds.dwData != COPYDATA_ID {
        log::line(&format!(
            "a WM_COPYDATA with dwData {} was refused",
            cds.dwData
        ));
        return 0;
    }
    let bytes: &[u8] = if cds.cbData == 0 || cds.lpData.is_null() {
        &[]
    } else {
        unsafe { std::slice::from_raw_parts(cds.lpData as *const u8, cds.cbData as usize) }
    };
    let payload = match parse_copydata(bytes) {
        Ok(p) => p,
        Err(why) => {
            log::line(&format!(
                "a forward of {} bytes was refused: {why:?}",
                bytes.len()
            ));
            return 0;
        }
    };
    if only_lifecycle(&payload) {
        log::line(&format!(
            "a forward carrying only lifecycle flags was dropped: {payload}"
        ));
        return 1;
    }
    let mut st = lock();
    if st.gen.closed {
        log::line("a forward arrived while closing: answered 2");
        return 2;
    }
    let hands = hands_the_foreground(&payload);
    match st.queue.push(Origin::Peer, payload) {
        Push::Queued(id) => {
            let app = foreground_for(&st.gen);
            drop(st);
            log::line(&format!("forward queued id={id}"));
            // Before the relay can write it, so the app may come up in front when it handles it.
            if hands {
                crate::foreground::grant(app, &format!("forward id={id}"));
            }
            unsafe {
                let _ = SetEvent(sup().queue_event.get());
            }
            // Before the answer, so the peer's own line goes to a file with room.
            crate::peer::rotate(&sup().ident);
        }
        Push::Full => {
            drop(st);
            log::line("the queue is full (64): the newest forward was dropped");
        }
    }
    1
}
