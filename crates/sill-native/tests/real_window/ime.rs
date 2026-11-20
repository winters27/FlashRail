//! The Japanese IME composing in the real launcher: `nihon`, Space and Enter typed through
//! `SendInput`, so they reach the IME as a person's keys do (a posted key never reaches one).
//!
//! The case logs, in order, every key message the UI thread takes (its virtual key:
//! `VK_PROCESSKEY` 0xE5 when the IME took the key), every `WM_IME_*` the launcher's window
//! gets, sent or posted (with a composition's `GCS_*` flags), and the field's marked range at
//! each change and at each key the launcher handles, each line with GPUI's message-loop step;
//! it writes the log to `target/tmp/ime-order.txt`. Then it asserts the field holds 日本, the
//! Enter that committed it opened nothing and the launcher is up, and that an Enter 300 ms
//! later opens the selected row.
//!
//! The Japanese IME must be installed: where it is not, the case says it did not run and is
//! counted apart from the cases that passed. It never installs a language or changes an input
//! setting; it makes the IME this run's thread's layout and puts that back.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use gpui_kit::AsyncApp;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::Ime::{
    ImmGetContext, ImmReleaseContext, ImmSetConversionStatus, ImmSetOpenStatus, GCS_COMPSTR,
    GCS_RESULTSTR, IME_CMODE_FULLSHAPE, IME_CMODE_NATIVE, IME_SMODE_PHRASEPREDICT,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, CWPSTRUCT, HHOOK, MSG, PM_REMOVE,
    WH_CALLWNDPROC, WH_GETMESSAGE, WM_IME_COMPOSITION, WM_IME_ENDCOMPOSITION, WM_IME_NOTIFY,
    WM_IME_STARTCOMPOSITION, WM_KEYDOWN, WM_KEYUP,
};

use crate::launcher::{field, launcher, on_view, pause, shown, summoned, toggle, Case};

/// The case's name, as the suite lists it and as its child runs it.
pub const CHILD: &str = "the_japanese_imes_commit_enter_opens_nothing";

/// The Japanese language's id, the low word of each of its layouts' handles.
const JAPANESE: isize = 0x0411;

/// The session's Japanese layout, where one is installed.
fn japanese_layout() -> Option<isize> {
    crate::layouts::list()
        .into_iter()
        .find(|layout| layout & 0xFFFF == JAPANESE)
}

/// The suite's case: the child, where the Japanese IME is installed.
pub fn the_japanese_imes_commit_enter_opens_nothing() {
    if japanese_layout().is_none() {
        crate::not_run(
            "the Japanese IME is not installed (a step for Brandon's L1 hands-on run: add \
             Japanese with Basic typing, run `-- ime::`, remove it)",
        );
        return;
    }
    crate::launcher::run_child(CHILD);
}

/// What the case saw, in order.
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
                "taken {} vk {:#04x} lparam {:#010x}",
                if msg.message == WM_KEYDOWN {
                    "WM_KEYDOWN"
                } else {
                    "WM_KEYUP"
                },
                msg.wParam.0,
                msg.lParam.0 as u32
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
fn send(keys: &[u16]) {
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

fn hwnd(raw: isize) -> HWND {
    HWND(raw as *mut core::ffi::c_void)
}

/// The child: the launcher summoned, the IME made this thread's and switched to Hiragana,
/// `nihon`, Space and Enter sent, the log written, and the field, the opens and the window
/// read.
pub async fn commit_enter(test: &Case, cx: &mut AsyncApp) {
    let layout = japanese_layout().expect("the Japanese IME, checked by the parent");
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
    // SAFETY: the launcher's own input context, released after.
    unsafe {
        let context = ImmGetContext(hwnd(raw));
        let _ = ImmSetOpenStatus(context, true);
        let _ = ImmSetConversionStatus(
            context,
            IME_CMODE_NATIVE | IME_CMODE_FULLSHAPE,
            IME_SMODE_PHRASEPREDICT,
        );
        let _ = ImmReleaseContext(hwnd(raw), context);
    }
    pause(cx, 300).await;
    send(&[0x4E, 0x49, 0x48, 0x4F, 0x4E]);
    pause(cx, 300).await;
    send(&[0x20]);
    pause(cx, 300).await;
    note("the commit's Enter sent".to_string());
    send(&[0x0D]);
    pause(cx, 500).await;
    let (query, _, _) = field(cx);
    let opened_by_the_commit = test.brain.opened.lock().unwrap().len();
    let up_after_the_commit = shown(test);
    pause(cx, 300).await;
    note("the person's Enter sent".to_string());
    send(&[0x0D]);
    let started = Instant::now();
    let opened_later = loop {
        if !test.brain.opened.lock().unwrap().is_empty() {
            break true;
        }
        if started.elapsed() > Duration::from_secs(5) {
            break false;
        }
        pause(cx, 10).await;
    };
    crate::layouts::activate(typing);
    // SAFETY: the hooks set above.
    unsafe {
        let _ = UnhookWindowsHookEx(got);
        let _ = UnhookWindowsHookEx(called);
    }
    let log = LOG.lock().unwrap_or_else(|p| p.into_inner()).join("\n") + "\n";
    let out = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("ime-order.txt");
    std::fs::write(&out, &log).expect("the IME log is written");
    println!("ime: the order of messages is in {}\n{log}", out.display());
    assert_eq!(query, "\u{65e5}\u{672c}", "the field after the commit");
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
