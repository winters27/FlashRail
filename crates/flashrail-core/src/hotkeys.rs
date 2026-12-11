//! Global hotkeys through the low-level keyboard hook.
//!
//! ## Why the hook and not only `RegisterHotKey`
//!
//! Windows' registration is first come, first served and says nothing about
//! who came first: a key another program holds is refused with no name
//! attached, and the shortcut crate cannot even name some keys (the Menu key
//! has no entry in its table, so it fails as if the key were taken). Flashrail
//! already keeps a `WH_KEYBOARD_LL` hook on the machine for snippet expansion,
//! the hyper key and the double-tap, and that hook sees every keystroke before
//! any registration does. A chord matched here is swallowed, so nothing behind
//! Flashrail sees it: Flashrail is the first layer, whatever else wanted the key.
//!
//! ## Why the registrations stay
//!
//! A hook cannot prove it is alive. Windows removes a slow low-level hook
//! silently, and from the inside everything still looks armed (`hooks.rs`).
//! The registrations are kept as the backstop: while the hook is alive it
//! swallows the key and they never fire; if the hook has died they still
//! summon, and the summon is the moment `hooks::check` puts the hook back. A
//! registration Windows refuses is therefore not a dead key any more, only a
//! missing backstop, and the settings row says exactly that.
//!
//! ## What it costs
//!
//! One virtual-key comparison per keystroke against a list of a few entries,
//! inside a callback that already runs for the features above. The modifier
//! state is only read when the key itself matches. The hook is armed whenever
//! any hotkey is set or the Windows-key tap is an open binding, which on a
//! default install is both (`hotkey.open` is the tap and Alt+Space).

use crate::core::Core;

/// A chord as the hook sees it: which modifiers must be down, and the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chord {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
}

/// What a chord does. The same functions the registrations call.
#[derive(Debug, Clone)]
pub enum Target {
    Summon,
    Switcher,
    Capture,
    CaptureScreen,
    Record,
    LastRegion,
    ReadText,
    ReadQr,
    ScrollCapture,
    Binding(crate::bindings::Binding),
}

impl Target {
    /// What the key does, in a few words, for the log.
    pub fn name(&self) -> &str {
        match self {
            Target::Summon => "the summon key",
            Target::Switcher => "the switcher key",
            Target::Capture => "the capture key",
            Target::CaptureScreen => "the whole-screen capture key",
            Target::Record => "the recording key",
            Target::LastRegion => "the capture last region key",
            Target::ReadText => "the extract text key",
            Target::ReadQr => "the read QR code key",
            Target::ScrollCapture => "the scrolling capture key",
            Target::Binding(binding) => &binding.action,
        }
    }
}

/// Which layer took the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Heard {
    /// The keyboard hook, which takes every bound chord first.
    ByTheHook,
    /// A registration, which only fires when the hook did not take the key.
    ByRegistration,
    /// One of Flashrail's own windows, which handed the key over.
    ByFlashrailsWindow,
    /// A lone tap of the Windows key, which only the hook can see (`crate::win_tap`).
    ByWindowsKey,
    /// Flashrail launched again while running, which forwards a summon. A tap that opened Start
    /// instead of Flashrail is the sign of a dead hook, and launching Flashrail from Start is the
    /// usual answer, so this summon checks the hook as a registration's does.
    BySecondLaunch,
}

impl Heard {
    /// Whether the key reached Flashrail some way other than the hook, while the keyboard was
    /// demonstrably in use: the moment to check the hook is alive.
    pub fn checks_the_hook(self) -> bool {
        matches!(self, Heard::ByRegistration | Heard::BySecondLaunch)
    }
}

#[derive(Debug, Clone)]
pub struct Hotkey {
    pub accelerator: String,
    pub chord: Chord,
    pub target: Target,
}

/// The modifiers down at a keystroke.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Held {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

