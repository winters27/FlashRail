//! DPI scale planning and per-monitor work-area queries for auxiliary capture windows.

use flashrail_core::display_map::{sanitize_scale, to_device};

/// Room kept between a window and its screen's work-area edges when its
/// scale is lowered to fit, in device pixels a side.
const FIT_MARGIN: f32 = 16.0;

/// A window's scale: its layout is `logical` pixels, drawn `s` device pixels
/// each. `s` is its screen's scale, lowered in eighths (never below 1) as far
/// as the window needs to fit that screen's work area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dpi {
    pub s: f32,
    logical: (u32, u32),
}

impl Dpi {
    /// For a window `logical` big about to open on a screen of `monitor_scale`
    /// whose work area (`left, top, right, bottom`, device pixels) is `work`.
    pub fn plan(
        monitor_scale: f64,
        logical: (u32, u32),
        work: Option<(i32, i32, i32, i32)>,
    ) -> Dpi {
        Dpi {
            s: fit(monitor_scale as f32, logical, work),
            logical,
        }
    }

    pub fn logical(&self) -> (u32, u32) {
        self.logical
    }

    /// Its size in device pixels.
    pub fn device(&self) -> (u32, u32) {
        let d = |v: u32| to_device(v as f32, self.s).max(1) as u32;
        (d(self.logical.0), d(self.logical.1))
    }

    /// Take the scale `scale_factor` (fitted to `work` when known): the size to ask for.
    pub fn rescale(&mut self, scale_factor: f64, work: Option<(i32, i32, i32, i32)>) -> (u32, u32) {
        self.s = fit(scale_factor as f32, self.logical, work);
        self.device()
    }

    /// Update the logical layout size and return the new device size if it changed.
    pub fn set_logical(&mut self, logical: (u32, u32)) -> Option<(u32, u32)> {
        if logical == self.logical {
            return None;
        }
        self.logical = logical;
        Some(self.device())
    }

    /// A pointer position in the window's logical pixels: the logical pixel
    /// whose device block holds the device pixel under it.
    pub fn to_logical(self, p: (f64, f64)) -> (i32, i32) {
        let one = |v: f64| ((v.floor() + 0.5) / f64::from(self.s)).ceil() as i32 - 1;
        (one(p.0), one(p.1))
    }

    /// A wheel's pixel delta in logical pixels.
    pub fn wheel(&self, device_px: f64) -> f64 {
        device_px / f64::from(self.s)
    }

    /// A device length for `logical` pixels.
    pub fn px(&self, logical: i32) -> i32 {
        to_device(logical as f32, self.s)
    }
}

/// `scale` made safe, lowered in eighths (never below 1) until `logical` at
/// it fits `work` with [`FIT_MARGIN`] a side.
fn fit(scale: f32, logical: (u32, u32), work: Option<(i32, i32, i32, i32)>) -> f32 {
    let s = sanitize_scale(scale);
    let Some((l, t, r, b)) = work else { return s };
    let room =
        |span: i32, len: u32| ((span as f32 - 2.0 * FIT_MARGIN) / len.max(1) as f32).max(0.0);
    let most = room(r - l, logical.0).min(room(b - t, logical.1));
    let eighths = (most * 8.0).floor() / 8.0;
    s.min(eighths.max(1.0))
}

/// The work area (`left, top, right, bottom`, device pixels) of the screen
/// nearest the device point `p`.
#[cfg(windows)]
pub fn work_area_at(p: (i32, i32)) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    // SAFETY: a plain query.
    work_of(unsafe { MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST) })
}

/// The work area (`left, top, right, bottom`, device pixels) of the screen holding `hwnd`.
#[cfg(windows)]
pub fn work_area_of_hwnd(raw: isize) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONEAREST};
    if raw == 0 {
        return None;
    }
    // SAFETY: a plain query on a window handle.
    work_of(unsafe {
        MonitorFromWindow(
            HWND(raw as *mut core::ffi::c_void),
            MONITOR_DEFAULTTONEAREST,
        )
    })
}

