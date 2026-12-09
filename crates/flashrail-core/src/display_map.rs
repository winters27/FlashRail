//! Multi-monitor logical/physical geometry, scale normalization, virtual desktop
//! coordinate spaces, and `MONITOR_DEFAULTTONULL` L-shaped dead-zone checks.

use crate::privacy::Allowed;

/// A rectangle in logical desktop units.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LogicalRect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        LogicalRect { x, y, w, h }
    }

    pub fn right(&self) -> f32 {
        self.w + self.x
    }

    pub fn bottom(&self) -> f32 {
        self.h + self.y
    }

    pub fn is_empty(&self) -> bool {
        self.h <= 0.0 || self.w <= 0.0
    }

    /// True when `p` is inside (right and bottom edges excluded so touching monitors do not overlap).
    pub fn contains(&self, p: (f32, f32)) -> bool {
        (self.x..self.right()).contains(&p.0) && (self.y..self.bottom()).contains(&p.1)
    }
}

/// A rectangle in physical device pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PhysicalRect {
    pub x: i32,
    pub y: i32,
    pub w: u32,
    pub h: u32,
}

impl PhysicalRect {
    pub const ZERO: PhysicalRect = PhysicalRect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
    };

    pub fn new(x: i32, y: i32, w: u32, h: u32) -> Self {
        PhysicalRect { x, y, w, h }
    }

    pub fn right(&self) -> i32 {
        self.w as i32 + self.x
    }

    pub fn bottom(&self) -> i32 {
        self.h as i32 + self.y
    }

    pub fn is_empty(&self) -> bool {
        self.w.min(self.h) == 0
    }

    pub fn contains(&self, p: (i32, i32)) -> bool {
        (self.x..self.right()).contains(&p.0) && (self.y..self.bottom()).contains(&p.1)
    }
}

/// A monitor as reported by the OS: position, size, and scale factor.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorGeometry {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale: f32,
}

impl MonitorGeometry {
    pub fn new(x: i32, y: i32, width: u32, height: u32, scale: f32) -> Self {
        MonitorGeometry {
            x,
            y,
            width,
            height,
            scale,
        }
    }

    pub fn logical_rect(&self) -> LogicalRect {
        LogicalRect {
            x: self.x as f32,
            y: self.y as f32,
            w: self.width as f32,
            h: self.height as f32,
        }
    }
}

/// Where one monitor sits inside the stitched desktop bitmap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorPlacement {
    pub geometry: MonitorGeometry,
    pub physical: PhysicalRect,
}

const SCALE_FLOOR: f32 = 0.1;
const SCALE_CEILING: f32 = 16.0;
const SNAP_TOLERANCE: f32 = 0.02;

/// Normalizes a reported or measured DPI scale factor, snapping near-1/8 steps.
pub fn sanitize_scale(scale: f32) -> f32 {
    let believable = scale.is_finite() && (SCALE_FLOOR..=SCALE_CEILING).contains(&scale);
    let nearest_eighth = (scale * 8.0).round() / 8.0;
    match believable {
        false => 1.0,
        true if (scale - nearest_eighth).abs() <= SNAP_TOLERANCE => nearest_eighth,
        true => scale,
    }
}

pub fn to_device(v: f32, scale: f32) -> i32 {
    (v * scale).round() as i32
}

pub fn to_device_rect(r: (i32, i32, i32, i32), scale: f32) -> (i32, i32, i32, i32) {
    let (x0, y0) = (to_device(r.0 as f32, scale), to_device(r.1 as f32, scale));
    (
        x0,
        y0,
        to_device((r.0 + r.2) as f32, scale) - x0,
        to_device((r.1 + r.3) as f32, scale) - y0,
    )
}

pub fn to_device_box(r: (i32, i32, i32, i32), scale: f32) -> (i32, i32, i32, i32) {
    (
        to_device(r.0 as f32, scale),
        to_device(r.1 as f32, scale),
        to_device(r.2 as f32, scale),
        to_device(r.3 as f32, scale),
    )
}

/// Computes effective scale from captured pixel dimensions vs logical monitor size.
pub fn effective_scale(logical: (u32, u32), physical: (u32, u32), reported: f32) -> f32 {
    let os_scale = || sanitize_scale(reported);
    if [logical.0, logical.1, physical.0, physical.1].contains(&0) {
        return os_scale();
    }
    let across = physical.0 as f32 / logical.0 as f32;
    let down = physical.1 as f32 / logical.1 as f32;
    let agree = (across - down).abs() <= 0.02 * across.max(down);
    if agree {
        sanitize_scale((across + down) * 0.5)
    } else {
        os_scale()
    }
}

