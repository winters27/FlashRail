//! Real IMEs composing in the real launcher, their keys typed through `SendInput` so they reach
//! the IME as a person's keys do (a posted key never reaches one): the Japanese IME (`nihon`,
//! Space, Enter, then a candidate chosen with the mouse), the Korean IME (`gks`, the syllable
//! 한, then Enter) and Microsoft Pinyin (`nihao`, then Enter).
//!
//! Each probe logs, in order, every key message the UI thread takes (its virtual key:
//! `VK_PROCESSKEY` 0xE5 when the IME took the key), every `WM_IME_*` the launcher's window
//! gets, sent or posted (with a composition's `GCS_*` flags), and the field's marked range at
//! each change and at each key the launcher handles, each line with GPUI's message-loop step,
//! the tick and the message time; it writes the log to `target/tmp/ime-order-<language>.txt`.
//! Then it asserts what the Enter at the end of the composition did, as v0.4.8 did it (whose
//! field read the DOM's `isComposing`, false on the Enter after `compositionend`): the Japanese
//! IME and Pinyin take the Enter that commits, so it opens nothing and the next Enter opens the
//! row; the Korean IME commits the syllable on Enter and passes the Enter on, so that one Enter
//! opens the row. After the Japanese IME's keyboard commit, a candidate clicked with the mouse
//! commits and the very next Enter opens the row.
//!
//! An IME must be installed for its probe: where it is not, the probe says it did not run and is
//! counted apart from the cases that passed. Nothing here installs a language or changes an
//! input setting; a probe makes the IME this run's thread's layout and puts that back.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui_kit::AsyncApp;
use windows::core::BOOL;
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::System::Threading::{
    OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::Input::Ime::{
    ImmGetContext, ImmReleaseContext, ImmSetConversionStatus, ImmSetOpenStatus, GCS_COMPSTR,
    GCS_RESULTSTR, IME_CMODE_FULLSHAPE, IME_CMODE_NATIVE, IME_CONVERSION_MODE, IME_SENTENCE_MODE,
    IME_SMODE_NONE, IME_SMODE_PHRASEPREDICT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_KEYUP,
    MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_VIRTUALDESK, MOUSEINPUT, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, EnumWindows, GetClassNameW, GetSystemMetrics, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsWindowVisible, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT,
    HHOOK, MSG, PM_REMOVE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, WH_CALLWNDPROC, WH_GETMESSAGE, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION,
    WM_IME_NOTIFY, WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP,
};

use crate::launcher::{field, launcher, on_view, pause, shown, summoned, toggle, Case};

/// One IME's probe.
pub struct Probe {
    /// The suite's case and the child's name.
    pub case: &'static str,
    /// The language, as a person adds it in Settings.
    language: &'static str,
    /// The language's id, the low word of each of its layouts' handles.
    id: isize,
    /// The IME's own mode: its native input, as a person switches it on.
    conversion: IME_CONVERSION_MODE,
    sentence: IME_SENTENCE_MODE,
    /// The keys typed before the Enter, and what the field holds once they are committed.
    keys: &'static [u16],
    committed: &'static str,
    /// Whether the Enter that ends the composition opens the row, as v0.4.8's did.
    commit_enter_opens: bool,
    /// Whether a candidate is then chosen with the mouse.
    mouse: bool,
}

pub const JAPANESE: Probe = Probe {
    case: "the_japanese_imes_commit_enter_opens_nothing",
    language: "Japanese",
    id: 0x0411,
    conversion: IME_CONVERSION_MODE(IME_CMODE_NATIVE.0 | IME_CMODE_FULLSHAPE.0),
    sentence: IME_SMODE_PHRASEPREDICT,
    // n i h o n, then Space to convert.
    keys: &[0x4E, 0x49, 0x48, 0x4F, 0x4E, 0x20],
    committed: "\u{65e5}\u{672c}",
    commit_enter_opens: false,
    mouse: true,
};

pub const KOREAN: Probe = Probe {
    case: "the_korean_imes_commit_enter_opens_the_row",
    language: "Korean",
    id: 0x0412,
    conversion: IME_CMODE_NATIVE,
    sentence: IME_SMODE_NONE,
    // g k s on the two-set layout: the syllable 한.
    keys: &[0x47, 0x4B, 0x53],
    committed: "\u{d55c}",
    commit_enter_opens: true,
    mouse: false,
};

pub const PINYIN: Probe = Probe {
    case: "the_pinyin_imes_commit_enter_opens_nothing",
    language: "Chinese (Simplified, China)",
    id: 0x0804,
    conversion: IME_CMODE_NATIVE,
    sentence: IME_SMODE_NONE,
    // n i h a o: Enter commits the letters as typed.
    keys: &[0x4E, 0x49, 0x48, 0x41, 0x4F],
    committed: "nihao",
    commit_enter_opens: false,
    mouse: false,
};

pub const PROBES: &[&Probe] = &[&JAPANESE, &KOREAN, &PINYIN];

/// The probe a child runs, by its name.
pub fn probe(case: &str) -> Option<&'static Probe> {
    PROBES.iter().copied().find(|probe| probe.case == case)
}

