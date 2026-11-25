//! GPUI's message-loop steps in the real launcher, which the IME rule reads, held to their
//! contract with real keys and no IME: two steps per message, the handling of a message one
//! step after its retrieval, and the next retrieval one step after that handling ends, in the
//! loop's own retrieval and in the drain GPUI runs inside a long foreground task.
//!
//! The child summons the launcher, sets a `WH_GETMESSAGE` hook that notes the step, message
//! and time of every message the UI thread takes, and has the view note the step and message
//! time at every key it handles. Down and Up are sent through `SendInput` twice: once to the
//! idle loop, once while a foreground task holds the thread for 80 ms, so GPUI's drain (which
//! runs once a task has taken its 10 ms) takes them while that task's message is handled.

use std::sync::Mutex;

use gpui_kit::AsyncApp;
use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_UP};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, SetWindowsHookExW, UnhookWindowsHookEx, MSG, PM_REMOVE, WH_GETMESSAGE,
    WM_KEYDOWN, WM_KEYUP,
};

use crate::launcher::{on_view, pause, summoned, toggle, Case};

/// The case's name, as the suite lists it and as its child runs it.
pub const CHILD: &str = "the_message_loop_steps_twice_for_each_message";

/// Each message the UI thread took: the step at its retrieval, its message, its virtual key
/// (for a key) and its time.
#[derive(Clone, Copy, Debug)]
struct Taken {
    step: u64,
    message: u32,
    key: usize,
    time: u32,
}

static TAKEN: Mutex<Vec<Taken>> = Mutex::new(Vec::new());
/// GPUI's message that runs its foreground tasks (`WM_USER + 3`).
const TASK_DISPATCHED: u32 = windows::Win32::UI::WindowsAndMessaging::WM_USER + 3;
/// Each key the view handled: the step and the message time it read.
static HANDLED: Mutex<Vec<(u64, u32)>> = Mutex::new(Vec::new());

unsafe extern "system" fn taken(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 && wparam.0 as u32 & PM_REMOVE.0 != 0 {
        // SAFETY: for WH_GETMESSAGE, lParam points at the MSG being returned.
        let msg = unsafe { &*(lparam.0 as *const MSG) };
        TAKEN.lock().unwrap_or_else(|p| p.into_inner()).push(Taken {
            step: gpui_windows::message_steps(),
            message: msg.message,
            key: msg.wParam.0,
            time: msg.time,
        });
    }
    // SAFETY: passes the hook on, as every hook must.
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The step and time out of a view's key line, `key <name> at step <n> time <t>: ...`.
fn read_key_line(line: &str) -> Option<(String, u64, u32)> {
    let rest = line.strip_prefix("key ")?;
    let (name, rest) = rest.split_once(" at step ")?;
    let (step, rest) = rest.split_once(" time ")?;
    let (time, _) = rest.split_once(':')?;
    Some((name.to_string(), step.parse().ok()?, time.parse().ok()?))
}

/// Whether a key message waits in this thread's queue for the drain to take: asked as the drain
/// asks (`PeekMessage` with `PM_QS_INPUT`), leaving it there. `GetQueueStatus` is not enough: in
/// one run of 25 its `QS_KEY` was up while the drain's own peek, right after, found no key.
fn key_queued() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{
        PeekMessageW, PM_NOREMOVE, PM_QS_INPUT, WM_KEYFIRST, WM_KEYLAST,
    };
    let mut msg = MSG::default();
    // SAFETY: a look at this thread's own queue into a message this frame owns, taking nothing;
    // what it dispatches on the way (messages sent to this thread) the drain's own peek would.
    unsafe { PeekMessageW(&mut msg, None, WM_KEYFIRST, WM_KEYLAST, PM_NOREMOVE | PM_QS_INPUT) }
        .as_bool()
}

fn is_ours(taken: &Taken) -> bool {
    (taken.message == WM_KEYDOWN || taken.message == WM_KEYUP)
        && (taken.key == usize::from(VK_DOWN.0) || taken.key == usize::from(VK_UP.0))
}

