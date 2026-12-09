//! Native GPUI screen-capture overlay (`Window::Capture`).
//!
//! Displays the frozen desktop pixels (`core.frozen`) edge-to-edge across the
//! virtual screen with:
//! - Window hover highlight (`capture_targets` when `click_a_window` is on)
//! - LightShot-style drag + 8-handle in-place resize + live `W x H` pill
//! - Dual-contrast pixel crosshair reticle + live HEX/RGB loupe for `Color` mode
//! - Floating Spectral Monochrome Dark / Frost Light mode & action dock
//!   (`Area`, `Window`, `Scroll`, `QR`, `Color`, `Video`, `GIF` + `Edit`, `Copy`, `Pin`, `Cancel`)

use std::sync::Arc;

use flashrail_core::commands::system::{self, CaptureTarget, Purpose, Region};
use flashrail_core::preferences::AfterCapture;
use flashrail_core::presenter::Look;
use flashrail_core::recording::RecordFormat;
use gpui_kit::{
    div, hsla, img, prelude::*, px, rgb, size, AnyWindowHandle, App, Bounds, BoxShadow, Context,
    DisplayId, Entity, FocusHandle, Focusable, FontWeight, Image, ImageFormat, KeyDownEvent,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, SharedString,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::ui::capture::{action_glyph, ActionGlyph, CapturePalette};
use crate::ui::guard::guard;
use crate::ui::theme::{self, Loaded};

pub const CAPTURE_WINDOW_TITLE: &str = "FlashRail Capture";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureMode {
    Area,
    Window,
    Scroll,
    Qr,
    Colour,
    Video,
    Gif,
}

impl CaptureMode {
    pub const ALL: [CaptureMode; 7] = [
        CaptureMode::Area,
        CaptureMode::Window,
        CaptureMode::Scroll,
        CaptureMode::Qr,
        CaptureMode::Colour,
        CaptureMode::Video,
        CaptureMode::Gif,
    ];

    pub fn from_purpose(p: Purpose) -> Self {
        match p {
            Purpose::Copy | Purpose::Choose => Self::Area,
            Purpose::Colour => Self::Colour,
            Purpose::Qr => Self::Qr,
            Purpose::Scroll => Self::Scroll,
            Purpose::RecordVideo => Self::Video,
            Purpose::RecordGif => Self::Gif,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Area => "Area",
            Self::Window => "Window",
            Self::Scroll => "Scroll",
            Self::Qr => "QR",
            Self::Colour => "Color",
            Self::Video => "Video",
            Self::Gif => "GIF",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum DragKind {
    NewSelection { anchor_x: f32, anchor_y: f32 },
    Move { offset_x: f32, offset_y: f32 },
    Resize(ResizeHandle),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ResizeHandle {
    Nw,
    N,
    Ne,
    E,
    Se,
    S,
    Sw,
    W,
}

/// Logical rectangle inside the overlay viewport.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogicalRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl LogicalRect {
    pub fn from_points(x0: f32, y0: f32, x1: f32, y1: f32) -> Self {
        Self {
            x: x0.min(x1),
            y: y0.min(y1),
            w: (x1 - x0).abs(),
            h: (y1 - y0).abs(),
        }
    }

    pub fn contains(self, x: f32, y: f32) -> bool {
        x >= self.x && x <= self.x + self.w && y >= self.y && y <= self.y + self.h
    }
}

pub struct OpenedCapture {
    pub window: AnyWindowHandle,
    pub view: Entity<CaptureOverlayView>,
    pub hwnd: isize,
}

pub struct CaptureOverlayView {
    core: Option<&'static flashrail_core::core::Core>,
    look: Look,
    loaded: Loaded,
    focus: FocusHandle,
    /// Physical virtual-screen origin and dimensions (used for exact mixed-DPI mapping).
    screen_left: i32,
    screen_top: i32,
    phys_w: i32,
    phys_h: i32,
    viewport_w: f32,
    viewport_h: f32,
    /// Frozen desktop PNG backing image + stale images queued for GPU drop.
    frozen_image: Option<Arc<Image>>,
    stale_images: Vec<Arc<Image>>,
    /// Active purpose, default after-capture behavior, & selectable mode pill.
    purpose: Purpose,
    after_capture: AfterCapture,
    pub mode: CaptureMode,
    click_a_window: bool,
    targets: Vec<CaptureTarget>,
    hovered_target: Option<usize>,
    /// Current selection rectangle in logical overlay coordinates.
    pub selection: Option<LogicalRect>,
    drag: Option<DragKind>,
    /// Live pointer position in logical coordinates + sampled colour for eyedropper loupe.
    pub pointer: Option<(f32, f32)>,
    pub sampled_colour: Option<(u8, u8, u8)>,
    pub hovered_control: Option<SharedString>,
    pub status: Option<SharedString>,
    on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
    hwnd: isize,
}

impl CaptureOverlayView {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        core: Option<&'static flashrail_core::core::Core>,
        look: Look,
        loaded: Loaded,
        purpose: Purpose,
        after_capture: AfterCapture,
        screen_origin: (i32, i32),
        phys_size: (i32, i32),
        viewport: (f32, f32),
        frozen_png: Option<Vec<u8>>,
        targets: Vec<CaptureTarget>,
        click_a_window: bool,
        on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let frozen_image = frozen_png.map(|b| Arc::new(Image::from_bytes(ImageFormat::Png, b)));
        Self {
            core,
            look,
            loaded,
            focus: cx.focus_handle(),
            screen_left: screen_origin.0,
            screen_top: screen_origin.1,
            phys_w: phys_size.0.max(1),
            phys_h: phys_size.1.max(1),
            viewport_w: viewport.0.max(320.0),
            viewport_h: viewport.1.max(240.0),
            frozen_image,
            stale_images: Vec::new(),
            purpose,
            after_capture,
            mode: CaptureMode::from_purpose(purpose),
            click_a_window,
            targets,
            hovered_target: None,
            selection: None,
            drag: None,
            pointer: None,
            sampled_colour: None,
            hovered_control: None,
            status: None,
            on_close,
            hwnd: 0,
        }
    }

    pub fn set_hwnd(&mut self, hwnd: isize) {
        self.hwnd = hwnd;
    }

    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.look = look;
        cx.notify();
    }

    /// Seeds visual state for `--wave3-shot` and headless view tests.
    pub fn seed_preview(
        &mut self,
        mode: CaptureMode,
        selection: Option<LogicalRect>,
        pointer: Option<(f32, f32)>,
        sampled_colour: Option<(u8, u8, u8)>,
        hovered_target: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        self.mode = mode;
        self.selection = selection;
        self.pointer = pointer;
        self.sampled_colour = sampled_colour;
        self.hovered_target = hovered_target;
        cx.notify();
    }

    pub fn will_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(img) = self.frozen_image.take() {
            self.stale_images.push(img);
        }
        self.flush_stale_images(window, cx);
    }

    fn flush_stale_images(&mut self, window: &mut Window, cx: &mut App) {
        for image in self.stale_images.drain(..) {
            if let Some(render) = image.clone().get_render_image(window, cx) {
                cx.drop_image(render, Some(window));
            }
            image.remove_asset(cx);
        }
    }

    /// Live logical-to-physical scale factor derived from actual virtual-screen
    /// pixel dimensions and GPUI's live viewport size (exact across mixed DPI).
    fn phys_scale(&self) -> (f32, f32) {
        (
            self.phys_w as f32 / self.viewport_w.max(1.0),
            self.phys_h as f32 / self.viewport_h.max(1.0),
        )
    }

    fn to_physical_region(&self, rect: LogicalRect) -> Region {
        let (sx, sy) = self.phys_scale();
        // Round and clamp both edges to the virtual desktop bounds so fractional DPI
        // never produces `left + width > phys_w` (which breaks `frozen.shot.crop()` and `gdigrab`).
        let max_w = self.phys_w.max(1);
        let max_h = self.phys_h.max(1);
        let x0 = (rect.x * sx).round().clamp(0.0, (max_w - 1) as f32) as i32;
        let y0 = (rect.y * sy).round().clamp(0.0, (max_h - 1) as f32) as i32;
        let x1 = ((rect.x + rect.w) * sx)
            .round()
            .clamp((x0 + 1) as f32, max_w as f32) as i32;
        let y1 = ((rect.y + rect.h) * sy)
            .round()
            .clamp((y0 + 1) as f32, max_h as f32) as i32;
        Region {
            left: self.screen_left + x0,
            top: self.screen_top + y0,
            width: (x1 - x0).max(1),
            height: (y1 - y0).max(1),
        }
    }

    fn to_physical_point(&self, x: f32, y: f32) -> (i32, i32) {
        let (sx, sy) = self.phys_scale();
        let max_x = (self.phys_w - 1).max(0) as f32;
        let max_y = (self.phys_h - 1).max(0) as f32;
        (
            self.screen_left + (x * sx).round().clamp(0.0, max_x) as i32,
            self.screen_top + (y * sy).round().clamp(0.0, max_y) as i32,
        )
    }

    fn target_logical_rect(&self, t: &CaptureTarget) -> LogicalRect {
        let (sx, sy) = self.phys_scale();
        LogicalRect {
            x: (t.left - self.screen_left) as f32 / sx,
            y: (t.top - self.screen_top) as f32 / sy,
            w: (t.width as f32 / sx).max(1.0),
            h: (t.height as f32 / sy).max(1.0),
        }
    }

    fn hit_handle(&self, r: LogicalRect, x: f32, y: f32) -> Option<ResizeHandle> {
        let tol = 9.0;
        let pts = [
            (ResizeHandle::Nw, r.x + 1.0, r.y + 1.0),
            (ResizeHandle::N, r.x + r.w * 0.5, r.y + 1.0),
            (ResizeHandle::Ne, r.x + r.w - 1.0, r.y + 1.0),
            (ResizeHandle::E, r.x + r.w - 1.0, r.y + r.h * 0.5),
            (ResizeHandle::Se, r.x + r.w - 1.0, r.y + r.h - 1.0),
            (ResizeHandle::S, r.x + r.w * 0.5, r.y + r.h - 1.0),
            (ResizeHandle::Sw, r.x + 1.0, r.y + r.h - 1.0),
            (ResizeHandle::W, r.x + 1.0, r.y + r.h * 0.5),
        ];
        let mut best: Option<(ResizeHandle, f32)> = None;
        for (h, hx, hy) in pts {
            let dx = x - hx;
            let dy = y - hy;
            if dx.abs() <= tol && dy.abs() <= tol {
                let d2 = dx * dx + dy * dy;
                if best.is_none_or(|(_, prev)| d2 < prev) {
                    best = Some((h, d2));
                }
            }
        }
        best.map(|(h, _)| h)
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(core) = self.core {
            system::cancel_overlay(core);
        } else if let Some(cb) = &self.on_close {
            cb(self.hwnd);
        }
        cx.notify();
    }

    fn commit_selection(
        &mut self,
        open_editor: Option<bool>,
        pin_directly: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(sel) = self.selection else {
            return;
        };
        if sel.w < 4.0 || sel.h < 4.0 {
            return;
        }
        let region = self.to_physical_region(sel);
        let Some(core) = self.core else {
            self.status = Some(SharedString::from(format!(
                "Selected {}x{}",
                region.width, region.height
            )));
            cx.notify();
            return;
        };

        // If another caller (`choose_region` / launcher flow) is waiting on this overlay, hand back the rectangle.
        if self.purpose != Purpose::Copy {
            core.run(async move {
                let _ = system::hand_back(core, region).await;
            });
            return;
        }

        match self.mode {
            CaptureMode::Scroll => {
                core.run(async move {
                    if let Err(err) = system::capture_scrolling_region(core, region).await {
                        flashrail_core::say!("scrolling capture failed: {err}");
                    }
                });
            }
            CaptureMode::Video => {
                core.run(async move {
                    system::take_overlay_down(core).await;
                    if let Err(err) =
                        system::start_recording_region(core, region, RecordFormat::Mp4).await
                    {
                        flashrail_core::say!("video recording failed: {err}");
                    }
                });
            }
            CaptureMode::Gif => {
                core.run(async move {
                    system::take_overlay_down(core).await;
                    if let Err(err) =
                        system::start_recording_region(core, region, RecordFormat::Gif).await
                    {
                        flashrail_core::say!("GIF recording failed: {err}");
                    }
                });
            }
            CaptureMode::Qr => {
                core.run(async move {
                    if let Err(err) = system::scan_qr_region(core, region).await {
                        flashrail_core::say!("QR scan failed: {err}");
                    }
                });
            }
            CaptureMode::Colour => {
                let px = region.left;
                let py = region.top;
                let sample = system::sample_frozen_pixel(core, px, py);
                core.run(async move {
                    system::take_overlay_down(core).await;
                    if flashrail_core::privacy::allow(&core.privacy).is_ok() {
                        if let Some(col) = sample {
                            let _ = core.platform.set_clipboard_text(&col.hex());
                        }
                    }
                });
            }
            CaptureMode::Area | CaptureMode::Window => {
                if pin_directly {
                    core.run(async move {
                        if let Err(err) = system::capture_area_and_pin(core, region).await {
                            flashrail_core::say!("pin capture failed: {err}");
                        }
                    });
                } else {
                    core.run(async move {
                        if let Err(err) =
                            system::capture_area_mode(core, region, open_editor).await
                        {
                            flashrail_core::say!("capture failed: {err}");
                        }
                    });
                }
            }
        }
    }

    fn on_canvas_mouse_down(
        &mut self,
        event: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.button == MouseButton::Right {
            self.cancel(cx);
            return;
        }
        if event.button != MouseButton::Left {
            return;
        }
        let x = f32::from(event.position.x);
        let y = f32::from(event.position.y);
        self.pointer = Some((x, y));

        // Single-click eyedropper commits immediately.
        if self.mode == CaptureMode::Colour {
            let (px, py) = self.to_physical_point(x, y);
            let reg = Region {
                left: px,
                top: py,
                width: 1,
                height: 1,
            };
            if let Some(core) = self.core {
                if self.purpose == Purpose::Colour {
                    core.run(async move {
                        let _ = system::hand_back(core, reg).await;
                    });
                } else {
                    let sample = system::sample_frozen_pixel(core, px, py);
                    core.run(async move {
                        system::take_overlay_down(core).await;
                        if flashrail_core::privacy::allow(&core.privacy).is_ok() {
                            if let Some(c) = sample {
                                let _ = core.platform.set_clipboard_text(&c.hex());
                            }
                        }
                    });
                }
            }
            return;
        }

        // Check existing selection handles or interior move.
        if let Some(sel) = self.selection {
            if let Some(handle) = self.hit_handle(sel, x, y) {
                self.drag = Some(DragKind::Resize(handle));
                cx.notify();
                return;
            }
            if sel.contains(x, y) {
                self.drag = Some(DragKind::Move {
                    offset_x: x - sel.x,
                    offset_y: y - sel.y,
                });
                cx.notify();
                return;
            }
        }

        // Start a fresh drag selection.
        self.drag = Some(DragKind::NewSelection {
            anchor_x: x,
            anchor_y: y,
        });
        self.selection = Some(LogicalRect {
            x,
            y,
            w: 0.0,
            h: 0.0,
        });
        cx.notify();
    }

    fn on_canvas_mouse_move(
        &mut self,
        event: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let x = f32::from(event.position.x).clamp(0.0, self.viewport_w);
        let y = f32::from(event.position.y).clamp(0.0, self.viewport_h);
        self.pointer = Some((x, y));

        if let Some(core) = self.core {
            let (sx, sy) = self.to_physical_point(x, y);
            if let Some(c) = system::sample_frozen_pixel(core, sx, sy) {
                self.sampled_colour = Some((c.r, c.g, c.b));
            }
        }

        if let Some(drag) = self.drag {
            match drag {
                DragKind::NewSelection { anchor_x, anchor_y } => {
                    self.selection = Some(LogicalRect::from_points(anchor_x, anchor_y, x, y));
                }
                DragKind::Move { offset_x, offset_y } => {
                    if let Some(sel) = &mut self.selection {
                        sel.x = (x - offset_x).clamp(0.0, (self.viewport_w - sel.w).max(0.0));
                        sel.y = (y - offset_y).clamp(0.0, (self.viewport_h - sel.h).max(0.0));
                    }
                }
                DragKind::Resize(handle) => {
                    if let Some(sel) = self.selection {
                        let (mut l, mut t, mut r, mut b) =
                            (sel.x, sel.y, sel.x + sel.w, sel.y + sel.h);
                        match handle {
                            ResizeHandle::Nw => {
                                l = x;
                                t = y;
                            }
                            ResizeHandle::N => t = y,
                            ResizeHandle::Ne => {
                                r = x;
                                t = y;
                            }
                            ResizeHandle::E => r = x,
                            ResizeHandle::Se => {
                                r = x;
                                b = y;
                            }
                            ResizeHandle::S => b = y,
                            ResizeHandle::Sw => {
                                l = x;
                                b = y;
                            }
                            ResizeHandle::W => l = x,
                        }
                        self.selection = Some(LogicalRect::from_points(l, t, r, b));
                    }
                }
            }
            cx.notify();
            return;
        }

        // Eyedropper mode always refreshes the loupe & crosshair reticle cleanly
        // without highlighting windows behind it.
        if self.mode == CaptureMode::Colour {
            self.hovered_target = None;
            cx.notify();
            return;
        }

        // Update hovered window target when no selection is active and click-a-window or Window mode is active.
        if self.selection.is_none() && (self.click_a_window || self.mode == CaptureMode::Window) {
            let found = self
                .targets
                .iter()
                .position(|t| self.target_logical_rect(t).contains(x, y));
            if found != self.hovered_target {
                self.hovered_target = found;
                cx.notify();
            }
        }
    }

    fn on_canvas_mouse_up(
        &mut self,
        _event: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        if let DragKind::NewSelection { .. } = drag {
            if let Some(sel) = self.selection {
                if sel.w < 6.0 && sel.h < 6.0 {
                    // Single click without drag -> select or capture hovered window if enabled.
                    if (self.click_a_window || self.mode == CaptureMode::Window)
                        && self.hovered_target.is_some()
                    {
                        if let Some(idx) = self.hovered_target {
                            if let Some(target) = self.targets.get(idx) {
                                let rect = self.target_logical_rect(target);
                                self.selection = Some(rect);
                                if self.purpose != Purpose::Copy {
                                    // Dedicated purpose: intersect window bounds with the virtual
                                    // desktop so maximized/partially off-screen windows never fail `gdigrab`.
                                    let min_l = self.screen_left;
                                    let min_t = self.screen_top;
                                    let max_r = self.screen_left + self.phys_w.max(1);
                                    let max_b = self.screen_top + self.phys_h.max(1);
                                    let x0 = target.left.clamp(min_l, max_r - 1);
                                    let y0 = target.top.clamp(min_t, max_b - 1);
                                    let x1 = (target.left + target.width).clamp(x0 + 1, max_r);
                                    let y1 = (target.top + target.height).clamp(y0 + 1, max_b);
                                    let region = Region {
                                        left: x0,
                                        top: y0,
                                        width: (x1 - x0).max(1),
                                        height: (y1 - y0).max(1),
                                    };
                                    if let Some(core) = self.core {
                                        core.run(async move {
                                            let _ = system::hand_back(core, region).await;
                                        });
                                        return;
                                    }
                                } else if self.mode == CaptureMode::Window {
                                    let win_id = target.id;
                                    if let Some(core) = self.core {
                                        core.run(async move {
                                            let _ = system::capture_window(core, win_id).await;
                                        });
                                        return;
                                    }
                                }
                            }
                        }
                    } else {
                        self.selection = None;
                    }
                }
            }
        }
        cx.notify();
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => {
                if self.selection.is_some() {
                    self.selection = None;
                    cx.notify();
                } else {
                    self.cancel(cx);
                }
            }
            "enter" => {
                if self.selection.is_some() {
                    self.commit_selection(None, false, cx);
                }
            }
            "c" if event.keystroke.modifiers.control => {
                if self.selection.is_some() && self.purpose == Purpose::Copy {
                    self.commit_selection(Some(false), false, cx);
                }
            }
            "e" if event.keystroke.modifiers.control => {
                if self.selection.is_some() && self.purpose == Purpose::Copy {
                    self.commit_selection(Some(true), false, cx);
                }
            }
            "p" if event.keystroke.modifiers.control => {
                if self.selection.is_some() && self.purpose == Purpose::Copy {
                    self.commit_selection(None, true, cx);
                }
            }
            _ => {}
        }
    }

    fn purpose_banner(&self) -> &'static str {
        match self.purpose {
            Purpose::Copy => "Capture",
            Purpose::Choose => "Select area",
            Purpose::Colour => "Click any pixel to copy hex",
            Purpose::Qr => "Drag over a QR code",
            Purpose::Scroll => "Select area to scroll-capture",
            Purpose::RecordVideo => "Select area to record MP4",
            Purpose::RecordGif => "Select area to record GIF",
        }
    }

    fn render_mode_dock(&self, pal: &CapturePalette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut dock = div()
            .flex()
            .items_center()
            .gap(px(4.0))
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(12.0))
            .bg(pal.surface)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, if pal.is_light { 0.16 } else { 0.45 }),
                offset: gpui_kit::point(px(0.0), px(8.0)),
                blur_radius: px(24.0),
                spread_radius: px(0.0),
                inset: false,
            }]);

        if self.purpose == Purpose::Copy {
            for mode in CaptureMode::ALL {
                let active = self.mode == mode;
                let key = SharedString::from(format!("cap-mode-{}", mode.label()));
                let hovered = self.hovered_control.as_ref() == Some(&key);
                let k_hover = key.clone();
                let k_leave = key.clone();
                dock = dock.child(
                    div()
                        .id(key)
                        .px(px(10.0))
                        .py(px(5.0))
                        .rounded(px(8.0))
                        .cursor_pointer()
                        .bg(if active {
                            pal.primary_bg
                        } else if hovered {
                            pal.control_hover
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .text_size(px(12.0))
                        .font_weight(if active {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if active {
                            pal.primary_fg
                        } else {
                            pal.text_muted
                        })
                        .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                            guard("capture mode hover", || {
                                if *is_hovered {
                                    this.hovered_control = Some(k_hover.clone());
                                } else if this.hovered_control.as_ref() == Some(&k_leave) {
                                    this.hovered_control = None;
                                }
                                cx.notify();
                            });
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                guard("capture mode click", || {
                                    this.mode = mode;
                                    if mode == CaptureMode::Colour {
                                        this.selection = None;
                                        this.hovered_target = None;
                                    }
                                    cx.notify();
                                });
                                cx.stop_propagation();
                            }),
                        )
                        .child(mode.label()),
                );
            }
        } else {
            // Single-purpose prompt pill so users aren't offered mode tabs that
            // would silently hand back a rect to the waiting caller.
            dock = dock.child(
                div()
                    .px(px(10.0))
                    .py(px(5.0))
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(pal.text)
                    .child(self.purpose_banner()),
            );
        }

        // Divider + Esc cancel pill.
        let esc_key = SharedString::from("cap-cancel-top");
        let esc_hovered = self.hovered_control.as_ref() == Some(&esc_key);
        let esc_h = esc_key.clone();
        let esc_l = esc_key.clone();
        dock = dock
            .child(div().w(px(1.0)).h(px(16.0)).mx(px(4.0)).bg(pal.border))
            .child(
                div()
                    .id(esc_key)
                    .px(px(9.0))
                    .py(px(5.0))
                    .rounded(px(8.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .bg(if esc_hovered {
                        pal.danger_bg
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if esc_hovered {
                        pal.danger_fg
                    } else {
                        pal.text_muted
                    })
                    .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                        guard("capture cancel hover", || {
                            if *is_hovered {
                                this.hovered_control = Some(esc_h.clone());
                            } else if this.hovered_control.as_ref() == Some(&esc_l) {
                                this.hovered_control = None;
                            }
                            cx.notify();
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            guard("capture cancel click", || this.cancel(cx));
                            cx.stop_propagation();
                        }),
                    )
                    .child(action_glyph(
                        ActionGlyph::Close,
                        if esc_hovered {
                            pal.danger_fg
                        } else {
                            pal.text_muted
                        },
                    ))
                    .child("Esc"),
            );

        dock
    }

    fn render_action_dock(
        &self,
        sel: LogicalRect,
        pal: &CapturePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        // Snap the action dock's right edge cleanly to the selection's right edge,
        // keeping at least 340 logical px of headroom so narrow left-side selections never clip.
        let right_inset = (self.viewport_w - (sel.x + sel.w))
            .clamp(16.0, (self.viewport_w - 340.0).max(16.0));
        let below = sel.y + sel.h + 12.0;
        let top = if below + 46.0 <= self.viewport_h - 12.0 {
            below
        } else {
            (sel.y - 52.0).max(66.0)
        };

        let edit_first = self.after_capture == AfterCapture::Edit;
        let (primary_label, primary_glyph) = match self.purpose {
            Purpose::Choose => ("Use Selection", ActionGlyph::Copy),
            Purpose::Qr => ("Scan QR", ActionGlyph::Ocr),
            Purpose::Scroll => ("Start Scroll", ActionGlyph::Scroll),
            Purpose::RecordVideo => ("Record MP4", ActionGlyph::Record),
            Purpose::RecordGif => ("Record GIF", ActionGlyph::Record),
            Purpose::Colour => ("Copy Hex", ActionGlyph::Copy),
            Purpose::Copy => match self.mode {
                CaptureMode::Video => ("Record MP4", ActionGlyph::Record),
                CaptureMode::Gif => ("Record GIF", ActionGlyph::Record),
                CaptureMode::Scroll => ("Start Scroll", ActionGlyph::Scroll),
                CaptureMode::Qr => ("Scan QR", ActionGlyph::Ocr),
                CaptureMode::Colour => ("Copy Hex", ActionGlyph::Copy),
                CaptureMode::Area | CaptureMode::Window => {
                    if edit_first {
                        ("Edit", ActionGlyph::Edit)
                    } else {
                        ("Copy", ActionGlyph::Copy)
                    }
                }
            },
        };

        let make_btn = |id: &'static str,
                        label: &'static str,
                        glyph: ActionGlyph,
                        primary: bool,
                        cx: &mut Context<Self>,
                        on_click: Box<dyn Fn(&mut Self, &mut Context<Self>) + 'static>| {
            let key = SharedString::from(id);
            let hovered = self.hovered_control.as_ref() == Some(&key);
            let k_h = key.clone();
            let k_l = key.clone();
            let fg = if primary { pal.primary_fg } else { pal.text };
            div()
                .id(key)
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(8.0))
                .cursor_pointer()
                .flex()
                .items_center()
                .gap(px(5.0))
                .bg(if primary {
                    if hovered {
                        pal.primary_hover
                    } else {
                        pal.primary_bg
                    }
                } else if hovered {
                    pal.control_hover
                } else {
                    pal.control
                })
                .text_size(px(12.0))
                .font_weight(if primary {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(fg)
                .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                    guard("capture action hover", || {
                        if *is_hovered {
                            this.hovered_control = Some(k_h.clone());
                        } else if this.hovered_control.as_ref() == Some(&k_l) {
                            this.hovered_control = None;
                        }
                        cx.notify();
                    });
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        guard("capture action click", || on_click(this, cx));
                        cx.stop_propagation();
                    }),
                )
                .child(action_glyph(glyph, fg))
                .child(label)
        };

        let mut bar = div()
            .absolute()
            .right(px(right_inset))
            .top(px(top))
            .flex()
            .items_center()
            .gap(px(6.0))
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(11.0))
            .bg(pal.surface_elevated)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, if pal.is_light { 0.18 } else { 0.48 }),
                offset: gpui_kit::point(px(0.0), px(8.0)),
                blur_radius: px(22.0),
                spread_radius: px(0.0),
                inset: false,
            }]);

        let primary_open_editor = if self.purpose == Purpose::Copy
            && matches!(self.mode, CaptureMode::Area | CaptureMode::Window)
        {
            if edit_first {
                Some(true)
            } else {
                None
            }
        } else {
            None
        };

        bar = bar.child(make_btn(
            "cap-act-primary",
            primary_label,
            primary_glyph,
            true,
            cx,
            Box::new(move |this, cx| this.commit_selection(primary_open_editor, false, cx)),
        ));

        if self.purpose == Purpose::Copy
            && matches!(self.mode, CaptureMode::Area | CaptureMode::Window)
        {
            if edit_first {
                bar = bar.child(make_btn(
                    "cap-act-copy",
                    "Copy",
                    ActionGlyph::Copy,
                    false,
                    cx,
                    Box::new(|this, cx| this.commit_selection(Some(false), false, cx)),
                ));
            } else {
                bar = bar.child(make_btn(
                    "cap-act-edit",
                    "Edit",
                    ActionGlyph::Edit,
                    false,
                    cx,
                    Box::new(|this, cx| this.commit_selection(Some(true), false, cx)),
                ));
            }
            bar = bar.child(make_btn(
                "cap-act-pin",
                "Pin",
                ActionGlyph::Pin,
                false,
                cx,
                Box::new(|this, cx| this.commit_selection(None, true, cx)),
            ));
        }

        bar = bar.child(make_btn(
            "cap-act-cancel",
            "Cancel",
            ActionGlyph::Close,
            false,
            cx,
            Box::new(|this, cx| this.cancel(cx)),
        ));

        bar
    }

    fn render_reticle(&self) -> Option<impl IntoElement> {
        if self.mode != CaptureMode::Colour {
            return None;
        }
        let (px_x, px_y) = self.pointer?;
        // 18x18 dual-contrast crosshair reticle centered on (px_x, px_y) with open 2px center.
        Some(
            div()
                .absolute()
                .left(px(px_x - 9.0))
                .top(px(px_y - 9.0))
                .size(px(18.0))
                .rounded(px(9.0))
                .border_2()
                .border_color(rgb(0xFFFFFF))
                .shadow(vec![BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, 0.65),
                    offset: gpui_kit::point(px(0.0), px(0.0)),
                    blur_radius: px(2.0),
                    spread_radius: px(1.0),
                    inset: false,
                }])
                // Vertical ticks (top & bottom)
                .child(
                    div()
                        .absolute()
                        .left(px(6.5))
                        .top(px(-5.0))
                        .w(px(1.5))
                        .h(px(6.0))
                        .bg(rgb(0x111318)),
                )
                .child(
                    div()
                        .absolute()
                        .left(px(6.5))
                        .bottom(px(-5.0))
                        .w(px(1.5))
                        .h(px(6.0))
                        .bg(rgb(0x111318)),
                )
                // Horizontal ticks (left & right)
                .child(
                    div()
                        .absolute()
                        .top(px(6.5))
                        .left(px(-5.0))
                        .w(px(6.0))
                        .h(px(1.5))
                        .bg(rgb(0x111318)),
                )
                .child(
                    div()
                        .absolute()
                        .top(px(6.5))
                        .right(px(-5.0))
                        .w(px(6.0))
                        .h(px(1.5))
                        .bg(rgb(0x111318)),
                ),
        )
    }

    fn render_loupe(&self, pal: &CapturePalette) -> Option<impl IntoElement> {
        let (px_x, px_y) = self.pointer?;
        let show = self.mode == CaptureMode::Colour || self.drag.is_some();
        if !show {
            return None;
        }
        let (r, g, b) = self.sampled_colour.unwrap_or((10, 132, 255));
        let hex = format!("#{:02X}{:02X}{:02X}", r, g, b);
        let swatch = rgb((u32::from(r) << 16) | (u32::from(g) << 8) | u32::from(b));
        let (phys_x, phys_y) = self.to_physical_point(px_x, px_y);
        let lx = if px_x + 190.0 > self.viewport_w {
            (px_x - 186.0).max(12.0)
        } else {
            px_x + 20.0
        };
        let ly = if px_y + 92.0 > self.viewport_h {
            (px_y - 84.0).max(66.0)
        } else {
            px_y + 20.0
        };

        Some(
            div()
                .absolute()
                .left(px(lx))
                .top(px(ly))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(10.0))
                .bg(pal.surface_elevated)
                .border_1()
                .border_color(pal.border_strong)
                .flex()
                .items_center()
                .gap(px(10.0))
                .shadow(vec![BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, if pal.is_light { 0.14 } else { 0.36 }),
                    offset: gpui_kit::point(px(0.0), px(6.0)),
                    blur_radius: px(16.0),
                    spread_radius: px(0.0),
                    inset: false,
                }])
                .child(
                    div()
                        .size(px(34.0))
                        .rounded(px(8.0))
                        .bg(swatch)
                        .border_1()
                        .border_color(pal.border_strong),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(pal.text)
                                .child(hex),
                        )
                        .child(
                            div()
                                .text_size(px(11.0))
                                .text_color(pal.text_muted)
                                .child(format!("rgb({r}, {g}, {b}) · {phys_x}, {phys_y}")),
                        ),
                ),
        )
    }
}