/// Every hotkey the preferences name, in the order they are checked: each open binding that is a
/// chord (the Windows-key tap is not one, and is watched apart), then the others.
pub fn from_prefs(prefs: &crate::preferences::Preferences) -> Vec<Hotkey> {
    let mut out = Vec::new();
    for chord in prefs.hotkey.open_chords() {
        push(&mut out, chord, Target::Summon);
    }
    push(&mut out, &prefs.hotkey.switcher, Target::Switcher);
    push(&mut out, &prefs.hotkey.capture, Target::Capture);
    push(&mut out, &prefs.hotkey.capture_screen, Target::CaptureScreen);
    push(&mut out, &prefs.screenshot.hotkeys.record, Target::Record);
    push(
        &mut out,
        &prefs.screenshot.hotkeys.last_region,
        Target::LastRegion,
    );
    push(&mut out, &prefs.screenshot.hotkeys.text, Target::ReadText);
    push(&mut out, &prefs.screenshot.hotkeys.qr, Target::ReadQr);
    push(
        &mut out,
        &prefs.screenshot.hotkeys.scroll,
        Target::ScrollCapture,
    );
    for binding in &prefs.bindings {
        push(&mut out, &binding.accelerator, Target::Binding(binding.clone()));
    }
    out
}

fn push(out: &mut Vec<Hotkey>, accelerator: &str, target: Target) {
    if let Some(chord) = parse(accelerator) {
        out.push(Hotkey {
            accelerator: accelerator.to_string(),
            chord,
            target,
        });
    }
}

/// The first hotkey this keystroke is, if it is one.
///
/// Exact on the modifiers: Ctrl+K is not Ctrl+Shift+K, and a chord with no
/// modifiers matches only a bare press.
pub fn hit<'a>(hotkeys: &'a [Hotkey], vk: u32, held: Held) -> Option<&'a Hotkey> {
    hotkeys.iter().find(|one| {
        one.chord.vk == vk
            && one.chord.ctrl == held.ctrl
            && one.chord.alt == held.alt
            && one.chord.shift == held.shift
            && one.chord.win == held.win
    })
}

/// Whether a key is one somebody holds down while pressing another.
///
/// Both the left and the right of each pair, plus the two that stand for
/// either. A chord is recorded against the unsided code, so the sided ones
/// only ever appear as something held.
pub fn is_modifier(vk: u32) -> bool {
    matches!(
        vk,
        // Shift, Ctrl, Alt, either side.
        0x10 | 0x11 | 0x12
        // The two Windows keys.
        | 0x5B | 0x5C
        // Left and right Shift, Ctrl and Alt named separately.
        | 0xA0..=0xA5
    )
}

/// A bound key arrived while the hook still believed it was held down.
///
/// Said out loud because the branch that reports this swallows the key and
/// dispatches nothing, so from the outside it is a key that has stopped
/// working: the program underneath does not see it either.
///
/// Written on the runtime for the same reason `dispatch` runs its work there.
/// This is called from inside a low-level hook callback.
pub fn note_still_held(core: &'static Core, vk: u32) {
    core.threads.handle().spawn(async move {
        crate::say!("hotkey vk {vk:#04x} swallowed, the hook still holds it")
    });
}

/// A bound key arrived with modifiers down, and no chord matched them.
///
/// The key falls through to whatever is in front, which is correct, and used
/// to happen without a word. A modifier Windows still believes is down is one
/// of the few ways a chord that is set correctly never fires, and the only way
/// to tell is to print what was read.
///
/// **The caller decides when this is worth saying, and only calls it when
/// something was held.** Chords are matched on the key first, so with
/// `Ctrl+Alt+W` bound the calling branch is reached by every plain `w` typed
/// anywhere on the machine. That is not the failure, and a task spawned per
/// keystroke to say so would be a real cost for no information.
pub fn note_no_chord(core: &'static Core, vk: u32, held: Held) {
    core.threads.handle().spawn(async move {
        crate::say!("hotkey vk {vk:#04x} seen, no chord matches {held:?}")
    });
}

