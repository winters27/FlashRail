//! The real platform's hotkey handler, which can be installed once per process.
//!
//! A binary of its own because the hotkey crate's handler is the process's:
//! the case makes the one `RealPlatform` this process may have.
//!
//! It registers Ctrl+Alt+Shift+F24, a key no keyboard has, and releases it
//! before it ends. No key is typed: a press is the message Windows posts for
//! a registered hotkey, posted to the hotkey window this process owns, so
//! nothing reaches any other program.

#![cfg(windows)]

use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use flashrail_core::platform::{Platform, PlatformEvent, RealPlatform};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, EnumThreadWindows, GetClassNameW, PeekMessageW, PostMessageW,
    TranslateMessage, MSG, PM_REMOVE, WM_HOTKEY,
};

const KEY: &str = "Ctrl+Alt+Shift+F24";

/// The hotkey crate's window, made on this thread by the first registration.
fn hotkey_window() -> Option<HWND> {
    unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
        let mut class = [0u16; 64];
        // SAFETY: a live window handle Windows handed over, and a buffer of its length.
        let length = unsafe { GetClassNameW(window, &mut class) };
        if String::from_utf16_lossy(&class[..length.max(0) as usize]) == "global_hotkey_app" {
            // SAFETY: `found` is the address of the `Option<HWND>` below, alive for the walk.
            unsafe { *(found.0 as *mut Option<HWND>) = Some(window) };
            return BOOL(0);
        }
        BOOL(1)
    }
    let mut found: Option<HWND> = None;
    // SAFETY: the callback writes only through the pointer handed to it, during the call.
    unsafe {
        let _ = EnumThreadWindows(
            GetCurrentThreadId(),
            Some(each),
            LPARAM(&mut found as *mut Option<HWND> as isize),
        );
    }
    found
}

/// Posts the press Windows posts for hotkey `id`, then pumps this thread's
/// messages, which is where the hotkey window's procedure runs.
fn press(window: HWND, id: u32) {
    // SAFETY: a window of this thread; the low word of `lparam` is the
    // modifiers and the high word the key, here F24 (0x87).
    unsafe {
        PostMessageW(
            Some(window),
            WM_HOTKEY,
            WPARAM(id as usize),
            LPARAM((0x87 << 16) | 0x7),
        )
        .expect("the press is posted");
    }
    pump_until_hotkey();
}

/// Dispatches this thread's messages until the press has been dispatched, so its event is out.
/// The 20 s only turns a press that never arrives into a failure.
fn pump_until_hotkey() {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut message = MSG::default();
    let mut dispatched = false;
    while !dispatched {
        assert!(Instant::now() < deadline, "the press was never dispatched");
        // SAFETY: this thread's own queue, into a message it owns.
        unsafe {
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                dispatched |= message.message == WM_HOTKEY;
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        if !dispatched {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The events one press made: the first is waited for (the 20 s only turns an event that never
/// comes into a failure), then what else arrives in a quiet 200 ms, which is time for a second
/// event that should not come and cannot fail a build that is right.
fn presses(events: &Receiver<PlatformEvent>) -> Vec<PlatformEvent> {
    let mut seen = Vec::new();
    if let Ok(first) = events.recv_timeout(Duration::from_secs(20)) {
        seen.push(first);
        while let Ok(event) = events.recv_timeout(Duration::from_millis(200)) {
            seen.push(event);
        }
    }
    seen
}

/// What the tray handler forwards: a click once its button is up, with where it
/// was; never the press, a double click, or the pointer passing over.
#[test]
fn the_tray_forwards_a_click_on_its_release_and_nothing_else() {
    use flashrail_core::platform::TrayButton;
    use flashrail_core::real_platform::forwarded;
    use tray_icon::dpi::{PhysicalPosition, PhysicalSize};
    use tray_icon::{MouseButton, MouseButtonState, Rect, TrayIconEvent, TrayIconId};

    let id = TrayIconId::new("flashrail-test");
    let position = PhysicalPosition::new(1900.4, 1050.6);
    let rect = Rect {
        size: PhysicalSize::new(32, 32),
        position: PhysicalPosition::new(1890.0, 1040.0),
    };
    let click = |button, button_state| TrayIconEvent::Click {
        id: id.clone(),
        position,
        rect,
        button,
        button_state,
    };

    assert_eq!(
        forwarded(&click(MouseButton::Left, MouseButtonState::Up)),
        Some(PlatformEvent::Tray {
            button: TrayButton::Left,
            at: (1900, 1050)
        })
    );
    assert_eq!(
        forwarded(&click(MouseButton::Right, MouseButtonState::Up)),
        Some(PlatformEvent::Tray {
            button: TrayButton::Right,
            at: (1900, 1050)
        })
    );
    assert_eq!(forwarded(&click(MouseButton::Left, MouseButtonState::Down)), None);
    assert_eq!(
        forwarded(&TrayIconEvent::DoubleClick {
            id: id.clone(),
            position,
            rect,
            button: MouseButton::Left
        }),
        None
    );
    for hover in [
        TrayIconEvent::Enter { id: id.clone(), position, rect },
        TrayIconEvent::Move { id: id.clone(), position, rect },
        TrayIconEvent::Leave { id: id.clone(), position, rect },
    ] {
        assert_eq!(forwarded(&hover), None, "{hover:?} woke the brain");
    }
}

/// A press made before anything reads the events is delivered once they are
/// read, and so is one made after; the release is never forwarded; a second
/// platform in the process is refused.
#[test]
fn a_press_before_the_brain_reads_is_kept_and_so_is_one_after() {
    let platform = RealPlatform::new().expect("the first platform of the process");
    assert!(
        RealPlatform::new().is_err(),
        "a second platform was made, whose handler could never be installed"
    );

    let id = platform.register_hotkey(KEY).expect("nobody holds this key");
    let window = hotkey_window().expect("the hotkey window is this thread's");

    let before = Instant::now();
    press(window, id);
    let events = platform.take_events().expect("the events, once");
    let heard = presses(&events);
    assert!(
        matches!(heard.as_slice(), [PlatformEvent::Hotkey(got, at)] if *got == id && *at >= before),
        "{heard:?}"
    );

    press(window, id);
    let heard = presses(&events);
    assert!(matches!(heard.as_slice(), [PlatformEvent::Hotkey(got, _)] if *got == id), "{heard:?}");

    platform.release_hotkey(id).expect("the key is released");
    assert!(
        platform.release_hotkey(id).is_err(),
        "a released key was still registered"
    );
}
