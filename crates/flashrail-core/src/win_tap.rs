//! The Windows key tapped on its own opens Flashrail: the rule, apart from the hook that feeds it.
//!
//! A **lone tap** is a Windows key going down with nothing else held, coming up within
//! [`TAP_WITHIN`] by the events' own clock, with no other key and no mouse button between.
//! Nothing is ever swallowed: every Windows-key down and up reaches Windows, so Win+E, Win+Left,
//! Win+Shift+S and every other combination stay Windows' own. The one thing added is the mask,
//! a key that types nothing (`0xFF`, as Microsoft's PowerToys Keyboard Manager sends), sent at
//! the Windows key's first down: Windows then never sees a lone press, so Start stays shut
//! whatever follows. A failed mask is never followed by a summon, so Start and Flashrail never
//! open together.
//!
//! A held Windows key repeats (about 30 downs a second here), and a repeat is not a new press:
//! a down counts as one only more than [`SAME_PRESS`] after the previous down seen of that key,
//! so a press held past the bound stays spent until its up, however long it repeats.
//!
//! Pure, so every rule is a case: the hook glue (`snippets::expander`) reads the clock, asks
//! Windows what [`Ready`] needs and sends the mask; [`os`] holds those reads.

/// How long a tap may last, by the key events' own millisecond clock.
pub const TAP_WITHIN: u32 = 800;

/// The gap after which a down of the same Windows key is a new press rather than a repeat. Longer
/// than Windows' slowest repeat delay (1 s), so the first repeat of a held key is never read as a
/// fresh press.
pub const SAME_PRESS: u32 = 1_100;

/// `VK_LWIN` and `VK_RWIN`.
pub const LEFT_WINDOWS: u32 = 0x5B;
pub const RIGHT_WINDOWS: u32 = 0x5C;

/// Whether `vk` is one of the two Windows keys.
pub fn is_windows_key(vk: u32) -> bool {
    vk == LEFT_WINDOWS || vk == RIGHT_WINDOWS
}

/// Whether a key event is one the keyboard hook's consumers see, this watcher among them: every
/// key but Flashrail's own synthetic ones, which carry its mark in `dwExtraInfo`. Another
/// program's injected key (an on-screen keyboard, a remapper, a remote session) is seen as typed,
/// whatever its flags say, as an on-screen keyboard's Windows key means Start.
pub fn seen(_flags: u32, extra_info: usize) -> bool {
    extra_info != crate::synthetic::FLASHRAIL_SYNTHETIC
}

/// What is in front when a press begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Front {
    Ordinary,
    /// A remote desktop client's session window (`TscShellContainerClass`): in full screen the
    /// client sends the Windows key to the remote computer, so a local Flashrail neither masks
    /// nor summons.
    RemoteClient,
    /// Start or Search already open: the Windows key closes it, as it always has.
    StartOrSearch,
}

/// The class of a remote desktop client's session window: mstsc's, the Windows App's and WSLg's
/// `msrdc.exe` (read on this PC 2026-11-26).
pub const REMOTE_CLIENT: &str = "TscShellContainerClass";
/// The class Start's and Search's windows have.
pub const CORE_WINDOW: &str = "Windows.UI.Core.CoreWindow";

/// What a window in front is, from its class. `shown` (visible and not cloaked) and
/// `start_or_search` (its program is Start's or Search's) are asked only of a core window, the one
/// rare branch that asks: `ShellHost.exe` keeps a core window that is hidden while Start is shut
/// (read on this PC 2026-11-26, `visible=False cloaked=0`), and that one in front is not Start.
pub fn front_of(
    class: &[u16],
    shown: impl FnOnce() -> bool,
    start_or_search: impl FnOnce() -> bool,
) -> Front {
    let is = |name: &str| class.iter().copied().eq(name.encode_utf16());
    if is(REMOTE_CLIENT) {
        return Front::RemoteClient;
    }
    if is(CORE_WINDOW) && shown() && start_or_search() {
        return Front::StartOrSearch;
    }
    Front::Ordinary
}

