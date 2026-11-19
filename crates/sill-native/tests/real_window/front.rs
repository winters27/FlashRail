//! The foreground, taken by a case and handed on by name to the process it starts.
//!
//! Windows lets only the process that holds the foreground hand the right to take it on
//! (`AllowSetForegroundWindow`), and a test runner started from a background shell never holds
//! it: its grant fails with error 5. So the case first puts a window of its own in front, with
//! the same thread-input attach the launcher's summon uses, checks that it is in front, and only
//! then grants the right to the one process it names. Either step refused fails the case.

use windows::core::w;
use windows::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW,
    GetForegroundWindow, PeekMessageW, RegisterClassW, ShowWindow, TranslateMessage, MSG,
    PM_REMOVE, SW_SHOW, WINDOW_EX_STYLE, WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

/// A window of this process in front, for as long as it lives.
pub struct Front {
    hwnd: HWND,
}

impl Front {
    /// Puts a window of this process in front, and fails when Windows keeps it behind.
    pub fn take() -> Front {
        unsafe extern "system" fn procedure(
            hwnd: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
        ) -> LRESULT {
            // SAFETY: the arguments Windows handed in, unchanged.
            unsafe { DefWindowProcW(hwnd, message, wparam, lparam) }
        }
        // SAFETY: plain Win32 calls with values owned by this frame.
        let hwnd = unsafe {
            let instance = GetModuleHandleW(None).expect("the module");
            let class = w!("SillRealWindowFront");
            // A second registration in one process fails; the class is already there.
            RegisterClassW(&WNDCLASSW {
                lpfnWndProc: Some(procedure),
                hInstance: instance.into(),
                lpszClassName: class,
                ..Default::default()
            });
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!("Sill real-window: the case's own window"),
                WS_OVERLAPPEDWINDOW,
                60,
                60,
                320,
                200,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .expect("the case's window");
            let _ = ShowWindow(hwnd, SW_SHOW);
            hwnd
        };
        let front = Front { hwnd };
        sill_core::summon::force_foreground(hwnd);
        let started = std::time::Instant::now();
        // SAFETY: a read of the foreground window.
        while unsafe { GetForegroundWindow() } != hwnd {
            assert!(
                started.elapsed() < std::time::Duration::from_secs(5),
                "Windows kept the case's own window behind, so the case cannot hand the foreground on"
            );
            pump();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        // In front is not enough to grant: Windows lets the process that had the last input do
        // that (this machine's foreground lock never times out). F24, which no keyboard has and
        // nothing binds, pressed into this window and handled. Measured: left out, the grant is
        // refused with error 5, unless the person happens to be typing into this window.
        press_f24();
        pump();
        front
    }

    /// Lets process `pid`, and no other, take the foreground; fails when Windows refuses.
    ///
    /// A process Windows has not yet set up for windows is answered "the parameter is
    /// incorrect" (error 87), measured on a child granted straight after its start; that one
    /// answer is waited out, for at most 5 s. Any other refusal fails at once.
    pub fn grant(&self, pid: u32) {
        let started = std::time::Instant::now();
        loop {
            // SAFETY: names a process and grants it a right.
            let Err(e) = (unsafe { AllowSetForegroundWindow(pid) }) else {
                return;
            };
            // SAFETY: reads this thread's last error.
            let code = unsafe { GetLastError() }.0;
            if code != 87 || started.elapsed() > std::time::Duration::from_secs(5) {
                panic!(
                    "Windows refused to let process {pid} take the foreground: {e} (error {code})"
                );
            }
            pump();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }
}

impl Drop for Front {
    fn drop(&mut self) {
        // SAFETY: destroys the window this value made, on its own thread.
        let _ = unsafe { DestroyWindow(self.hwnd) };
    }
}

/// One press and release of F24, through the input queue.
fn press_f24() {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_F24,
    };
    let key = |up: bool| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VK_F24,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                ..Default::default()
            },
        },
    };
    let inputs = [key(false), key(true)];
    // SAFETY: two keyboard inputs this frame owns.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    assert_eq!(sent, 2, "F24 could not be pressed into the case's window");
}

/// Dispatches every message waiting for this thread, so its window answers while a case waits.
pub fn pump() {
    // SAFETY: the standard loop over this thread's own queue.
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
