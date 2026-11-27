//! The Windows key on its own opens Flashrail, in a real session (L1 slice W1, SECTION-W1 10.2).
//!
//! Each case arms the core's real keyboard hook in its own child process and presses the Windows
//! key through `SendInput`, as a keyboard does: the events carry no Flashrail mark, so the hook
//! treats them as typed. Every Windows-key down is held by a [`Held`], whose drop lets the key go
//! whatever the case came to (m5), so no run leaves Windows believing the key is held. The
//! foreground is checked to be the case's own window (or the launcher) before every down; what
//! happened is read after the up, from the launcher and from what is in front, never from a
//! fixed pause alone. Start is open when it is in front (`win_tap::os::front`).

use std::time::{Duration, Instant};

use flashrail_core::win_tap::{os, Front};
use gpui_kit::AsyncApp;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, VIRTUAL_KEY,
    VK_ESCAPE, VK_LEFT, VK_LWIN,
};

use crate::launcher::{
    field, foreground, in_front, launcher, on_view, pause, put_away, shown, toggle, until, Case,
};

/// The child cases of this file, each ending its process with 0.
pub const CHILDREN: &[&str] = &[
    "a_windows_key_tap_opens_flashrail_and_not_start",
    "win_left_snaps_the_cases_own_window_and_opens_nothing",
    "win_with_a_click_between_opens_nothing",
    "a_held_windows_key_opens_nothing",
    "the_mouse_hook_lives_only_while_the_windows_key_is_down",
    "a_tap_with_the_launcher_up_puts_it_away",
    "with_the_windows_key_off_start_opens",
    "the_windows_key_down_is_handled_within_2_ms",
    "the_tip_shows_on_an_empty_field_until_three_taps",
];

/// The file a child leaves when an injected Windows key opened no Start with the tap off.
const START_NOT_OPENED: &str = "start-did-not-open";

/// The suite's case: the child, then not run when the child found Start does not open for an
/// injected key on this PC.
pub fn with_the_windows_key_off_start_opens() {
    let case = "with_the_windows_key_off_start_opens";
    let pid = crate::launcher::run_child_for_pid(case);
    if crate::launcher::data_dir_of(case, pid)
        .join(START_NOT_OPENED)
        .exists()
    {
        crate::not_run(
            "an injected Windows key opened no Start in this session with the tap off (the \
             launcher stayed shut); Start's side is on the by-hand list",
        );
    }
}

/// What the scripted search answers with the open bindings' switch rows, for the tip's shots.
pub const BINDINGS_QUERY: &str = "open flashrail";

/// The open bindings' two switch rows, as the core builds them, both on.
pub fn binding_rows() -> Vec<flashrail_core::launcher::rows::Row> {
    [
        (
            "builtin:open-with-windows-key",
            "Open Flashrail with the Windows key",
            "Tap it on its own; every Windows key shortcut still works",
        ),
        (
            "builtin:open-with-alt-space",
            "Open Flashrail with Alt + Space",
            "Also works with a program run as administrator in front",
        ),
    ]
    .into_iter()
    .map(|(id, title, subtitle)| {
        let mut row = crate::launcher::scripted_row(id, title, subtitle, "Command", &[0, 1, 2, 3]);
        row.toggle = Some(true);
        // The General panel's mark, as `registry::builtin` gives a row filed there.
        row.icon = flashrail_core::launcher::marks::Icon::Tile("general".into());
        row
    })
    .collect()
}

/// One key event through the input queue.
fn key(vk: VIRTUAL_KEY, up: bool) {
    let mut flags = KEYBD_EVENT_FLAGS(0);
    if vk == VK_LWIN || vk == VK_LEFT {
        flags |= KEYEVENTF_EXTENDEDKEY;
    }
    if up {
        flags |= KEYEVENTF_KEYUP;
    }
    let input = [INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                dwFlags: flags,
                ..Default::default()
            },
        },
    }];
    // SAFETY: an input this frame owns.
    let sent = unsafe { SendInput(&input, std::mem::size_of::<INPUT>() as i32) };
    assert_eq!(sent, 1, "the key {:#x} could not be sent", vk.0);
}

/// A key pressed and let go.
fn tap_key(vk: VIRTUAL_KEY) {
    key(vk, false);
    key(vk, true);
}

/// A Windows key held down: let go by [`Held::up`], or by the drop whatever the case came to.
pub struct Held {
    released: bool,
}