/// Nearest-neighbor sample index mapping `dst` in `0..dst_len` into `0..src_len`.
pub fn sample_index(dst: u32, dst_len: u32, src_len: u32) -> u32 {
    if dst_len.min(src_len) == 0 {
        return 0;
    }
    let last = src_len as u64 - 1;
    let src = dst as u64 * src_len as u64 / dst_len as u64;
    src.min(last) as u32
}

/// Recording region in both absolute device pixels (even width/height) and logical points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GrabRegion {
    pub device: PhysicalRect,
    pub points: LogicalRect,
}

/// Authority on logical and physical coordinates across a virtual desktop bitmap.
#[derive(Debug, Clone, PartialEq)]
pub struct DisplayMap {
    corner: (i32, i32),
    density: f32,
    bitmap: (u32, u32),
    placed: Vec<MonitorPlacement>,
}

fn pixel_span(start: f32, end: f32, limit: Option<i32>) -> (i32, u32) {
    let (mut lo, mut hi) = (start.round() as i32, end.round() as i32);
    if let Some(max) = limit {
        lo = lo.clamp(0, max);
        hi = hi.clamp(0, max);
    }
    if hi <= lo {
        hi = lo + 1;
        if let Some(max) = limit.filter(|&max| hi > max) {
            lo = (max - 1).max(0);
            hi = max;
        }
    }
    (lo, (hi - lo).max(0) as u32)
}

impl DisplayMap {
    pub fn identity(width: u32, height: u32) -> Self {
        let screen = MonitorGeometry {
            x: 0,
            y: 0,
            width,
            height,
            scale: 1.0,
        };
        let whole = PhysicalRect {
            x: 0,
            y: 0,
            w: width,
            h: height,
        };
        let only = MonitorPlacement {
            geometry: screen,
            physical: whole,
        };
        DisplayMap {
            corner: (0, 0),
            density: 1.0,
            bitmap: (width, height),
            placed: vec![only],
        }
    }

    pub fn from_monitors(monitors: &[MonitorGeometry]) -> Self {
        let Some(first) = monitors.first() else {
            return Self::default();
        };

        let far = |m: &MonitorGeometry| {
            (
                m.x.saturating_add(m.width as i32),
                m.y.saturating_add(m.height as i32),
            )
        };
        let start = (first.x, first.y, far(first).0, far(first).1);
        let (left, top, right, bottom) = monitors.iter().fold(start, |(l, t, r, b), m| {
            let (mr, mb) = far(m);
            (l.min(m.x), t.min(m.y), r.max(mr), b.max(mb))
        });
        let density = monitors
            .iter()
            .map(|m| sanitize_scale(m.scale))
            .fold(1.0_f32, f32::max);

        let scaled_extent =
            |lo: i32, hi: i32| ((hi - lo).max(0) as f32 * density).round().max(0.0) as u32;
        let frame = DisplayMap {
            corner: (left, top),
            density,
            bitmap: (scaled_extent(left, right), scaled_extent(top, bottom)),
            placed: Vec::new(),
        };
        let slot =
            |geometry: MonitorGeometry| frame.logical_rect_to_physical(geometry.logical_rect());
        let placed = monitors
            .iter()
            .map(|&geometry| MonitorPlacement {
                geometry,
                physical: slot(geometry),
            })
            .collect();
        DisplayMap { placed, ..frame }
    }

    pub fn origin(&self) -> (i32, i32) {
        self.corner
    }

    pub fn scale(&self) -> f32 {
        self.density
    }

    pub fn physical_size(&self) -> (u32, u32) {
        self.bitmap
    }

    pub fn logical_size(&self) -> (f32, f32) {
        let (w, h) = self.bitmap;
        (w as f32 / self.density, h as f32 / self.density)
    }

    pub fn monitors(&self) -> &[MonitorPlacement] {
        self.placed.as_slice()
    }

    pub fn physical_origin(&self) -> (i32, i32) {
        let to_dev = |v: i32| (v as f32 * self.density).round() as i32;
        (to_dev(self.corner.0), to_dev(self.corner.1))
    }

    fn corner_f32(&self) -> (f32, f32) {
        (self.corner.0 as f32, self.corner.1 as f32)
    }

    pub fn logical_to_physical(&self, p: (f32, f32)) -> (f32, f32) {
        let (cx, cy) = self.corner_f32();
        ((p.0 - cx) * self.density, (p.1 - cy) * self.density)
    }

