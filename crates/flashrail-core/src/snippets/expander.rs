//! Expanding a snippet where it was typed.
//!
//! A `WH_KEYBOARD_LL` hook keeps a rolling buffer of what has been typed, and
//! when the tail of that buffer is a snippet's keyword it deletes the keyword
//! and puts the snippet in its place.
//!
//! The hook itself follows the one already proven in
//! [`crate::dictation::hotkey`], with one important difference: **this one
//! never swallows a key.** Dictation's hook eats Enter and Escape while a
//! recording is running; this watches and lets everything through, so a
//! misbehaving snippet can never stop the keyboard working.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use arc_swap::ArcSwap;

use crate::snippets::store::Snippet;

/// How much typing is remembered.
///
/// Long enough for any reasonable keyword and short enough that the buffer is
/// never a meaningful record of what someone wrote. It lives in memory only
/// and is cleared by anything that means "a new context": Enter, Tab, Escape,
/// an arrow, or a click.
const BUFFER_CHARS: usize = 64;

/// What the hook has seen typed lately.
///
/// Separate from the matching so the whole rolling-buffer rule set can be
/// tested without a keyboard.
#[derive(Debug, Default)]
pub struct Typed {
    buffer: String,
}

impl Typed {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn as_str(&self) -> &str {
        &self.buffer
    }

    /// Records one typed character.
    pub fn push(&mut self, c: char) {
        // Whitespace ends a word but not a context: a keyword may be preceded
        // by a space, so the buffer keeps going.
        self.buffer.push(c);

        while self.buffer.chars().count() > BUFFER_CHARS {
            // Popping from the front by character, because a byte-wise drain
            // would split a multi-byte character in half.
            let mut chars = self.buffer.chars();
            chars.next();
            self.buffer = chars.as_str().to_string();
        }
    }

    /// Removes the last character, for a backspace.
    pub fn backspace(&mut self) {
        self.buffer.pop();
    }

    /// Forgets everything.
    ///
    /// Called for anything that means the caret has moved somewhere else:
    /// Enter, Tab, Escape, an arrow key, or a mouse click. Without this a
    /// keyword typed at the end of one line would still be sitting in the
    /// buffer three fields later.
    pub fn clear(&mut self) {
        self.buffer.clear();
    }

    /// Records every character one key event produced.
    ///
    /// More than one is ordinary rather than exotic. A key on a layout with a
    /// ligature produces two characters, a dead key followed by its base
    /// produces the accented form, and anything outside the basic plane, which
    /// is most emoji, is two UTF-16 units that are one character. This used to
    /// take the first unit and only when there was exactly one of them, so all
    /// three arrived as nothing or as half a character.
    pub fn push_all(&mut self, chars: &[char]) {
        for c in chars {
            self.push(*c);
        }
    }

    /// Drops the last `count` characters, after they have been replaced.
    pub fn consume(&mut self, count: usize) {
        for _ in 0..count {
            self.buffer.pop();
        }
    }
}

/// Backspace's virtual key.
const BACKSPACE: u32 = 0x08;

/// `VK_PROCESSKEY`.
///
/// Windows substitutes this for the real key when an input method editor has
/// taken it for a composition, which is every key typed into a Japanese,
/// Chinese or Korean IME while a word is being built. It is not a key and it
/// types nothing.
const PROCESS_KEY: u32 = 0xE5;

/// The most characters one key event can produce.
///
/// The size of the buffer handed to `ToUnicode`, so the two cannot disagree.
pub const PRODUCED_MAX: usize = 8;

/// Which modifiers were down when a key arrived.
///
/// Left and right Alt are separate because that is the only thing that tells
/// AltGr from a Ctrl+Alt shortcut. See [`Held::alt_gr`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Held {
    pub ctrl: bool,
    pub left_alt: bool,
    pub right_alt: bool,
}

impl Held {
    /// Whether this is AltGr rather than two modifiers.
    ///
    /// **On a layout that has an AltGr key, right Alt is that key**, and the
    /// keyboard driver sends a synthetic left Ctrl press immediately before the
    /// right Alt press. So AltGr reaches a low-level hook as Ctrl down together
    /// with right Alt down, and there is no flag anywhere saying which of those
    /// two the user actually pressed.
    ///
    /// A genuine Ctrl+Alt chord is Ctrl with the **left** Alt, because that is
    /// the Alt a person reaches for when they mean Alt. That is the whole
    /// distinction, and it is the reason left and right Alt are held apart
    /// here rather than collapsed into `VK_MENU` the way the rest of Windows
    /// collapses them.
    ///
    /// It is not quite enough on its own. On a US layout right Alt is only Alt,
    /// so Ctrl plus right Alt is a real shortcut that happens to look exactly
    /// like AltGr. [`judge_key`] settles that case by asking Windows what the
    /// key types and treating "nothing" as the shortcut it was.
    pub fn alt_gr(self) -> bool {
        self.ctrl && self.right_alt && !self.left_alt
    }

    /// Whether a modifier is held that makes this a shortcut rather than
    /// typing.
    ///
    /// AltGr is deliberately not one, which is the fix: a German keyword
    /// containing `@` could never be typed while it was.
    pub fn chord(self) -> bool {
        (self.ctrl || self.left_alt || self.right_alt) && !self.alt_gr()
    }
}

/// What one key event does to the rolling buffer.
///
/// Borrowed rather than owned, so the typing path allocates nothing. This runs
/// for every keystroke on the machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Effect<'a> {
    /// The buffer is untouched.
    Nothing,
    /// Drop the last character.
    Backspace,
    /// Forget everything, because what is in the buffer is no longer the text
    /// immediately behind the caret.
    Clear,
    /// Append these.
    Type(&'a [char]),
}

/// Whether the key went to an input method editor instead of to the field.
///
/// The buffer has to be forgotten when it did, and that is the answer to the
/// second half of this item rather than merely refusing to invent a character
/// for a key that has none. **While an IME is composing, characters are landing
/// in the field that Flashrail cannot see.** The buffer would still hold whatever
/// was typed before the composition started, no longer immediately behind the
/// caret, and the next keyword to match would delete that many characters from
/// the middle of the user's Japanese. Deleting somebody's text is worse than
/// failing to expand.
fn ime_took_it(vk: u32) -> bool {
    vk == PROCESS_KEY
}

/// Whether this key could type anything at all, before Windows is asked.
///
/// Purely about cost. `MapVirtualKeyW` followed by `ToUnicode` is the most
/// expensive thing on this path by a wide margin and it would otherwise run for
/// every keystroke on the machine including every arrow key and every shortcut.
/// Everything this refuses is a case [`judge_key`] answers without looking at a
/// character, and a test holds those two to that.
pub fn could_type(vk: u32, held: Held) -> bool {
    !ime_took_it(vk) && !resets_context(vk) && !held.chord() && vk != BACKSPACE
}

/// What one key does to the buffer.
///
/// Pure, and that is the point. The three failures this settles are a German
/// layout, a Japanese IME and a character outside the basic plane, none of
/// which can be installed on the machine Flashrail is developed on. Separating the
/// decision from everything that needs Windows makes each of them a fixture
/// instead of something nobody can run.
///
/// `produced` is what Windows said the key types, which is only consulted when
/// [`could_type`] said it was worth asking.
pub fn judge_key<'a>(vk: u32, held: Held, produced: &'a [char]) -> Effect<'a> {
    // An IME composition first, because Windows has replaced the real key with
    // `VK_PROCESSKEY` and every question below would be asked about the wrong
    // key.
    if ime_took_it(vk) || resets_context(vk) {
        return Effect::Clear;
    }

    // Before backspace, deliberately. Ctrl+Backspace deletes a whole word, so
    // dropping one character from the buffer would leave it holding text the
    // field no longer has.
    if held.chord() {
        return Effect::Clear;
    }

    if vk == BACKSPACE {
        return Effect::Backspace;
    }

    // A control character is not typing. Reachable only under AltGr and from
    // keys with no printable form, because everything that types a control
    // character on its own resets the context above.
    if produced.is_empty() || produced.iter().any(|c| c.is_control()) {
        /*
         * Ctrl and right Alt were down and the layout made nothing of them.
         *
         * So this was a Ctrl+Alt shortcut on a layout with no AltGr, which is
         * every US keyboard, and it has to reset the buffer like any other
         * shortcut. Windows is the only thing that knows which of the two it
         * was, and this is where its answer is read.
         */
        return if held.alt_gr() {
            Effect::Clear
        } else {
            Effect::Nothing
        };
    }

    Effect::Type(produced)
}

/// The characters in the UTF-16 units `ToUnicode` wrote.
///
/// Returns how many were decoded into `out`. A lone surrogate decodes to
/// nothing at all rather than to a replacement character: half of a character
/// is not a character, and putting one in the buffer would make every later
/// comparison against a keyword wrong.
pub fn produced(units: &[u16], out: &mut [char]) -> usize {
    let mut count = 0;

    for decoded in char::decode_utf16(units.iter().copied()) {
        if count == out.len() {
            break;
        }

        let Ok(c) = decoded else {
            return 0;
        };

        out[count] = c;
        count += 1;
    }

    count
}

