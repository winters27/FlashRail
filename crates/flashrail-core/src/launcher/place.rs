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
//!    it lands does not depend on any resize Windows does on its own. The size
//!    is the launcher's at that DPI, capped so the visible frame fits the work
//!    area: at 150 % a 750-wide launcher is wider than a 1080-pixel screen.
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

/// `client`, made no larger than lets the window's visible frame fit `area`: a launcher whose
/// logical size is wider or taller than its screen at that screen's scale is drawn at the
/// screen's size instead, so no part of it hangs off the edge or onto the next screen.
pub fn fitted(client: (i32, i32), area: Area, frame: Frame) -> (i32, i32) {
    let border_x = frame.visible.width() - frame.client.0;
    let border_y = frame.visible.height() - frame.client.1;
    (
        client.0.min(area.width() - border_x).max(1),
        client.1.min(area.height() - border_y).max(1),
    )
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
/// through `scale` each time it is needed. With a `shown` height (logical; a compact
/// launcher's bar) the window's client is that tall instead, its top edge where the window
/// at `size` would have it. Answers where it went, or why not.
pub fn place(
    hwnd: isize,
    area: Area,
    size: LauncherSize,
    shown: Option<f64>,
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
        let wanted = physical(size, dpi);
        let goal = target(area, fitted(wanted, area, frame), frame);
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
        let mut client = fitted(wanted, area, frame);
        let mut goal = target(area, client, frame);
        if let Some(shown) = shown {
            let tall = ((shown * f64::from(dpi) / 96.0).round() as i32).min(client.1);
            goal = crate::launcher::fold::folded(goal, frame, tall);
            client.1 = tall;
        }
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
            outer: rect(0, 0, 750, 475),
            visible: rect(0, 0, 750, 475),
            client: (750, 475),
        };
        assert_eq!(target(AREA, (750, 475), frame), rect(585, 282, 1335, 757));
    }

    /// The visible frame is what lands centred, whatever invisible border the window carries.
    #[test]
    fn the_visible_frame_is_what_is_centred() {
        let frame = Frame {
            outer: rect(100, 100, 866, 591),
            visible: rect(108, 100, 858, 583),
            client: (750, 475),
        };
        let goal = target(AREA, (750, 475), frame);
        // The visible frame is 750 x 483: centred, its corner is at (585, 278).
        let visible_left = goal.left + 8;
        let visible_top = goal.top;
        assert_eq!((visible_left, visible_top), (585, 278));
        assert_eq!((goal.width(), goal.height()), (766, 491));
    }

    /// A 750-logical launcher on a work area 720 logical pixels wide is drawn 720 wide, its
    /// height kept.
    #[test]
    fn a_launcher_wider_than_its_screen_is_drawn_at_the_screens_width() {
        let frame = Frame {
            outer: rect(0, 0, 750, 475),
            visible: rect(0, 0, 750, 475),
            client: (750, 475),
        };
        let narrow = Area {
            left: 0,
            top: 0,
            right: 720,
            bottom: 1040,
        };
        assert_eq!(fitted((750, 475), narrow, frame), (720, 475));
        assert_eq!(
            target(narrow, (720, 475), frame),
            rect(0, 282, 720, 757),
            "the narrowed launcher does not fill the area's width"
        );
        assert_eq!(
            fitted((750, 475), AREA, frame),
            (750, 475),
            "a fit is changed"
        );
    }

    /// Brandon's portrait screen at 150 %: 1080 pixels across, 720 logical, left of the primary
    /// at negative coordinates. The launcher, 1125 by 713 at that scale, is drawn 1080 across
    /// and lies inside the screen; with a frame its visible width is what fits.
    #[test]
    fn the_portrait_screen_at_150_percent_holds_the_whole_launcher() {
        let portrait = Area {
            left: -1080,
            top: -801,
            right: 0,
            bottom: 1071,
        };
        let size = LauncherSize {
            width: 750.0,
            height: 475.0,
            compact: None,
        };
        let wanted = physical(size, 144);
        assert_eq!(wanted, (1125, 713));
        let frameless = Frame {
            outer: rect(0, 0, 1125, 713),
            visible: rect(0, 0, 1125, 713),
            client: (1125, 713),
        };
        let client = fitted(wanted, portrait, frameless);
        assert_eq!(client, (1080, 713));
        let goal = target(portrait, client, frameless);
        assert_eq!(goal, rect(-1080, -222, 0, 491));
        let framed = Frame {
            outer: rect(0, 0, 1149, 725),
            visible: rect(12, 0, 1137, 713),
            client: (1125, 713),
        };
        let client = fitted(wanted, portrait, framed);
        assert_eq!(client, (1080, 713), "the visible frame is what must fit");
        let goal = target(portrait, client, framed);
        assert_eq!(
            (goal.left + 12, goal.left + 12 + 1080),
            (-1080, 0),
            "the visible frame is not inside the screen"
        );
    }

    /// The client size follows the target screen's scale, rounded to whole pixels.
    #[test]
    fn the_size_follows_the_scale() {
        let size = LauncherSize {
            width: 750.0,
            height: 475.0,
            compact: None,
        };
        assert_eq!(physical(size, 96), (750, 475));
        assert_eq!(physical(size, 144), (1125, 713));
        assert_eq!(physical(size, 120), (938, 594));
        assert_eq!(dpi_of(1.5), 144);
        assert_eq!(dpi_of(1.25), 120);
    }
}