    pub fn physical_to_logical(&self, p: (f32, f32)) -> (f32, f32) {
        let (cx, cy) = self.corner_f32();
        (p.0 / self.density + cx, p.1 / self.density + cy)
    }

    pub fn logical_rect_to_physical(&self, r: LogicalRect) -> PhysicalRect {
        self.to_pixels(r, true)
    }

    pub fn logical_rect_to_device(&self, r: LogicalRect) -> PhysicalRect {
        self.physical_rect_to_device(self.to_pixels(r, false))
    }

    pub fn physical_rect_to_device(&self, r: PhysicalRect) -> PhysicalRect {
        let (dx, dy) = self.physical_origin();
        PhysicalRect {
            x: r.x + dx,
            y: r.y + dy,
            ..r
        }
    }

    pub fn physical_rect_to_logical(&self, r: PhysicalRect) -> LogicalRect {
        let corner = self.physical_to_logical((r.x as f32, r.y as f32));
        let in_units = |pixels: u32| pixels as f32 / self.density;
        LogicalRect {
            x: corner.0,
            y: corner.1,
            w: in_units(r.w),
            h: in_units(r.h),
        }
    }

    fn first_placement(
        &self,
        test: impl Fn(&MonitorPlacement) -> bool,
    ) -> Option<&MonitorPlacement> {
        self.placed.iter().find(|placement| test(placement))
    }

    pub fn monitor_at_logical(&self, p: (f32, f32)) -> Option<&MonitorPlacement> {
        self.first_placement(|placement| placement.geometry.logical_rect().contains(p))
    }

    pub fn monitor_at_physical(&self, p: (i32, i32)) -> Option<&MonitorPlacement> {
        self.first_placement(|placement| placement.physical.contains(p))
    }

    pub fn scale_at_logical(&self, p: (f32, f32)) -> f32 {
        self.own_scale(self.monitor_at_logical(p))
    }

    pub fn scale_at_physical(&self, p: (i32, i32)) -> f32 {
        self.own_scale(self.monitor_at_physical(p))
    }

    fn own_scale(&self, monitor: Option<&MonitorPlacement>) -> f32 {
        monitor.map_or(self.density, |m| sanitize_scale(m.geometry.scale))
    }

    pub fn grab_region(&self, selection: PhysicalRect) -> GrabRegion {
        let even = |v: u32| v & !1;
        let trimmed = PhysicalRect {
            w: even(selection.w),
            h: even(selection.h),
            ..selection
        };
        let device = self.physical_rect_to_device(trimmed);
        let points = self.physical_rect_to_logical(trimmed);
        GrabRegion { device, points }
    }

    fn to_pixels(&self, r: LogicalRect, clamp_to_bitmap: bool) -> PhysicalRect {
        let limit = |n: u32| clamp_to_bitmap.then_some(n as i32);
        let (x0, y0) = self.logical_to_physical((r.x, r.y));
        let (x1, y1) = self.logical_to_physical((r.right(), r.bottom()));
        if r.is_empty() {
            PhysicalRect::ZERO
        } else {
            let (x, w) = pixel_span(x0, x1, limit(self.bitmap.0));
            let (y, h) = pixel_span(y0, y1, limit(self.bitmap.1));
            PhysicalRect { x, y, w, h }
        }
    }
}

impl Default for DisplayMap {
    fn default() -> Self {
        Self::identity(0, 0)
    }
}

/// Monitor rectangle in virtual-screen coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl MonitorRect {
    pub const fn new(x: i32, y: i32, width: u32, height: u32) -> Self {
        MonitorRect {
            x,
            y,
            width,
            height,
        }
    }

    pub const fn right(&self) -> i32 {
        self.width as i32 + self.x
    }

    pub const fn bottom(&self) -> i32 {
        self.height as i32 + self.y
    }

    pub const fn contains(&self, (px, py): (i32, i32)) -> bool {
        self.x <= px && px < self.right() && self.y <= py && py < self.bottom()
    }
}