impl Focusable for CaptureOverlayView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for CaptureOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("capture overlay render", || {
            self.flush_stale_images(window, cx);
            let bounds = window.viewport_size();
            if f32::from(bounds.width) > 10.0 && f32::from(bounds.height) > 10.0 {
                self.viewport_w = f32::from(bounds.width);
                self.viewport_h = f32::from(bounds.height);
            }

            let pal = CapturePalette::of(self.look);
            let body_font = theme::typeface(self.look.font, self.loaded).family;

            let mut root = div()
                .id("capture-overlay-root")
                .relative()
                .size_full()
                .overflow_hidden()
                .bg(pal.studio_bg)
                .font_family(body_font)
                .track_focus(&self.focus)
                .on_key_down(cx.listener(|this, ev, window, cx| {
                    guard("capture key", || this.on_key_down(ev, window, cx));
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, ev, window, cx| {
                        guard("capture mouse down", || {
                            this.on_canvas_mouse_down(ev, window, cx)
                        });
                    }),
                )
                .on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, ev, window, cx| {
                        guard("capture right click", || {
                            this.on_canvas_mouse_down(ev, window, cx)
                        });
                    }),
                )
                .on_mouse_move(cx.listener(|this, ev, window, cx| {
                    guard("capture mouse move", || {
                        this.on_canvas_mouse_move(ev, window, cx)
                    });
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, ev, window, cx| {
                        guard("capture mouse up", || {
                            this.on_canvas_mouse_up(ev, window, cx)
                        });
                    }),
                );

            // 1. Frozen desktop background image.
            if let Some(image) = &self.frozen_image {
                root = root.child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(img(image.clone()).size_full().object_fit(ObjectFit::Fill)),
                );
            }

            // 2. Scrim (4 panels around selection, or subtle veil before dragging; none in Color mode).
            if let Some(sel) = self.selection {
                let vw = self.viewport_w;
                let vh = self.viewport_h;
                root = root
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .w(px(vw))
                            .h(px(sel.y.max(0.0)))
                            .bg(pal.scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(sel.y + sel.h))
                            .w(px(vw))
                            .h(px((vh - (sel.y + sel.h)).max(0.0)))
                            .bg(pal.scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(0.0))
                            .top(px(sel.y))
                            .w(px(sel.x.max(0.0)))
                            .h(px(sel.h))
                            .bg(pal.scrim),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(sel.x + sel.w))
                            .top(px(sel.y))
                            .w(px((vw - (sel.x + sel.w)).max(0.0)))
                            .h(px(sel.h))
                            .bg(pal.scrim),
                    );

                // Crisp selection frame.
                let accent: gpui_kit::Hsla =
                    if matches!(self.mode, CaptureMode::Video | CaptureMode::Gif) {
                        rgb(0xEF4444).into()
                    } else {
                        rgb(0xFFFFFF).into()
                    };
                root = root.child(
                    div()
                        .absolute()
                        .left(px(sel.x))
                        .top(px(sel.y))
                        .w(px(sel.w.max(2.0)))
                        .h(px(sel.h.max(2.0)))
                        .border_2()
                        .border_color(accent),
                );

                // 8 resize handle dots rendered as siblings centered on the 2dp border centerline.
                let left_c = sel.x + 1.0 - 4.0;
                let mid_x = sel.x + sel.w * 0.5 - 4.0;
                let right_c = sel.x + sel.w - 1.0 - 4.0;
                let top_c = sel.y + 1.0 - 4.0;
                let mid_y = sel.y + sel.h * 0.5 - 4.0;
                let bot_c = sel.y + sel.h - 1.0 - 4.0;
                let handle_coords = [
                    (left_c, top_c),
                    (mid_x, top_c),
                    (right_c, top_c),
                    (right_c, mid_y),
                    (right_c, bot_c),
                    (mid_x, bot_c),
                    (left_c, bot_c),
                    (left_c, mid_y),
                ];
                for (hx, hy) in handle_coords {
                    root = root.child(
                        div()
                            .absolute()
                            .left(px(hx))
                            .top(px(hy))
                            .size(px(8.0))
                            .rounded(px(4.0))
                            .bg(rgb(0xFFFFFF))
                            .border_1()
                            .border_color(rgb(0x111318)),
                    );
                }

                // Live physical dimension badge above top-left corner of selection.
                let phys = self.to_physical_region(sel);
                let badge_y = (sel.y - 30.0).max(58.0);
                root = root.child(
                    div()
                        .absolute()
                        .left(px(sel.x.clamp(12.0, (vw - 140.0).max(12.0))))
                        .top(px(badge_y))
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .bg(pal.surface_elevated)
                        .border_1()
                        .border_color(pal.border_strong)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(pal.text)
                        .child(format!("{} × {}", phys.width, phys.height)),
                );

                // Floating action dock below selection when not actively dragging.
                if self.drag.is_none() && sel.w >= 16.0 && sel.h >= 16.0 {
                    root = root.child(self.render_action_dock(sel, &pal, cx));
                }
            } else if self.mode != CaptureMode::Colour {
                root = root.child(div().absolute().inset_0().bg(pal.scrim.opacity(0.32)));

                // Hovered window highlight outline + title pill.
                if let Some(idx) = self.hovered_target {
                    if let Some(target) = self.targets.get(idx) {
                        let r = self.target_logical_rect(target);
                        root = root
                            .child(
                                div()
                                    .absolute()
                                    .left(px(r.x))
                                    .top(px(r.y))
                                    .w(px(r.w))
                                    .h(px(r.h))
                                    .rounded(px(8.0))
                                    .border_2()
                                    .border_color(rgb(0x38BDF8))
                                    .bg(hsla(0.55, 0.85, 0.60, 0.08)),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left(px((r.x + 12.0).max(12.0)))
                                    .top(px((r.y + 12.0).max(66.0)))
                                    .px(px(10.0))
                                    .py(px(5.0))
                                    .rounded(px(8.0))
                                    .bg(pal.surface_elevated)
                                    .border_1()
                                    .border_color(pal.border_strong)
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(pal.text)
                                    .child(format!(
                                        "{} · {} × {}",
                                        if target.title.is_empty() {
                                            target.app.as_str()
                                        } else {
                                            target.title.as_str()
                                        },
                                        target.width,
                                        target.height
                                    )),
                            );
                    }
                }
            }

            // 3. Top-center floating mode & Esc dock.
            root = root.child(
                div()
                    .absolute()
                    .top(px(14.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex()
                    .justify_center()
                    .child(self.render_mode_dock(&pal, cx)),
            );

            // 4. Pixel crosshair reticle (Color mode) + Magnified pixel loupe chip.
            if let Some(reticle) = self.render_reticle() {
                root = root.child(reticle);
            }
            if let Some(loupe) = self.render_loupe(&pal) {
                root = root.child(loupe);
            }

            root
        })
    }
}

