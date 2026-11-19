//! Putting the launcher on its screen, at that screen's scale, before it is shown.
//!
//! In physical pixels throughout, and in an order that does not depend on what
//! Windows does for a hidden window:
//!
//! 1. When the target screen is another than the window's, the hidden window
//!    is moved there, position only, so a real `WM_DPICHANGED` that move
//!    causes arrives and the presenter's window applies it.
//! 2. The window's DPI is read and compared, as an integer, with the scale the
//!    presenter draws at. They can disagree after a scale change while hidden;
//!    then the window is sent a `WM_DPICHANGED` with the real DPI and the target
//!    rectangle, which is how its own procedure changes its scale. It is sent,
//!    not posted: Windows refuses to post it.
//! 3. The final placement sets the position and the size together, so where
//!    it lands does not depend on any resize Windows does on its own.
//! 4. Both are checked; a mismatch repeats 2 and 3 once, then is an error.
//!
//! What is centred is the window's visible frame, the extended frame bounds
//! DWM draws, not its outer rectangle; the two differ by the invisible resize
//! border on windows that have one.

use crate::placement::{centred_in, Area};
use crate::presenter::LauncherSize;
use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{MonitorFromRect, MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, SendMessageW, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE,
    SWP_NOZORDER, WM_DPICHANGED,
};

/// A window's three rectangles, in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame {
    /// `GetWindowRect`.
    pub outer: Rect,
    /// `DWMWA_EXTENDED_FRAME_BOUNDS`: what is drawn.
    pub visible: Rect,
    /// `GetClientRect`'s size.
    pub client: (i32, i32),
}

/// A rectangle in physical pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(self) -> i32 {
        self.right - self.left
    }
    pub fn height(self) -> i32 {
        self.bottom - self.top
    }
    fn of(r: RECT) -> Rect {
        Rect {
            left: r.left,
            top: r.top,
            right: r.right,
            bottom: r.bottom,
        }
    }
    fn win32(self) -> RECT {
        RECT {
            left: self.left,
            top: self.top,
            right: self.right,
            bottom: self.bottom,
        }
    }
}

/// `size`, in logical pixels, at `dpi`, in physical pixels.
pub fn physical(size: LauncherSize, dpi: u32) -> (i32, i32) {
    let scale = f64::from(dpi) / 96.0;
    (
        (size.width * scale).round() as i32,
        (size.height * scale).round() as i32,
    )
}

/// The presenter's scale as the DPI it stands for.
pub fn dpi_of(scale: f32) -> u32 {
    (scale * 96.0).round() as u32
}

/// Where the outer window goes, and its outer size, so that its client is
/// `client` and its visible frame is centred in `area`.
pub fn target(area: Area, client: (i32, i32), frame: Frame) -> Rect {
    let width = client.0 + (frame.outer.width() - frame.client.0);
    let height = client.1 + (frame.outer.height() - frame.client.1);
    let inset_left = frame.visible.left - frame.outer.left;
    let inset_top = frame.visible.top - frame.outer.top;
    let visible_width = width - (frame.outer.width() - frame.visible.width());
    let visible_height = height - (frame.outer.height() - frame.visible.height());
    let (x, y) = centred_in(area, visible_width, visible_height);
    Rect {
        left: x - inset_left,
        top: y - inset_top,
        right: x - inset_left + width,
        bottom: y - inset_top + height,
    }
}

/// Reads the window's rectangles.
pub fn frame(hwnd: isize) -> Option<Frame> {
    let hwnd = HWND(hwnd as *mut core::ffi::c_void);
    let (mut outer, mut client, mut visible) = (RECT::default(), RECT::default(), RECT::default());
    // SAFETY: three locals each call only writes into, sized as the calls require.
    unsafe {
        GetWindowRect(hwnd, &mut outer).ok()?;
        GetClientRect(hwnd, &mut client).ok()?;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut visible as *mut RECT).cast(),
            size_of::<RECT>() as u32,
        )
        .is_err()
        {
            // No composition answer: what is drawn is the window.
            visible = outer;
        }
    }
    Some(Frame {
        outer: Rect::of(outer),
        visible: Rect::of(visible),
        client: (client.right - client.left, client.bottom - client.top),
    })
}

/// The window's DPI as Windows has it.
pub fn window_dpi(hwnd: isize) -> u32 {
    // SAFETY: takes a handle by value; a window that has gone answers 0.
    unsafe { GetDpiForWindow(HWND(hwnd as *mut core::ffi::c_void)) }
}