/// Runs what a chord does, on the runtime.
///
/// A low-level hook callback is something Windows expects back promptly, so
/// nothing here waits: everything, the log line included, is a task. Writing
/// a line inside the callback would stall every keystroke on the machine.
///
/// A summon or capture key a registration heard is the evidence the hook did
/// not take it, so the hook is checked afterwards, never before: nothing
/// belongs between a key being pressed and the launcher or the overlay being
/// on screen.
///
/// `pressed_at` is when the key went down, taken where it was heard, so a
/// summon's timing counts the time the press spent reaching here.
pub fn dispatch(core: &'static Core, target: Target, heard: Heard, pressed_at: std::time::Instant) {
    let runtime = core.threads.handle();
    let said = target.name().to_string();
    runtime.spawn(async move { crate::say!("hotkey {said} ({heard:?})") });
    let check = move || {
        if heard.checks_the_hook() {
            crate::hooks::check(core, crate::hooks::Cause::Typed);
        }
    };
    match target {
        Target::Summon => {
            runtime.spawn(async move {
                crate::summon::toggle_main(core, pressed_at);
                check();
            });
        }
        Target::Switcher => {
            runtime.spawn(async move { crate::summon::show_switcher(core) });
        }
        Target::Capture => {
            runtime.spawn(async move {
                crate::commands::system::clear_pending_hotkey_mode(core);
                if let Err(reason) = crate::commands::system::put_overlay_up(core).await {
                    notify_hotkey_error(core, "capture key", reason);
                }
                check();
            });
        }
        Target::CaptureScreen => {
            runtime.spawn(async move {
                if let Err(reason) = crate::commands::system::copy_every_screen(core).await {
                    notify_hotkey_error(core, "capture key", reason);
                }
                check();
            });
        }
        Target::Record => {
            runtime.spawn(async move {
                let res = if crate::commands::system::is_recording_active(core) {
                    crate::commands::system::toggle_recording(core)
                        .await
                        .map(|_| ())
                } else {
                    crate::commands::system::open_overlay_for_hotkey(
                        core,
                        crate::commands::system::HotkeyCaptureMode::Record,
                    )
                    .await
                };
                if let Err(reason) = res {
                    notify_hotkey_error(core, "recording key", reason);
                }
                check();
            });
        }
        Target::LastRegion => {
            runtime.spawn(async move {
                if let Err(reason) = crate::commands::system::run_last_region(core).await {
                    notify_hotkey_error(core, "last region key", reason);
                }
                check();
            });
        }
        Target::ReadText => {
            runtime.spawn(async move {
                if let Err(reason) = crate::commands::system::open_overlay_for_hotkey(
                    core,
                    crate::commands::system::HotkeyCaptureMode::Text,
                )
                .await
                {
                    notify_hotkey_error(core, "extract text key", reason);
                }
                check();
            });
        }
        Target::ReadQr => {
            runtime.spawn(async move {
                if let Err(reason) = crate::commands::system::open_overlay_for_hotkey(
                    core,
                    crate::commands::system::HotkeyCaptureMode::Qr,
                )
                .await
                {
                    notify_hotkey_error(core, "read QR key", reason);
                }
                check();
            });
        }
        Target::ScrollCapture => {
            runtime.spawn(async move {
                if let Err(reason) = crate::commands::system::open_overlay_for_hotkey(
                    core,
                    crate::commands::system::HotkeyCaptureMode::Scroll,
                )
                .await
                {
                    notify_hotkey_error(core, "scrolling capture key", reason);
                }
                check();
            });
        }
        Target::Binding(binding) => {
            runtime.spawn(async move { crate::bindings::fire(core, &binding).await });
        }
    }
}

fn notify_hotkey_error(core: &'static Core, label: &str, reason: String) {
    crate::say!("{label}: {reason}");
    core.capture_notices
        .push(crate::commands::system::CaptureNotice {
            title: reason,
            detail: None,
            warn: true,
        });
}