/// Whether a virtual-key means the caret has gone somewhere else.
///
/// Anything that moves the caret invalidates the buffer, because what was
/// typed before it is no longer immediately behind the caret.
#[cfg(windows)]
pub fn resets_context(vk: u32) -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse as vk_codes;

    matches!(
        vk,
        x if x == vk_codes::VK_RETURN.0 as u32
            || x == vk_codes::VK_TAB.0 as u32
            || x == vk_codes::VK_ESCAPE.0 as u32
            || x == vk_codes::VK_LEFT.0 as u32
            || x == vk_codes::VK_RIGHT.0 as u32
            || x == vk_codes::VK_UP.0 as u32
            || x == vk_codes::VK_DOWN.0 as u32
            || x == vk_codes::VK_HOME.0 as u32
            || x == vk_codes::VK_END.0 as u32
            || x == vk_codes::VK_PRIOR.0 as u32
            || x == vk_codes::VK_NEXT.0 as u32
            || x == vk_codes::VK_DELETE.0 as u32
    )
}

#[cfg(not(windows))]
pub fn resets_context(_vk: u32) -> bool {
    false
}

/// Shared state the hook thread and the app both touch.
#[derive(Clone, Default)]
pub struct Expander {
    inner: Arc<Inner>,
}

#[derive(Default)]
struct Inner {
    typed: Mutex<Typed>,
    /// The keywords to watch for, cached here because the hook runs on its
    /// own thread with no route back to the store.
    ///
    /// An `ArcSwap` rather than a `Mutex<Vec<_>>`, and it matters. This is
    /// read on **every keystroke inside a low-level hook callback**, which
    /// Windows expects to return promptly: a `Mutex` there would deep-copy
    /// every snippet's whole text per character, and would block the user's
    /// actual keystroke for as long as a save held the lock. Reading an
    /// `ArcSwap` is lock free and costs a refcount bump.
    snippets: ArcSwap<Vec<Snippet>>,
    enabled: AtomicBool,
    running: AtomicBool,
    /// The thread the hook is installed on, so it can be told to stop.
    ///
    /// A low-level keyboard hook is called for **every keystroke on the
    /// machine**, in every application, forever. Leaving it installed when
    /// expansion is switched off means Flashrail is still in the path of every key
    /// the user presses in order to do nothing with it, which is the exact
    /// shape of cost rule 23 exists to refuse.
    ///
    /// Zero means not running. A thread id is never zero.
    thread: std::sync::atomic::AtomicU32,
    /// Set while the replacement is being typed, so the synthetic keystrokes
    /// Flashrail sends are not read back in as more typing.
    replacing: AtomicBool,
    /*
     * The other thing watching the keyboard.
     *
     * The hook stopped being only about snippets when double-tapping a
     * modifier arrived. There is one hook because there should only ever be
     * one: it is called for every keystroke on the machine, in every
     * application, and a second one for a second feature would double that
     * for nothing. Two consumers, one path through it.
     *
     * A `Mutex` rather than an `ArcSwap` because this is written on every
     * keystroke rather than read: it is a modifier and a timestamp, and the
     * lock is held for the length of a comparison.
     */
    taps: Mutex<crate::taps::Taps>,
    /// The key that stands in for four modifiers, if one has been chosen.
    hyper: Mutex<crate::hyper::Hyper>,
    /// What double-tapping does, or nothing when it does nothing.
    ///
    /// Read inside the hook, so it is swapped rather than locked, and held as
    /// one value so the modifier and what it opens cannot be read a moment
    /// apart and disagree.
    tap_binding: ArcSwap<Option<TapBinding>>,
    /// The global hotkeys, taken here ahead of any registration. Read on
    /// every keystroke, so an `ArcSwap` for the same reason `snippets` is.
    hotkeys: ArcSwap<Vec<crate::hotkeys::Hotkey>>,
    /// The key a hotkey is holding down, so its auto-repeat and its release
    /// are swallowed with it rather than fed to the program behind Flashrail.
    hotkey_held: std::sync::atomic::AtomicU32,
    /// Whether a lone Windows-key tap is one of the open bindings (`crate::win_tap`).
    windows_key: AtomicBool,
    /// Whether Escape is transiently held for an active countdown or unfocused capture overlay.
    esc_hold: AtomicBool,
    /// Latched once Escape down is swallowed so auto-repeat and release stay swallowed.
    esc_held: AtomicBool,
    /// Callback invoked on the first Escape down while `esc_hold` is armed.
    outside_esc: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// Set for a test core: [`arm`] then panics instead of putting a hook on the machine.
    real_hook_forbidden: AtomicBool,
}

/// Which modifier opens what, when it is tapped twice.
#[derive(Debug, Clone)]
pub struct TapBinding {
    pub modifier: crate::taps::Modifier,
    pub window_ms: u64,
}

impl Expander {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn set_snippets(&self, snippets: Vec<Snippet>) {
        self.inner.snippets.store(Arc::new(snippets));
    }

    /// What double-tapping a modifier opens, or nothing.
    pub fn set_tap_binding(&self, binding: Option<TapBinding>) {
        self.inner.tap_binding.store(Arc::new(binding));

        // What the machine did a moment ago is no guide once the gesture has
        // changed underneath it.
        if let Ok(mut taps) = self.inner.taps.lock() {
            taps.reset();
        }
    }

    fn tap_binding(&self) -> arc_swap::Guard<Arc<Option<TapBinding>>> {
        self.inner.tap_binding.load()
    }

    /// The modifier whose double tap the hook answers to now, if any.
    pub fn tap_modifier(&self) -> Option<crate::taps::Modifier> {
        self.tap_binding().as_ref().as_ref().map(|binding| binding.modifier)
    }

    /// Whether the hook is worth having installed at all.
    ///
    /// **One answer, asked in both places that decide.** Startup and the
    /// settings window each choose whether to arm it, and a hook armed by one
    /// rule and stopped by another is a hook that is on when it should be off
    /// or the reverse. Every drift of this shape in this codebase has cost an
    /// afternoon.
    pub fn wanted(&self) -> bool {
        self.is_enabled()
            || self.tap_binding().is_some()
            || self.hyper_on()
            || !self.inner.hotkeys.load().is_empty()
            || self.windows_key()
            || self.inner.esc_hold.load(Ordering::Relaxed)
    }

    /// Sets or clears the transient Escape hold callback.
    pub fn set_esc_hold(&self, cb: Option<Arc<dyn Fn() + Send + Sync>>) {
        let active = cb.is_some();
        if !active {
            self.inner.esc_hold.store(false, Ordering::Release);
        }
        if let Ok(mut slot) = self.inner.outside_esc.lock() {
            *slot = cb;
        }
        if active {
            self.inner.esc_hold.store(true, Ordering::Release);
        }
    }

    /// Evaluates one key event against the transient Escape hold, returning `true` when the key
    /// must be swallowed (`LRESULT(1)`).
    pub fn handle_esc(&self, vk: u32, down: bool, up: bool) -> bool {
        const VK_ESCAPE: u32 = 0x1B;
        if up && vk == VK_ESCAPE && self.inner.esc_held.swap(false, Ordering::Relaxed) {
            return true;
        }
        if down && vk != VK_ESCAPE && !crate::hotkeys::is_modifier(vk) {
            self.inner.esc_held.store(false, Ordering::Relaxed);
        }
        if vk == VK_ESCAPE && self.inner.esc_hold.load(Ordering::Acquire) {
            if down && !self.inner.esc_held.swap(true, Ordering::Relaxed) {
                let cb = self
                    .inner
                    .outside_esc
                    .lock()
                    .ok()
                    .and_then(|slot| slot.clone());
                if let Some(cb) = cb {
                    cb();
                }
            }
            return true;
        }
        false
    }

    /// Whether a lone tap of the Windows key opens Flashrail. Read at each Windows-key press's
    /// first down, so a change takes effect at the next press.
    pub fn set_windows_key(&self, on: bool) {
        self.inner.windows_key.store(on, Ordering::Relaxed);
    }

    pub fn windows_key(&self) -> bool {
        self.inner.windows_key.load(Ordering::Relaxed)
    }