pub fn union_bounds(monitors: &[MonitorRect]) -> Option<((i32, i32), (u32, u32))> {
    let (first, rest) = monitors.split_first()?;
    let start = (first.x, first.y, first.right(), first.bottom());
    let (left, top, right, bottom) = rest.iter().fold(start, |(l, t, r, b), m| {
        (l.min(m.x), t.min(m.y), r.max(m.right()), b.max(m.bottom()))
    });
    let extent = |lo: i32, hi: i32| (hi - lo).max(0) as u32;
    Some(((left, top), (extent(left, right), extent(top, bottom))))
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DesktopGeometry {
    corner: (i32, i32),
    extent: (u32, u32),
    screens: Vec<MonitorRect>,
}

impl DesktopGeometry {
    pub fn from_monitors(monitors: Vec<MonitorRect>) -> Option<Self> {
        let bounds = union_bounds(&monitors);
        bounds.map(|(corner, extent)| DesktopGeometry {
            corner,
            extent,
            screens: monitors,
        })
    }

    pub fn bitmap(width: u32, height: u32) -> Self {
        DesktopGeometry {
            extent: (width, height),
            ..Default::default()
        }
    }

    pub fn origin(&self) -> (i32, i32) {
        self.corner
    }

    pub fn size(&self) -> (u32, u32) {
        self.extent
    }

    pub fn monitors(&self) -> &[MonitorRect] {
        self.screens.as_slice()
    }

    pub fn spans_multiple_monitors(&self) -> bool {
        self.corner != (0, 0) || self.screens.len() > 1
    }
}

fn shifted((x, y): (i32, i32), by: (i32, i32)) -> (i32, i32) {
    (x + by.0, y + by.1)
}

fn unshifted((x, y): (i32, i32), by: (i32, i32)) -> (i32, i32) {
    (x - by.0, y - by.1)
}

pub fn frame_to_virtual(frame_origin: (i32, i32), p: (i32, i32)) -> (i32, i32) {
    shifted(p, frame_origin)
}

pub fn virtual_to_frame(frame_origin: (i32, i32), p: (i32, i32)) -> (i32, i32) {
    unshifted(p, frame_origin)
}

pub fn frame_rect_to_virtual(
    frame_origin: (i32, i32),
    (x, y, w, h): (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    let moved = shifted((x, y), frame_origin);
    (moved.0, moved.1, w, h)
}

pub fn frame_to_bitmap(
    bitmap_origin: (i32, i32),
    frame_origin: (i32, i32),
    p: (i32, i32),
) -> (i32, i32) {
    unshifted(shifted(p, frame_origin), bitmap_origin)
}

pub fn frame_rect_to_bitmap(
    bitmap_origin: (i32, i32),
    frame_origin: (i32, i32),
    (x, y, w, h): (i32, i32, i32, i32),
) -> (i32, i32, i32, i32) {
    let in_bitmap = frame_to_bitmap(bitmap_origin, frame_origin, (x, y));
    (in_bitmap.0, in_bitmap.1, w, h)
}

pub fn bitmap_offset(bitmap_origin: (i32, i32), frame_origin: (i32, i32)) -> (i32, i32) {
    unshifted(frame_origin, bitmap_origin)
}

pub fn intersect_rect(
    a: (i32, i32, i32, i32),
    b: (i32, i32, i32, i32),
) -> Option<(i32, i32, i32, i32)> {
    let left = a.0.max(b.0);
    let top = a.1.max(b.1);
    let right = (a.0 + a.2).min(b.0 + b.2);
    let bottom = (a.1 + a.3).min(b.1 + b.3);
    let has_area = right > left && bottom > top;
    has_area.then(|| (left, top, right - left, bottom - top))
}

pub fn monitor_bounds_in_frame(
    monitors: &[MonitorRect],
    frame_origin: (i32, i32),
    frame_size: (u32, u32),
    point: (i32, i32),
) -> (i32, i32, i32, i32) {
    let window = (0, 0, frame_size.0 as i32, frame_size.1 as i32);
    let on_screen = frame_to_virtual(frame_origin, point);
    monitors
        .iter()
        .find(|m| m.contains(on_screen))
        .and_then(|m| {
            let (fx, fy) = virtual_to_frame(frame_origin, (m.x, m.y));
            intersect_rect((fx, fy, m.width as i32, m.height as i32), window)
        })
        .unwrap_or(window)
}

/// Returns true when virtual-screen coordinate `(x, y)` lies outside all `monitors` (L-shaped dead zone).
pub fn is_dead_zone_in(monitors: &[MonitorRect], point: (i32, i32)) -> bool {
    !monitors.iter().any(|m| m.contains(point))
}

/// Checks via Win32 `MonitorFromPoint(..., MONITOR_DEFAULTTONULL)` whether virtual-screen point `(x, y)`
/// lies inside no physical monitor (an L-shaped virtual desktop dead zone or off-desktop coordinate).
#[cfg(windows)]
pub fn is_dead_zone(point: (i32, i32)) -> bool {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
    // SAFETY: pure value-passing query returning a non-owning HMONITOR or NULL.
    let hmon = unsafe {
        MonitorFromPoint(
            POINT {
                x: point.0,
                y: point.1,
            },
            MONITOR_DEFAULTTONULL,
        )
    };
    hmon.is_invalid()
}

#[cfg(not(windows))]
pub fn is_dead_zone(_point: (i32, i32)) -> bool {
    false
}

/// Enumerates live monitors with physical coordinates and effective per-monitor DPI scales.
/// Requires `&Allowed` proof that screen geometry capture is permitted.
#[cfg(windows)]
pub fn enumerate_monitors(_allowed: &Allowed) -> Vec<MonitorGeometry> {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::{
        EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFO,
    };
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    unsafe extern "system" fn visit(
        monitor: HMONITOR,
        _hdc: HDC,
        _rect: *mut RECT,
        lp: LPARAM,
    ) -> BOOL {
        let out = &mut *(lp.0 as *mut Vec<MonitorGeometry>);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info).as_bool() {
            let r = info.rcMonitor;
            let w = (r.right - r.left).max(0) as u32;
            let h = (r.bottom - r.top).max(0) as u32;
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
            let scale = sanitize_scale(dpi_x as f32 / 96.0);
            if w > 0 && h > 0 {
                out.push(MonitorGeometry::new(r.left, r.top, w, h, scale));
            }
        }
        BOOL::from(true)
    }

    let mut list = Vec::new();
    // SAFETY: `visit` reads valid monitor handles and pushes into `list` on this stack frame.
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(visit),
            LPARAM(std::ptr::from_mut(&mut list) as isize),
        );
    }
    list
}

