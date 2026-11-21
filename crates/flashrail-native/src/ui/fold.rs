//! The compact launcher's window, opened and closed from a fixed top edge.
//!
//! A fold is eased by a task of the UI thread's own that sizes the window at each step and
//! ends with the fold: nothing runs while no fold does. `SetWindowPos` is called from the task,
//! between GPUI's updates, as the drain calls it, because GPUI drops the callbacks a call made
//! inside an update causes.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use flashrail_core::launcher::{fold, place};
use flashrail_core::presenter::LauncherSize;
use gpui_kit::AsyncApp;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    SetWindowPos, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOZORDER,
};

use crate::shell::is_visible;

/// How long a fold's task waits between two steps.
pub const STEP: Duration = Duration::from_millis(8);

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

/// Folds the shown launcher `hwnd` toward its open height, or its bar, from wherever it is
/// drawn now: a fold reversed part way runs on from there. Starts the task that steps it
/// unless one runs.
pub fn toward(
    folding: &Shared,
    hwnd: isize,
    size: LauncherSize,
    open: bool,
    reduced: bool,
    cx: &mut AsyncApp,
) {
    if hwnd == 0 || !is_visible(hwnd) {
        return;
    }
    let (Some((full, bar)), Some(frame)) = (heights(hwnd, size), place::frame(hwnd)) else {
        return;
    };
    let to = if open { full } else { bar };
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
                cx.background_executor().timer(STEP).await;
            }
        })
        .await
    })
    .detach();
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