/// The child: the keys sent to the idle loop and inside a long task, then every step read.
pub async fn steps_twice(test: &Case, cx: &mut AsyncApp) {
    toggle(test, cx).await;
    summoned(test, cx, 0).await;
    on_view(cx, |view, _, _| {
        view.trace_ime_with(Box::new(|line: &str| {
            if let Some((name, step, time)) = read_key_line(line) {
                if name == "Down" || name == "Up" {
                    HANDLED
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push((step, time));
                }
            }
        }))
    });
    // SAFETY: a hook on this thread only, with a procedure of this executable, removed below.
    let hook = unsafe {
        let thread = windows::Win32::System::Threading::GetCurrentThreadId();
        SetWindowsHookExW(WH_GETMESSAGE, Some(taken), None, thread).expect("the message hook")
    };
    pause(cx, 200).await;
    crate::ime::send(&[VK_DOWN.0, VK_UP.0]);
    pause(cx, 300).await;
    // Held inside this task until the keys are in this thread's queue: the loop's drain takes
    // them next. GPUI drains input once, as the task that ran past its 10 ms ends, and takes
    // what is in the queue then; a key Windows has not delivered yet is taken by the loop
    // instead, and the drain's steps go unread. `SendInput` delivers through every low-level
    // hook in the session, the run's hold among them, so how soon is not this process's to say
    // (one run in many had none delivered 78 ms after sending): the task holds until a key is
    // queued, and at least 80 ms. The 20 s only turns keys never delivered into a failure.
    crate::ime::send(&[VK_DOWN.0, VK_UP.0]);
    let held = std::time::Instant::now();
    while !key_queued() || held.elapsed() < std::time::Duration::from_millis(80) {
        assert!(
            held.elapsed() < std::time::Duration::from_secs(20),
            "the keys sent inside the long task never reached this thread's queue"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    pause(cx, 300).await;
    // SAFETY: the hook set above.
    unsafe {
        let _ = UnhookWindowsHookEx(hook);
    }
    let taken = TAKEN.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let handled = HANDLED.lock().unwrap_or_else(|p| p.into_inner()).clone();
    let log: Vec<String> = taken
        .iter()
        .map(|t| {
            format!(
                "step {} message {:#06x} key {:#04x} time {}",
                t.step, t.message, t.key, t.time
            )
        })
        .collect();
    println!(
        "steps: taken\n{}\nsteps: handled {handled:?}",
        log.join("\n")
    );

    // A key's handling ends one step after it began, and the next retrieval is the step after:
    // two on from the key's own retrieval, or three for the last key a drain took (its task's
    // message then ends, one more step, before the loop takes the next).
    let mut drained = 0;
    for (at, key) in taken.iter().enumerate().filter(|(_, t)| is_ours(t)) {
        if key.step % 2 == 1 {
            drained += 1;
        }
        let Some(next) = taken.get(at + 1) else {
            continue;
        };
        let moved = next.step - key.step;
        assert!(
            moved == 2 || (moved == 3 && key.step % 2 == 1),
            "the retrieval after the key at step {} came at step {}: a message moves the loop \
             by two steps",
            key.step,
            next.step
        );
    }
    assert!(
        drained > 0,
        "no key was taken by the drain inside the long task, so its steps went unread"
    );
    // GPUI's task message is posted, so only the loop's own retrieval takes it (the drain takes
    // paint and input only): always at an even step, after a drain as before one.
    for task in taken.iter().filter(|t| t.message == TASK_DISPATCHED) {
        assert!(
            task.step % 2 == 0,
            "GPUI's task message was taken at step {}: the loop's own retrieval is at an even \
             step",
            task.step
        );
    }

    // Each key reaches the view one step after its retrieval, with its own message time.
    let downs: Vec<&Taken> = taken
        .iter()
        .filter(|t| is_ours(t) && t.message == WM_KEYDOWN)
        .collect();
    assert_eq!(
        downs.len(),
        handled.len(),
        "the view handled {} of the {} keys taken",
        handled.len(),
        downs.len()
    );
    for (down, (step, time)) in downs.iter().zip(&handled) {
        assert_eq!(
            *step,
            down.step + 1,
            "a key taken at step {} was handled at step {step}",
            down.step
        );
        assert_eq!(
            *time, down.time,
            "the message time the view read for the key taken at step {}",
            down.step
        );
    }
}