    /// For tests: while set, [`arm`] panics, naming its caller, rather than install the keyboard
    /// hook, so no path a test core takes (a save, a dispatch, a session wake) puts a hook on the
    /// machine that masks the person's Windows key or takes a chord. `support::core_in` sets it
    /// for every case's core; a case that means to arm the hook clears it on its own core.
    #[doc(hidden)]
    pub fn forbid_real_hook(&self, forbidden: bool) {
        self.inner
            .real_hook_forbidden
            .store(forbidden, Ordering::SeqCst);
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    fn real_hook_forbidden(&self) -> bool {
        self.inner.real_hook_forbidden.load(Ordering::SeqCst)
    }

    /// Whether the hook answers to `accelerator` as an open binding: for the settings row that
    /// shows it as a switch.
    pub fn opens_with(&self, accelerator: &str) -> bool {
        let Some(chord) = crate::hotkeys::parse(accelerator) else {
            return false;
        };
        self.inner
            .hotkeys
            .load()
            .iter()
            .any(|one| matches!(one.target, crate::hotkeys::Target::Summon) && one.chord == chord)
    }

    /// The global hotkeys the hook answers to. Replaced whole on every
    /// settings write, which is rare; read on every keystroke, which is not.
    pub fn set_hotkeys(&self, hotkeys: Vec<crate::hotkeys::Hotkey>) {
        self.set_hotkeys_with(hotkeys, crate::hotkeys::key_down);
    }

    /// The same, asking `down` whether a chord's key is pressed right now.
    ///
    /// A chord whose key is down at the moment it is bound is a chord somebody
    /// is still holding in the recorder that bound it: the settings window
    /// saves on the key-down, and Windows repeats a held key, so the next
    /// repeat would arrive at a hook that now answers to it. That is how
    /// recording Alt+Home as the summon key summoned the launcher over the
    /// settings window mid-keystroke.
    ///
    /// Latching the key now reuses the swallow-until-key-up the hook already
    /// keeps for a chord that fired: nothing dispatches, and the program
    /// underneath sees no repeats, until the key has been let go. Any other
    /// save leaves the latch clear, as before.
    pub fn set_hotkeys_with(
        &self,
        hotkeys: Vec<crate::hotkeys::Hotkey>,
        down: impl Fn(u32) -> bool,
    ) {
        let still_pressed = hotkeys
            .iter()
            .map(|one| one.chord.vk)
            .find(|&vk| down(vk))
            .unwrap_or(0);
        self.inner.hotkeys.store(Arc::new(hotkeys));
        self.inner
            .hotkey_held
            .store(still_pressed, std::sync::atomic::Ordering::Relaxed);
    }

    /// Which key stands in for four modifiers, or none.
    ///
    /// Setting it forgets whatever was held, because a hyper key changed while
    /// it was down leaves nothing to send the release that would clear it, and
    /// every keystroke afterwards would become a chord nobody asked for.
    pub fn set_hyper(&self, key: Option<u32>) {
        if let Ok(mut hyper) = self.inner.hyper.lock() {
            hyper.set(key);
        }
    }

    pub fn hyper_on(&self) -> bool {
        self.inner
            .hyper
            .lock()
            .map(|hyper| hyper.on())
            .unwrap_or(false)
    }

    pub fn set_enabled(&self, enabled: bool) {
        self.inner.enabled.store(enabled, Ordering::SeqCst);
        if !enabled {
            self.reset();
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.inner.enabled.load(Ordering::SeqCst)
    }

    pub fn reset(&self) {
        if let Ok(mut typed) = self.inner.typed.lock() {
            typed.clear();
        }
    }

    /// The snippets it expands, as last set.
    pub fn snippets(&self) -> arc_swap::Guard<Arc<Vec<Snippet>>> {
        self.inner.snippets.load()
    }
}

#[cfg(windows)]
pub use windows_impl::{
    arm, armed, facts, live_mouse_hooks, move_caret_back, rearm, replace, settled, stop,
    stray_timers, windows_key_costs,
};

#[cfg(windows)]
mod windows_impl {
    use super::*;
    use crate::core::Core;
    use crate::threads::Writes;
    use std::sync::atomic::AtomicU64;
    use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, GetKeyState, MapVirtualKeyW, ToUnicode, MAPVK_VK_TO_VSC, VIRTUAL_KEY,
        VK_BACK, VK_CAPITAL, VK_CONTROL, VK_MENU, VK_SHIFT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, GetMessageW, KillTimer, PostThreadMessageW, SetTimer, SetWindowsHookExW,
        UnhookWindowsHookEx, HHOOK, KBDLLHOOKSTRUCT, MSG, WH_KEYBOARD_LL, WH_MOUSE_LL, WM_APP,
        WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN, WM_MOUSEHWHEEL, WM_MOUSEWHEEL,
        WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WM_XBUTTONDOWN,
    };

    thread_local! {
        /// The core the hook procedure answers to, on the hook's own thread.
        ///
        /// A hook procedure is a bare function pointer with no user data, and
        /// Windows calls it only on the thread that installed it, while that
        /// thread pumps. So what it needs is that thread's own: set as the
        /// thread starts, before the hook is installed, and gone with it. The
        /// core holds the expander, so the one value reaches both.
        static HOOKED: std::cell::OnceCell<&'static Core> = const { std::cell::OnceCell::new() };

        /// The Windows-key press under way, on the hook's thread: both hooks that feed it run
        /// here, and a new hook thread (a reinstall, a session reconnect) starts it idle.
        static TAP: std::cell::RefCell<crate::win_tap::WinTap> =
            std::cell::RefCell::new(crate::win_tap::WinTap::default());

        /// The mouse hook and its thread timer, while a tap is armed.
        static MOUSE: std::cell::Cell<Option<(isize, usize)>> = const { std::cell::Cell::new(None) };
    }

    /// Posted to the hook's own thread: a tap was armed, so the mouse is watched until it ends.
    const MOUSE_ON: u32 = WM_APP + 1;
    /// Posted to the hook's own thread: the tap ended, so the mouse is let go.
    const MOUSE_OFF: u32 = WM_APP + 2;
    /// Posted to the hook's own thread: a press's first down asked for the mask.
    const MASK: u32 = WM_APP + 3;

    /// Mouse hooks installed now, in this process: 0 at rest, 1 while a tap is armed.
    static LIVE_MOUSE_HOOKS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    /// `WM_TIMER`s that reached the hook's thread with no mouse hook to take out: a thread
    /// timer is periodic, so one left running would keep waking the thread at rest.
    static STRAY_TIMERS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// How long the latest Windows-key first downs took to handle inside the callback, in
    /// microseconds: what is in front, Sticky Keys, the modifiers held and posting the mask.
    static COSTS: [std::sync::atomic::AtomicU32; 256] =
        [const { std::sync::atomic::AtomicU32::new(0) }; 256];
    static COSTS_TAKEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    pub fn live_mouse_hooks() -> u32 {
        LIVE_MOUSE_HOOKS.load(Ordering::SeqCst)
    }

    pub fn stray_timers() -> u32 {
        STRAY_TIMERS.load(Ordering::SeqCst)
    }

    /// The handling times recorded since the process started, the latest 256 at most.
    pub fn windows_key_costs() -> Vec<u32> {
        let taken = COSTS_TAKEN.load(Ordering::SeqCst).min(COSTS.len());
        COSTS[..taken]
            .iter()
            .map(|cost| cost.load(Ordering::Relaxed))
            .collect()
    }

    /// The Windows-key watcher's share of one key event: before anything else looks at it, so it
    /// sees keys the hyper key or a chord then swallows. Never swallows anything itself.
    fn watch_windows_key(core: &'static Core, vk: u32, down: bool, time: u32) {
        use crate::win_tap::{DownStep, UpStep};

        // Another key with no press under way costs a comparison and a borrow.
        TAP.with(|tap| {
            let Ok(mut tap) = tap.try_borrow_mut() else {
                return;
            };
            if !crate::win_tap::is_windows_key(vk) && !tap.armed() {
                return;
            }
            let was = tap.armed();
            if down {
                let began = std::time::Instant::now();
                let mut asked = false;
                let step = tap.down(vk, time, || {
                    asked = true;
                    readiness(core, vk)
                });
                if step == DownStep::PassAndMask {
                    // Sent from the pump once this callback has returned (`send_mask`), so it
                    // comes after the down in the input stream: a key sent from inside the
                    // callback reaches every hook installed before this one ahead of the down
                    // being handled (read on 26300 by the real-window recorder, W1b).
                    // SAFETY: posts to this hook's own thread, which reads it in its pump.
                    let posted = unsafe {
                        PostThreadMessageW(GetCurrentThreadId(), MASK, WPARAM(0), LPARAM(0))
                    };
                    if posted.is_err() {
                        tap.masked(false);
                        say_unmasked(core);
                    }
                }
                if asked {
                    let at = COSTS_TAKEN.fetch_add(1, Ordering::SeqCst) % COSTS.len();
                    COSTS[at].store(
                        began.elapsed().as_micros().min(u128::from(u32::MAX)) as u32,
                        Ordering::Relaxed,
                    );
                }
            } else if tap.up(vk, time) == UpStep::Summon {
                crate::hotkeys::dispatch(
                    core,
                    crate::hotkeys::Target::Summon,
                    crate::hotkeys::Heard::ByWindowsKey,
                    std::time::Instant::now(),
                );
            }
            let now = tap.armed();
            if now != was {
                // SAFETY: posts to this hook's own thread, which reads it in its pump.
                unsafe {
                    let _ = PostThreadMessageW(
                        GetCurrentThreadId(),
                        if now { MOUSE_ON } else { MOUSE_OFF },
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        });
    }

    /// The mask a press's first down asked for, sent from the hook thread's pump after the
    /// callback that asked returned. A mask that could not be sent spends the press, so Windows
    /// opens Start and Flashrail does not open beside it.
    fn send_mask(core: &'static Core) {
        let sent = crate::input::blank();
        let spent = TAP.with(|tap| {
            let Ok(mut tap) = tap.try_borrow_mut() else {
                return false;
            };
            let was = tap.armed();
            tap.masked(sent);
            was && !tap.armed()
        });
        if spent {
            mouse_off();
        }
        if !sent {
            say_unmasked(core);
        }
    }

    /// Said off the hook's thread, which must stay free for the next key.
    fn say_unmasked(core: &'static Core) {
        core.threads.handle().spawn(async {
            crate::say!("the Windows key's mask was not sent; Start opens this time")
        });
    }

    /// What decides whether this press is Flashrail's, asked of Windows once, at its first down.
    fn readiness(core: &'static Core, vk: u32) -> crate::win_tap::Ready {
        if !core.expander.windows_key() {
            return crate::win_tap::Ready::LEFT_TO_WINDOWS;
        }
        crate::win_tap::Ready {
            enabled: true,
            sticky_keys: crate::win_tap::os::sticky_keys(),
            others_held: crate::win_tap::os::others_held(vk),
            front: crate::win_tap::os::front(),
        }
    }

    /// Puts the mouse hook in for an armed tap, with a timer that takes it out at the bound.
    fn mouse_on() {
        // A press spent before this was read (its mask not sent) needs no mouse watched.
        let armed = TAP.with(|tap| tap.try_borrow().is_ok_and(|tap| tap.armed()));
        if MOUSE.get().is_some() || !armed {
            return;
        }
        // SAFETY: installed and pumped on this thread, and taken out by `mouse_off` on it.
        unsafe {
            let Ok(hook) = SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), None, 0) else {
                return;
            };
            let timer = SetTimer(None, 0, crate::win_tap::TAP_WITHIN, None);
            MOUSE.set(Some((hook.0 as isize, timer)));
            LIVE_MOUSE_HOOKS.fetch_add(1, Ordering::SeqCst);
        }
    }

    /// Takes the mouse hook and its timer out. A thread timer repeats until killed.
    fn mouse_off() {
        let Some((hook, timer)) = MOUSE.take() else {
            return;
        };
        // SAFETY: the hook and timer `mouse_on` made on this thread.
        unsafe {
            if timer != 0 {
                let _ = KillTimer(None, timer);
            }
            let _ = UnhookWindowsHookEx(HHOOK(hook as *mut core::ffi::c_void));
        }
        LIVE_MOUSE_HOOKS.fetch_sub(1, Ordering::SeqCst);
    }

    /// A press, a click or a wheel turn while a tap is armed disarms it. Moves are ignored, and
    /// nothing is swallowed.
    unsafe extern "system" fn mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let message = wparam.0 as u32;
            let pressed = matches!(
                message,
                WM_LBUTTONDOWN
                    | WM_RBUTTONDOWN
                    | WM_MBUTTONDOWN
                    | WM_XBUTTONDOWN
                    | WM_MOUSEWHEEL
                    | WM_MOUSEHWHEEL
            );
            if pressed {
                TAP.with(|tap| {
                    if let Ok(mut tap) = tap.try_borrow_mut() {
                        tap.mouse_button();
                    }
                });
                // SAFETY: posts to this hook's own thread.
                unsafe {
                    let _ =
                        PostThreadMessageW(GetCurrentThreadId(), MOUSE_OFF, WPARAM(0), LPARAM(0));
                }
            }
        }
        // SAFETY: the chain is always continued with what Windows handed in.
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    /// Installs the core's hook on a registered thread, once.
    ///
    /// A quit ends the thread's pump the way switching expansion off does.
    ///
    /// The one place the hook is put in, so a test core's guard lives here
    /// ([`Expander::forbid_real_hook`]): the panic names the caller and the path that led to it.
    #[track_caller]
    pub fn arm(core: &'static Core) {
        if core.expander.real_hook_forbidden() {
            panic!(
                "a test core armed the real keyboard hook, from {}:\n{}",
                std::panic::Location::caller(),
                std::backtrace::Backtrace::force_capture()
            );
        }
        let expander = core.expander.clone();
        if expander.inner.running.swap(true, Ordering::SeqCst) {
            return;
        }

        let started = core.threads.spawn("snippet-hook", Writes::No, move |quit| {
            HOOKED.with(|hooked| {
                let _ = hooked.set(core);
            });
            // SAFETY: the hook is installed and pumped on this thread,
            // which is what `SetWindowsHookExW` requires, and released
            // when the pump ends.
            unsafe {
                let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), None, 0)
                else {
                    crate::say!("could not install the snippet hook");
                    expander.inner.running.store(false, Ordering::SeqCst);
                    return;
                };

                // Published only once the hook is really installed, so
                // stopping cannot race ahead of starting and post a quit
                // to a thread that has not begun pumping.
                let thread = GetCurrentThreadId();
                expander.inner.thread.store(thread, Ordering::SeqCst);
                quit.on_raise(move || {
                    // SAFETY: posts to this hook's own thread, which ends its
                    // pump on it; a thread already gone makes this fail.
                    let _ = PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0));
                });

                // Said, because a hook that installs quietly and a hook
                // that was never asked for read the same in the log.
                crate::say!(
                    "snippet hook installed, watching {} hotkey(s)",
                    expander.inner.hotkeys.load().len()
                );

                /*
                 * Cleared however this thread ends, including by unwinding.
                 *
                 * Written as a guard rather than as two lines after the
                 * loop: a panic anywhere in the pump would otherwise skip
                 * them, leaving `running` true and `thread` non-zero
                 * forever, and `arm` returns early when `running` is true.
                 * The hook would be gone and could never be put back
                 * without restarting Flashrail.
                 */
                struct ClearOnExit(Expander);

                impl Drop for ClearOnExit {
                    fn drop(&mut self) {
                        self.0.inner.thread.store(0, Ordering::SeqCst);
                        self.0.inner.running.store(false, Ordering::SeqCst);
                    }
                }

                let _clear = ClearOnExit(expander.clone());

                // The messages the Windows-key watcher posts itself, and its timer's tick.
                let mut message = MSG::default();
                while GetMessageW(&mut message, None, 0, 0).as_bool() {
                    match message.message {
                        MASK => send_mask(core),
                        MOUSE_ON => mouse_on(),
                        MOUSE_OFF => mouse_off(),
                        WM_TIMER => {
                            if MOUSE.get().is_none() {
                                STRAY_TIMERS.fetch_add(1, Ordering::SeqCst);
                            }
                            mouse_off();
                        }
                        _ => {}
                    }
                }

                mouse_off();
                let _ = UnhookWindowsHookEx(hook);
            }
        });
        if let Err(err) = started {
            crate::say!("could not start the snippet hook: {err}");
            core.expander.inner.running.store(false, Ordering::SeqCst);
        }
    }

    /// Every keystroke this hook has been called for.
    ///
    /// The one thing that distinguishes an installed hook from a working one.
    /// **Windows silently removes a low-level hook whose callback takes too
    /// long** and tells nobody: the thread stays parked in `GetMessageW`, the
    /// handle stays valid, `armed` keeps answering true, and every keyword
    /// quietly stops firing. Without a count there is nothing to look at and
    /// no way to tell that from "the keyword is wrong".
    ///
    /// The dictation hook has had this since the day its trigger died for two
    /// silent reasons at once. Same idea, same reason.
    static KEYS_SEEN: AtomicU64 = AtomicU64::new(0);

    /// Whether the hook is installed right now.
    pub fn armed(expander: &Expander) -> bool {
        expander.inner.thread.load(Ordering::SeqCst) != 0
    }

    /// What can be said about the hook without guessing.
    ///
    /// `installed` is what Flashrail believes; `keys_seen` is what actually
    /// happened. Installed with a count stuck at zero while somebody types is
    /// the signature of a hook Windows took away.
    pub fn facts(expander: &Expander) -> (bool, u64) {
        (armed(expander), KEYS_SEEN.load(Ordering::Relaxed))
    }

    /// Takes the hook out and lets its thread finish.
    ///
    /// Not merely stopping it matching. The hook is on the machine's keyboard
    /// path whether or not it does anything with what it sees, so switching
    /// expansion off has to remove it rather than teach it to ignore
    /// everything.
    ///
    /// `WM_QUIT` rather than a flag: the thread is blocked in `GetMessageW`,
    /// so a flag would only be read the next time a message arrived, and no
    /// message ever arrives on that queue.
    pub fn stop(expander: &Expander) {
        let thread = expander.inner.thread.load(Ordering::SeqCst);
        if thread == 0 {
            return;
        }

        // SAFETY: posts to a thread id read from the hook thread itself. A
        // thread that has already finished makes this fail rather than fault,
        // which is why the result is only reported.
        unsafe {
            if PostThreadMessageW(thread, WM_QUIT, WPARAM(0), LPARAM(0)).is_err() {
                crate::say!("the snippet hook did not stop");
            }
        }
    }

    /// How long a re-install waits for the old hook's thread to let go.
    ///
    /// It is blocked in `GetMessageW` with a `WM_QUIT` already on its queue, so
    /// this is a scheduling delay rather than any real work. The bound exists
    /// because giving up and leaving the hook off is better than a thread that
    /// waits forever on the one path whose whole job is recovery.
    const LETS_GO_WITHIN: std::time::Duration = std::time::Duration::from_millis(500);

    /// Takes the hook out and puts it straight back, and says whether it
    /// worked.
    ///
    /// The only way to recover a hook Windows removed for being slow. It does
    /// that silently: the thread stays parked in `GetMessageW`, the handle
    /// stays valid and `armed` keeps answering true, so `arm` on its own sees a
    /// hook that is already running and returns without doing anything. The
    /// teardown is the part that matters.
    ///
    /// Safe to call repeatedly. `stop` on a hook that is not running returns at
    /// once, `arm` refuses a second install while one is starting, and the wait
    /// below is what stops the two from crossing: `arm` reads the same `running`
    /// flag the old thread clears on its way out, so re-installing before it has
    /// gone would look like an install that was already under way and quietly do
    /// nothing.
    ///
    /// **Never on a thread anybody is waiting for.** It sleeps.
    pub fn rearm(core: &'static Core) -> bool {
        let expander = &core.expander;
        stop(expander);

        let deadline = std::time::Instant::now() + LETS_GO_WITHIN;
        while expander.inner.running.load(Ordering::SeqCst) {
            if std::time::Instant::now() >= deadline {
                crate::say!("the old snippet hook thread would not let go");
                return false;
            }

            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        arm(core);
        settled(expander)
    }

    /// Whether the hook is there, waiting briefly for an answer.
    ///
    /// `arm` returns before the hook exists. It spawns the thread that installs
    /// it, and the thread id is published from inside that thread once
    /// `SetWindowsHookExW` has really returned a handle, so `armed` immediately
    /// after `arm` says no about a hook that is about to be fine.
    ///
    /// This is the difference between reporting that Flashrail cannot watch the
    /// keyboard and reporting that it could not do so within a few milliseconds
    /// of being asked. Only the first is worth saying.
    ///
    /// **Never on a thread anybody is waiting for.** It sleeps.
    pub fn settled(expander: &Expander) -> bool {
        let deadline = std::time::Instant::now() + LETS_GO_WITHIN;

        while !armed(expander) {
            if std::time::Instant::now() >= deadline {
                return false;
            }

            std::thread::sleep(std::time::Duration::from_millis(5));
        }

        true
    }

    unsafe extern "system" fn keyboard_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        // SAFETY: Windows guarantees the pointer for `code >= 0`, and the
        // chain is always continued.
        let next = || unsafe { CallNextHookEx(None, code, wparam, lparam) };

        if code < 0 {
            return next();
        }

        // Counted before anything can return early, so the number answers
        // "is this hook being called at all" rather than "did it do anything".
        KEYS_SEEN.fetch_add(1, Ordering::Relaxed);

        let Some(core) = HOOKED.with(|hooked| hooked.get().copied()) else {
            return next();
        };
        let expander = &core.expander;
        // Flashrail typing a replacement is not the user typing, whichever
        // consumer is looking.
        if expander.inner.replacing.load(Ordering::SeqCst) {
            return next();
        }

        let message = wparam.0 as u32;

        let down = message == WM_KEYDOWN || message == WM_SYSKEYDOWN;
        let up = message == WM_KEYUP || message == WM_SYSKEYUP;

        // Releases matter now. Without them a held modifier cannot be told
        // from one pressed twice, because Windows repeats a held key.
        if !down && !up {
            return next();
        }

        // SAFETY: for `code >= 0` lparam is a KBDLLHOOKSTRUCT.
        let event = unsafe { *(lparam.0 as *const KBDLLHOOKSTRUCT) };

        /*
         * Flashrail's own synthetic keys must never feed the buffer, or the
         * replacement would be read back as more typing.
         *
         * **Ours specifically, not everything injected.** This tested
         * `LLKHF_INJECTED`, which means "not typed on a physical keyboard"
         * and covers a great deal more than us: key remappers, macro keys,
         * on-screen keyboards, Remote Desktop and every other remote session,
         * and accessibility tools. Snippet expansion silently did nothing for
         * anybody using any of them, with no error to explain why.
         *
         * `synthetic.rs` was written to say exactly this and the dictation
         * hook already follows it. This one stamped its own keys correctly
         * and then asked the wrong question about them.
         */
        if !crate::win_tap::seen(event.flags.0, event.dwExtraInfo) {
            return next();
        }

        let vk = event.vkCode;

        // The Windows key alone opens Flashrail. First, so it sees every key the person pressed,
        // the ones the hyper key or a chord swallow below included; it swallows nothing.
        watch_windows_key(core, vk, down, event.time);

        /*
         * The hyper key, before anything else looks at the keystroke.
         *
         * First because it decides whether this key exists at all for
         * everything downstream. A key turned into a chord must not also feed
         * the snippet buffer or the double-tap watcher: it was never typed,
         * and counting it would let Hyper+S complete a keyword or a gesture
         * nobody made.
         */
        match expander
            .inner
            .hyper
            .lock()
            .map(|mut hyper| hyper.saw(vk, !up))
            .unwrap_or(crate::hyper::Verdict::Pass)
        {
            crate::hyper::Verdict::Pass => {}
            crate::hyper::Verdict::Swallow => return LRESULT(1),
            crate::hyper::Verdict::Chord(key) => {
                crate::input::hyper(key as u16);
                return LRESULT(1);
            }
        }

        if expander.handle_esc(vk, down, up) {
            return LRESULT(1);
        }

        /*
         * The global hotkeys, ahead of every registration on the machine.
         *
         * Matched on the key first and the modifiers second, so the cost on
         * an ordinary keystroke is a scan of a few entries and nothing else.
         * A match is swallowed on the way down, on every auto-repeat while it
         * is held, and on the way up, so the program behind Flashrail sees none of
         * it: a Menu key that summons the launcher must not also open a
         * context menu. What the chord does runs off this thread.
         */
        let holding = expander.inner.hotkey_held.load(Ordering::Relaxed);
        if up && holding == vk {
            expander.inner.hotkey_held.store(0, Ordering::Relaxed);
            return LRESULT(1);
        }
        if down {
            let hotkeys = expander.inner.hotkeys.load();
            let bound = hotkeys.iter().any(|one| one.chord.vk == vk);

            if holding == vk {
                if bound {
                    crate::hotkeys::note_still_held(core, vk);
                }
                return LRESULT(1);
            }

            /*
             * A latch whose key-up never reached this hook swallows that key
             * for ever and dispatches nothing, which is indistinguishable from
             * the key being dead: the program underneath never sees it either,
             * so not even a context menu opens.
             *
             * Another ordinary key going down is proof the first one is not
             * still held, and inside a hook it is the only evidence there is.
             * Modifiers are excluded because they are pressed while a chord is
             * held on purpose, and clearing on one would let an auto-repeating
             * chord fire twice.
             */
            if holding != 0 && !crate::hotkeys::is_modifier(vk) {
                expander.inner.hotkey_held.store(0, Ordering::Relaxed);
            }

            if bound {
                let held = crate::hotkeys::held_now();
                match crate::hotkeys::hit(&hotkeys, vk, held) {
                    Some(hit) => {
                        expander.inner.hotkey_held.store(vk, Ordering::Relaxed);
                        // Swallowing Win+X leaves Windows a lone Win tap, which
                        // opens the Start menu on release. A key that types
                        // nothing, sent while Win is still down, makes it a chord.
                        if hit.chord.win {
                            crate::input::blank();
                        }
                        crate::hotkeys::dispatch(
                            core,
                            hit.target.clone(),
                            crate::hotkeys::Heard::ByTheHook,
                            std::time::Instant::now(),
                        );
                        return LRESULT(1);
                    }
                    /*
                     * Falls through to the program underneath, which is right,
                     * and is said out loud only when something was held.
                     *
                     * The match above is on the key alone, so with `Ctrl+Alt+W`
                     * bound this arm is reached by every plain `w` anybody
                     * types anywhere. Reporting those is a line per keystroke
                     * in the log and, worse, a thread spawned per keystroke on
                     * the machine. They are also not the failure: a chord's own
                     * key pressed with nothing down is somebody typing a letter.
                     *
                     * A chord that was attempted and did not fire had modifiers
                     * down, and so does the failure this exists to name, where a
                     * modifier Windows still believes is held stops a bare key
                     * from ever matching.
                     */
                    None if held != crate::hotkeys::Held::default() => {
                        crate::hotkeys::note_no_chord(core, vk, held);
                    }
                    None => {}
                }
            }
        }

        if up {
            if let Ok(mut taps) = expander.inner.taps.lock() {
                taps.release(vk);
            }
            return next();
        }

        handle_tap(core, vk);

        // The snippet buffer is the consumer that can be switched off on its
        // own. The hook may be installed purely for the gesture above.
        if expander.is_enabled() {
            handle_key(core, vk);
        }

        next()
    }

    /// Feeds one key to the double-tap watcher, and acts if it completed one.
    fn handle_tap(core: &'static Core, vk: u32) {
        let expander = &core.expander;
        let binding = expander.tap_binding();
        let Some(binding) = binding.as_ref().as_ref() else {
            return;
        };

        let fired = {
            let Ok(mut taps) = expander.inner.taps.lock() else {
                return;
            };

            // A monotonic millisecond count. `Instant` cannot be handed to a
            // pure function and compared against a number in a test, and this
            // is read once per keystroke.
            taps.press(vk, now_ms(), binding.window_ms)
        };

        if fired != Some(binding.modifier) {
            return;
        }

        // On the runtime rather than here: showing a window is not
        // something a hook callback Windows expects to return promptly should
        // sit and wait on.
        core.threads
            .handle()
            .spawn(async move { crate::summon::show_with(core, None) });
    }

    /// Milliseconds since the process started, monotonically.
    fn now_ms() -> u64 {
        use std::sync::OnceLock;
        use std::time::Instant;

        static START: OnceLock<Instant> = OnceLock::new();
        START.get_or_init(Instant::now).elapsed().as_millis() as u64
    }

    fn handle_key(core: &'static Core, vk: u32) {
        let expander = &core.expander;
        let held = held_now();

        /*
         * Windows is asked what the key types, and the answer is part of the
         * decision rather than something read afterwards.
         *
         * On a layout with AltGr there is no other way. AltGr arrives as Ctrl
         * plus right Alt, which is indistinguishable from a Ctrl+Alt shortcut
         * until the layout has been consulted: on a German keyboard AltGr+Q is
         * the character `@` and on a US keyboard the identical key state is a
         * shortcut that types nothing.
         *
         * On the stack, and only when the cheap questions have not already
         * settled it, because `ToUnicode` runs for every keystroke on the
         * machine.
         */
        let mut chars = ['\0'; PRODUCED_MAX];
        let count = if could_type(vk, held) {
            character_for(vk, held, &mut chars)
        } else {
            0
        };

        let typed_now = match judge_key(vk, held, &chars[..count]) {
            Effect::Nothing => return,
            Effect::Clear => {
                expander.reset();
                return;
            }
            Effect::Backspace => {
                if let Ok(mut typed) = expander.inner.typed.lock() {
                    typed.backspace();
                }
                return;
            }
            Effect::Type(chars) => chars,
        };

        let matched = {
            let Ok(mut typed) = expander.inner.typed.lock() else {
                return;
            };
            typed.push_all(typed_now);

            crate::snippets::store::match_keyword(
                &expander.snippets(),
                typed.as_str(),
                // Called only if the snippet that matched is limited to
                // certain programs, which is rare. See `match_keyword`.
                || crate::dictation::context::foreground_app_full().map(|app| app.path),
            )
            .map(|snippet| (snippet.id.clone(), snippet.keyword.trim().chars().count()))
        };

        let Some((id, keyword_len)) = matched else {
            return;
        };

        if let Ok(mut typed) = expander.inner.typed.lock() {
            typed.consume(keyword_len);
        }

        /*
         * Expanded on a thread of its own rather than here, and only on a
         * match, which is rare rather than hot.
         *
         * The replacement needs the clipboard, the date and a paste, and it
         * types, none of which belong on a hook callback Windows expects to
         * return promptly: anything done inside it is on the clock Windows
         * measures when it decides whether this hook is too slow to keep.
         * The thread is registered and writes the snippet's use count, so a
         * quit waits for it.
         */
        let started = core.threads.spawn("flashrail-snippet-expand", Writes::Yes, move |_| {
            if let Err(err) = crate::snippets::commands::type_into(core, &id, keyword_len) {
                crate::say!("could not expand a snippet: {err}");
            }
        });
        if let Err(err) = started {
            crate::say!("could not expand a snippet: {err}");
        }
    }

    /// Which modifiers are down at this instant.
    ///
    /// `GetAsyncKeyState`, like the dictation hook, and not `GetKeyState` as
    /// this used to. `GetKeyState` answers for the calling thread's input
    /// queue, and the hook thread has one only to park in: it installs the
    /// hook and blocks in `GetMessageW` without ever being sent a keyboard
    /// message, so what it believes about the modifiers is whatever it
    /// believed at the start. `GetAsyncKeyState` asks the system.
    ///
    /// The synthetic left Ctrl that AltGr sends is a key event of its own and
    /// goes through this same hook before the character does, so by the time a
    /// character key arrives both halves of AltGr are already down as far as
    /// the system is concerned.
    fn held_now() -> Held {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LMENU, VK_RMENU};

        // SAFETY: takes a virtual key and returns a plain value.
        let down =
            |vk: VIRTUAL_KEY| unsafe { (GetAsyncKeyState(vk.0 as i32) as u16 & 0x8000) != 0 };

        Held {
            ctrl: down(VK_CONTROL),
            left_alt: down(VK_LMENU),
            right_alt: down(VK_RMENU),
        }
    }

    /// What a key types, given the modifiers held, written into `out`.
    ///
    /// `ToUnicode` rather than a table, so a non-US layout types what its
    /// user expects: on a German keyboard the key marked Z produces `z`, and
    /// a hand-written map would say `y`.
    ///
    /// Ctrl and Alt are put into the state when they are AltGr, because that
    /// pair is exactly how `ToUnicode` is told to translate a third level: with
    /// them absent it answers for the unshifted key and `@` on a German layout
    /// would come back as `q`.
    fn character_for(vk: u32, held: Held, out: &mut [char; PRODUCED_MAX]) -> usize {
        let mut state = [0u8; 256];

        // SAFETY: every call takes an owned buffer of the documented size.
        unsafe {
            if (GetAsyncKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 {
                state[VK_SHIFT.0 as usize] = 0x80;
            }
            // The toggle rather than whether it is held down, and
            // `GetAsyncKeyState` has no answer for that, so this one stays.
            if (GetKeyState(VK_CAPITAL.0 as i32) as u16 & 0x0001) != 0 {
                state[VK_CAPITAL.0 as usize] = 0x01;
            }
            if held.alt_gr() {
                state[VK_CONTROL.0 as usize] = 0x80;
                state[VK_MENU.0 as usize] = 0x80;
            }

            let scan = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
            let mut buffer = [0u16; PRODUCED_MAX];
            // Flag 4 asks not to disturb the keyboard state, which matters
            // for dead keys: without it, typing an accent would consume it
            // here and the user's next character would come out wrong.
            let written = ToUnicode(vk, scan, Some(&state), &mut buffer, 4);

            // Zero is no translation and a negative one is a dead key, which
            // has put nothing in the field yet.
            if written <= 0 {
                return 0;
            }

            produced(&buffer[..(written as usize).min(PRODUCED_MAX)], out)
        }
    }

    /// Deletes the keyword and types the replacement.
    ///
    /// Called from the app, not the hook: it sends input, which a hook
    /// callback must not sit and wait on.
    pub fn replace(
        expander: &Expander,
        backspaces: usize,
        text: &str,
        html: &str,
        held: crate::selection::Held,
    ) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP,
            KEYEVENTF_UNICODE,
        };

        expander.inner.replacing.store(true, Ordering::SeqCst);

        let mut events: Vec<INPUT> = Vec::with_capacity(backspaces * 2 + text.len() * 2);

        for _ in 0..backspaces {
            events.push(key_event(VK_BACK.0, false));
            events.push(key_event(VK_BACK.0, true));
        }

        let paste = crate::snippets::store::wants_pasting(text, html);

        if !paste {
            for unit in text.encode_utf16() {
                events.push(unicode_event(unit, false));
                events.push(unicode_event(unit, true));
            }
        }

        if !events.is_empty() {
            // SAFETY: a live array of correctly sized INPUT records, with the
            // size taken from the type.
            unsafe {
                SendInput(&events, std::mem::size_of::<INPUT>() as i32);
            }
        }

        if paste {
            paste_text(text, html, held);
        } else {
            // Typed, so the clipboard was never written. The borrow was taken
            // before the expansion in case a placeholder read the selection,
            // and ends here having changed nothing.
            held.give_back();
        }

        expander.inner.replacing.store(false, Ordering::SeqCst);

        fn key_event(vk: u16, up: bool) -> INPUT {
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(vk),
                        wScan: 0,
                        dwFlags: if up {
                            KEYEVENTF_KEYUP
                        } else {
                            Default::default()
                        },
                        time: 0,
                        dwExtraInfo: crate::synthetic::FLASHRAIL_SYNTHETIC,
                    },
                },
            }
        }

        fn unicode_event(unit: u16, up: bool) -> INPUT {
            INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(0),
                        wScan: unit,
                        dwFlags: if up {
                            KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                        } else {
                            KEYEVENTF_UNICODE
                        },
                        time: 0,
                        dwExtraInfo: crate::synthetic::FLASHRAIL_SYNTHETIC,
                    },
                },
            }
        }
    }

    /// Puts `text` on the clipboard, pastes it, and puts back what was there.
    ///
    /// The restore is the part that matters: a snippet that silently emptied
    /// the clipboard would be a poor trade, and this path only exists for
    /// text too long to type.
    /// Puts a snippet on the clipboard, pastes it, and gives the clipboard
    /// back.
    ///
    /// `html` empty means plain text. When it is not, both formats are written
    /// in one go and the target takes whichever it understands, so a plain
    /// field still receives sensible text rather than markup as characters.
    ///
    /// Borrowed through [`crate::selection::Held`] rather than by hand, which
    /// is a fix as well as a tidying: written by hand, the write and the
    /// restore were **two clipboard changes the history recorded**, so pasting
    /// a long snippet left the snippet and then the user's own older entry
    /// sitting at the top of the history as though they had just copied both.
    /// `Held` suspends the history for the whole borrow instead of trying to
    /// count the changes.
    ///
    /// What goes back is text. A picture on the clipboard is not restored:
    /// the snippet stays on the clipboard instead of the clipboard being
    /// emptied, which is true of every borrow in Flashrail and is written down
    /// here because this is the one somebody triggers by typing.
    ///
    /// The borrow arrives from `type_snippet`, which took it before the
    /// expansion so that a `{selection}` placeholder's copy and this paste
    /// are one borrow, with one previous value to put back.
    fn paste_text(text: &str, html: &str, held: crate::selection::Held) {
        let wrote = if html.is_empty() {
            held.write(text, "snippet")
        } else {
            held.write_html(html, text, "snippet")
        };

        if !wrote {
            crate::say!("could not put a snippet on the clipboard");
            held.give_back();
            return;
        }

        // The same settle every paste in Flashrail needs: writing and immediately
        // pasting races the target application's read of the clipboard.
        std::thread::sleep(std::time::Duration::from_millis(60));
        crate::dictation::paste::chord();

        // After the paste has been read, not before. Giving it back
        // immediately would hand the target the old contents instead of the
        // snippet.
        std::thread::sleep(std::time::Duration::from_millis(120));
        held.give_back();
    }

    /// Moves the caret back `count` characters, for a `{cursor}` placeholder.
    pub fn move_caret_back(count: usize) {
        use windows::Win32::UI::Input::KeyboardAndMouse::{
            SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VK_LEFT,
        };

        if count == 0 {
            return;
        }

        let mut events = Vec::with_capacity(count * 2);
        for _ in 0..count {
            for up in [false, true] {
                events.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_LEFT,
                            wScan: 0,
                            dwFlags: if up {
                                KEYEVENTF_KEYUP
                            } else {
                                Default::default()
                            },
                            time: 0,
                            dwExtraInfo: crate::synthetic::FLASHRAIL_SYNTHETIC,
                        },
                    },
                });
            }
        }

        // SAFETY: as above.
        unsafe {
            SendInput(&events, std::mem::size_of::<INPUT>() as i32);
        }
    }
}