impl Held {
    /// Presses the left Windows key.
    fn down() -> Held {
        key(VK_LWIN, false);
        Held { released: false }
    }

    /// Another down of the held key, as a held key repeats.
    fn again(&self) {
        key(VK_LWIN, false);
    }

    fn up(mut self) {
        self.released = true;
        key(VK_LWIN, true);
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if !self.released {
            key(VK_LWIN, true);
        }
    }
}

/// A left click at `(x, y)` on the virtual screen, through the input queue.
fn click(x: i32, y: i32) {
    use windows::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
        SM_YVIRTUALSCREEN,
    };
    // SAFETY: plain reads of the virtual screen's metrics.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(2),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(2),
        )
    };
    let dx = (x - left) * 65_535 / (width - 1);
    let dy = (y - top) * 65_535 / (height - 1);
    let inputs: Vec<INPUT> = [MOUSEEVENTF_MOVE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP]
        .into_iter()
        .map(|flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    ..Default::default()
                },
            },
        })
        .collect();
    // SAFETY: inputs this frame owns.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, inputs.len(), "the click could not be sent");
}

/// Whether Start or Search is in front, which is how an open Start menu reads.
fn start_open() -> bool {
    os::front() == Front::StartOrSearch
}

/// The core's real keyboard hook, in: what the Windows key is heard by.
async fn hook_in(test: &Case, cx: &mut AsyncApp) {
    flashrail_core::snippets::expander::arm(test.core);
    until(cx, "the keyboard hook is in", |_| {
        flashrail_core::snippets::expander::armed(&test.core.expander)
    })
    .await;
}

/// The case's own window in front, checked again just before a down (Plan_Traps 2080): the
/// launcher counts as the case's own.
async fn ours_in_front(test: &Case, cx: &mut AsyncApp) {
    let front = foreground();
    if front != test.other && front != launcher(test) {
        in_front(test.other, cx).await;
    }
    let front = foreground();
    assert!(
        front == test.other || front == launcher(test),
        "another window is in front before the Windows key goes down: {}",
        crate::front::window_of(windows::Win32::Foundation::HWND(front as *mut core::ffi::c_void))
    );
}

/// A tap of the Windows key: down, a moment, up.
async fn tap(test: &Case, cx: &mut AsyncApp) {
    ours_in_front(test, cx).await;
    let held = Held::down();
    pause(cx, 40).await;
    held.up();
}

/// For `ms`, neither Start nor the launcher opens; Start found open is closed before the case
/// fails.
async fn nothing_opens(test: &Case, cx: &mut AsyncApp, ms: u64, what: &str) {
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(ms) {
        if start_open() {
            tap_key(VK_ESCAPE);
            panic!("{what}: Start opened");
        }
        assert!(!shown(test), "{what}: the launcher opened");
        pause(cx, 20).await;
    }
}

/// Whether Start or Search took the foreground at any moment since [`StartWatch::new`]: a Start
/// that opened at the Windows key's up and closed again as the launcher took the keyboard is
/// seen, where a poll after the launcher is up would not see it.
static START_SEEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Every change of the foreground, heard out of context on this thread while it pumps.
struct StartWatch(windows::Win32::UI::Accessibility::HWINEVENTHOOK);