/// Opens the borderless virtual-screen native Capture overlay window.
#[allow(clippy::too_many_arguments)]
pub fn open_capture_window(
    core: Option<&'static flashrail_core::core::Core>,
    look: Look,
    loaded: Loaded,
    purpose: Purpose,
    after_capture: AfterCapture,
    screen_origin: (i32, i32),
    phys_size: (i32, i32),
    logical_size: (f32, f32),
    display_id: Option<DisplayId>,
    frozen_png: Option<Vec<u8>>,
    targets: Vec<CaptureTarget>,
    click_a_window: bool,
    on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
    cx: &mut App,
) -> Result<OpenedCapture, String> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
            gpui_kit::point(px(0.0), px(0.0)),
            size(px(logical_size.0), px(logical_size.1)),
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(CAPTURE_WINDOW_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        kind: WindowKind::PopUp,
        focus: true,
        show: false,
        display_id,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Opaque,
        ..Default::default()
    };

    let mut raw_hwnd: isize = 0;
    let on_close_view = on_close.clone();
    let handle = cx
        .open_window(options, |window, cx| {
            if let Ok(wh) = HasWindowHandle::window_handle(window) {
                if let RawWindowHandle::Win32(win32) = wh.as_raw() {
                    raw_hwnd = win32.hwnd.get();
                }
            }
            let view = cx.new(|cx| {
                let mut v = CaptureOverlayView::new(
                    core,
                    look,
                    loaded,
                    purpose,
                    after_capture,
                    screen_origin,
                    phys_size,
                    logical_size,
                    frozen_png,
                    targets,
                    click_a_window,
                    on_close_view,
                    cx,
                );
                v.set_hwnd(raw_hwnd);
                v
            });
            let focus = view.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            let close_cb = on_close;
            let view_weak = view.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                guard("capture close", || {
                    if let Some(v) = view_weak.upgrade() {
                        v.update(cx, |view, cx| view.will_close(window, cx));
                    }
                    if let Some(cb) = &close_cb {
                        cb(raw_hwnd);
                    }
                });
                true
            });
            view
        })
        .map_err(|e| format!("could not open capture window: {e}"))?;

    let view = handle
        .entity(cx)
        .map_err(|e| format!("capture view handle lost: {e}"))?;
    Ok(OpenedCapture {
        window: handle.into(),
        view,
        hwnd: raw_hwnd,
    })
}
