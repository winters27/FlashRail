//! Which screen the launcher comes up on.
//!
//! ## Why this exists
//!
//! The window was centred once, at startup, by `window.center()`, and never
//! moved again. On one screen that is invisible and correct. On two it means
//! the launcher always appears on the primary monitor, however far from what
//! somebody is actually looking at, and after a display change it can sit
//! entirely off every screen with no way to bring it back.
//!
//! So it is placed on every summon rather than once, and placed by the work
//! area rather than the full bounds, because a window centred in the bounds of
//! a screen with a taskbar sits slightly low.
//!
//! ## Why an atomic
//!
//! `summon::show` is synchronous and is the hottest path in the application:
//! it runs between a key being pressed and a window being on screen.
//! Preferences live behind an async lock, so reading them here would mean
//! either blocking that path or making it async. The setting is one of three
//! values, so it is kept as one of three values.

use std::sync::atomic::{AtomicU8, Ordering};

use crate::preferences::SummonOn;

/// Where the launcher should appear, readable from anywhere without waiting.
#[derive(Default)]
pub struct Placement(AtomicU8);

impl Placement {
    pub(crate) fn set(&self, on: SummonOn) {
        let code = match on {
            SummonOn::Cursor => 0,
            SummonOn::ActiveWindow => 1,
            SummonOn::Primary => 2,
        };

        self.0.store(code, Ordering::Relaxed);
    }

    /// The screen a summon puts the launcher on, as the preferences last set it.
    pub fn get(&self) -> SummonOn {
        match self.0.load(Ordering::Relaxed) {
            1 => SummonOn::ActiveWindow,
            2 => SummonOn::Primary,
            // Zero is both the default of an `AtomicU8` and the default
            // preference, so a `Placement` nobody set behaves as configured
            // rather than as something nobody chose.
            _ => SummonOn::Cursor,
        }
    }
}

/// A screen's usable rectangle, in physical pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Area {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Area {
    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }
}

/// Where a window of this size goes to sit centred on that screen.
///
/// Its own function so the arithmetic can be tested without a screen. The
/// clamp is the part worth testing: a window taller than the work area, which
/// happens with a tall row count on a short screen, must hang off the bottom
/// rather than off the top, because the top is where the search field is and a
/// launcher whose field is above the screen cannot be used at all.
pub fn centred_in(area: Area, width: i32, height: i32) -> (i32, i32) {
    let x = area.left + (area.width() - width) / 2;
    let y = area.top + (area.height() - height) / 2;

    (x.max(area.left), y.max(area.top))
}

/// Where a window of this size sits centred along the bottom of that screen,
/// `margin` above the edge of its work area, which is above the taskbar.
pub fn bottom_centre(area: Area, width: i32, height: i32, margin: i32) -> (i32, i32) {
    let x = area.left + (area.width() - width) / 2;
    let y = area.bottom - height - margin;

    (x.max(area.left), y.max(area.top))
}

/// The work area a summon puts the launcher's window `hwnd` on: the screen
/// the setting points at, or, when Windows will not say, the one it is on.
pub fn area_for_window(hwnd: isize, on: SummonOn) -> Option<Area> {
    area_for(on).or_else(|| own_area(hwnd))
}

/// The work area of the screen the window `hwnd` is on, or the nearest one to it.
pub fn own_area(hwnd: isize) -> Option<Area> {
    #[cfg(windows)]
    {
        win::own_area(hwnd)
    }
    #[cfg(not(windows))]
    {
        let _ = hwnd;
        None
    }
}

/// The work area of the screen the launcher would come up on, for the other
/// small windows that should appear where somebody is looking.
pub fn area_for(on: SummonOn) -> Option<Area> {
    #[cfg(windows)]
    {
        win::area(on)
    }
    #[cfg(not(windows))]
    {
        let _ = on;
        None
    }
}

#[cfg(windows)]
mod win {
    use super::Area;
    use crate::preferences::SummonOn;