/// Full monitor bounds `((left, top), (width, height))` of the screen nearest `p`.
#[cfg(windows)]
pub fn monitor_rect_at(p: (i32, i32)) -> Option<((i32, i32), (u32, u32))> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: plain queries into locals.
    let ok = unsafe {
        let mon = MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST);
        GetMonitorInfoW(mon, &mut mi).as_bool()
    };
    if !ok {
        return None;
    }
    let w = (mi.rcMonitor.right - mi.rcMonitor.left).max(1) as u32;
    let h = (mi.rcMonitor.bottom - mi.rcMonitor.top).max(1) as u32;
    Some(((mi.rcMonitor.left, mi.rcMonitor.top), (w, h)))
}

#[cfg(windows)]
fn work_of(mon: windows::Win32::Graphics::Gdi::HMONITOR) -> Option<(i32, i32, i32, i32)> {
    use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITORINFO};
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: `mi` is sized for the call.
    unsafe { GetMonitorInfoW(mon, &mut mi) }
        .as_bool()
        .then_some((
            mi.rcWork.left,
            mi.rcWork.top,
            mi.rcWork.right,
            mi.rcWork.bottom,
        ))
}

#[cfg(not(windows))]
pub fn work_area_at(_p: (i32, i32)) -> Option<(i32, i32, i32, i32)> {
    None
}

#[cfg(not(windows))]
pub fn work_area_of_hwnd(_raw: isize) -> Option<(i32, i32, i32, i32)> {
    None
}

#[cfg(not(windows))]
pub fn monitor_rect_at(_p: (i32, i32)) -> Option<((i32, i32), (u32, u32))> {
    None
}

/// The scale of the screen nearest the device point `p` (1 when it cannot be
/// read), for a window about to open there.
#[cfg(windows)]
pub fn scale_at(p: (i32, i32)) -> f64 {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut x, mut y) = (0u32, 0u32);
    // SAFETY: plain queries into locals.
    let ok = unsafe {
        let mon = MonitorFromPoint(POINT { x: p.0, y: p.1 }, MONITOR_DEFAULTTONEAREST);
        GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut x, &mut y).is_ok()
    };
    if ok && x > 0 {
        f64::from(x) / 96.0
    } else {
        1.0
    }
}

#[cfg(not(windows))]
pub fn scale_at(_p: (i32, i32)) -> f64 {
    1.0
}

#[cfg(test)]
mod size_tests {
    use super::Dpi;
    use flashrail_core::display_map::to_device;

    #[test]
    fn a_window_takes_its_screens_scale_lowered_to_fit() {
        let d = Dpi::plan(1.5, (960, 672), Some((0, 0, 3840, 2100)));
        assert_eq!((d.s, d.device()), (1.5, (1440, 1008)));
        let p = Dpi::plan(2.0, (960, 672), Some((-1800, 0, 0, 2832)));
        assert_eq!(p.s, 1.75);
        assert!(p.device().0 as i32 + 32 <= 1800);
        assert_eq!(Dpi::plan(1.25, (960, 672), Some((0, 0, 1366, 728))).s, 1.0);
        assert_eq!(Dpi::plan(2.0, (960, 672), None).s, 2.0);
        assert_eq!(Dpi::plan(f64::NAN, (100, 100), None).s, 1.0);
        assert_eq!(d.to_logical((1439.9, 2.9)), (959, 1));
        assert_eq!(Dpi::plan(1.5, (665, 10), None).device().0, 998);
        for s in [1.25f64, 1.5, 1.75, 2.0] {
            let dpi = Dpi::plan(s, (10, 10), None);
            for x in 0..40i32 {
                let block = to_device(x as f32, s as f32)..to_device((x + 1) as f32, s as f32);
                for px in block {
                    assert_eq!(dpi.to_logical((px as f64 + 0.3, 0.0)).0, x, "{s}: {px}");
                }
            }
        }
        let mut moved = d;
        assert_eq!(moved.rescale(2.0, Some((-1800, 0, 0, 2832))), (1680, 1176));
        assert_eq!(moved.s, 1.75);
    }
}