/// An accelerator, as the settings recorder writes it, as a chord.
///
/// The recorder writes the browser's names for keys (`ContextMenu`, `Pause`,
/// `PageUp`) and its own for a few (`Up`, `Space`, `Escape`), and the
/// modifiers in any order. A single character is looked up on the keyboard
/// layout, so `;` and `[` are the keys marked that way on this machine; a
/// letter or digit is its own virtual key on every layout.
pub fn parse(accelerator: &str) -> Option<Chord> {
    let mut parts: Vec<&str> = accelerator.split('+').map(str::trim).collect();
    let key = parts.pop().filter(|k| !k.is_empty())?;

    let mut chord = Chord {
        ctrl: false,
        alt: false,
        shift: false,
        win: false,
        vk: 0,
    };
    for part in parts {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => chord.ctrl = true,
            "alt" | "opt" | "option" => chord.alt = true,
            "shift" => chord.shift = true,
            "super" | "win" | "meta" | "cmd" | "command" => chord.win = true,
            _ => return None,
        }
    }

    chord.vk = vk_of(key)?;
    Some(chord)
}

/// The virtual key a name stands for.
fn vk_of(key: &str) -> Option<u32> {
    let lower = key.to_ascii_lowercase();
    let named = match lower.as_str() {
        "space" => 0x20,
        "up" | "arrowup" => 0x26,
        "down" | "arrowdown" => 0x28,
        "left" | "arrowleft" => 0x25,
        "right" | "arrowright" => 0x27,
        "enter" | "return" => 0x0D,
        "tab" => 0x09,
        "escape" | "esc" => 0x1B,
        "backspace" => 0x08,
        "delete" | "del" => 0x2E,
        "insert" | "ins" => 0x2D,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" | "pgup" => 0x21,
        "pagedown" | "pgdn" => 0x22,
        "capslock" => 0x14,
        "scrolllock" => 0x91,
        "numlock" => 0x90,
        "printscreen" | "prtsc" | "print screen" => 0x2C,
        "pause" => 0x13,
        // The key between right Alt and right Ctrl, which opens the context
        // menu. The browser calls it ContextMenu; keyboards print a menu.
        "contextmenu" | "apps" | "menu" => 0x5D,
        // The rest of what a keyboard can send and a browser can name. The
        // names are the browser's own (KeyboardEvent.key), because that is
        // what the recorder writes; the numbers are Windows' virtual keys.
        "clear" => 0x0C,
        "cancel" => 0x03,
        "help" => 0x2F,
        "select" => 0x29,
        "print" => 0x2A,
        "execute" => 0x2B,
        "sleep" | "standby" => 0x5F,
        "audiovolumeup" => 0xAF,
        "audiovolumedown" => 0xAE,
        "audiovolumemute" => 0xAD,
        "mediaplaypause" => 0xB3,
        "mediaplay" => 0xFA,
        "mediapause" => 0xB3,
        "mediastop" => 0xB2,
        "mediatracknext" => 0xB0,
        "mediatrackprevious" => 0xB1,
        "browserhome" => 0xAC,
        "browserback" => 0xA6,
        "browserforward" => 0xA7,
        "browserrefresh" => 0xA8,
        "browserstop" => 0xA9,
        "browsersearch" => 0xAA,
        "browserfavorites" => 0xAB,
        "launchmail" => 0xB4,
        "launchmediaplayer" | "selectmedia" => 0xB5,
        "launchapplication1" | "launchapp1" | "launchmycomputer" => 0xB6,
        "launchapplication2" | "launchapp2" | "launchcalculator" => 0xB7,
        "numpadadd" | "add" => 0x6B,
        "numpadsubtract" | "subtract" => 0x6D,
        "numpadmultiply" | "multiply" => 0x6A,
        "numpaddivide" | "divide" => 0x6F,
        "numpaddecimal" | "decimal" => 0x6E,
        "separator" => 0x6C,
        "attn" => 0xF6,
        "crsel" => 0xF7,
        "exsel" => 0xF8,
        "eraseeof" => 0xF9,
        "zoom" => 0xFB,
        "play" => 0xFA,
        _ => 0,
    };
    if named != 0 {
        return Some(named);
    }

    if let Some(number) = lower.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&number) {
            return Some(0x70 + number - 1);
        }
    }
    if let Some(digit) = lower.strip_prefix("numpad").and_then(|n| n.parse::<u32>().ok()) {
        if digit <= 9 {
            return Some(0x60 + digit);
        }
    }

    let mut chars = key.chars();
    let (first, rest) = (chars.next()?, chars.next());
    if rest.is_some() {
        return None;
    }
    if first.is_ascii_alphanumeric() {
        return Some(first.to_ascii_uppercase() as u32);
    }
    layout_vk(first)
}