/// What decides whether a press is Flashrail's, asked once, at its first down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ready {
    /// A Windows-key tap is one of the open bindings.
    pub enabled: bool,
    /// Sticky Keys is on: a lone Windows key latches for the next key, and summoning at its
    /// release would take every combination from that person.
    pub sticky_keys: bool,
    /// Shift, Ctrl, Alt or the other Windows key was already down: a combination.
    pub others_held: bool,
    pub front: Front,
}

impl Ready {
    /// A press that is left to Windows untouched: nothing in it was Flashrail's to take.
    pub const LEFT_TO_WINDOWS: Ready = Ready {
        enabled: false,
        sticky_keys: false,
        others_held: false,
        front: Front::Ordinary,
    };

    pub fn allows(&self) -> bool {
        self.enabled && !self.sticky_keys && !self.others_held && self.front == Front::Ordinary
    }
}

/// What to do with a key going down. It is passed on either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DownStep {
    Pass,
    /// Pass it, and send the mask before it reaches Windows.
    PassAndMask,
}

/// What a Windows key coming up does. It is passed on either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpStep {
    Nothing,
    Summon,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Press {
    /// Masked, and a tap if it comes up in time with nothing between.
    Armed,
    /// Left to Windows, disarmed by another key or a click, or held past the bound.
    Spent,
}

#[derive(Clone, Copy, Debug)]
struct Held {
    vk: u32,
    /// The first down of the press.
    first: u32,
    /// The latest down seen of it, repeats included.
    last: u32,
    press: Press,
}

/// The press of a Windows key under way, if one is.
#[derive(Debug, Default)]
pub struct WinTap {
    held: Option<Held>,
}

impl WinTap {
    /// A key went down at `time`. `ready` is asked only for the first down of a Windows-key
    /// press, never for a repeat or any other key.
    pub fn down(&mut self, vk: u32, time: u32, ready: impl FnOnce() -> Ready) -> DownStep {
        if !is_windows_key(vk) {
            self.disarm();
            return DownStep::Pass;
        }
        if let Some(held) = self.held.as_mut() {
            if time.wrapping_sub(held.last) <= SAME_PRESS {
                if held.vk != vk {
                    // The other Windows key while one is held: both together are a combination.
                    held.press = Press::Spent;
                    return DownStep::Pass;
                }
                // A repeat of the press under way: masked once, at its first down.
                held.last = time;
                if time.wrapping_sub(held.first) > TAP_WITHIN {
                    held.press = Press::Spent;
                }
                return DownStep::Pass;
            }
            // A press whose up was never seen (an elevated window took the keyboard between):
            // this down begins a new one.
        }
        let allowed = ready().allows();
        self.held = Some(Held {
            vk,
            first: time,
            last: time,
            press: if allowed { Press::Armed } else { Press::Spent },
        });
        if allowed {
            DownStep::PassAndMask
        } else {
            DownStep::Pass
        }
    }

    /// Whether the mask asked for by the last down was sent. A press whose mask failed is spent,
    /// so Windows opens Start and Flashrail does not open beside it.
    pub fn masked(&mut self, sent: bool) {
        if !sent {
            self.disarm();
        }
    }

    /// A key came up at `time`.
    pub fn up(&mut self, vk: u32, time: u32) -> UpStep {
        match self.held {
            Some(held) if held.vk == vk => {
                self.held = None;
                if held.press == Press::Armed && time.wrapping_sub(held.first) <= TAP_WITHIN {
                    UpStep::Summon
                } else {
                    UpStep::Nothing
                }
            }
            _ => UpStep::Nothing,
        }
    }

    /// A mouse button went down or the wheel turned: the press is a combination with the mouse.
    pub fn mouse_button(&mut self) {
        self.disarm();
    }

    /// Whether a tap is under way that a click could still disarm.
    pub fn armed(&self) -> bool {
        self.held.is_some_and(|held| held.press == Press::Armed)
    }

    /// Forgets the press under way, as a session reconnect does.
    pub fn reset(&mut self) {
        self.held = None;
    }

    fn disarm(&mut self) {
        if let Some(held) = self.held.as_mut() {
            held.press = Press::Spent;
        }
    }
}