impl StartWatch {
    fn new() -> StartWatch {
        use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
        use windows::Win32::UI::WindowsAndMessaging::{
            EVENT_SYSTEM_FOREGROUND, WINEVENT_OUTOFCONTEXT,
        };
        unsafe extern "system" fn moved(
            _: HWINEVENTHOOK,
            _: u32,
            _: windows::Win32::Foundation::HWND,
            _: i32,
            _: i32,
            _: u32,
            _: u32,
        ) {
            if start_open() {
                START_SEEN.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        START_SEEN.store(false, std::sync::atomic::Ordering::SeqCst);
        // SAFETY: an out-of-context hook on this thread, which pumps; taken out on drop.
        let hook = unsafe {
            SetWinEventHook(
                EVENT_SYSTEM_FOREGROUND,
                EVENT_SYSTEM_FOREGROUND,
                None,
                Some(moved),
                0,
                0,
                WINEVENT_OUTOFCONTEXT,
            )
        };
        assert!(!hook.is_invalid(), "the foreground could not be watched");
        StartWatch(hook)
    }

    fn seen(&self) -> bool {
        START_SEEN.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for StartWatch {
    fn drop(&mut self) {
        // SAFETY: the hook `new` set.
        let _ = unsafe { windows::Win32::UI::Accessibility::UnhookWinEvent(self.0) };
    }
}

/// A Windows-key or mask event the recorder heard: its key, whether it was the key's up, and
/// whether it carried Flashrail's mark.
type Heard = (u32, bool, bool);

/// The left Windows key and the mask's key, as the recorder names them.
const LEFT_WINDOWS: u32 = 0x5B;
const MASK: u32 = 0xFF;

static HEARD: std::sync::Mutex<Vec<Heard>> = std::sync::Mutex::new(Vec::new());

/// A second low-level keyboard hook in the case's process, on a thread of its own, put in before
/// the core's (W1b, CHECK-DELTA-DIFF-W1 M1). Hooks are called newest first, so it hears each
/// event after the core's hook passed it on, the mask the core's hook sends among them: what keeps
/// Start shut is asserted where it happens, not through Start, which the launcher's own summon can
/// hide. Hears only the two Windows keys and the mask's key, and takes nothing. A mask sent from
/// inside the core's callback was heard here ahead of the down it masks (26300), which is why the
/// core sends it from its pump once the callback has returned.
struct Recorder {
    thread: u32,
    joined: Option<std::thread::JoinHandle<()>>,
}

impl Recorder {
    fn start() -> Recorder {
        use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::{
            CallNextHookEx, GetMessageW, PeekMessageW, SetWindowsHookExW, UnhookWindowsHookEx,
            KBDLLHOOKSTRUCT, MSG, PM_NOREMOVE, WH_KEYBOARD_LL, WM_KEYUP, WM_SYSKEYUP,
        };
        unsafe extern "system" fn heard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
            if code >= 0 {
                // SAFETY: for `code >= 0` lparam is a KBDLLHOOKSTRUCT.
                let event = unsafe { *(lparam.0 as *const KBDLLHOOKSTRUCT) };
                if matches!(event.vkCode, LEFT_WINDOWS | 0x5C | MASK) {
                    let message = wparam.0 as u32;
                    HEARD.lock().unwrap_or_else(|e| e.into_inner()).push((
                        event.vkCode,
                        message == WM_KEYUP || message == WM_SYSKEYUP,
                        event.dwExtraInfo == flashrail_core::synthetic::FLASHRAIL_SYNTHETIC,
                    ));
                }
            }
            // SAFETY: the chain is always continued with what Windows handed in.
            unsafe { CallNextHookEx(None, code, wparam, lparam) }
        }
        HEARD.lock().unwrap_or_else(|e| e.into_inner()).clear();
        let (started, thread) = std::sync::mpsc::channel();
        let joined = std::thread::spawn(move || {
            let mut message = MSG::default();
            // SAFETY: the thread's queue made before its id is handed out, so the quit posted to
            // it lands; the hook is installed, pumped and taken out on this thread.
            unsafe {
                let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
                let Ok(hook) = SetWindowsHookExW(WH_KEYBOARD_LL, Some(heard), None, 0) else {
                    let _ = started.send(0);
                    return;
                };
                let _ = started.send(GetCurrentThreadId());
                while GetMessageW(&mut message, None, 0, 0).as_bool() {}
                let _ = UnhookWindowsHookEx(hook);
            }
        });
        let thread = thread
            .recv_timeout(Duration::from_secs(20))
            .expect("the recorder's thread started");
        assert_ne!(thread, 0, "the recorder hook could not be installed");
        Recorder {
            thread,
            joined: Some(joined),
        }
    }

    /// Forgets what was heard, before a press.
    fn clear(&self) {
        HEARD.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }

    /// What was heard of the press since [`Recorder::clear`], through the left Windows key's
    /// first up: the events after it are no part of the press.
    async fn press(&self, cx: &mut AsyncApp) -> Vec<Heard> {
        let up = |heard: &[Heard]| heard.iter().position(|&(vk, up, _)| vk == LEFT_WINDOWS && up);
        until(cx, "the recorder heard the Windows key's up", |_| {
            up(&HEARD.lock().unwrap_or_else(|e| e.into_inner())).is_some()
        })
        .await;
        let heard = HEARD.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let end = up(&heard).expect("the up was heard");
        heard[..=end].to_vec()
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        use windows::Win32::Foundation::{LPARAM, WPARAM};
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
        // SAFETY: posts to the recorder's own thread, which ends its pump on it.
        let _ = unsafe { PostThreadMessageW(self.thread, WM_QUIT, WPARAM(0), LPARAM(0)) };
        if let Some(joined) = self.joined.take() {
            let _ = joined.join();
        }
    }
}

/// The press the core masked, as the input stream carried it: the Windows key down, the mask's
/// key down and up carrying Flashrail's mark, then the Windows key up.
const MASKED: [Heard; 4] = [
    (LEFT_WINDOWS, false, false),
    (MASK, false, true),
    (MASK, true, true),
    (LEFT_WINDOWS, true, false),
];

/// The cases that hear the input stream with a [`Recorder`].
const RECORDED: &[&str] = &[
    "a_windows_key_tap_opens_flashrail_and_not_start",
    "a_tap_with_the_launcher_up_puts_it_away",
    "with_the_windows_key_off_start_opens",
];

/// For `ms`, Start stays shut; found open, it is closed before the case fails.
async fn start_stays_shut(cx: &mut AsyncApp, ms: u64, what: &str) {
    let began = Instant::now();
    while began.elapsed() < Duration::from_millis(ms) {
        if start_open() {
            tap_key(VK_ESCAPE);
            panic!("{what}: Start opened");
        }
        pause(cx, 20).await;
    }
}

/// With the tap off, the launcher did not open.
fn nothing_opened_but_start(test: &Case) {
    assert!(!shown(test), "the launcher opened with the Windows key off");
}

/// The launcher is up and has the keyboard.
async fn launcher_up(test: &Case, cx: &mut AsyncApp, what: &str) {
    until(cx, what, |_| shown(test) && foreground() == launcher(test)).await;
}

/// Runs the child case `name`.
pub async fn run(name: &str, test: &Case, cx: &mut AsyncApp) {
    // In before the core's hook, so it is called after it.
    let hearing = RECORDED.contains(&name).then(Recorder::start);
    let recorder = || hearing.as_ref().expect("this case hears the input stream");
    hook_in(test, cx).await;
    match name {
        "a_windows_key_tap_opens_flashrail_and_not_start" => {
            let watch = StartWatch::new();
            recorder().clear();
            tap(test, cx).await;
            assert_eq!(
                recorder().press(cx).await,
                MASKED,
                "the tap's mask is not in the input stream between the Windows key's down and up"
            );
            launcher_up(test, cx, "the tap opened Flashrail").await;
            start_stays_shut(cx, 1_000, "a tap that opened Flashrail").await;
            assert!(!watch.seen(), "Start took the foreground at the tap, then lost it");
            assert!(shown(test), "the launcher went away again");
            toggle(test, cx).await;
            put_away(test, cx, "the launcher is put away").await;
        }
        "win_left_snaps_the_cases_own_window_and_opens_nothing" => {
            win_left(test, cx).await;
        }
        "win_with_a_click_between_opens_nothing" => {
            ours_in_front(test, cx).await;
            let (left, top, right, bottom) = crate::shot::window_rect(test.other);
            let held = Held::down();
            pause(cx, 60).await;
            click((left + right) / 2, (top + bottom) / 2);
            pause(cx, 60).await;
            held.up();
            nothing_opens(test, cx, 800, "Win with a click between").await;
        }
        "a_held_windows_key_opens_nothing" => {
            // M1: held 1.2 s, repeating every 33 ms as a held key does here.
            ours_in_front(test, cx).await;
            let held = Held::down();
            let began = Instant::now();
            while began.elapsed() < Duration::from_millis(1_200) {
                pause(cx, 33).await;
                held.again();
            }
            held.up();
            nothing_opens(test, cx, 800, "a Windows key held 1.2 s").await;
        }
        "the_mouse_hook_lives_only_while_the_windows_key_is_down" => {
            mouse_hook(test, cx).await;
        }
        "a_tap_with_the_launcher_up_puts_it_away" => {
            toggle(test, cx).await;
            launcher_up(test, cx, "the launcher is summoned").await;
            let watch = StartWatch::new();
            recorder().clear();
            tap(test, cx).await;
            assert_eq!(
                recorder().press(cx).await,
                MASKED,
                "the tap's mask is not in the input stream with the launcher up"
            );
            put_away(test, cx, "the tap put the launcher away").await;
            start_stays_shut(cx, 1_000, "a tap that put the launcher away").await;
            assert!(!watch.seen(), "Start took the foreground at the tap, then lost it");
        }
        "with_the_windows_key_off_start_opens" => {
            test.core.expander.set_windows_key(false);
            recorder().clear();
            tap(test, cx).await;
            assert_eq!(
                recorder().press(cx).await,
                [(LEFT_WINDOWS, false, false), (LEFT_WINDOWS, true, false)],
                "a mask was sent with the Windows key off"
            );
            let began = Instant::now();
            while !start_open() && began.elapsed() < Duration::from_secs(2) {
                pause(cx, 20).await;
            }
            nothing_opened_but_start(test);
            if !start_open() {
                // A session where an injected Windows key opens no Start (another program's hook
                // ahead of Windows', say) cannot show Start's side, which is then on the by-hand
                // list; the launcher staying shut is still asserted above. Said to the parent
                // through a file in the data folder, which counts the case not run.
                std::fs::write(test.core.paths.data_dir().join(START_NOT_OPENED), b"")
                    .expect("the marker is written");
                return;
            }
            tap_key(VK_ESCAPE);
            until(cx, "Start closed again", |_| !start_open()).await;
        }
        "the_windows_key_down_is_handled_within_2_ms" => {
            within_2_ms(test, cx).await;
        }
        "the_tip_shows_on_an_empty_field_until_three_taps" => {
            the_tip(test, cx).await;
        }
        other => panic!("no Windows-key case {other}"),
    }
    flashrail_core::snippets::expander::stop(&test.core.expander);
}

/// Win+Left: the case's window takes the left half of its screen, and neither the launcher nor
/// Start opens. Snap Assist, offered on the other half, is closed, and the window put back.
async fn win_left(test: &Case, cx: &mut AsyncApp) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, ShowWindow, SWP_NOZORDER, SW_RESTORE,
    };
    let area = flashrail_core::placement::own_area(test.other).expect("the window's work area");
    let before = crate::shot::window_rect(test.other);
    ours_in_front(test, cx).await;
    let held = Held::down();
    pause(cx, 60).await;
    tap_key(VK_LEFT);
    pause(cx, 60).await;
    held.up();
    until(cx, "Win+Left snapped the case's window to the left half", |_| {
        let (left, _, right, _) = crate::shot::window_rect(test.other);
        left <= area.left + 16 && (right - left) > (before.2 - before.0) && right <= area.left + (area.right - area.left) / 2 + 16
    })
    .await;
    // Snap Assist offers the other half and takes the keyboard: closed, as a person would.
    pause(cx, 300).await;
    if foreground() != test.other {
        tap_key(VK_ESCAPE);
    }
    nothing_opens(test, cx, 500, "Win+Left").await;
    // SAFETY: the case's own window, put back where it was.
    unsafe {
        let window = windows::Win32::Foundation::HWND(test.other as *mut core::ffi::c_void);
        let _ = ShowWindow(window, SW_RESTORE);
        let _ = SetWindowPos(
            window,
            None,
            before.0,
            before.1,
            before.2 - before.0,
            before.3 - before.1,
            SWP_NOZORDER,
        );
    }
}

/// No mouse hook at rest; one while a tap is armed; none once it ends, by its up or by the timer
/// at the bound, and the timer stops with it (m2: no `WM_TIMER` reaches the hook's thread after).
async fn mouse_hook(test: &Case, cx: &mut AsyncApp) {
    use flashrail_core::snippets::expander::{live_mouse_hooks, stray_timers};
    assert_eq!(live_mouse_hooks(), 0, "a mouse hook at rest");
    ours_in_front(test, cx).await;
    let held = Held::down();
    let down_at = Instant::now();
    until(cx, "a mouse hook while the Windows key is down", |_| live_mouse_hooks() == 1).await;
    held.up();
    until(cx, "no mouse hook once the key is up", |_| live_mouse_hooks() == 0).await;
    // Taken out by the up, not by the timer at the bound, which would leave it 800 ms.
    let lived = down_at.elapsed();
    assert!(
        lived < Duration::from_millis(500),
        "the mouse hook outlived the key's up: {lived:?} after the down"
    );
    launcher_up(test, cx, "the tap opened Flashrail").await;
    toggle(test, cx).await;
    put_away(test, cx, "the launcher is put away").await;

    ours_in_front(test, cx).await;
    let held = Held::down();
    until(cx, "a mouse hook while the Windows key is held", |_| live_mouse_hooks() == 1).await;
    let began = Instant::now();
    until(cx, "the mouse hook goes at the bound with the key still down", |_| {
        live_mouse_hooks() == 0
    })
    .await;
    let lived = began.elapsed();
    assert!(
        lived < Duration::from_millis(1_500),
        "the mouse hook lived {lived:?} with the key held"
    );
    pause(cx, 400).await;
    held.up();
    // Two more of a periodic timer's ticks, had it not been killed.
    pause(cx, 1_700).await;
    assert_eq!(stray_timers(), 0, "the timer kept ticking after the mouse hook went");
    assert_eq!(live_mouse_hooks(), 0);
    assert!(!shown(test), "a press held past the bound opened the launcher");
}

/// 100 taps, each toggling the launcher: the Windows key's first down is handled within 2 ms at
/// the 99th percentile, as measured inside the hook's callback.
async fn within_2_ms(test: &Case, cx: &mut AsyncApp) {
    let before = flashrail_core::snippets::expander::windows_key_costs().len();
    for at in 0..100 {
        let was = shown(test);
        tap(test, cx).await;
        until(cx, &format!("tap {at} toggled the launcher"), |_| shown(test) != was).await;
        if shown(test) {
            launcher_up(test, cx, "the launcher has the keyboard").await;
        }
        pause(cx, 60).await;
    }
    let mut costs = flashrail_core::snippets::expander::windows_key_costs();
    assert!(costs.len() >= before + 100, "{} downs measured", costs.len() - before);
    costs.sort_unstable();
    let at = |share: f64| costs[((costs.len() as f64 * share).ceil() as usize).saturating_sub(1)];
    let (median, p99, most) = (at(0.5), at(0.99), costs[costs.len() - 1]);
    println!(
        "real_window: the Windows key's first down, {} taps: median {median} us, p99 {p99} us, \
         max {most} us",
        costs.len()
    );
    assert!(p99 < 2_000, "the Windows key's down took {p99} us at the 99th percentile");
    if shown(test) {
        toggle(test, cx).await;
        put_away(test, cx, "the launcher is put away").await;
    }
}

/// E5b: a summon not made with the Windows key shows the tip over an empty field and not over a
/// typed one; three Windows-key opens retire it. With `FLASHRAIL_SHOTS_DIR` set, a picture of
/// each state (`tip-<n>-<state>`), for the polish pass.
async fn the_tip(test: &Case, cx: &mut AsyncApp) {
    let dir = std::env::var_os("FLASHRAIL_SHOTS_DIR").map(std::path::PathBuf::from);
    let take = |test: &Case, name: &str| {
        if let Some(dir) = &dir {
            let rect = crate::shot::window_rect(launcher(test));
            crate::shot::take(rect, &dir.join(format!("tip-{name}.bmp")));
        }
    };
    let drawn = |cx: &mut AsyncApp| {
        cx.update(|cx| {
            flashrail_native::ui::launcher::current(cx)
                .is_some_and(|view| view.read(cx).tip_drawn())
        })
    };
    toggle(test, cx).await;
    launcher_up(test, cx, "the launcher is summoned").await;
    until(cx, "the tip is drawn over the empty field", |cx| drawn(cx)).await;
    pause(cx, 400).await;
    take(test, "1-root");
    on_view(cx, |view, window, cx| view.set_query("f", window, cx));
    until(cx, "the tip goes with a letter typed", |cx| !drawn(cx)).await;
    pause(cx, 400).await;
    take(test, "2-typed");
    on_view(cx, |view, window, cx| view.set_query(BINDINGS_QUERY, window, cx));
    pause(cx, 600).await;
    take(test, "3-bindings");
    on_view(cx, |view, window, cx| view.set_query("", window, cx));
    until(cx, "the tip is back over the empty field", |cx| drawn(cx)).await;
    assert!(field(cx).0.is_empty());
    toggle(test, cx).await;
    put_away(test, cx, "the launcher is put away").await;

    for open in 1..=3 {
        tap(test, cx).await;
        launcher_up(test, cx, "the tap opened Flashrail").await;
        pause(cx, 100).await;
        assert!(!drawn(cx), "the tip showed on Windows-key open {open}");
        toggle(test, cx).await;
        put_away(test, cx, "the launcher is put away").await;
    }
    toggle(test, cx).await;
    launcher_up(test, cx, "the launcher is summoned").await;
    pause(cx, 200).await;
    assert!(!drawn(cx), "the tip showed after three Windows-key opens");
    assert!(test.core.tip.counts().retired());
    toggle(test, cx).await;
    put_away(test, cx, "the launcher is put away").await;
}