/// Canonical accelerator key name for a Windows virtual-key code (`VK_*`).
///
/// Inverse of [`vk_of`]: used by the `WH_KEYBOARD_LL` hotkey-capture path so
/// keys GPUI drops (notably `VK_SNAPSHOT` / Print Screen, `Pause`, `ScrollLock`,
/// media/browser/launch keys, and numpad operators) record cleanly in Settings.
pub fn name_of_vk(vk: u32) -> Option<String> {
    let named = match vk {
        0x20 => "Space",
        0x26 => "Up",
        0x28 => "Down",
        0x25 => "Left",
        0x27 => "Right",
        0x0D => "Enter",
        0x09 => "Tab",
        0x1B => "Escape",
        0x08 => "Backspace",
        0x2E => "Delete",
        0x2D => "Insert",
        0x24 => "Home",
        0x23 => "End",
        0x21 => "PageUp",
        0x22 => "PageDown",
        0x91 => "ScrollLock",
        0x2C => "PrintScreen",
        0x13 => "Pause",
        0x5D => "ContextMenu",
        0x0C => "Clear",
        0x03 => "Cancel",
        0x2F => "Help",
        0x29 => "Select",
        0x2A => "Print",
        0x2B => "Execute",
        0x5F => "Sleep",
        0xAF => "AudioVolumeUp",
        0xAE => "AudioVolumeDown",
        0xAD => "AudioVolumeMute",
        0xB3 => "MediaPlayPause",
        0xB2 => "MediaStop",
        0xB0 => "MediaTrackNext",
        0xB1 => "MediaTrackPrevious",
        0xAC => "BrowserHome",
        0xA6 => "BrowserBack",
        0xA7 => "BrowserForward",
        0xA8 => "BrowserRefresh",
        0xA9 => "BrowserStop",
        0xAA => "BrowserSearch",
        0xAB => "BrowserFavorites",
        0xB4 => "LaunchMail",
        0xB5 => "LaunchMediaPlayer",
        0xB6 => "LaunchApp1",
        0xB7 => "LaunchApp2",
        0x6B => "NumpadAdd",
        0x6D => "NumpadSubtract",
        0x6A => "NumpadMultiply",
        0x6F => "NumpadDivide",
        0x6E => "NumpadDecimal",
        0x6C => "Separator",
        _ => "",
    };
    if !named.is_empty() {
        return Some(named.to_string());
    }
    if (0x70..=0x87).contains(&vk) {
        return Some(format!("F{}", vk - 0x70 + 1));
    }
    if (0x60..=0x69).contains(&vk) {
        return Some(format!("Numpad{}", vk - 0x60));
    }
    if (b'A' as u32..=b'Z' as u32).contains(&vk) || (b'0' as u32..=b'9' as u32).contains(&vk) {
        return Some((vk as u8 as char).to_string());
    }
    layout_char(vk).map(|c| c.to_string())
}

/// Unshifted layout character for an OEM virtual-key code (punctuation like `;`, `[`, `/`).
#[cfg(windows)]
fn layout_char(vk: u32) -> Option<char> {
    use windows::Win32::UI::Input::KeyboardAndMouse::{MapVirtualKeyW, MAPVK_VK_TO_CHAR};

    // SAFETY: pure read-only lookup against the active keyboard layout.
    let mapped = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_CHAR) };
    // High bit marks a dead key; low 16 bits hold the UTF-16 code unit.
    if mapped == 0 || (mapped & 0x8000_0000) != 0 {
        return None;
    }
    let ch = char::from_u32(mapped & 0xFFFF)?;
    (!ch.is_control() && !ch.is_whitespace() && ch != '+').then_some(ch)
}

#[cfg(not(windows))]
fn layout_char(_vk: u32) -> Option<char> {
    None
}