/// The session's layout for `probe`'s language, where one is installed.
fn layout(probe: &Probe) -> Option<isize> {
    crate::layouts::list()
        .into_iter()
        .find(|layout| layout & 0xFFFF == probe.id)
}

/// The suite's case for `probe`: the child, where its IME is installed.
fn run(probe: &Probe) {
    if layout(probe).is_none() {
        crate::not_run(&format!(
            "the {} IME is not installed (a step for Brandon's L1 hands-on run: add {} with \
             Basic typing, run `-- ime::`, remove it)",
            probe.language, probe.language
        ));
        return;
    }
    crate::launcher::run_child(probe.case);
}

pub fn the_japanese_imes_commit_enter_opens_nothing() {
    run(&JAPANESE);
}

pub fn the_korean_imes_commit_enter_opens_the_row() {
    run(&KOREAN);
}

pub fn the_pinyin_imes_commit_enter_opens_nothing() {
    run(&PINYIN);
}

/// What the probe saw, in order.
static LOG: Mutex<Vec<String>> = Mutex::new(Vec::new());

fn note(line: String) {
    let step = gpui_windows::message_steps();
    // SAFETY: plain reads of the system's ticks and this thread's last message time.
    let (tick, time) = unsafe {
        (
            windows::Win32::System::SystemInformation::GetTickCount(),
            windows::Win32::UI::WindowsAndMessaging::GetMessageTime(),
        )
    };
    LOG.lock().unwrap_or_else(|p| p.into_inner()).push(format!(
        "step {step:>6} tick {tick:>10} msgtime {time:>10}  {line}"
    ));
}

fn ime_message(message: u32, wparam: WPARAM, lparam: LPARAM) -> Option<String> {
    let name = match message {
        WM_IME_STARTCOMPOSITION => "WM_IME_STARTCOMPOSITION",
        WM_IME_ENDCOMPOSITION => "WM_IME_ENDCOMPOSITION",
        WM_IME_NOTIFY => "WM_IME_NOTIFY",
        WM_IME_COMPOSITION => {
            let flags = lparam.0 as u32;
            return Some(format!(
                "WM_IME_COMPOSITION lparam {flags:#x} compstr {} resultstr {}",
                flags & GCS_COMPSTR.0 != 0,
                flags & GCS_RESULTSTR.0 != 0
            ));
        }
        _ => return None,
    };
    Some(format!("{name} wparam {:#x}", wparam.0))
}

/// Every message the UI thread takes from its queue.
unsafe extern "system" fn taken(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam.0 as u32 & PM_REMOVE.0 != 0 {
        // SAFETY: for WH_GETMESSAGE, lParam points at the MSG being returned.
        let msg = unsafe { &*(lparam.0 as *const MSG) };
        match msg.message {
            WM_KEYDOWN | WM_KEYUP => note(format!(
                "taken {} vk {:#04x} lparam {:#010x} time {}",
                if msg.message == WM_KEYDOWN {
                    "WM_KEYDOWN"
                } else {
                    "WM_KEYUP"
                },
                msg.wParam.0,
                msg.lParam.0 as u32,
                msg.time
            )),
            other => {
                if let Some(line) = ime_message(other, msg.wParam, msg.lParam) {
                    note(format!("posted {line}"));
                }
            }
        }
    }
    // SAFETY: passes the hook on, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Every message sent to a window of the UI thread.
unsafe extern "system" fn sent(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        // SAFETY: for WH_CALLWNDPROC, lParam points at the message's CWPSTRUCT.
        let call = unsafe { &*(lparam.0 as *const CWPSTRUCT) };
        if let Some(line) = ime_message(call.message, call.wParam, call.lParam) {
            note(format!("sent {line}"));
        }
    }
    // SAFETY: passes the hook on.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// Presses and lets go of each key in `keys` through the input queue, as a keyboard does.
pub(crate) fn send(keys: &[u16]) {
    let mut inputs = Vec::new();
    for vk in keys {
        for flags in [Default::default(), KEYEVENTF_KEYUP] {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VIRTUAL_KEY(*vk),
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            });
        }
    }
    // SAFETY: inputs this frame owns.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, inputs.len(), "the keys could not be sent");
}