    use windows::Win32::Foundation::{HWND, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO,
        MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTOPRIMARY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        GetCursorPos, GetWindowRect, SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER,
    };

    /// The screen the setting points at, or nothing if Windows will not say.
    pub(super) fn area(on: SummonOn) -> Option<Area> {
        work_area(screen(on)?)
    }

    /// The screen the window `hwnd` is on, or the nearest one to it.
    pub(super) fn own_area(hwnd: isize) -> Option<Area> {
        // SAFETY: takes a handle by value and returns one; a window that has
        // gone answers the nearest monitor rather than failing.
        work_area(unsafe {
            MonitorFromWindow(HWND(hwnd as *mut core::ffi::c_void), MONITOR_DEFAULTTONEAREST)
        })
    }

    /// The window's outer size in physical pixels, its frame included.
    pub(super) fn outer_size(hwnd: isize) -> Option<(i32, i32)> {
        let mut rect = RECT::default();
        // SAFETY: `rect` is a local the call only writes into.
        unsafe { GetWindowRect(HWND(hwnd as *mut core::ffi::c_void), &mut rect) }.ok()?;
        Some((rect.right - rect.left, rect.bottom - rect.top))
    }

    /// Moves the window's outer top-left corner to `(x, y)`, keeping its size,
    /// its place in the stack and whichever window has the keyboard.
    pub(super) fn move_to(hwnd: isize, x: i32, y: i32) -> Option<()> {
        // SAFETY: takes the handle and plain numbers; a window that has gone
        // answers an error.
        unsafe {
            SetWindowPos(
                HWND(hwnd as *mut core::ffi::c_void),
                None,
                x,
                y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        }
        .ok()
    }

    fn work_area(monitor: HMONITOR) -> Option<Area> {
        let mut info = MONITORINFO {
            cbSize: u32::try_from(size_of::<MONITORINFO>()).ok()?,
            ..Default::default()
        };

        // SAFETY: the handle came from Windows, and `info` is a local with its
        // size field set, which is the whole of what this call requires.
        if !unsafe { GetMonitorInfoW(monitor, &mut info) }.as_bool() {
            return None;
        }

        Some(Area {
            left: info.rcWork.left,
            top: info.rcWork.top,
            right: info.rcWork.right,
            bottom: info.rcWork.bottom,
        })
    }

    fn screen(on: SummonOn) -> Option<HMONITOR> {
        match on {
            SummonOn::Cursor => {
                let mut point = POINT::default();
                // SAFETY: `point` is a local the call only writes into.
                unsafe { GetCursorPos(&mut point) }.ok()?;

                // NEAREST rather than NULL: the pointer can be in the gap
                // between two screens of different heights, and a launcher
                // that declines to appear because of that is worse than one
                // that appears on the closer screen.
                // SAFETY: takes a point by value and returns a handle.
                Some(unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) })
            }
            SummonOn::ActiveWindow => {
                // Remembered by `show` before it takes focus, which is the
                // only moment the answer still exists.
                let hwnd = crate::summon::previous_foreground()?;

                // SAFETY: the handle was the foreground window a moment ago.
                // If it has since closed this returns the nearest monitor
                // rather than failing.
                Some(unsafe {
                    MonitorFromWindow(
                        HWND(hwnd as *mut core::ffi::c_void),
                        MONITOR_DEFAULTTONEAREST,
                    )
                })
            }
            // The origin is on the primary screen by definition, and
            // TOPRIMARY makes that explicit rather than incidental.
            // SAFETY: takes a point by value and returns a handle.
            SummonOn::Primary => {
                Some(unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) })
            }
        }
    }
}

/// Puts the launcher on the screen the preference names, centred in its work
/// area.
///
/// Called on every summon rather than once, which is also what fixes a window
/// stranded off-screen by a display change: the next summon brings it back
/// whatever happened to the desktop in between.
///
/// `hwnd` is the launcher's window. When Windows will not say which screen the
/// preference points at, the window is centred on the screen it is on.
pub fn centre_for_summon(hwnd: isize, on: SummonOn) {
    #[cfg(windows)]
    if let Some(area) = win::area(on).or_else(|| win::own_area(hwnd)) {
        centre_in(hwnd, area);
    }

    #[cfg(not(windows))]
    let _ = (hwnd, on);
}