/// The virtual key that types a character on this keyboard layout.
#[cfg(windows)]
fn layout_vk(c: char) -> Option<u32> {
    use windows::Win32::UI::Input::KeyboardAndMouse::VkKeyScanW;

    let mut units = [0u16; 2];
    let encoded = c.encode_utf16(&mut units);
    if encoded.len() != 1 {
        return None;
    }
    // SAFETY: takes a UTF-16 unit and returns a plain value.
    let scan = unsafe { VkKeyScanW(encoded[0]) };
    if scan == -1 {
        return None;
    }
    Some((scan as u16 & 0xFF) as u32)
}

#[cfg(not(windows))]
fn layout_vk(_c: char) -> Option<u32> {
    None
}

/// The modifiers down right now, asked of Windows at the keystroke.
#[cfg(windows)]
pub fn held_now() -> Held {
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
    };

    // SAFETY: takes a virtual key and returns a plain value.
    let down = |vk: i32| unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 };

    Held {
        ctrl: down(VK_CONTROL.0 as i32),
        alt: down(VK_MENU.0 as i32),
        shift: down(VK_SHIFT.0 as i32),
        win: down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32),
    }
}

#[cfg(not(windows))]
pub fn held_now() -> Held {
    Held::default()
}

/// Whether one key is physically down right now.
#[cfg(windows)]
pub fn key_down(vk: u32) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;

    // SAFETY: takes a virtual key and returns a plain value.
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

#[cfg(not(windows))]
pub fn key_down(_vk: u32) -> bool {
    false
}