#[cfg(not(windows))]
pub fn enumerate_monitors(_allowed: &Allowed) -> Vec<MonitorGeometry> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-3, "{a} is not {b}");
    }

    fn mon(x: i32, y: i32, w: u32, h: u32, scale: f32) -> MonitorGeometry {
        MonitorGeometry::new(x, y, w, h, scale)
    }

    #[test]
    fn mixed_dpi_monitors_share_seam_with_no_gap_or_overlap() {
        let map =
            DisplayMap::from_monitors(&[mon(0, 0, 1440, 900, 2.0), mon(1440, 0, 1920, 1080, 1.0)]);
        assert_eq!(map.scale(), 2.0);
        let m0 = map.monitors()[0].physical;
        let m1 = map.monitors()[1].physical;
        assert_eq!(m0.right(), m1.x, "seam must align without gap or overlap");
        assert_eq!(map.physical_size(), ((1440 + 1920) * 2, 1080 * 2));
        near(map.scale_at_logical((500.0, 500.0)), 2.0);
        near(map.scale_at_logical((2000.0, 500.0)), 1.0);
    }

    #[test]
    fn negative_left_monitor_and_l_shaped_dead_zone_are_handled() {
        let rects = [
            MonitorRect::new(-1920, 0, 1920, 1080),
            MonitorRect::new(0, 0, 3840, 2160),
        ];
        let geom = DesktopGeometry::from_monitors(rects.to_vec()).expect("desktop");
        assert_eq!(geom.origin(), (-1920, 0));
        assert_eq!(geom.size(), (5760, 2160));
        assert!(geom.spans_multiple_monitors());

        // Under left 1080p monitor at y >= 1080 is an L-shaped dead zone.
        assert!(is_dead_zone_in(&rects, (-100, 1500)));
        assert!(!is_dead_zone_in(&rects, (-100, 500)));
        assert!(!is_dead_zone_in(&rects, (100, 1500)));
    }

    #[test]
    fn monitor_from_point_default_to_null_identifies_off_desktop_dead_zone() {
        assert!(is_dead_zone((i32::MIN / 2, i32::MIN / 2)));
        let allowed = crate::privacy::allowed_regardless();
        let monitors = enumerate_monitors(&allowed);
        if let Some(first) = monitors.first() {
            assert!(!is_dead_zone((first.x + 1, first.y + 1)));
        }
    }

    #[test]
    fn scale_snapping_and_grab_region_rounding_preserve_exact_invariants() {
        near(sanitize_scale(1.495), 1.5);
        near(sanitize_scale(f32::NAN), 1.0);
        near(sanitize_scale(0.0), 1.0);
        near(effective_scale((1440, 900), (2880, 1800), 1.0), 2.0);
        let map = DisplayMap::from_monitors(&[mon(0, 0, 1920, 1080, 1.5)]);
        let grab = map.grab_region(PhysicalRect::new(11, 21, 101, 55));
        assert_eq!(grab.device.w % 2, 0);
        assert_eq!(grab.device.h % 2, 0);
        assert_eq!(grab.device.w, 100);
        assert_eq!(grab.device.h, 54);
    }
}