/// Places the hidden window `hwnd` on `area` at `size`, reading the presenter's scale
/// through `scale` each time it is needed. Answers where it went, or why not.
pub fn place(
    hwnd: isize,
    area: Area,
    size: LauncherSize,
    scale: &mut dyn FnMut() -> Option<f32>,
) -> Result<Rect, String> {
    let handle = HWND(hwnd as *mut core::ffi::c_void);
    let area_rect = RECT {
        left: area.left,
        top: area.top,
        right: area.right,
        bottom: area.bottom,
    };
    // SAFETY: plain reads of a window of this process and a rectangle on the stack.
    let (here, there) = unsafe {
        (
            MonitorFromWindow(handle, MONITOR_DEFAULTTONEAREST),
            MonitorFromRect(&area_rect, MONITOR_DEFAULTTONEAREST),
        )
    };
    if here != there {
        // SAFETY: moves a hidden window of this process; position only.
        unsafe {
            SetWindowPos(
                handle,
                None,
                area.left,
                area.top,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .map_err(|e| format!("moving to the screen failed: {e}"))?;
    }
    let mut last = String::new();
    for _ in 0..2 {
        let dpi = window_dpi(hwnd);
        if dpi == 0 {
            return Err("Windows gave the window no DPI".to_string());
        }
        let frame = frame(hwnd).ok_or("the window's rectangles could not be read")?;
        let client = physical(size, dpi);
        let goal = target(area, client, frame);
        let drawn = scale().map(dpi_of);
        if drawn != Some(dpi) {
            let mut suggested = goal.win32();
            let both = (dpi & 0xFFFF) | ((dpi & 0xFFFF) << 16);
            // SAFETY: a message to a window of this process on its own thread;
            // the rectangle outlives the call, which is synchronous.
            unsafe {
                SendMessageW(
                    handle,
                    WM_DPICHANGED,
                    Some(WPARAM(both as usize)),
                    Some(LPARAM(&mut suggested as *mut RECT as isize)),
                );
            }
        }
        // The rectangles again: the window's own DPI change moves and sizes it.
        let frame = self::frame(hwnd).ok_or("the window's rectangles could not be read")?;
        let goal = target(area, client, frame);
        // SAFETY: places a hidden window of this process.
        unsafe {
            SetWindowPos(
                handle,
                None,
                goal.left,
                goal.top,
                goal.width(),
                goal.height(),
                SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .map_err(|e| format!("placing the window failed: {e}"))?;
        let landed = self::frame(hwnd).ok_or("the window's rectangles could not be read")?;
        let drawn = scale().map(dpi_of);
        if drawn == Some(window_dpi(hwnd)) && landed.client == client && landed.outer == goal {
            return Ok(landed.outer);
        }
        let drawn = drawn.map_or("no".to_string(), |dpi| dpi.to_string());
        last = format!(
            "wanted a {}x{} client at ({}, {}) at {dpi} DPI, got {}x{} at ({}, {}) drawn at {drawn} DPI",
            client.0,
            client.1,
            goal.left,
            goal.top,
            landed.client.0,
            landed.client.1,
            landed.outer.left,
            landed.outer.top,
        );
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(left: i32, top: i32, right: i32, bottom: i32) -> Rect {
        Rect {
            left,
            top,
            right,
            bottom,
        }
    }

    const AREA: Area = Area {
        left: 0,
        top: 0,
        right: 1920,
        bottom: 1040,
    };

    /// A window with no frame is centred by its outer rectangle.
    #[test]
    fn a_frameless_window_is_centred_as_it_is() {
        let frame = Frame {
            outer: rect(0, 0, 750, 509),
            visible: rect(0, 0, 750, 509),
            client: (750, 509),
        };
        assert_eq!(target(AREA, (750, 509), frame), rect(585, 265, 1335, 774));
    }

    /// The visible frame is what lands centred, whatever invisible border the window carries.
    #[test]
    fn the_visible_frame_is_what_is_centred() {
        let frame = Frame {
            outer: rect(100, 100, 866, 625),
            visible: rect(108, 100, 858, 617),
            client: (750, 509),
        };
        let goal = target(AREA, (750, 509), frame);
        // The visible frame is 750 x 517: centred, its corner is at (585, 261).
        let visible_left = goal.left + 8;
        let visible_top = goal.top;
        assert_eq!((visible_left, visible_top), (585, 261));
        assert_eq!((goal.width(), goal.height()), (766, 525));
    }

    /// The client size follows the target screen's scale, rounded to whole pixels.
    #[test]
    fn the_size_follows_the_scale() {
        let size = LauncherSize {
            width: 750.0,
            height: 509.0,
        };
        assert_eq!(physical(size, 96), (750, 509));
        assert_eq!(physical(size, 144), (1125, 764));
        assert_eq!(physical(size, 120), (938, 636));
        assert_eq!(dpi_of(1.5), 144);
        assert_eq!(dpi_of(1.25), 120);
    }
}