/// Waits until none of `keys` is down, polling `down` and calling `pause`
/// between polls, giving up after `max_polls`. Answers whether they were all
/// released.
///
/// For a chord that was just recorded. The settings window saves on the
/// key-down that recorded it, and Windows repeats a held key, so binding the
/// chord while its key is still under the finger hands the next repeat to
/// the binding: recording Alt+Home as the summon key summoned the launcher
/// over the settings window. Nothing is bound until the key has come up.
pub fn wait_for_release(
    keys: &[u32],
    down: impl Fn(u32) -> bool,
    pause: impl Fn(),
    max_polls: usize,
) -> bool {
    for _ in 0..max_polls {
        if !keys.iter().any(|&vk| down(vk)) {
            return true;
        }
        pause();
    }
    !keys.iter().any(|&vk| down(vk))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn binding_waits_for_the_recorded_key_to_come_up() {
        // Home is down for three polls, the way a key still under the finger
        // that recorded it is, then up. The wait ends on the first poll that
        // finds nothing down, and pauses once per poll that found something.
        let polls = Cell::new(0);
        let pauses = Cell::new(0);
        let released = wait_for_release(
            &[0x24],
            |_| {
                polls.set(polls.get() + 1);
                polls.get() <= 3
            },
            || pauses.set(pauses.get() + 1),
            300,
        );

        assert!(released);
        assert_eq!(pauses.get(), 3, "one pause per poll that found the key down");
    }

    #[test]
    fn a_key_that_never_comes_up_stops_the_wait_at_the_bound() {
        // A stuck key must not hold the settings save for ever.
        let pauses = Cell::new(0);
        let released = wait_for_release(&[0x24], |_| true, || pauses.set(pauses.get() + 1), 5);

        assert!(!released);
        assert_eq!(pauses.get(), 5);
    }

    #[test]
    fn nothing_down_means_no_wait_at_all() {
        let pauses = Cell::new(0);
        assert!(wait_for_release(&[0x24, 0x51], |_| false, || pauses.set(pauses.get() + 1), 300));
        assert_eq!(pauses.get(), 0);
    }

    fn chord(ctrl: bool, alt: bool, shift: bool, win: bool, vk: u32) -> Chord {
        Chord {
            ctrl,
            alt,
            shift,
            win,
            vk,
        }
    }

    #[test]
    fn a_key_on_its_own_is_a_chord() {
        assert_eq!(parse("F12"), Some(chord(false, false, false, false, 0x7B)));
        assert_eq!(parse("Pause"), Some(chord(false, false, false, false, 0x13)));
    }

    /// The key that started this: the shortcut crate cannot name it at all.
    #[test]
    fn the_menu_key_is_a_chord_under_every_name_it_goes_by() {
        for name in ["ContextMenu", "Menu", "Apps", "contextmenu"] {
            assert_eq!(parse(name), Some(chord(false, false, false, false, 0x5D)), "{name}");
        }
    }

    #[test]
    fn modifiers_are_read_in_any_order_and_any_spelling() {
        let wanted = Some(chord(true, false, true, false, b'K' as u32));
        assert_eq!(parse("Ctrl+Shift+K"), wanted);
        assert_eq!(parse("Shift+Control+k"), wanted);
        assert_eq!(parse("Super+Space"), Some(chord(false, false, false, true, 0x20)));
        assert_eq!(parse("Win+Space"), Some(chord(false, false, false, true, 0x20)));
        assert_eq!(parse("Alt+Space"), Some(chord(false, true, false, false, 0x20)));
    }

    /// The names a browser hands the recorder for keys nobody prints on a
    /// keycap: media, browser and launch keys, and the numpad operators.
    #[test]
    fn the_keys_a_browser_can_name_are_all_chords() {
        for (name, vk) in [
            ("AudioVolumeMute", 0xAD),
            ("MediaPlayPause", 0xB3),
            ("BrowserBack", 0xA6),
            ("LaunchApplication2", 0xB7),
            ("NumpadAdd", 0x6B),
            ("Numpad5", 0x65),
            ("F24", 0x87),
            ("Sleep", 0x5F),
            ("PrintScreen", 0x2C),
            ("Insert", 0x2D),
        ] {
            assert_eq!(parse(name), Some(chord(false, false, false, false, vk)), "{name}");
        }
    }

    #[test]
    fn what_is_not_a_chord_is_refused_rather_than_guessed() {
        assert_eq!(parse(""), None);
        assert_eq!(parse("Ctrl+"), None);
        assert_eq!(parse("Hyper+K"), None);
        assert_eq!(parse("Ctrl+Bogus"), None);
        assert_eq!(parse("F25"), None);
    }

    #[test]
    fn a_hit_is_exact_about_its_modifiers() {
        let hotkeys = vec![
            Hotkey {
                accelerator: "Ctrl+K".into(),
                chord: parse("Ctrl+K").unwrap(),
                target: Target::Summon,
            },
            Hotkey {
                accelerator: "K".into(),
                chord: parse("K").unwrap(),
                target: Target::Switcher,
            },
        ];
        let held = |ctrl: bool, shift: bool| Held {
            ctrl,
            alt: false,
            shift,
            win: false,
        };

        assert!(matches!(
            hit(&hotkeys, b'K' as u32, held(true, false)).map(|h| &h.target),
            Some(Target::Summon)
        ));
        assert!(matches!(
            hit(&hotkeys, b'K' as u32, held(false, false)).map(|h| &h.target),
            Some(Target::Switcher)
        ));
        assert!(hit(&hotkeys, b'K' as u32, held(true, true)).is_none(), "Ctrl+Shift+K is not Ctrl+K");
        assert!(hit(&hotkeys, b'J' as u32, held(true, false)).is_none());
    }

    /// Every key somebody holds while pressing another is named as one.
    ///
    /// The hook clears its held-key latch when a key that is not a modifier
    /// goes down, so a modifier this misses would clear the latch mid-chord
    /// and let an auto-repeating hotkey fire twice. A key this wrongly claims
    /// is a modifier can never clear a stuck latch, which is the failure the
    /// latch clearing exists for.
    #[test]
    fn every_key_somebody_holds_is_named_as_one() {
        for (vk, what) in [
            (0x10, "Shift"),
            (0x11, "Ctrl"),
            (0x12, "Alt"),
            (0x5B, "the left Windows key"),
            (0x5C, "the right Windows key"),
            (0xA0, "left Shift"),
            (0xA1, "right Shift"),
            (0xA2, "left Ctrl"),
            (0xA3, "right Ctrl"),
            (0xA4, "left Alt"),
            (0xA5, "right Alt"),
        ] {
            assert!(is_modifier(vk), "{what} ({vk:#04x}) is held, not pressed");
        }

        for (vk, what) in [
            (0x5D, "the Menu key"),
            (0x2C, "Print Screen"),
            (b'K' as u32, "a letter"),
            (0x20, "Space"),
            (0x1B, "Escape"),
        ] {
            assert!(
                !is_modifier(vk),
                "{what} ({vk:#04x}) is a key somebody binds, and one that can \
                 never clear a stuck latch is a key that stays dead"
            );
        }
    }

    #[test]
    fn shot_hotkeys_register_all_five_targets_and_skip_empty_chords() {
        let mut prefs = crate::preferences::Preferences::default();
        prefs.hotkey.open.clear();
        prefs.hotkey.switcher.clear();
        prefs.hotkey.capture.clear();
        prefs.hotkey.capture_screen.clear();
        assert!(
            from_prefs(&prefs).is_empty(),
            "empty ShotHotkeys must not produce any hook entries"
        );

        prefs.screenshot.hotkeys.record = "Ctrl+Shift+R".into();
        prefs.screenshot.hotkeys.last_region = "Ctrl+Shift+L".into();
        prefs.screenshot.hotkeys.text = "Ctrl+Shift+T".into();
        prefs.screenshot.hotkeys.qr = "Ctrl+Shift+Q".into();
        prefs.screenshot.hotkeys.scroll = "Ctrl+Shift+S".into();

        let keys = from_prefs(&prefs);
        assert_eq!(keys.len(), 5);
        assert!(matches!(keys[0].target, Target::Record));
        assert!(matches!(keys[1].target, Target::LastRegion));
        assert!(matches!(keys[2].target, Target::ReadText));
        assert!(matches!(keys[3].target, Target::ReadQr));
        assert!(matches!(keys[4].target, Target::ScrollCapture));
        for k in &keys {
            assert!(!k.target.name().is_empty());
        }
        let held = Held {
            ctrl: true,
            alt: false,
            shift: true,
            win: false,
        };
        assert!(matches!(
            hit(&keys, b'R' as u32, held).map(|h| &h.target),
            Some(Target::Record)
        ));
        assert!(matches!(
            hit(&keys, b'L' as u32, held).map(|h| &h.target),
            Some(Target::LastRegion)
        ));
        assert!(matches!(
            hit(&keys, b'T' as u32, held).map(|h| &h.target),
            Some(Target::ReadText)
        ));
        assert!(matches!(
            hit(&keys, b'Q' as u32, held).map(|h| &h.target),
            Some(Target::ReadQr)
        ));
        assert!(matches!(
            hit(&keys, b'S' as u32, held).map(|h| &h.target),
            Some(Target::ScrollCapture)
        ));
    }

    #[test]
    fn name_of_vk_round_trips_through_parse_for_named_and_alnum_keys() {
        for vk in [
            0x2C, 0x13, 0x91, 0x5D, 0x20, 0x0D, 0x09, 0x1B, 0x08, 0x2E, 0x2D, 0x24, 0x23, 0x21,
            0x22, 0x25, 0x26, 0x27, 0x28, 0x5F, 0xAD, 0xAE, 0xAF, 0xB0, 0xB1, 0xB2, 0xB3, 0xA6,
            0xA7, 0xA8, 0xA9, 0xAA, 0xAB, 0xAC, 0xB4, 0xB5, 0xB6, 0xB7, 0x6A, 0x6B, 0x6D, 0x6E,
            0x6F, 0x70, 0x7B, 0x87, 0x60, 0x69, b'A' as u32, b'Z' as u32, b'0' as u32, b'9' as u32,
        ] {
            let name = name_of_vk(vk).unwrap_or_else(|| panic!("missing name for vk {vk:#04x}"));
            let parsed = parse(&name).unwrap_or_else(|| panic!("parse failed for {name}"));
            assert_eq!(parsed.vk, vk, "round-trip mismatch for {name}");
        }
        assert_eq!(name_of_vk(0x2C).as_deref(), Some("PrintScreen"));
        assert_eq!(parse("PrtSc").map(|c| c.vk), Some(0x2C));
        assert_eq!(parse("PgUp").map(|c| c.vk), Some(0x21));
        assert_eq!(parse("PgDn").map(|c| c.vk), Some(0x22));
        assert_eq!(parse("Ins").map(|c| c.vk), Some(0x2D));
    }
}