/// Puts the window `hwnd` centred in `area`, at the size it has, and answers
/// where it went, or nothing if Windows would not read or move it.
pub fn centre_in(hwnd: isize, area: Area) -> Option<(i32, i32)> {
    #[cfg(windows)]
    {
        /*
         * Twice, because moving between screens can change the size.
         *
         * Two monitors can have different scale factors, and Windows resizes a
         * window that crosses between them so it keeps its logical size. The
         * first move is what triggers that, so the size read before it is the
         * size on the old screen. Placing again with the size it ended up with
         * is what keeps it centred rather than nearly centred.
         */
        let mut placed = None;
        for _ in 0..2 {
            let (width, height) = win::outer_size(hwnd)?;
            let (x, y) = centred_in(area, width, height);
            win::move_to(hwnd, x, y)?;
            placed = Some((x, y));
        }
        placed
    }

    #[cfg(not(windows))]
    {
        let _ = (hwnd, area);
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{bottom_centre, centred_in, Area, Placement};
    use crate::preferences::SummonOn;

    /// The second monitor here is portrait, to the left, at negative
    /// coordinates. Arithmetic that assumed a screen starts at zero would
    /// place the window on the primary one and look like it worked.
    #[test]
    fn a_screen_at_negative_coordinates_gets_the_window() {
        let portrait = Area {
            left: -1080,
            top: -801,
            right: 0,
            bottom: 1071,
        };

        let (x, y) = centred_in(portrait, 750, 500);

        assert_eq!(x, -915, "the window is not centred on the left-hand screen");
        assert!(
            x >= portrait.left && x + 750 <= portrait.right,
            "the window hangs off the screen it was placed on"
        );
        // A 1872-tall work area minus a 500-tall window, halved, from the top.
        assert_eq!(y, -115);
    }

    #[test]
    fn the_work_area_is_used_rather_than_the_full_screen() {
        // 2560x1440 with a 48px taskbar, which is this machine.
        let with_taskbar = Area {
            left: 0,
            top: 0,
            right: 2560,
            bottom: 1392,
        };

        let (_, y) = centred_in(with_taskbar, 750, 500);

        assert_eq!(y, 446, "centred in the bounds rather than the usable area");
    }

    /// A window taller than the screen hangs off the bottom, never the top.
    ///
    /// The top is where the search field is. A launcher whose field is above
    /// the screen cannot be typed into, which is worse than one whose last
    /// rows are cut off.
    #[test]
    fn a_window_too_tall_for_the_screen_keeps_its_field_on_it() {
        let short = Area {
            left: 0,
            top: 0,
            right: 1920,
            bottom: 700,
        };

        let (_, y) = centred_in(short, 750, 900);

        assert_eq!(y, 0, "the top of the launcher is off the top of the screen");
    }

    /// The default of the atomic and the default of the preference agree.
    #[test]
    fn a_pill_sits_above_the_taskbar_of_a_second_screen() {
        // A screen to the left of the primary, with a 48px taskbar at the
        // bottom of it: the work area stops 48 short of the 1080 it has.
        let area = Area { left: -1920, top: 0, right: 0, bottom: 1032 };

        assert_eq!(bottom_centre(area, 240, 96, 24), (-1080, 912));
    }

    #[test]
    fn a_placement_nobody_set_is_the_one_the_preferences_default_to() {
        assert_eq!(Placement::default().get(), SummonOn::Cursor);
    }

    #[test]
    fn every_choice_survives_being_stored() {
        for on in [SummonOn::Cursor, SummonOn::ActiveWindow, SummonOn::Primary] {
            let placement = Placement::default();
            placement.set(on);
            assert_eq!(placement.get(), on, "{on:?} did not come back");
        }
    }
}