/// What Windows is asked at a press's first down: what is in front, whether Sticky Keys is on and
/// which modifiers are already held. Each is one call; nothing allocates.
#[cfg(windows)]
pub mod os {
    use super::Front;
    use windows::Win32::Foundation::{CloseHandle, HWND};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Accessibility::{SKF_STICKYKEYSON, STICKYKEYS};
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowThreadProcessId, IsWindowVisible,
        SystemParametersInfoW, SPI_GETSTICKYKEYS, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    };

    /// The programs whose core window is Start or Search. `ShellHost.exe` holds a core window of
    /// the shell's own on Windows 11 26300 (read on this PC 2026-11-26, with Start closed and no
    /// `StartMenuExperienceHost` window at all); a flyout of it in front keeps the key Windows'.
    const START_OR_SEARCH: [&str; 3] =
        ["StartMenuExperienceHost.exe", "SearchHost.exe", "ShellHost.exe"];

    /// What is in front now.
    pub fn front() -> Front {
        // SAFETY: takes nothing and returns a handle or null.
        let window = unsafe { GetForegroundWindow() };
        if window.0.is_null() {
            return Front::Ordinary;
        }
        front_window(window)
    }

    /// What `window` would be, in front.
    pub fn front_window(window: HWND) -> Front {
        let mut class = [0u16; 64];
        // SAFETY: the buffer is a local of the length passed.
        let length = unsafe { GetClassNameW(window, &mut class) };
        let class = &class[..length.max(0) as usize];
        super::front_of(class, || shown(window), || start_or_search(window))
    }

    /// Whether `window` is a core window of Start's or Search's program that is hidden or cloaked
    /// now: for the case that reads this machine's.
    #[doc(hidden)]
    pub fn hidden_start_window(window: HWND) -> bool {
        let mut class = [0u16; 64];
        // SAFETY: the buffer is a local of the length passed.
        let length = unsafe { GetClassNameW(window, &mut class) };
        let class = &class[..length.max(0) as usize];
        class.iter().copied().eq(super::CORE_WINDOW.encode_utf16())
            && !shown(window)
            && start_or_search(window)
    }

    /// Whether `window` is visible and not cloaked. A failed cloak read means DWM has nothing to
    /// say about the window, which is not the same as it being cloaked.
    fn shown(window: HWND) -> bool {
        // SAFETY: a plain read of a window's style.
        if !unsafe { IsWindowVisible(window) }.as_bool() {
            return false;
        }
        let mut cloaked = 0u32;
        // SAFETY: writes a u32 of the size passed into a local.
        let read = unsafe {
            DwmGetWindowAttribute(
                window,
                DWMWA_CLOAKED,
                &mut cloaked as *mut u32 as *mut core::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            )
        };
        !(read.is_ok() && cloaked != 0)
    }

    /// Whether the program that owns `window` is Start or Search, by its image's file name: read
    /// only for a core window in front, the one rare branch that asks.
    fn start_or_search(window: HWND) -> bool {
        let mut pid = 0u32;
        // SAFETY: writes the owning process id into a local.
        unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
        if pid == 0 {
            return false;
        }
        // SAFETY: a handle opened for one query and closed below.
        let Ok(process) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return false;
        };
        let mut path = [0u16; 512];
        let mut length = path.len() as u32;
        // SAFETY: the buffer and its length are locals the call writes into.
        let read = unsafe {
            QueryFullProcessImageNameW(
                process,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(path.as_mut_ptr()),
                &mut length,
            )
        };
        // SAFETY: the handle opened above.
        let _ = unsafe { CloseHandle(process) };
        if read.is_err() {
            return false;
        }
        let path = &path[..length as usize];
        let name = match path.iter().rposition(|&unit| unit == u16::from(b'\\')) {
            Some(at) => &path[at + 1..],
            None => path,
        };
        START_OR_SEARCH.iter().any(|wanted| {
            name.len() == wanted.len()
                && name
                    .iter()
                    .zip(wanted.encode_utf16())
                    .all(|(&a, b)| a == b || (a < 128 && b < 128 && (a as u8).eq_ignore_ascii_case(&(b as u8))))
        })
    }

    /// Whether Sticky Keys is on, read at the press (a failed read reads as off).
    pub fn sticky_keys() -> bool {
        let mut keys = STICKYKEYS {
            cbSize: std::mem::size_of::<STICKYKEYS>() as u32,
            dwFlags: Default::default(),
        };
        // SAFETY: reads a STICKYKEYS of the size it is told into a local.
        let read = unsafe {
            SystemParametersInfoW(
                SPI_GETSTICKYKEYS,
                keys.cbSize,
                Some(&mut keys as *mut STICKYKEYS as *mut core::ffi::c_void),
                SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            )
        };
        read.is_ok() && keys.dwFlags.contains(SKF_STICKYKEYSON)
    }

    /// Whether Shift, Ctrl, Alt or the other Windows key than `vk` is down. The key a low-level
    /// hook is handling has no asynchronous state yet (Microsoft Learn, `LowLevelKeyboardProc`),
    /// so the Windows key itself is never read here.
    pub fn others_held(vk: u32) -> bool {
        // SAFETY: takes a virtual key and returns a plain value.
        let down = |key: u16| unsafe { (GetAsyncKeyState(i32::from(key)) as u16 & 0x8000) != 0 };
        let other = if vk == super::LEFT_WINDOWS { VK_RWIN } else { VK_LWIN };
        down(VK_SHIFT.0) || down(VK_CONTROL.0) || down(VK_MENU.0) || down(other.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    const SHIFT: u32 = 0xA0;
    const CTRL: u32 = 0xA2;
    const ESCAPE: u32 = 0x1B;

    fn ordinary() -> Ready {
        Ready {
            enabled: true,
            sticky_keys: false,
            others_held: false,
            front: Front::Ordinary,
        }
    }

    /// Steps a press through `tap`: each `(vk, down, time)` in order, the downs answered by
    /// `ready`. Answers the masks asked for and the summons made.
    fn run(tap: &mut WinTap, events: &[(u32, bool, u32)], ready: Ready) -> (usize, usize) {
        let (mut masks, mut summons) = (0, 0);
        for &(vk, down, time) in events {
            if down {
                if tap.down(vk, time, || ready) == DownStep::PassAndMask {
                    masks += 1;
                    tap.masked(true);
                }
            } else if tap.up(vk, time) == UpStep::Summon {
                summons += 1;
            }
        }
        (masks, summons)
    }

    #[test]
    fn a_lone_tap_within_the_bound_masks_at_the_down_and_summons_at_the_up() {
        let mut tap = WinTap::default();
        assert_eq!(tap.down(LEFT_WINDOWS, 1_000, ordinary), DownStep::PassAndMask);
        tap.masked(true);
        assert!(tap.armed());
        assert_eq!(tap.up(LEFT_WINDOWS, 1_000 + TAP_WITHIN), UpStep::Summon);
        assert!(!tap.armed(), "the press is over");

        // The right Windows key is a Windows key too.
        let (masks, summons) = run(
            &mut tap,
            &[(RIGHT_WINDOWS, true, 5_000), (RIGHT_WINDOWS, false, 5_120)],
            ordinary(),
        );
        assert_eq!((masks, summons), (1, 1));
    }

    /// Every combination SECTION-W1 3.3 names: the down masks, the key passes, nothing summons.
    #[test]
    fn every_windows_combination_passes_and_summons_nothing() {
        let combinations: &[(&str, &[u32])] = &[
            ("Win+E", &[b'E' as u32]),
            ("Win+R", &[b'R' as u32]),
            ("Win+L", &[b'L' as u32]),
            ("Win+Left", &[0x25]),
            ("Win+Right", &[0x27]),
            ("Win+Up", &[0x26]),
            ("Win+Down", &[0x28]),
            ("Win+Shift+S", &[SHIFT, b'S' as u32]),
            ("Win+V", &[b'V' as u32]),
            ("Win+Tab", &[0x09]),
            ("Win+1", &[b'1' as u32]),
            ("Win+9", &[b'9' as u32]),
            ("Win+X", &[b'X' as u32]),
            ("Win+D", &[b'D' as u32]),
            ("Win+I", &[b'I' as u32]),
            ("Win+A", &[b'A' as u32]),
            ("Win+N", &[b'N' as u32]),
            ("Win+period", &[0xBE]),
            ("Win+Space", &[0x20]),
            ("Win+PrtScn", &[0x2C]),
            ("Win+H", &[b'H' as u32]),
            ("Win+Ctrl+D", &[CTRL, b'D' as u32]),
            ("Win+Ctrl+Left", &[CTRL, 0x25]),
            ("Win+Ctrl+Right", &[CTRL, 0x27]),
        ];
        for (name, keys) in combinations {
            let mut tap = WinTap::default();
            assert_eq!(tap.down(LEFT_WINDOWS, 0, ordinary), DownStep::PassAndMask, "{name}");
            tap.masked(true);
            for (at, &key) in keys.iter().enumerate() {
                let asked = Cell::new(false);
                let step = tap.down(key, 50 + at as u32 * 20, || {
                    asked.set(true);
                    ordinary()
                });
                assert_eq!(step, DownStep::Pass, "{name}: the key is passed on");
                assert!(!asked.get(), "{name}: another key asked for the readiness");
                assert_eq!(tap.up(key, 100 + at as u32 * 20), UpStep::Nothing, "{name}");
            }
            assert_eq!(tap.up(LEFT_WINDOWS, 200), UpStep::Nothing, "{name} summoned");
        }
    }

    #[test]
    fn ctrl_escape_is_never_the_windows_key() {
        let mut tap = WinTap::default();
        let asked = Cell::new(0);
        for (vk, time) in [(CTRL, 0), (ESCAPE, 30)] {
            let step = tap.down(vk, time, || {
                asked.set(asked.get() + 1);
                ordinary()
            });
            assert_eq!(step, DownStep::Pass);
        }
        assert_eq!(tap.up(ESCAPE, 60), UpStep::Nothing);
        assert_eq!(tap.up(CTRL, 90), UpStep::Nothing);
        assert_eq!(asked.get(), 0, "Ctrl+Esc was read as a Windows-key press");
        assert!(!tap.armed());
    }

    #[test]
    fn a_press_held_past_the_bound_summons_nothing() {
        let mut tap = WinTap::default();
        let (masks, summons) = run(
            &mut tap,
            &[(LEFT_WINDOWS, true, 0), (LEFT_WINDOWS, false, TAP_WITHIN + 1)],
            ordinary(),
        );
        assert_eq!((masks, summons), (1, 0), "masked at the down, too slow at the up");
    }

    /// M1: a Windows key held 1.2 s repeats every 33 ms; no repeat is a new press, so the release
    /// summons nothing, and only the first down masks.
    #[test]
    fn a_held_press_with_repeats_past_the_bound_summons_nothing() {
        let mut tap = WinTap::default();
        let mut events: Vec<(u32, bool, u32)> = (0..=1_200 / 33)
            .map(|at| (LEFT_WINDOWS, true, 7_000 + at * 33))
            .collect();
        events.push((LEFT_WINDOWS, false, 7_000 + 1_200));
        let (masks, summons) = run(&mut tap, &events, ordinary());
        assert_eq!(masks, 1, "a repeat masked again");
        assert_eq!(summons, 0, "a held Windows key summoned at its release");
    }

    #[test]
    fn a_mouse_button_between_summons_nothing() {
        let mut tap = WinTap::default();
        assert_eq!(tap.down(LEFT_WINDOWS, 0, ordinary), DownStep::PassAndMask);
        tap.masked(true);
        tap.mouse_button();
        assert!(!tap.armed(), "a click left the tap armed");
        assert_eq!(tap.up(LEFT_WINDOWS, 200), UpStep::Nothing);
    }

    #[test]
    fn a_modifier_held_before_the_windows_key_is_a_combination() {
        let mut tap = WinTap::default();
        let held = Ready {
            others_held: true,
            ..ordinary()
        };
        assert_eq!(tap.down(LEFT_WINDOWS, 0, || held), DownStep::Pass, "a combination was masked");
        assert_eq!(tap.up(LEFT_WINDOWS, 100), UpStep::Nothing);
    }

    #[test]
    fn both_windows_keys_together_are_a_combination() {
        let mut tap = WinTap::default();
        assert_eq!(tap.down(LEFT_WINDOWS, 0, ordinary), DownStep::PassAndMask);
        tap.masked(true);
        assert_eq!(tap.down(RIGHT_WINDOWS, 40, ordinary), DownStep::Pass);
        assert_eq!(tap.up(RIGHT_WINDOWS, 80), UpStep::Nothing);
        assert_eq!(tap.up(LEFT_WINDOWS, 120), UpStep::Nothing, "both keys together summoned");
    }

    #[test]
    fn a_repeat_masks_once() {
        let mut tap = WinTap::default();
        let (masks, summons) = run(
            &mut tap,
            &[
                (LEFT_WINDOWS, true, 0),
                (LEFT_WINDOWS, true, 250),
                (LEFT_WINDOWS, true, 283),
                (LEFT_WINDOWS, false, 500),
            ],
            ordinary(),
        );
        assert_eq!((masks, summons), (1, 1));
    }

    /// The elevated edge: a Windows key whose down an elevated window had.
    #[test]
    fn an_up_never_seen_down_summons_nothing() {
        let mut tap = WinTap::default();
        assert_eq!(tap.up(LEFT_WINDOWS, 100), UpStep::Nothing);
        assert_eq!(tap.up(RIGHT_WINDOWS, 100), UpStep::Nothing);
    }

    #[test]
    fn a_press_whose_up_was_missed_is_replaced_by_the_next() {
        let mut tap = WinTap::default();
        assert_eq!(tap.down(LEFT_WINDOWS, 0, ordinary), DownStep::PassAndMask);
        tap.masked(true);
        // Its up went to an elevated window. The next press, seconds later, is a press.
        let (masks, summons) = run(
            &mut tap,
            &[(LEFT_WINDOWS, true, 5_000), (LEFT_WINDOWS, false, 5_100)],
            ordinary(),
        );
        assert_eq!((masks, summons), (1, 1));
        // And the clock wrapping between them changes nothing.
        let mut wrapped = WinTap::default();
        let (masks, summons) = run(
            &mut wrapped,
            &[(LEFT_WINDOWS, true, u32::MAX - 50), (LEFT_WINDOWS, false, 60)],
            ordinary(),
        );
        assert_eq!((masks, summons), (1, 1), "the wrapping clock broke a tap");
    }

    /// Another program's injected key is seen as typed; only Flashrail's own is not.
    #[test]
    fn another_programs_injected_tap_summons() {
        const LLKHF_INJECTED: u32 = 0x10;
        assert!(seen(LLKHF_INJECTED, 0), "an on-screen keyboard's Windows key was not seen");
        assert!(seen(LLKHF_INJECTED, 0x1234), "a remapper's marked key was not seen");
        assert!(seen(0, 0));
        assert!(!seen(LLKHF_INJECTED, crate::synthetic::FLASHRAIL_SYNTHETIC));
        let mut tap = WinTap::default();
        let (masks, summons) = run(
            &mut tap,
            &[(LEFT_WINDOWS, true, 0), (LEFT_WINDOWS, false, 60)],
            ordinary(),
        );
        assert_eq!((masks, summons), (1, 1));
    }

    #[test]
    fn a_failed_mask_summons_nothing() {
        let mut tap = WinTap::default();
        assert_eq!(tap.down(LEFT_WINDOWS, 0, ordinary), DownStep::PassAndMask);
        tap.masked(false);
        assert_eq!(tap.up(LEFT_WINDOWS, 100), UpStep::Nothing, "Start and Flashrail would both open");
    }

    #[test]
    fn the_key_is_left_to_windows_when_off_or_sticky() {
        for (name, ready) in [
            (
                "off",
                Ready {
                    enabled: false,
                    ..ordinary()
                },
            ),
            (
                "Sticky Keys",
                Ready {
                    sticky_keys: true,
                    ..ordinary()
                },
            ),
        ] {
            let mut tap = WinTap::default();
            let (masks, summons) = run(
                &mut tap,
                &[(LEFT_WINDOWS, true, 0), (LEFT_WINDOWS, false, 100)],
                ready,
            );
            assert_eq!((masks, summons), (0, 0), "{name}");
        }
    }

    #[test]
    fn a_remote_desktop_window_or_start_in_front_gets_the_key_untouched() {
        for front in [Front::RemoteClient, Front::StartOrSearch] {
            let mut tap = WinTap::default();
            let (masks, summons) = run(
                &mut tap,
                &[(LEFT_WINDOWS, true, 0), (LEFT_WINDOWS, false, 100)],
                Ready {
                    front,
                    ..ordinary()
                },
            );
            assert_eq!((masks, summons), (0, 0), "{front:?}");
        }
    }

    /// W1b m4: a core window counts as Start or Search only while it is shown; `ShellHost.exe`'s
    /// hidden one in front leaves the tap Flashrail's. Only a core window is asked anything.
    #[test]
    fn a_hidden_or_cloaked_core_window_in_front_is_not_start() {
        let units = |name: &str| name.encode_utf16().collect::<Vec<u16>>();
        let core = units(CORE_WINDOW);
        assert_eq!(front_of(&core, || true, || true), Front::StartOrSearch);
        assert_eq!(
            front_of(&core, || false, || true),
            Front::Ordinary,
            "a hidden or cloaked core window of Start's program read as Start"
        );
        assert_eq!(front_of(&core, || true, || false), Front::Ordinary);
        assert_eq!(front_of(&units(REMOTE_CLIENT), || true, || true), Front::RemoteClient);
        let asked = Cell::new(false);
        let front = front_of(
            &units("Notepad"),
            || {
                asked.set(true);
                true
            },
            || {
                asked.set(true);
                true
            },
        );
        assert_eq!(front, Front::Ordinary);
        assert!(!asked.get(), "an ordinary window was asked what a core window is");
    }

    /// The same on this machine: every core window of Start's or Search's program that is hidden
    /// or cloaked now (ShellHost keeps one while Start is shut) reads as ordinary in front. Reads
    /// windows only; a machine with no such window has nothing to show.
    #[cfg(windows)]
    #[test]
    fn this_machines_hidden_core_windows_are_not_start() {
        use windows::core::BOOL;
        use windows::Win32::Foundation::{HWND, LPARAM};
        use windows::Win32::UI::WindowsAndMessaging::EnumWindows;
        unsafe extern "system" fn each(window: HWND, found: LPARAM) -> BOOL {
            // SAFETY: the Vec passed by the call below, alive for its length.
            let found = unsafe { &mut *(found.0 as *mut Vec<isize>) };
            found.push(window.0 as isize);
            BOOL(1)
        }
        let mut windows: Vec<isize> = Vec::new();
        // SAFETY: the callback writes only into the Vec passed, during the call.
        let _ = unsafe { EnumWindows(Some(each), LPARAM(&mut windows as *mut Vec<isize> as isize)) };
        let mut hidden = 0;
        for window in windows {
            let window = HWND(window as *mut core::ffi::c_void);
            if os::hidden_start_window(window) {
                hidden += 1;
                assert_eq!(
                    os::front_window(window),
                    Front::Ordinary,
                    "a hidden core window of Start's or Search's program read as Start"
                );
            }
        }
        println!("win_tap: {hidden} hidden core windows of Start's or Search's program");
    }

    /// What Windows is asked is asked once a press, at its first down, never for a repeat.
    #[test]
    fn the_readiness_is_asked_once_a_press() {
        let mut tap = WinTap::default();
        let asked = Cell::new(0);
        for time in [0, 250, 283, 316] {
            tap.down(LEFT_WINDOWS, time, || {
                asked.set(asked.get() + 1);
                ordinary()
            });
        }
        tap.up(LEFT_WINDOWS, 400);
        assert_eq!(asked.get(), 1);
    }
}