/// Clicks the left button at `(x, y)` on the virtual screen, through the input queue.
fn click(x: i32, y: i32) {
    // SAFETY: plain reads of the virtual screen's metrics.
    let (left, top, width, height) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    };
    let dx = ((x - left) * 65_535 / (width - 1).max(1)) as i32;
    let dy = ((y - top) * 65_535 / (height - 1).max(1)) as i32;
    let at = MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
    let inputs: Vec<INPUT> = [MOUSEEVENTF_MOVE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP]
        .into_iter()
        .map(|flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    dwFlags: flags | at,
                    ..Default::default()
                },
            },
        })
        .collect();
    // SAFETY: inputs this frame owns.
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    assert_eq!(sent as usize, inputs.len(), "the click could not be sent");
}

/// A visible top-level window: its class, title, owning program and rectangle.
struct Seen {
    class: String,
    title: String,
    program: String,
    rect: RECT,
}

fn seen_windows() -> Vec<Seen> {
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        // SAFETY: `found` is the vector `seen_windows` passed, alive for the enumeration.
        let found = unsafe { &mut *(found.0 as *mut Vec<Seen>) };
        // SAFETY: reads of a window's own properties into buffers this frame owns.
        unsafe {
            if IsWindowVisible(hwnd).as_bool() {
                let mut class = [0u16; 256];
                let mut title = [0u16; 256];
                let class_len = GetClassNameW(hwnd, &mut class).max(0) as usize;
                let title_len = GetWindowTextW(hwnd, &mut title).max(0) as usize;
                let mut rect = RECT::default();
                let _ = GetWindowRect(hwnd, &mut rect);
                let mut pid = 0u32;
                GetWindowThreadProcessId(hwnd, Some(&mut pid));
                let mut program = String::new();
                if let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                    let mut path = [0u16; 1024];
                    let mut len = path.len() as u32;
                    if QueryFullProcessImageNameW(
                        process,
                        PROCESS_NAME_WIN32,
                        windows::core::PWSTR(path.as_mut_ptr()),
                        &mut len,
                    )
                    .is_ok()
                    {
                        program = String::from_utf16_lossy(&path[..len as usize]);
                    }
                    let _ = CloseHandle(process);
                }
                found.push(Seen {
                    class: String::from_utf16_lossy(&class[..class_len]),
                    title: String::from_utf16_lossy(&title[..title_len]),
                    program,
                    rect,
                });
            }
        }
        true.into()
    }
    let mut found: Vec<Seen> = Vec::new();
    // SAFETY: the callback only reads windows and pushes onto `found`, which outlives the call.
    unsafe {
        let _ = EnumWindows(Some(each), LPARAM(&mut found as *mut Vec<Seen> as isize));
    }
    found
}

/// The IME's candidate window, where one is shown: a window whose class names a candidate
/// list, else a window of the text input host (where Windows 11 draws the IME's lists).
fn candidate_window() -> Option<RECT> {
    let seen = seen_windows();
    for window in &seen {
        note(format!(
            "window class {:?} title {:?} program {:?} rect {:?}",
            window.class, window.title, window.program, window.rect
        ));
    }
    let sized = |window: &&Seen| {
        let (w, h) = (
            window.rect.right - window.rect.left,
            window.rect.bottom - window.rect.top,
        );
        w > 20 && h > 20 && w < 1200 && h < 1200
    };
    seen.iter()
        .filter(sized)
        .find(|window| window.class.to_lowercase().contains("candidate"))
        .or_else(|| {
            seen.iter()
                .filter(sized)
                .find(|window| window.program.to_lowercase().ends_with("textinputhost.exe"))
        })
        .map(|window| window.rect)
}

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

/// The probe's IME made this thread's layout and switched to its native input.
fn native_input(probe: &Probe, raw: isize) {
    // SAFETY: the launcher's own input context, released after.
    unsafe {
        let context = ImmGetContext(hwnd(raw));
        let _ = ImmSetOpenStatus(context, true);
        let _ = ImmSetConversionStatus(context, probe.conversion, probe.sentence);
        let _ = ImmReleaseContext(hwnd(raw), context);
    }
}

/// Waits up to 5 s for the brain to have opened `count` rows.
async fn opened(test: &Case, cx: &mut AsyncApp, count: usize) -> bool {
    let started = Instant::now();
    loop {
        if test.brain.opened.lock().unwrap().len() >= count {
            return true;
        }
        if started.elapsed() > Duration::from_secs(5) {
            return false;
        }
        pause(cx, 10).await;
    }
}

