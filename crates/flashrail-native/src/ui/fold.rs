//! The compact launcher's window, opened and closed from a fixed top edge.
//!
//! A fold is stepped once per frame GPUI draws: a task of the UI thread's own waits for the
//! frame after the last step's, sizes the window from the clock, and ends with the fold, so
//! nothing runs while no fold does and the window changes at the display's rate. A frame that
//! never comes (a window GPUI has stopped drawing) is outwaited by [`LATE`], so the fold still
//! ends. `SetWindowPos` is called from the task, between GPUI's updates, as the drain calls it,
//! because GPUI drops the callbacks a call made inside an update causes.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use flashrail_core::launcher::{fold, place};
use flashrail_core::presenter::LauncherSize;
use gpui_kit::{AnyWindowHandle, AsyncApp};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
};

use crate::shell::is_visible;

/// How long a fold's task waits for a frame before it steps without one.
pub const LATE: Duration = Duration::from_millis(50);

/// Where the window's fold is going: its client height when it began and where it ends, in
/// physical pixels, when it began, and whether its task is stepping it.
pub struct Folding {
    from: i32,
    to: i32,
    began: Instant,
    stepping: bool,
}

/// The fold, held by the drain and the task that steps it, both on the UI thread.
pub type Shared = Rc<RefCell<Folding>>;

/// A fold at rest.
pub fn at_rest() -> Shared {
    Rc::new(RefCell::new(Folding {
        from: 0,
        to: 0,
        began: Instant::now(),
        stepping: false,
    }))
}

/// Whether a fold's task is stepping the window.
pub fn stepping(folding: &Shared) -> bool {
    folding.borrow().stepping
}

/// The window was just placed with a client `height` tall: any fold still stepping ends there.
pub fn placed(folding: &Shared, height: i32) {
    let mut held = folding.borrow_mut();
    held.from = height;
    held.to = height;
}

/// The open launcher's client height on the window's screen at its DPI, and the bar's, in
/// physical pixels; `None` for a window that has gone or a screen Windows will not name.
pub fn heights(hwnd: isize, size: LauncherSize) -> Option<(i32, i32)> {
    let dpi = place::window_dpi(hwnd);
    let frame = place::frame(hwnd)?;
    let area = flashrail_core::placement::own_area(hwnd)?;
    if dpi == 0 {
        return None;
    }
    let open = place::fitted(place::physical(size, dpi), area, frame).1;
    Some((open, fold::bar_at(dpi, open)))
}

/// Folds the shown launcher `hwnd` toward `to` (its open height, its bar and widget row, or its
/// bar), from wherever it is drawn now: a fold reversed part way runs on from there. Starts the
/// task that steps it unless one runs. `window` is the launcher's GPUI window, whose frames pace
/// the steps.
pub fn toward(
    folding: &Shared,
    hwnd: isize,
    window: Option<AnyWindowHandle>,
    size: LauncherSize,
    to: fold::FoldTo,
    reduced: bool,
    cx: &mut AsyncApp,
) {
    if hwnd == 0 || !is_visible(hwnd) {
        return;
    }
    let dpi = place::window_dpi(hwnd);
    let (Some((full, _)), Some(frame)) = (heights(hwnd, size), place::frame(hwnd)) else {
        return;
    };
    let to = fold::height_of(to, dpi, full);
    {
        let mut held = folding.borrow_mut();
        if held.to == to && (held.stepping || frame.client.1 == to) {
            return;
        }
        held.from = frame.client.1;
        held.to = to;
        held.began = Instant::now();
        if held.stepping {
            return;
        }
        held.stepping = true;
    }
    let folding = folding.clone();
    cx.spawn(async move |cx: &mut AsyncApp| {
        crate::ui::guard::polled("the launcher's fold", async move {
            // The clock starts at the first frame the fold can draw: the frame that carries the
            // text just typed (its rows, its icons) takes longer than the ones after it, and a
            // fold timed from the keystroke would open its first step by all of that at once.
            // A fold reversed while it waits keeps its own start.
            if !reduced {
                let asked = folding.borrow().began;
                next_frame(window, cx).await;
                let mut held = folding.borrow_mut();
                if held.began == asked {
                    held.began = Instant::now();
                }
            }
            loop {
                let (height, ended) = {
                    let held = folding.borrow();
                    let elapsed = held.began.elapsed().as_secs_f32() * 1000.0;
                    (
                        fold::height_at(held.from, held.to, elapsed, reduced),
                        fold::ended(elapsed, reduced),
                    )
                };
                if !is_visible(hwnd) || ended {
                    if is_visible(hwnd) {
                        size_to(hwnd, height);
                    }
                    folding.borrow_mut().stepping = false;
                    return;
                }
                size_to(hwnd, height);
                next_frame(window, cx).await;
            }
        })
        .await
    })
    .detach();
}

/// Waits for the next frame GPUI draws in `window`, or [`LATE`] when it draws none. The frame's
/// own callback only wakes this task: the window is sized after the frame, not inside it.
async fn next_frame(window: Option<AnyWindowHandle>, cx: &mut AsyncApp) {
    let (wake, woken) = async_channel::bounded::<()>(1);
    let asked = window.is_some_and(|window| {
        let wake = wake.clone();
        window
            .update(cx, move |_, window, _| {
                window.on_next_frame(move |_, _| {
                    crate::ui::guard::guard("the fold's frame", || {
                        let _ = wake.try_send(());
                    })
                })
            })
            .is_ok()
    });
    // A frame that never comes must not hold the fold; with no window to ask, the wait is one
    // display frame at 60 Hz.
    let wait = if asked { LATE } else { Duration::from_millis(16) };
    let timer = cx.background_executor().timer(wait);
    let _late = cx.background_executor().spawn(async move {
        timer.await;
        let _ = wake.try_send(());
    });
    let _ = woken.recv().await;
}

/// Sizes `hwnd` so its client is `height` tall, its top left corner and width kept.
fn size_to(hwnd: isize, height: i32) {
    let Some(frame) = place::frame(hwnd) else {
        return;
    };
    if frame.client.1 == height {
        return;
    }
    let outer = height + (frame.outer.height() - frame.client.1);
    // SAFETY: sizes a window of this process, outside any update.
    let _ = unsafe {
        SetWindowPos(
            HWND(hwnd as *mut core::ffi::c_void),
            None,
            0,
            0,
            frame.outer.width(),
            outer,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
}