#[cfg(not(windows))]
pub fn arm(_core: &'static crate::core::Core) {}

#[cfg(not(windows))]
pub fn stop(_expander: &Expander) {}

/// Updates the transient Escape hold and installs or removes the keyboard hook as needed.
pub fn sync_esc_hold(
    core: &'static crate::core::Core,
    cb: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    let want = cb.is_some();
    core.expander.set_esc_hold(cb);
    #[cfg(windows)]
    {
        if want && !armed(&core.expander) && !core.expander.real_hook_forbidden() {
            arm(core);
        } else if !want && !core.expander.wanted() && armed(&core.expander) {
            stop(&core.expander);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn summon_on(vk: u32) -> crate::hotkeys::Hotkey {
        crate::hotkeys::Hotkey {
            accelerator: "Alt+Home".to_string(),
            chord: crate::hotkeys::Chord {
                ctrl: false,
                alt: true,
                shift: false,
                win: false,
                vk,
            },
            target: crate::hotkeys::Target::Summon,
        }
    }

    const VK_HOME: u32 = 0x24;

    #[test]
    fn a_chord_bound_while_its_key_is_still_down_is_latched_until_it_is_released() {
        // The recorder saves on the key-down, and a held key repeats. Without
        // the latch the next repeat fires the binding it just set.
        let expander = Expander::new();

        expander.set_hotkeys_with(vec![summon_on(VK_HOME)], |vk| vk == VK_HOME);

        assert_eq!(
            expander.inner.hotkey_held.load(Ordering::Relaxed),
            VK_HOME,
            "the key that was down when it was bound must be held back until its key-up"
        );
    }

    #[test]
    fn a_chord_bound_with_nothing_down_leaves_the_latch_clear() {
        let expander = Expander::new();

        expander.set_hotkeys_with(vec![summon_on(VK_HOME)], |_| false);

        assert_eq!(expander.inner.hotkey_held.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn the_buffer_keeps_only_the_recent_tail() {
        let mut typed = Typed::new();
        for c in "abcdefghij".repeat(20).chars() {
            typed.push(c);
        }
        assert_eq!(typed.as_str().chars().count(), BUFFER_CHARS);
    }

    #[test]
    fn trimming_the_buffer_never_splits_a_character() {
        // A byte-wise drain would leave half of a multi-byte character and
        // the next push would produce a broken string.
        let mut typed = Typed::new();
        for c in "é".repeat(BUFFER_CHARS + 20).chars() {
            typed.push(c);
        }
        assert_eq!(typed.as_str().chars().count(), BUFFER_CHARS);
        assert!(typed.as_str().chars().all(|c| c == 'é'));
    }

    #[test]
    fn backspace_removes_the_last_character() {
        let mut typed = Typed::new();
        for c in "abc".chars() {
            typed.push(c);
        }
        typed.backspace();
        assert_eq!(typed.as_str(), "ab");
    }

    #[test]
    fn backspace_on_an_empty_buffer_is_harmless() {
        let mut typed = Typed::new();
        typed.backspace();
        typed.backspace();
        assert_eq!(typed.as_str(), "");
    }

    #[test]
    fn consuming_drops_exactly_the_keyword() {
        // After a match the keyword is gone from the field, so it has to go
        // from the buffer too or the next character re-matches it.
        let mut typed = Typed::new();
        for c in "hello ;sig".chars() {
            typed.push(c);
        }
        typed.consume(4);
        assert_eq!(typed.as_str(), "hello ");
    }

    #[test]
    fn clearing_forgets_everything() {
        let mut typed = Typed::new();
        for c in "secret".chars() {
            typed.push(c);
        }
        typed.clear();
        assert_eq!(typed.as_str(), "");
    }

    #[test]
    fn a_disabled_expander_forgets_what_it_had_seen() {
        // Turning it off must not leave a buffer of typing in memory.
        let expander = Expander::new();
        expander.set_enabled(true);
        expander.inner.typed.lock().unwrap().push('x');

        expander.set_enabled(false);
        assert_eq!(expander.inner.typed.lock().unwrap().as_str(), "");
        assert!(!expander.is_enabled());
    }

    /* ---------------------------------------------------------------------
     * The three layouts nobody here has.
     *
     * A German keyboard, a Japanese IME and a character outside the basic
     * plane cannot be installed on the machine this is written on, so the
     * decision was made pure and these are the fixtures. What a person with
     * those layouts still has to confirm is written at the end of the item.
     * -------------------------------------------------------------------- */

    /// The key marked Q, which on a German layout is `@` under AltGr.
    const Q: u32 = 0x51;
    /// The key marked A.
    const A: u32 = 0x41;

    /// AltGr, exactly as a keyboard driver delivers it.
    fn alt_gr() -> Held {
        Held {
            ctrl: true,
            right_alt: true,
            left_alt: false,
        }
    }

    /// A genuine Ctrl+Alt chord, which is Ctrl with the Alt beside the space
    /// bar.
    fn ctrl_alt() -> Held {
        Held {
            ctrl: true,
            left_alt: true,
            right_alt: false,
        }
    }

    fn nothing_held() -> Held {
        Held::default()
    }

    /// A German layout types `@` with AltGr+Q, and it has to reach the buffer.
    ///
    /// This is the first half of the item. `@` is in more keywords than any
    /// other punctuation, and on every layout with an AltGr key it could not be
    /// typed at all, because Ctrl was down and Ctrl down meant shortcut.
    #[test]
    fn an_altgr_character_is_typing() {
        assert_eq!(judge_key(Q, alt_gr(), &['@']), Effect::Type(&['@']));
    }

    /// And a real Ctrl+Alt chord still throws the buffer away.
    ///
    /// The trap in the whole fix. AltGr is Ctrl plus **right** Alt and a real
    /// chord is Ctrl plus **left** Alt, and letting go of the difference in
    /// either direction is a bug: keep resetting on right Alt and German
    /// keywords stay impossible, stop resetting on left Alt and every Ctrl+Alt
    /// shortcut in every application leaks a character into the snippet buffer.
    #[test]
    fn a_real_ctrl_alt_chord_still_forgets_everything() {
        assert!(ctrl_alt().chord(), "Ctrl with the left Alt is a shortcut");
        assert!(!ctrl_alt().alt_gr(), "the left Alt is not AltGr");

        assert_eq!(judge_key(A, ctrl_alt(), &['a']), Effect::Clear);
    }

    /// Ctrl and right Alt on a layout with no AltGr is a shortcut too.
    ///
    /// A US keyboard has no third level, so Ctrl plus right Alt is a plain
    /// Ctrl+Alt shortcut that happens to arrive in exactly the shape AltGr
    /// arrives in. Nothing in the key state separates them. Windows does: the
    /// layout translates it to nothing, and nothing is the answer that says it
    /// was a shortcut after all.
    #[test]
    fn ctrl_and_right_alt_that_type_nothing_are_a_shortcut() {
        assert_eq!(judge_key(A, alt_gr(), &[]), Effect::Clear);
    }

    /// Right Alt on its own is Alt, not AltGr.
    ///
    /// AltGr always brings the synthetic Ctrl with it, so right Alt without
    /// Ctrl is somebody holding the Alt on the right of their space bar.
    #[test]
    fn right_alt_without_ctrl_is_an_alt_shortcut() {
        let right_alt_only = Held {
            ctrl: false,
            left_alt: false,
            right_alt: true,
        };

        assert!(right_alt_only.chord());
        assert_eq!(judge_key(A, right_alt_only, &['a']), Effect::Clear);
    }

    /// A key an IME took changes the buffer to nothing at all.
    ///
    /// Both halves matter. No character is invented for `VK_PROCESSKEY`, which
    /// types nothing, and **what was in the buffer is dropped**, because a
    /// composition is text landing in the field that Flashrail cannot see. Keeping
    /// it would leave the buffer holding characters that are no longer
    /// immediately behind the caret, and the next keyword to match would delete
    /// its own length out of the middle of somebody's Japanese.
    #[test]
    fn a_key_an_ime_took_leaves_nothing_behind() {
        assert_eq!(judge_key(PROCESS_KEY, nothing_held(), &[]), Effect::Clear);

        let mut typed = Typed::new();
        typed.push_all(&['s', 'i', 'g']);

        if let Effect::Clear = judge_key(PROCESS_KEY, nothing_held(), &[]) {
            typed.clear();
        }

        assert_eq!(
            typed.as_str(),
            "",
            "a composition left earlier typing in the buffer, so it no longer sits behind \
             the caret and a match would delete the wrong characters"
        );
    }

    /// A committed composition arrives as characters and lands whole.
    ///
    /// One key event producing several characters is the same defect as the
    /// surrogate pair below: the old code took the first UTF-16 unit and only
    /// when there was exactly one, so anything longer became nothing.
    #[test]
    fn committed_characters_all_reach_the_buffer() {
        let commit = ['に', 'ほ', 'ん'];
        assert_eq!(judge_key(A, nothing_held(), &commit), Effect::Type(&commit));

        let mut typed = Typed::new();
        typed.push_all(&commit);
        assert_eq!(typed.as_str(), "にほん");
    }

    /// A character outside the basic plane survives whole.
    ///
    /// Two UTF-16 units are one character. Accepting a single unit meant every
    /// emoji and a good deal of CJK either vanished or, worse, arrived as half
    /// of itself.
    #[test]
    fn a_surrogate_pair_is_one_character() {
        let mut out = ['\0'; PRODUCED_MAX];

        // U+1F600, as `ToUnicode` writes it.
        let count = produced(&[0xD83D, 0xDE00], &mut out);
        assert_eq!(count, 1, "a surrogate pair decoded to {count} characters");
        assert_eq!(out[0], '😀');

        assert_eq!(
            judge_key(A, nothing_held(), &out[..count]),
            Effect::Type(&['😀'])
        );
    }

    /// Half a character is not a character.
    ///
    /// A lone surrogate decodes to nothing rather than to a replacement
    /// character, because a `U+FFFD` in the buffer is a character the user
    /// never typed and every keyword comparison after it would be against text
    /// that is not in the field.
    #[test]
    fn a_lone_surrogate_reaches_nothing() {
        let mut out = ['\0'; PRODUCED_MAX];
        assert_eq!(produced(&[0xD83D], &mut out), 0);
    }

    /// Ctrl+Backspace deleted a word, so one character is the wrong answer.
    #[test]
    fn ctrl_backspace_forgets_everything_rather_than_one_character() {
        let ctrl = Held {
            ctrl: true,
            left_alt: false,
            right_alt: false,
        };

        assert_eq!(judge_key(BACKSPACE, ctrl, &[]), Effect::Clear);
        assert_eq!(
            judge_key(BACKSPACE, nothing_held(), &[]),
            Effect::Backspace,
            "a plain backspace still removes exactly one character"
        );
    }

    /// The cost gate and the decision cannot drift apart.
    ///
    /// `could_type` exists only to keep `MapVirtualKeyW` and `ToUnicode` off
    /// the path for keys that cannot type anything, which is most keystrokes on
    /// the machine. That is safe exactly while every case it refuses is one
    /// `judge_key` answers without reading a character, and nothing but this
    /// holds the two lists together.
    #[test]
    fn the_cost_gate_only_skips_keys_whose_answer_ignores_the_character() {
        let states = [nothing_held(), ctrl_alt(), alt_gr()];
        let keys = [A, Q, BACKSPACE, PROCESS_KEY, 0x0D, 0x1B, 0x25];

        for vk in keys {
            for held in states {
                if could_type(vk, held) {
                    continue;
                }

                assert_eq!(
                    judge_key(vk, held, &['x']),
                    judge_key(vk, held, &[]),
                    "key {vk:#x} with {held:?} is refused a translation but its answer \
                     depends on one"
                );
            }
        }
    }

    /// Every character of a multi-character key event is remembered.
    #[test]
    fn pushing_several_characters_keeps_all_of_them() {
        let mut typed = Typed::new();
        typed.push_all(&['a', 'b']);
        typed.push_all(&['😀']);
        assert_eq!(typed.as_str(), "ab😀");
    }

    #[cfg(windows)]
    #[test]
    fn caret_movement_resets_the_context_and_typing_does_not() {
        use windows::Win32::UI::Input::KeyboardAndMouse as vk;

        // Anything that moves the caret means what was typed before it is no
        // longer immediately behind it.
        for key in [
            vk::VK_RETURN,
            vk::VK_TAB,
            vk::VK_LEFT,
            vk::VK_HOME,
            vk::VK_ESCAPE,
        ] {
            assert!(resets_context(key.0 as u32), "{key:?} should reset");
        }
        for key in [vk::VK_A, vk::VK_SPACE, vk::VK_OEM_1] {
            assert!(!resets_context(key.0 as u32), "{key:?} should not reset");
        }
    }

    #[test]
    fn esc_hold_swallows_down_repeat_and_up_and_fires_once() {
        use std::sync::atomic::AtomicUsize;

        let expander = Expander::new();
        assert!(!expander.wanted());
        assert!(!expander.handle_esc(0x1B, true, false));

        let hits = Arc::new(AtomicUsize::new(0));
        let hits_cb = hits.clone();
        expander.set_esc_hold(Some(Arc::new(move || {
            hits_cb.fetch_add(1, Ordering::SeqCst);
        })));
        assert!(expander.wanted());

        assert!(expander.handle_esc(0x1B, true, false), "first down swallowed");
        assert!(expander.handle_esc(0x1B, true, false), "repeat down swallowed");
        assert_eq!(hits.load(Ordering::SeqCst), 1, "callback runs once per press");
        assert!(expander.handle_esc(0x1B, false, true), "key up swallowed");
        assert_eq!(hits.load(Ordering::SeqCst), 1);

        assert!(expander.handle_esc(0x1B, true, false), "second press down");
        assert_eq!(hits.load(Ordering::SeqCst), 2);
        expander.set_esc_hold(None);
        assert!(!expander.wanted());
        assert!(
            expander.handle_esc(0x1B, false, true),
            "key up after hold clears still swallowed so release never leaks"
        );
        assert!(!expander.handle_esc(0x1B, true, false));
    }
}
