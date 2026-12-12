//! Who took the keyboard from the launcher: the signs of a person, read once as it is lost
//! (`summon::Leaving`), from the launcher's own messages and from Windows' key and button state.
//! Nothing here runs between losses but a note of the launcher's own presses.

use std::cell::Cell;
use std::time::Instant;

use flashrail_core::summon::Leaving;
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyState, VIRTUAL_KEY, VK_CONTROL, VK_LBUTTON, VK_LWIN, VK_MBUTTON,
    VK_MENU, VK_RBUTTON, VK_RETURN, VK_RWIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetCursorPos, GetWindowRect, WM_ACTIVATE, WM_KEYDOWN, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
    WM_RBUTTONDOWN, WM_SYSKEYDOWN,
};

const BUTTONS: [VIRTUAL_KEY; 3] = [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON];
const CHORD_KEYS: [VIRTUAL_KEY; 4] = [VK_MENU, VK_CONTROL, VK_LWIN, VK_RWIN];

/// What the launcher last saw a person do in it, and at which dismissal count, so a press before
/// the last dismissal says nothing about this showing.
#[derive(Default)]
pub struct Acts(Cell<Option<(u64, Instant)>>);

impl Acts {
    /// Notes `message` if it is one a window may open on: a press, Enter, a Windows key, a chord.
    pub fn saw(&self, message: u32, wparam: usize, stamp: impl FnOnce() -> u64) {
        let acted = match message {
            WM_LBUTTONDOWN => true,
            WM_KEYDOWN | WM_SYSKEYDOWN => opens_something(wparam, chorded()),
            _ => false,
        };
        if acted {
            self.0.set(Some((stamp(), Instant::now())));
        }
        if matches!(
            message,
            WM_ACTIVATE | WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN
        ) {
            forget_presses();
        }
    }

    /// Read as the launcher `hwnd` loses the keyboard at dismissal count `stamp`.
    pub fn leaving(&self, hwnd: HWND, stamp: u64) -> Leaving {
        let pressed = BUTTONS
            .map(|button| async_state(button) != 0)
            .contains(&true);
        Leaving {
            pressed_elsewhere: pressed && !pointer_over(hwnd),
            chord_held: CHORD_KEYS.iter().any(|key| async_state(*key) < 0),
            acted: since(self.0.get(), stamp, Instant::now()),
        }
    }
}

/// Whether the key `key`, pressed in the launcher, may bring another window forward.
fn opens_something(key: usize, chorded: bool) -> bool {
    let is = |one: VIRTUAL_KEY| key == usize::from(one.0);
    is(VK_RETURN) || is(VK_LWIN) || is(VK_RWIN) || chorded
}

/// How long before `now` the act was, if it was in this showing.
fn since(act: Option<(u64, Instant)>, stamp: u64, now: Instant) -> Option<std::time::Duration> {
    act.filter(|(at, _)| *at == stamp)
        .map(|(_, then)| now.duration_since(then))
}

/// Negative while the key is down; its lowest bit set when it went down since the last read.
fn async_state(key: VIRTUAL_KEY) -> i16 {
    // SAFETY: takes a key's number and returns its state.
    unsafe { GetAsyncKeyState(i32::from(key.0)) }
}

/// Whether Ctrl or Alt was down as the message being handled was made.
fn chorded() -> bool {
    // SAFETY: takes a key's number and returns its state in this thread's input.
    [VK_CONTROL, VK_MENU]
        .iter()
        .any(|key| unsafe { GetKeyState(i32::from(key.0)) } < 0)
}

/// Reads the buttons, so a press the launcher got, or one before it came up, is not taken later
/// for one elsewhere.
fn forget_presses() {
    for button in BUTTONS {
        async_state(button);
    }
}

fn pointer_over(hwnd: HWND) -> bool {
    let (mut at, mut window) = (POINT::default(), RECT::default());
    // SAFETY: two reads into locals; a window that has gone fails the second.
    let read = unsafe { GetCursorPos(&mut at).is_ok() && GetWindowRect(hwnd, &mut window).is_ok() };
    read && (window.left..window.right).contains(&at.x)
        && (window.top..window.bottom).contains(&at.y)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use windows::Win32::UI::Input::KeyboardAndMouse::VK_A;

    /// Enter, a Windows key and a chord may open something; a letter typed may not.
    #[test]
    fn typing_is_not_an_act_and_enter_is() {
        for key in [VK_RETURN, VK_LWIN, VK_RWIN] {
            assert!(opens_something(usize::from(key.0), false), "{key:?}");
        }
        assert!(opens_something(usize::from(VK_A.0), true));
        assert!(!opens_something(usize::from(VK_A.0), false));
    }

    /// An Enter that put the launcher away says nothing about who took the keyboard from the
    /// next showing: the app it started is the one that comes forward by itself.
    #[test]
    fn an_act_before_the_last_dismissal_is_not_this_showings() {
        let now = Instant::now();
        let then = now - Duration::from_secs(1);
        assert_eq!(since(Some((4, then)), 4, now), Some(Duration::from_secs(1)));
        assert_eq!(since(Some((4, then)), 5, now), None);
        assert_eq!(since(None, 4, now), None);
    }
}