/// The child: the launcher summoned, the IME made this thread's and switched to its native
/// input, the keys and Enter sent, the log written, and the field, the opens and the window
/// read; then, for the Japanese IME, a candidate chosen with the mouse and an Enter.
pub async fn commit_enter(probe: &Probe, test: &Case, cx: &mut AsyncApp) {
    let layout = layout(probe).expect("the IME, checked by the parent");
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    let raw = launcher(test);
    // SAFETY: hooks on this thread only, with procedures of this executable, removed below.
    let (got, called): (HHOOK, HHOOK) = unsafe {
        let thread = windows::Win32::System::Threading::GetCurrentThreadId();
        (
            SetWindowsHookExW(WH_GETMESSAGE, Some(taken), None, thread).expect("the message hook"),
            SetWindowsHookExW(WH_CALLWNDPROC, Some(sent), None, thread).expect("the send hook"),
        )
    };
    on_view(cx, |view, _, _| {
        view.trace_ime_with(Box::new(|line: &str| note(format!("view {line}"))))
    });
    let typing = crate::layouts::activate(layout);
    native_input(probe, raw);
    pause(cx, 300).await;
    for key in probe.keys {
        send(&[*key]);
        pause(cx, 60).await;
    }
    pause(cx, 300).await;
    note("the commit's Enter sent".to_string());
    send(&[0x0D]);
    pause(cx, 500).await;
    let (query, _, _) = field(cx);
    let opened_by_the_commit = test.brain.opened.lock().unwrap().len();
    let up_after_the_commit = shown(test);
    let opened_later = if probe.commit_enter_opens {
        opened_by_the_commit == 1
    } else {
        pause(cx, 300).await;
        note("the person's Enter sent".to_string());
        send(&[0x0D]);
        opened(test, cx, 1).await
    };

    // A candidate chosen with the mouse, then the very next Enter.
    let mut mouse = None;
    if probe.mouse {
        if !shown(test) {
            let painted = test.brain.painted.load(std::sync::atomic::Ordering::SeqCst);
            toggle(test, cx).await;
            summoned(test, cx, painted).await;
        }
        let raw = launcher(test);
        native_input(probe, raw);
        pause(cx, 300).await;
        // Space twice: the conversion, then its list of candidates.
        for key in probe.keys.iter().chain(&[0x20]) {
            send(&[*key]);
            pause(cx, 60).await;
        }
        pause(cx, 500).await;
        let list = candidate_window();
        note(format!("the candidate window {list:?}"));
        if let Some(rect) = list {
            let row = ((rect.bottom - rect.top) / 18).max(10);
            note("the first candidate clicked".to_string());
            click(rect.left + (rect.right - rect.left) / 2, rect.top + row);
            pause(cx, 500).await;
            let (after_click, _, _) = field(cx);
            note("the person's Enter after the click sent".to_string());
            send(&[0x0D]);
            let before = test.brain.opened.lock().unwrap().len();
            mouse = Some((after_click, opened(test, cx, before + 1).await));
        }
    }

    crate::layouts::activate(typing);
    // SAFETY: the hooks set above.
    unsafe {
        let _ = UnhookWindowsHookEx(got);
        let _ = UnhookWindowsHookEx(called);
    }
    let log = LOG.lock().unwrap_or_else(|p| p.into_inner()).join("\n") + "\n";
    let out = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "ime-order-{}.txt",
        probe
            .language
            .split_whitespace()
            .next()
            .unwrap_or("ime")
            .to_lowercase()
    ));
    std::fs::write(&out, &log).expect("the IME log is written");
    println!("ime: the order of messages is in {}\n{log}", out.display());
    assert_eq!(query, probe.committed, "the field after the commit");
    if probe.commit_enter_opens {
        assert_eq!(
            opened_by_the_commit, 1,
            "the Enter that committed the composition is passed on by this IME and opened the \
             row in v0.4.8; here it opened {opened_by_the_commit}"
        );
    } else {
        assert_eq!(
            opened_by_the_commit, 0,
            "the Enter that committed the composition opened a row"
        );
        assert!(
            up_after_the_commit,
            "the commit's Enter put the launcher away"
        );
        assert!(
            opened_later,
            "the person's Enter after the commit opened nothing in 5 s"
        );
    }
    if probe.mouse {
        let (after_click, opened_after_click) =
            mouse.expect("no candidate window was found to click; the windows seen are logged");
        assert!(
            !after_click.is_empty() && after_click.chars().all(|c| !c.is_ascii_alphabetic()),
            "the click on a candidate left {after_click:?} in the field"
        );
        assert!(
            opened_after_click,
            "the person's Enter after a candidate chosen with the mouse opened nothing in 5 s"
        );
    }
}
