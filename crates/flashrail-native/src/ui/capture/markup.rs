//! Native GPUI 13-tool screenshot annotation studio (`Window::Markup`).
//!
//! Ported from Snapflare's annotation studio into FlashRail's Spectral
//! Monochrome Dark and Frost Light design language:
//! - Custom 36 px titlebar with dimensions, zoom controls, Undo/Redo, Clear,
//!   OCR, Upload, Pin, Save, high-contrast primary Copy CTA, and Close
//! - Floating top Tool Dock (`Select` + all 13 Snapflare tools + `Blur`) with
//!   monochrome vector icons and keyboard shortcuts (`S/P/L/A/R/E/M/H/T/N/X/B/F/Z/C`)
//! - Live `tiny-skia` rasterized canvas with pointer drag to draw, Select-mode
//!   hit-test & move, inline text draft input, Crop apply/cancel bar, and wheel zoom
//! - Floating bottom Properties Inspector: 3 palettes (Vivid / Highlighter / Pro),
//!   12 swatches, stroke thickness pills, Fill toggle, Arrow head / Step shape /
//!   Magnify zoom selectors, and Output Frame (`Plain / Border / Shadow`)
//! - Explicit GPU texture cleanup via `cx.drop_image` + `remove_asset`

use std::sync::Arc;

use flashrail_core::commands::system;
use flashrail_core::markup::{
    edit, Annotation, AnnotationKind, ArrowHead, EditOp, EditableMarkup, History, OutputFrame,
    Point2, Rect, Rgba, StepLook, StepShape, Stroke, Tool, PALETTES,
};
use flashrail_core::preferences::Screenshot as ScreenshotPrefs;
use flashrail_core::presenter::Look;
use gpui_kit::{
    div, hsla, img, prelude::*, px, rgb, size, AnyWindowHandle, App, Bounds, BoxShadow, Context,
    Entity, FocusHandle, Focusable, FontWeight, Image, ImageFormat, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ScrollEvent, SharedString,
    TitlebarOptions, Window, WindowBackgroundAppearance, WindowBounds, WindowControlArea,
    WindowKind, WindowOptions,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::ui::capture::raster::{
    decode_png_rgba, render_scene_fast_png, render_scene_png, RgbaBuffer,
};
use crate::ui::capture::{action_glyph, tool_glyph, ActionGlyph, CapturePalette};
use crate::ui::guard::{guard, polled};
use crate::ui::theme::{self, Loaded};

pub const MARKUP_WINDOW_TITLE: &str = "FlashRail Markup";
pub const MARKUP_SIZE: (f64, f64) = (1080.0, 740.0);
const TITLEBAR_H: f32 = 38.0;
const TOP_DOCK_H: f32 = 48.0;
const BOTTOM_DOCK_H: f32 = 54.0;
const STROKE_WIDTHS: [f32; 4] = [2.0, 4.0, 6.0, 10.0];

pub struct OpenedMarkup {
    pub window: AnyWindowHandle,
    pub view: Entity<MarkupView>,
    pub hwnd: isize,
}

#[derive(Clone, Debug)]
enum ActiveDrag {
    Drawing(Annotation),
    Moving {
        index: usize,
        last_pt: Point2,
        total_dx: f32,
        total_dy: f32,
    },
    Cropping {
        start: Point2,
        current: Point2,
    },
}

pub struct MarkupView {
    core: Option<&'static flashrail_core::core::Core>,
    look: Look,
    loaded: Loaded,
    focus: FocusHandle,
    /// Original unannotated image bytes & decoded buffer.
    base_png: Vec<u8>,
    base: RgbaBuffer,
    /// Rendered composite PNG image for GPU display + stale images queued for drop.
    rendered_image: Option<Arc<Image>>,
    stale_images: Vec<Arc<Image>>,
    /// Live annotations, undo/redo history, active selection & drag.
    pub annotations: Vec<Annotation>,
    pub history: History,
    pub selected_index: Option<usize>,
    drag: Option<ActiveDrag>,
    /// Active tool & tool styling.
    pub tool: Tool,
    pub palette_idx: usize,
    pub color: Rgba,
    pub thickness: f32,
    pub filled: bool,
    pub arrow_head: ArrowHead,
    pub step_shape: StepShape,
    step_from: u32,
    pub next_step: u32,
    pub magnify_zoom: u32,
    pub frame: OutputFrame,
    /// Committed crop rect & in-progress crop draft in base-image coordinates.
    pub crop: Option<(i32, i32, i32, i32)>,
    pub crop_draft: Option<(i32, i32, i32, i32)>,
    /// Inline text entry draft when clicking with `Tool::Text`.
    pub text_draft: Option<(Point2, String)>,
    /// Viewport transform (for mapping pointer coordinates into image pixels).
    pub zoom: f32,
    pub pan: (f32, f32),
    panning: Option<(f32, f32)>,
    canvas_origin: (f32, f32),
    canvas_size: (f32, f32),
    /// Hover, status, and unsaved-close confirmation state.
    pub hovered_control: Option<SharedString>,
    pub hovered_tool: Option<Tool>,
    pub status: Option<SharedString>,
    pub busy: bool,
    pub confirm_close: bool,
    allow_close: bool,
    hwnd: isize,
    on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
}

impl MarkupView {
    pub fn new(
        core: Option<&'static flashrail_core::core::Core>,
        look: Look,
        loaded: Loaded,
        prefs: &ScreenshotPrefs,
        base_png: Vec<u8>,
        editable: Option<EditableMarkup>,
        on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
        cx: &mut Context<Self>,
    ) -> Result<Self, String> {
        let base = decode_png_rgba(&base_png)?;
        Ok(Self::new_decoded(
            core, look, loaded, prefs, base_png, base, editable, on_close, cx,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new_decoded(
        core: Option<&'static flashrail_core::core::Core>,
        look: Look,
        loaded: Loaded,
        prefs: &ScreenshotPrefs,
        base_png: Vec<u8>,
        base: RgbaBuffer,
        editable: Option<EditableMarkup>,
        on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let (annotations, frame, crop) = match editable {
            Some(ed) => (ed.annotations, ed.frame, ed.crop),
            None => (Vec::new(), OutputFrame::None, None),
        };
        let step_from = prefs.step_from.max(1);
        let color = Rgba::from_hex(&prefs.colour).unwrap_or(Rgba::RED);
        let mut view = Self {
            core,
            look,
            loaded,
            focus: cx.focus_handle(),
            base_png,
            base,
            rendered_image: None,
            stale_images: Vec::new(),
            annotations,
            history: History::new(),
            selected_index: None,
            drag: None,
            tool: Tool::from_pref(&prefs.tool),
            palette_idx: 0,
            color,
            thickness: (prefs.weight.clamp(2, 12)) as f32,
            filled: prefs.fill,
            arrow_head: ArrowHead::from_pref(&prefs.tip),
            step_shape: StepShape::Ringed,
            step_from,
            next_step: step_from,
            magnify_zoom: 2,
            frame,
            crop,
            crop_draft: None,
            text_draft: None,
            zoom: 1.0,
            pan: (0.0, 0.0),
            panning: None,
            canvas_origin: (0.0, 0.0),
            canvas_size: (800.0, 500.0),
            hovered_control: None,
            hovered_tool: None,
            status: None,
            busy: false,
            confirm_close: false,
            allow_close: false,
            hwnd: 0,
            on_close,
        };
        view.recompute_next_step();
        view.rerender_composite();
        view
    }

    fn recompute_next_step(&mut self) {
        let max_step = self
            .annotations
            .iter()
            .filter_map(|a| match a.kind {
                AnnotationKind::Step { number, .. } => Some(number.saturating_add(1)),
                _ => None,
            })
            .max();
        self.next_step = max_step.unwrap_or(self.step_from).max(self.step_from);
    }

    pub fn should_confirm_close(&self) -> bool {
        !self.allow_close && self.history.holds_recoverable_work() && !self.confirm_close
    }

    pub fn mark_allow_close(&mut self) {
        self.allow_close = true;
    }

    pub fn set_hwnd(&mut self, hwnd: isize) {
        self.hwnd = hwnd;
    }

    pub fn set_look(&mut self, look: Look, cx: &mut Context<Self>) {
        self.look = look;
        cx.notify();
    }

    /// Replaces the open image cleanly (e.g. when a new capture opens while Markup is open).
    pub fn load_image(
        &mut self,
        base_png: Vec<u8>,
        editable: Option<EditableMarkup>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.base = decode_png_rgba(&base_png)?;
        self.base_png = base_png;
        let (annotations, frame, crop) = match editable {
            Some(ed) => (ed.annotations, ed.frame, ed.crop),
            None => (Vec::new(), OutputFrame::None, None),
        };
        self.annotations = annotations;
        self.history = History::new();
        self.selected_index = None;
        self.drag = None;
        self.frame = frame;
        self.crop = crop;
        self.crop_draft = None;
        self.text_draft = None;
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        self.panning = None;
        self.confirm_close = false;
        self.allow_close = false;
        self.status = None;
        self.recompute_next_step();
        self.rerender_composite();
        cx.notify();
        Ok(())
    }

    /// Seeds state for `--wave3-shot` and unit/view tests.
    pub fn seed_scene(
        &mut self,
        annotations: Vec<Annotation>,
        tool: Tool,
        frame: OutputFrame,
        crop_draft: Option<(i32, i32, i32, i32)>,
        cx: &mut Context<Self>,
    ) {
        self.annotations = annotations;
        self.tool = tool;
        self.frame = frame;
        self.crop_draft = crop_draft;
        self.recompute_next_step();
        self.rerender_composite();
        cx.notify();
    }

    pub fn will_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(old) = self.rendered_image.take() {
            self.stale_images.push(old);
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

    fn active_annotations(&self) -> Vec<Annotation> {
        let mut all = self.annotations.clone();
        if let Some(ActiveDrag::Drawing(live)) = &self.drag {
            all.push(live.clone());
        }
        all
    }

    fn rerender_composite(&mut self) {
        let all = self.active_annotations();
        // Fast PNG compression for interactive live canvas redraws; standard compression on export.
        if let Ok(png) = render_scene_fast_png(&self.base, &all, self.crop, self.frame) {
            if let Some(old) = self.rendered_image.take() {
                self.stale_images.push(old);
            }
            self.rendered_image = Some(Arc::new(Image::from_bytes(ImageFormat::Png, png)));
        }
    }

    fn export_png(&self) -> Result<Vec<u8>, String> {
        render_scene_png(&self.base, &self.annotations, self.crop, self.frame)
    }

    fn current_dimensions(&self) -> (u32, u32) {
        let (bw, bh) = match self.crop {
            Some((_, _, cw, ch)) => (cw.max(1) as u32, ch.max(1) as u32),
            None => (self.base.width, self.base.height),
        };
        self.frame.framed_size(bw, bh)
    }

    /// Computes `(draw_x, draw_y, draw_w, draw_h, scale)` of the composite image inside the studio viewport.
    fn image_layout(&self) -> (f32, f32, f32, f32, f32) {
        let (img_w, img_h) = self.current_dimensions();
        let pad = 28.0;
        let avail_w = (self.canvas_size.0 - pad * 2.0).max(80.0);
        let avail_h = (self.canvas_size.1 - pad * 2.0).max(80.0);
        let fit = (avail_w / img_w as f32).min(avail_h / img_h as f32).min(1.0);
        let scale = (fit * self.zoom).clamp(0.15, 4.0);
        let dw = img_w as f32 * scale;
        let dh = img_h as f32 * scale;
        let (px_off, py_off) = if self.zoom > 1.001 {
            self.pan
        } else {
            (0.0, 0.0)
        };
        let dx = (self.canvas_size.0 - dw) * 0.5 + px_off;
        let dy = (self.canvas_size.1 - dh) * 0.5 + py_off;
        (dx, dy, dw, dh, scale)
    }

    fn window_to_image_point(&self, wx: f32, wy: f32) -> Point2 {
        let (dx, dy, _, _, scale) = self.image_layout();
        let local_x = wx - self.canvas_origin.0 - dx;
        let local_y = wy - self.canvas_origin.1 - dy;
        let margin = match self.frame {
            OutputFrame::None => 0.0,
            OutputFrame::Border => OutputFrame::BORDER_PX as f32,
            OutputFrame::Shadow => OutputFrame::SHADOW_MARGIN_PX as f32,
        };
        let (min_x, min_y, max_x, max_y) = match self.crop {
            Some((x, y, w, h)) => (
                x as f32,
                y as f32,
                (x + w.max(1)) as f32,
                (y + h.max(1)) as f32,
            ),
            None => (0.0, 0.0, self.base.width as f32, self.base.height as f32),
        };
        Point2::new(
            (local_x / scale - margin + min_x).clamp(min_x, max_x),
            (local_y / scale - margin + min_y).clamp(min_y, max_y),
        )
    }

    fn image_to_canvas_rect(&self, r: Rect) -> (f32, f32, f32, f32) {
        let (dx, dy, _, _, scale) = self.image_layout();
        let margin = match self.frame {
            OutputFrame::None => 0.0,
            OutputFrame::Border => OutputFrame::BORDER_PX as f32,
            OutputFrame::Shadow => OutputFrame::SHADOW_MARGIN_PX as f32,
        };
        let (cx, cy) = self.crop.map(|(x, y, _, _)| (x as f32, y as f32)).unwrap_or((0.0, 0.0));
        (
            dx + (r.x - cx + margin) * scale,
            dy + (r.y - cy + margin) * scale,
            r.w * scale,
            r.h * scale,
        )
    }

    // ----------------------------------------------------------------- Actions

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if let Some(op) = self.history.undo(&mut self.annotations) {
            match op {
                EditOp::Crop { before, .. } => self.crop = before,
                EditOp::Frame { before, .. } => self.frame = before,
                _ => {}
            }
            self.selected_index = None;
            self.recompute_next_step();
            self.rerender_composite();
            cx.notify();
        }
    }

    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if let Some(op) = self.history.redo(&mut self.annotations) {
            match op {
                EditOp::Crop { after, .. } => self.crop = after,
                EditOp::Frame { after, .. } => self.frame = after,
                _ => {}
            }
            self.selected_index = None;
            self.recompute_next_step();
            self.rerender_composite();
            cx.notify();
        }
    }

    pub fn clear_all(&mut self, cx: &mut Context<Self>) {
        if self.annotations.is_empty() {
            return;
        }
        let wiped = std::mem::take(&mut self.annotations);
        self.history.record(EditOp::Clear { annotations: wiped });
        self.selected_index = None;
        self.recompute_next_step();
        self.rerender_composite();
        cx.notify();
    }

    pub fn set_frame(&mut self, frame: OutputFrame, cx: &mut Context<Self>) {
        if self.frame == frame {
            return;
        }
        let before = self.frame;
        self.frame = frame;
        self.history.record(EditOp::Frame {
            before,
            after: frame,
        });
        self.rerender_composite();
        cx.notify();
    }

    fn reset_zoom(&mut self, cx: &mut Context<Self>) {
        self.zoom = 1.0;
        self.pan = (0.0, 0.0);
        cx.notify();
    }

    fn step_zoom(&mut self, delta: f32, cx: &mut Context<Self>) {
        self.zoom = (self.zoom + delta).clamp(0.35, 3.5);
        if self.zoom <= 1.001 {
            self.pan = (0.0, 0.0);
        }
        cx.notify();
    }

    fn delete_selected(&mut self, cx: &mut Context<Self>) {
        if self.tool != Tool::Select {
            return;
        }
        if let Some(idx) = self.selected_index.take() {
            if idx < self.annotations.len() {
                let removed = self.annotations.remove(idx);
                self.history.record(EditOp::Delete {
                    index: idx,
                    annotation: removed,
                });
                self.recompute_next_step();
                self.rerender_composite();
                cx.notify();
            }
        }
    }

    fn apply_crop_draft(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.crop_draft.take() else {
            return;
        };
        let before = self.crop;
        let clamped = edit::clamp_crop(draft, self.base.width as i32, self.base.height as i32);
        self.crop = clamped;
        self.history.record(EditOp::Crop {
            before,
            after: clamped,
        });
        self.tool = Tool::Arrow;
        self.rerender_composite();
        cx.notify();
    }

    fn commit_text_draft(&mut self, cx: &mut Context<Self>) {
        let Some((pos, text)) = self.text_draft.take() else {
            return;
        };
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            let ann = Annotation::text(self.color, pos, trimmed, (self.thickness * 4.5).clamp(16.0, 36.0));
            let idx = self.annotations.len();
            self.annotations.push(ann.clone());
            self.history.record(EditOp::Add {
                index: idx,
                annotation: ann,
            });
            self.rerender_composite();
        }
        cx.notify();
    }

    fn copy_and_close(&mut self, cx: &mut Context<Self>) {
        if self.text_draft.is_some() {
            self.commit_text_draft(cx);
        }
        let Ok(png) = self.export_png() else {
            self.status = Some(SharedString::from("Could not render screenshot"));
            cx.notify();
            return;
        };
        if let Some(core) = self.core {
            self.allow_close = true;
            if let Err(err) = system::finish_marking_bytes(core, &png) {
                self.allow_close = false;
                self.status = Some(SharedString::from(err));
                cx.notify();
            }
        } else {
            self.status = Some(SharedString::from("Copied to clipboard"));
            cx.notify();
        }
    }

    fn save_to_disk(&mut self, cx: &mut Context<Self>) {
        if self.text_draft.is_some() {
            self.commit_text_draft(cx);
        }
        let Ok(png) = self.export_png() else {
            return;
        };
        let Some(core) = self.core else {
            self.status = Some(SharedString::from("Saved PNG"));
            cx.notify();
            return;
        };
        self.busy = true;
        self.status = Some(SharedString::from("Saving..."));
        cx.notify();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            polled("markup save", async move {
                let res = core.run(system::save_markup_bytes(core, png)).await;
                let msg = match res {
                    Ok(Some(Ok(Some(path)))) => Some(format!("Saved to {path}")),
                    Ok(Some(Ok(None))) => None,
                    Ok(Some(Err(e))) => Some(e),
                    _ => Some("Save interrupted".to_string()),
                };
                if let Some(v) = weak.upgrade() {
                    let _ = v.update(cx, |this, cx| {
                        this.busy = false;
                        this.status = msg.map(SharedString::from);
                        cx.notify();
                    });
                }
            })
            .await;
        })
        .detach();
    }

    fn pin_to_screen(&mut self, cx: &mut Context<Self>) {
        if self.text_draft.is_some() {
            self.commit_text_draft(cx);
        }
        let Ok(png) = self.export_png() else {
            return;
        };
        let editable = EditableMarkup {
            base_png: self.base_png.clone(),
            annotations: self.annotations.clone(),
            frame: self.frame,
            crop: self.crop,
        };
        if let Some(core) = self.core {
            match system::pin_bytes(core, png, Some(editable)) {
                Ok(()) => {
                    self.allow_close = true;
                    system::cancel_marking(core);
                }
                Err(err) => {
                    self.status = Some(SharedString::from(err));
                    cx.notify();
                }
            }
        } else {
            self.status = Some(SharedString::from("Pinned to screen"));
            cx.notify();
        }
    }

    fn upload_image(&mut self, cx: &mut Context<Self>) {
        if self.text_draft.is_some() {
            self.commit_text_draft(cx);
        }
        let Ok(png) = self.export_png() else {
            return;
        };
        let Some(core) = self.core else {
            self.status = Some(SharedString::from("Upload requires configured host"));
            cx.notify();
            return;
        };
        self.busy = true;
        self.status = Some(SharedString::from("Uploading..."));
        cx.notify();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            polled("markup upload", async move {
                let res = core.run(system::upload_markup_bytes(core, png)).await;
                let msg = match res {
                    Ok(Some(Ok(link))) => format!("Link copied: {link}"),
                    Ok(Some(Err(e))) => e,
                    _ => "Upload cancelled".to_string(),
                };
                if let Some(v) = weak.upgrade() {
                    let _ = v.update(cx, |this, cx| {
                        this.busy = false;
                        this.status = Some(SharedString::from(msg));
                        cx.notify();
                    });
                }
            })
            .await;
        })
        .detach();
    }

    fn extract_ocr(&mut self, cx: &mut Context<Self>) {
        if self.text_draft.is_some() {
            self.commit_text_draft(cx);
        }
        let Ok(png) = self.export_png() else {
            return;
        };
        let Some(core) = self.core else {
            self.status = Some(SharedString::from("OCR copied text"));
            cx.notify();
            return;
        };
        self.busy = true;
        self.status = Some(SharedString::from("Reading text..."));
        cx.notify();
        let weak = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            polled("markup ocr", async move {
                let res = core.run(system::ocr_markup_bytes(core, png)).await;
                let msg = match res {
                    Ok(Some(Ok(ok))) => ok,
                    Ok(Some(Err(e))) => e,
                    _ => "OCR cancelled".to_string(),
                };
                if let Some(v) = weak.upgrade() {
                    let _ = v.update(cx, |this, cx| {
                        this.busy = false;
                        this.status = Some(SharedString::from(msg));
                        cx.notify();
                    });
                }
            })
            .await;
        })
        .detach();
    }

    fn request_close(&mut self, force: bool, cx: &mut Context<Self>) {
        if !force && self.history.holds_recoverable_work() && !self.confirm_close {
            self.confirm_close = true;
            cx.notify();
            return;
        }
        self.allow_close = true;
        if let Some(core) = self.core {
            system::cancel_marking(core);
        } else if let Some(cb) = &self.on_close {
            cb(self.hwnd);
        }
        cx.notify();
    }

    // -------------------------------------------------------- Pointer / Keys

    fn on_canvas_mouse_down(
        &mut self,
        ev: &MouseDownEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if ev.button == MouseButton::Middle && self.zoom > 1.001 {
            self.panning = Some((f32::from(ev.position.x), f32::from(ev.position.y)));
            cx.notify();
            return;
        }
        if ev.button != MouseButton::Left {
            return;
        }
        self.confirm_close = false;
        let pt = self.window_to_image_point(f32::from(ev.position.x), f32::from(ev.position.y));

        if self.text_draft.is_some() {
            self.commit_text_draft(cx);
        }

        match self.tool {
            Tool::Select => {
                if let Some(idx) = edit::hit_test_topmost(&self.annotations, pt) {
                    self.selected_index = Some(idx);
                    self.drag = Some(ActiveDrag::Moving {
                        index: idx,
                        last_pt: pt,
                        total_dx: 0.0,
                        total_dy: 0.0,
                    });
                } else {
                    self.selected_index = None;
                }
            }
            Tool::Step => {
                let num = self.next_step;
                self.next_step = self.next_step.saturating_add(1);
                let look = StepLook::recipe(self.step_shape, self.color);
                let ann = Annotation::step(pt, num, look);
                let idx = self.annotations.len();
                self.annotations.push(ann.clone());
                self.history.record(EditOp::Add {
                    index: idx,
                    annotation: ann,
                });
                self.selected_index = None;
                self.recompute_next_step();
                self.rerender_composite();
            }
            Tool::Text => {
                self.text_draft = Some((pt, String::new()));
            }
            Tool::Crop => {
                self.drag = Some(ActiveDrag::Cropping {
                    start: pt,
                    current: pt,
                });
                self.crop_draft = Some((pt.x as i32, pt.y as i32, 0, 0));
            }
            other => {
                let stroke = Stroke {
                    color: self.color,
                    thickness: self.thickness,
                };
                let mark = match other {
                    Tool::Pen => Annotation::pen(stroke, pt),
                    Tool::Line => Annotation::line(stroke, pt),
                    Tool::Arrow => Annotation::arrow(stroke, pt, self.arrow_head),
                    Tool::Rectangle => Annotation::rectangle(stroke, pt, self.filled),
                    Tool::Ellipse => Annotation::ellipse(stroke, pt, self.filled),
                    Tool::Marker => Annotation::marker(stroke, pt, 150),
                    Tool::Highlight => Annotation::highlight(self.color, pt),
                    Tool::Pixelate => Annotation::pixelate(pt, (self.thickness * 2.5) as u32),
                    Tool::Blur => Annotation::blur(pt, (self.thickness * 1.5) as u32),
                    Tool::Spotlight => Annotation::spotlight(pt),
                    Tool::Magnify => Annotation::magnify(stroke, pt, self.magnify_zoom),
                    Tool::Select | Tool::Step | Tool::Text | Tool::Crop => unreachable!(),
                };
                self.selected_index = None;
                self.drag = Some(ActiveDrag::Drawing(mark));
                self.rerender_composite();
            }
        }
        cx.notify();
    }

    fn on_canvas_mouse_move(
        &mut self,
        ev: &MouseMoveEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((lx, ly)) = self.panning {
            let nx = f32::from(ev.position.x);
            let ny = f32::from(ev.position.y);
            self.pan.0 = (self.pan.0 + (nx - lx)).clamp(-self.canvas_size.0, self.canvas_size.0);
            self.pan.1 = (self.pan.1 + (ny - ly)).clamp(-self.canvas_size.1, self.canvas_size.1);
            self.panning = Some((nx, ny));
            cx.notify();
            return;
        }
        if self.drag.is_none() {
            return;
        }
        let pt = self.window_to_image_point(f32::from(ev.position.x), f32::from(ev.position.y));
        match &mut self.drag {
            Some(ActiveDrag::Drawing(mark)) => {
                mark.extend(pt);
                self.rerender_composite();
            }
            Some(ActiveDrag::Moving {
                index,
                last_pt,
                total_dx,
                total_dy,
            }) => {
                let dx = pt.x - last_pt.x;
                let dy = pt.y - last_pt.y;
                *last_pt = pt;
                *total_dx += dx;
                *total_dy += dy;
                if let Some(m) = self.annotations.get_mut(*index) {
                    edit::translate(m, dx, dy);
                }
                self.rerender_composite();
            }
            Some(ActiveDrag::Cropping { start, current }) => {
                *current = pt;
                let r = Rect::from_corners(*start, *current);
                self.crop_draft = Some((
                    r.x.round() as i32,
                    r.y.round() as i32,
                    r.w.round() as i32,
                    r.h.round() as i32,
                ));
            }
            None => {}
        }
        cx.notify();
    }

    fn on_canvas_mouse_up(
        &mut self,
        _ev: &MouseUpEvent,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.panning.take().is_some() {
            cx.notify();
            return;
        }
        let Some(drag) = self.drag.take() else {
            return;
        };
        match drag {
            ActiveDrag::Drawing(mark) => {
                if !mark.is_degenerate() {
                    let idx = self.annotations.len();
                    self.annotations.push(mark.clone());
                    self.history.record(EditOp::Add {
                        index: idx,
                        annotation: mark,
                    });
                    self.selected_index = None;
                }
                self.rerender_composite();
            }
            ActiveDrag::Moving {
                index,
                total_dx,
                total_dy,
                ..
            } => {
                if total_dx.abs() > 0.5 || total_dy.abs() > 0.5 {
                    self.history.record(EditOp::Move {
                        index,
                        dx: total_dx,
                        dy: total_dy,
                    });
                }
            }
            ActiveDrag::Cropping { start, current } => {
                let r = Rect::from_corners(start, current);
                if r.w < 12.0 || r.h < 12.0 {
                    self.crop_draft = None;
                }
            }
        }
        cx.notify();
    }

    fn on_key_down(&mut self, ev: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        // Inline text draft consumes ALL keystrokes while open so shortcuts never fire mid-sentence.
        if let Some((_, ref mut draft)) = self.text_draft {
            match ev.keystroke.key.as_str() {
                "escape" => {
                    self.text_draft = None;
                    cx.notify();
                }
                "enter" if ev.keystroke.modifiers.shift => {
                    draft.push('\n');
                    cx.notify();
                }
                "enter" => {
                    self.commit_text_draft(cx);
                }
                "backspace" => {
                    draft.pop();
                    cx.notify();
                }
                _ => {
                    if let Some(ch) = &ev.keystroke.key_char {
                        if !ev.keystroke.modifiers.control && !ev.keystroke.modifiers.alt {
                            draft.push_str(ch);
                            cx.notify();
                        }
                    }
                }
            }
            return;
        }

        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;
        match ev.keystroke.key.as_str() {
            "z" if ctrl && shift => self.redo(cx),
            "z" if ctrl => self.undo(cx),
            "y" if ctrl => self.redo(cx),
            "c" if ctrl => self.copy_and_close(cx),
            "s" if ctrl => self.save_to_disk(cx),
            "p" if ctrl => self.pin_to_screen(cx),
            "=" | "+" if ctrl => self.step_zoom(0.15, cx),
            "-" if ctrl => self.step_zoom(-0.15, cx),
            "0" if ctrl => self.reset_zoom(cx),
            "delete" | "backspace" => self.delete_selected(cx),
            "enter" if self.crop_draft.is_some() => self.apply_crop_draft(cx),
            "escape" => {
                if self.crop_draft.is_some() {
                    self.crop_draft = None;
                    cx.notify();
                } else if self.selected_index.is_some() {
                    self.selected_index = None;
                    cx.notify();
                } else if self.confirm_close {
                    self.confirm_close = false;
                    cx.notify();
                } else {
                    self.request_close(false, cx);
                }
            }
            key if !ctrl && !ev.keystroke.modifiers.alt && key.len() == 1 => {
                if let Some(ch) = key.chars().next() {
                    if let Some(t) = Tool::from_key(ch) {
                        self.tool = t;
                        if t != Tool::Crop {
                            self.crop_draft = None;
                        }
                        if t != Tool::Select {
                            self.selected_index = None;
                        }
                        cx.notify();
                    }
                }
            }
            _ => {}
        }
    }

    // --------------------------------------------------------- Chrome Builders

    fn chrome_button(
        &self,
        id: &'static str,
        label: SharedString,
        glyph: Option<ActionGlyph>,
        primary: bool,
        disabled: bool,
        pal: &CapturePalette,
        cx: &mut Context<Self>,
        on_click: Box<dyn Fn(&mut Self, &mut Context<Self>) + 'static>,
    ) -> impl IntoElement {
        let key = SharedString::from(id);
        let hovered = !disabled && self.hovered_control.as_ref() == Some(&key);
        let kh = key.clone();
        let kl = key.clone();
        let fg = if disabled {
            pal.text_dim
        } else if primary {
            pal.primary_fg
        } else {
            pal.text
        };
        let icon_only = label.is_empty();
        div()
            .id(key)
            .h(px(26.0))
            .when(icon_only, |d| d.w(px(26.0)).justify_center())
            .when(!icon_only, |d| d.px(px(8.0)).gap(px(5.0)))
            .rounded(px(7.0))
            .when(!disabled, |d| d.cursor_pointer())
            .flex()
            .items_center()
            .bg(if primary {
                if hovered {
                    pal.primary_hover
                } else {
                    pal.primary_bg
                }
            } else if hovered {
                pal.control_hover
            } else {
                hsla(0.0, 0.0, 0.0, 0.0)
            })
            .text_size(px(12.0))
            .font_weight(if primary {
                FontWeight::SEMIBOLD
            } else {
                FontWeight::MEDIUM
            })
            .text_color(fg)
            .when(!disabled, |d| {
                d.on_hover(cx.listener(move |this, is_hovered, _, cx| {
                    guard("markup btn hover", || {
                        if *is_hovered {
                            this.hovered_control = Some(kh.clone());
                        } else if this.hovered_control.as_ref() == Some(&kl) {
                            this.hovered_control = None;
                        }
                        cx.notify();
                    });
                }))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, _, cx| {
                        guard("markup btn click", || on_click(this, cx));
                        cx.stop_propagation();
                    }),
                )
            })
            .when_some(glyph, |d, g| d.child(action_glyph(g, fg)))
            .when(!icon_only, |d| d.child(label))
    }

    fn render_titlebar(&self, pal: &CapturePalette, cx: &mut Context<Self>) -> impl IntoElement {
        let (w, h) = self.current_dimensions();
        let zoom_txt = format!("{}%", (self.zoom * 100.0).round() as i32);
        let zoom_key = SharedString::from("mk-zoom-reset");
        let zoom_hovered = self.hovered_control.as_ref() == Some(&zoom_key);
        let zkh = zoom_key.clone();
        let zkl = zoom_key.clone();

        div()
            .flex_none()
            .h(px(TITLEBAR_H))
            .w_full()
            .px(px(12.0))
            .bg(pal.surface)
            .border_b_1()
            .border_color(pal.border)
            .flex()
            .items_center()
            .gap(px(8.0))
            .child(
                // Left flex-1 cluster: Title + Dimensions + Clickable Zoom Reset + drag spacer
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(pal.text)
                            .child("Markup"),
                    )
                    .child(
                        div()
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .bg(pal.control)
                            .text_size(px(11.0))
                            .text_color(pal.text_muted)
                            .child(format!("{w} × {h}")),
                    )
                    .child(
                        div()
                            .id(zoom_key)
                            .px(px(7.0))
                            .py(px(2.0))
                            .rounded(px(5.0))
                            .cursor_pointer()
                            .bg(if zoom_hovered {
                                pal.control_hover
                            } else {
                                pal.control
                            })
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(if zoom_hovered {
                                pal.text
                            } else {
                                pal.text_muted
                            })
                            .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                                guard("markup zoom hover", || {
                                    if *is_hovered {
                                        this.hovered_control = Some(zkh.clone());
                                    } else if this.hovered_control.as_ref() == Some(&zkl) {
                                        this.hovered_control = None;
                                    }
                                    cx.notify();
                                });
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(|this, _, _, cx| {
                                    guard("markup zoom reset", || this.reset_zoom(cx));
                                    cx.stop_propagation();
                                }),
                            )
                            .child(zoom_txt),
                    ),
            )
            .child(
                // Center cluster locked dead-center above the Tool Dock: Undo / Redo / Clear
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(3.0))
                    .child(self.chrome_button(
                        "mk-undo",
                        SharedString::from("Undo"),
                        Some(ActionGlyph::Undo),
                        false,
                        !self.history.can_undo(),
                        pal,
                        cx,
                        Box::new(|this, cx| this.undo(cx)),
                    ))
                    .child(self.chrome_button(
                        "mk-redo",
                        SharedString::from("Redo"),
                        Some(ActionGlyph::Redo),
                        false,
                        !self.history.can_redo(),
                        pal,
                        cx,
                        Box::new(|this, cx| this.redo(cx)),
                    ))
                    .child(self.chrome_button(
                        "mk-clear",
                        SharedString::from("Clear"),
                        Some(ActionGlyph::Clear),
                        false,
                        self.annotations.is_empty(),
                        pal,
                        cx,
                        Box::new(|this, cx| this.clear_all(cx)),
                    )),
            )
            .child(
                // Right flex-1 cluster: drag spacer + OCR, Upload, Pin, Save, Primary Copy CTA, Divider, Close
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_end()
                    .gap(px(3.0))
                    .window_control_area(WindowControlArea::Drag)
                    .child(self.chrome_button(
                        "mk-ocr",
                        SharedString::from("OCR"),
                        Some(ActionGlyph::Ocr),
                        false,
                        self.busy,
                        pal,
                        cx,
                        Box::new(|this, cx| this.extract_ocr(cx)),
                    ))
                    .child(self.chrome_button(
                        "mk-upload",
                        SharedString::from("Upload"),
                        Some(ActionGlyph::Upload),
                        false,
                        self.busy,
                        pal,
                        cx,
                        Box::new(|this, cx| this.upload_image(cx)),
                    ))
                    .child(self.chrome_button(
                        "mk-pin",
                        SharedString::from("Pin"),
                        Some(ActionGlyph::Pin),
                        false,
                        self.busy,
                        pal,
                        cx,
                        Box::new(|this, cx| this.pin_to_screen(cx)),
                    ))
                    .child(self.chrome_button(
                        "mk-save",
                        SharedString::from("Save"),
                        Some(ActionGlyph::Save),
                        false,
                        self.busy,
                        pal,
                        cx,
                        Box::new(|this, cx| this.save_to_disk(cx)),
                    ))
                    .child(self.chrome_button(
                        "mk-copy",
                        SharedString::from("Copy"),
                        Some(ActionGlyph::Copy),
                        true,
                        self.busy,
                        pal,
                        cx,
                        Box::new(|this, cx| this.copy_and_close(cx)),
                    ))
                    .child(div().w(px(1.0)).h(px(16.0)).mx(px(3.0)).bg(pal.border))
                    .child(self.chrome_button(
                        "mk-close",
                        SharedString::from(""),
                        Some(ActionGlyph::Close),
                        false,
                        false,
                        pal,
                        cx,
                        Box::new(|this, cx| this.request_close(false, cx)),
                    )),
            )
    }

    fn render_tool_dock(&self, pal: &CapturePalette, cx: &mut Context<Self>) -> impl IntoElement {
        let mut strip = div()
            .flex()
            .items_center()
            .gap(px(3.0))
            .px(px(8.0))
            .py(px(5.0))
            .rounded(px(11.0))
            .bg(pal.surface_elevated)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, if pal.is_light { 0.12 } else { 0.40 }),
                offset: gpui_kit::point(px(0.0), px(4.0)),
                blur_radius: px(16.0),
                spread_radius: px(0.0),
                inset: false,
            }]);

        for (i, tool) in Tool::ALL.iter().copied().enumerate() {
            // Subtle grouping dividers: Select | Shapes/Draw | Text/Step | Redact/Focus | Crop.
            if matches!(i, 1 | 8 | 10 | 14) {
                strip = strip.child(div().w(px(1.0)).h(px(18.0)).mx(px(3.0)).bg(pal.border));
            }
            let active = self.tool == tool;
            let key = SharedString::from(format!("mk-tool-{}", tool.name()));
            let hovered = self.hovered_control.as_ref() == Some(&key);
            let kh = key.clone();
            let kl = key.clone();
            let fg = if active { pal.primary_fg } else { pal.text_muted };

            // Uniform 30x28 icon cells -> 0 px horizontal layout shift when switching tools.
            strip = strip.child(
                div()
                    .id(key)
                    .w(px(30.0))
                    .h(px(28.0))
                    .rounded(px(7.0))
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if active {
                        pal.primary_bg
                    } else if hovered {
                        pal.control_hover
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                        guard("markup tool hover", || {
                            if *is_hovered {
                                this.hovered_control = Some(kh.clone());
                                this.hovered_tool = Some(tool);
                            } else {
                                if this.hovered_control.as_ref() == Some(&kl) {
                                    this.hovered_control = None;
                                }
                                if this.hovered_tool == Some(tool) {
                                    this.hovered_tool = None;
                                }
                            }
                            cx.notify();
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            guard("markup tool click", || {
                                if this.text_draft.is_some() {
                                    this.commit_text_draft(cx);
                                }
                                this.tool = tool;
                                if tool != Tool::Crop {
                                    this.crop_draft = None;
                                }
                                if tool != Tool::Select {
                                    this.selected_index = None;
                                }
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }),
                    )
                    .child(tool_glyph(tool, fg)),
            );
        }

        // Fixed active-tool / hovered-tool label chip right beside the icon strip
        // so every tool name & hotkey stays discoverable with zero layout shift.
        let shown_tool = self.hovered_tool.unwrap_or(self.tool);
        strip = strip
            .child(div().w(px(1.0)).h(px(18.0)).mx(px(4.0)).bg(pal.border))
            .child(
                div()
                    .w(px(124.0))
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .bg(pal.control)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text_muted)
                    .child(shown_tool.label()),
            );

        div()
            .flex_none()
            .h(px(TOP_DOCK_H))
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .child(strip)
    }

    fn render_inspector_dock(
        &self,
        pal: &CapturePalette,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let palette = &PALETTES[self.palette_idx % PALETTES.len()];

        // 1. Swatches (with 1px contrast ring on every disc so near-black & near-white never vanish)
        let inner_ring = hsla(0.0, 0.0, if pal.is_light { 0.0 } else { 1.0 }, 0.22);
        let mut swatches = div().flex().items_center().gap(px(4.0));
        for (i, swatch) in palette.colors.iter().copied().enumerate() {
            let selected = self.color.r == swatch.r
                && self.color.g == swatch.g
                && self.color.b == swatch.b;
            let key = SharedString::from(format!("mk-swatch-{i}"));
            let hovered = self.hovered_control.as_ref() == Some(&key);
            let kh = key.clone();
            let kl = key.clone();
            let col = rgb(
                (u32::from(swatch.r) << 16)
                    | (u32::from(swatch.g) << 8)
                    | u32::from(swatch.b),
            );
            swatches = swatches.child(
                div()
                    .id(key)
                    .size(px(20.0))
                    .rounded(px(10.0))
                    .p(px(2.0))
                    .cursor_pointer()
                    .when(selected, |d| d.border_2().border_color(pal.focus_ring))
                    .when(!selected, |d| {
                        d.border_1().border_color(if hovered {
                            pal.border_strong
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                    })
                    .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                        guard("swatch hover", || {
                            if *is_hovered {
                                this.hovered_control = Some(kh.clone());
                            } else if this.hovered_control.as_ref() == Some(&kl) {
                                this.hovered_control = None;
                            }
                            cx.notify();
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            guard("swatch click", || {
                                this.color = swatch;
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }),
                    )
                    .child(
                        div()
                            .size_full()
                            .rounded(px(8.0))
                            .bg(col)
                            .border_1()
                            .border_color(inner_ring),
                    ),
            );
        }

        // 2. Stroke thickness segmented track
        let mut widths = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(px(8.0))
            .bg(pal.control);
        for w in STROKE_WIDTHS {
            let active = (self.thickness - w).abs() < 0.5;
            let key = SharedString::from(format!("mk-w-{}", w as u32));
            let kh = key.clone();
            let kl = key.clone();
            let hovered = self.hovered_control.as_ref() == Some(&key);
            widths = widths.child(
                div()
                    .id(key)
                    .px(px(6.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if active {
                        pal.primary_bg
                    } else if hovered {
                        pal.control_hover
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .text_size(px(11.0))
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
                        guard("width hover", || {
                            if *is_hovered {
                                this.hovered_control = Some(kh.clone());
                            } else if this.hovered_control.as_ref() == Some(&kl) {
                                this.hovered_control = None;
                            }
                            cx.notify();
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            guard("width click", || {
                                this.thickness = w;
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }),
                    )
                    .child(format!("{}px", w as u32)),
            );
        }

        // 3. Contextual option (ONLY rendered for tools that have contextual options)
        let has_ctx = matches!(
            self.tool,
            Tool::Arrow | Tool::Rectangle | Tool::Ellipse | Tool::Step | Tool::Magnify
        );
        let mut ctx_group = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(px(8.0))
            .bg(pal.control);
        match self.tool {
            Tool::Arrow => {
                for head in ArrowHead::ALL {
                    let active = self.arrow_head == head;
                    let key = SharedString::from(format!("mk-head-{}", head.label()));
                    let hovered = self.hovered_control.as_ref() == Some(&key);
                    let kh = key.clone();
                    let kl = key.clone();
                    ctx_group = ctx_group.child(
                        div()
                            .id(key)
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if active {
                                pal.primary_bg
                            } else if hovered {
                                pal.control_hover
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .text_size(px(11.0))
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
                                guard("head hover", || {
                                    if *is_hovered {
                                        this.hovered_control = Some(kh.clone());
                                    } else if this.hovered_control.as_ref() == Some(&kl) {
                                        this.hovered_control = None;
                                    }
                                    cx.notify();
                                });
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    guard("head click", || {
                                        this.arrow_head = head;
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                }),
                            )
                            .child(head.label()),
                    );
                }
            }
            Tool::Rectangle | Tool::Ellipse => {
                let key = SharedString::from("mk-fill-toggle");
                let hovered = self.hovered_control.as_ref() == Some(&key);
                let kh = key.clone();
                let kl = key.clone();
                ctx_group = ctx_group.child(
                    div()
                        .id(key)
                        .px(px(7.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .cursor_pointer()
                        .bg(if self.filled {
                            pal.primary_bg
                        } else if hovered {
                            pal.control_hover
                        } else {
                            hsla(0.0, 0.0, 0.0, 0.0)
                        })
                        .text_size(px(11.0))
                        .font_weight(if self.filled {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .text_color(if self.filled {
                            pal.primary_fg
                        } else {
                            pal.text_muted
                        })
                        .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                            guard("fill hover", || {
                                if *is_hovered {
                                    this.hovered_control = Some(kh.clone());
                                } else if this.hovered_control.as_ref() == Some(&kl) {
                                    this.hovered_control = None;
                                }
                                cx.notify();
                            });
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                guard("fill click", || {
                                    this.filled = !this.filled;
                                    cx.notify();
                                });
                                cx.stop_propagation();
                            }),
                        )
                        .child(if self.filled { "Filled" } else { "Outline" }),
                );
            }
            Tool::Step => {
                for shape in [
                    StepShape::Disc,
                    StepShape::Ringed,
                    StepShape::Square,
                    StepShape::Pin,
                    StepShape::Terminal,
                ] {
                    let active = self.step_shape == shape;
                    let key = SharedString::from(format!("mk-step-{}", shape.label()));
                    let hovered = self.hovered_control.as_ref() == Some(&key);
                    let kh = key.clone();
                    let kl = key.clone();
                    ctx_group = ctx_group.child(
                        div()
                            .id(key)
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if active {
                                pal.primary_bg
                            } else if hovered {
                                pal.control_hover
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .text_size(px(11.0))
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
                                guard("step shape hover", || {
                                    if *is_hovered {
                                        this.hovered_control = Some(kh.clone());
                                    } else if this.hovered_control.as_ref() == Some(&kl) {
                                        this.hovered_control = None;
                                    }
                                    cx.notify();
                                });
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    guard("step shape click", || {
                                        this.step_shape = shape;
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                }),
                            )
                            .child(shape.label()),
                    );
                }
            }
            Tool::Magnify => {
                for z in [2u32, 3, 4] {
                    let active = self.magnify_zoom == z;
                    let key = SharedString::from(format!("mk-mag-{z}"));
                    let hovered = self.hovered_control.as_ref() == Some(&key);
                    let kh = key.clone();
                    let kl = key.clone();
                    ctx_group = ctx_group.child(
                        div()
                            .id(key)
                            .px(px(6.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .cursor_pointer()
                            .bg(if active {
                                pal.primary_bg
                            } else if hovered {
                                pal.control_hover
                            } else {
                                hsla(0.0, 0.0, 0.0, 0.0)
                            })
                            .text_size(px(11.0))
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
                                guard("mag zoom hover", || {
                                    if *is_hovered {
                                        this.hovered_control = Some(kh.clone());
                                    } else if this.hovered_control.as_ref() == Some(&kl) {
                                        this.hovered_control = None;
                                    }
                                    cx.notify();
                                });
                            }))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    guard("mag zoom click", || {
                                        this.magnify_zoom = z;
                                        cx.notify();
                                    });
                                    cx.stop_propagation();
                                }),
                            )
                            .child(format!("{z}x")),
                    );
                }
            }
            _ => {}
        }

        // 4. Output Frame segmented switcher (`Plain / Border / Shadow`)
        let mut frames = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .p(px(2.0))
            .rounded(px(8.0))
            .bg(pal.control);
        for f in OutputFrame::ALL {
            let active = self.frame == f;
            let key = SharedString::from(format!("mk-frame-{}", f.label()));
            let hovered = self.hovered_control.as_ref() == Some(&key);
            let kh = key.clone();
            let kl = key.clone();
            frames = frames.child(
                div()
                    .id(key)
                    .px(px(7.0))
                    .py(px(3.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if active {
                        pal.primary_bg
                    } else if hovered {
                        pal.control_hover
                    } else {
                        hsla(0.0, 0.0, 0.0, 0.0)
                    })
                    .text_size(px(11.0))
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
                        guard("frame hover", || {
                            if *is_hovered {
                                this.hovered_control = Some(kh.clone());
                            } else if this.hovered_control.as_ref() == Some(&kl) {
                                this.hovered_control = None;
                            }
                            cx.notify();
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, _, _, cx| {
                            guard("frame click", || this.set_frame(f, cx));
                            cx.stop_propagation();
                        }),
                    )
                    .child(f.label()),
            );
        }

        let pal_key = SharedString::from("mk-palette-cycle");
        let pal_hovered = self.hovered_control.as_ref() == Some(&pal_key);
        let pkh = pal_key.clone();
        let pkl = pal_key.clone();

        let mut bar = div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(12.0))
            .bg(pal.surface_elevated)
            .border_1()
            .border_color(pal.border_strong)
            .shadow(vec![BoxShadow {
                color: hsla(0.0, 0.0, 0.0, if pal.is_light { 0.12 } else { 0.40 }),
                offset: gpui_kit::point(px(0.0), px(4.0)),
                blur_radius: px(16.0),
                spread_radius: px(0.0),
                inset: false,
            }])
            .child(
                div()
                    .id(pal_key)
                    .px(px(7.0))
                    .py(px(4.0))
                    .rounded(px(6.0))
                    .cursor_pointer()
                    .bg(if pal_hovered {
                        pal.control_hover
                    } else {
                        pal.control
                    })
                    .text_size(px(11.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(pal.text_muted)
                    .on_hover(cx.listener(move |this, is_hovered, _, cx| {
                        guard("palette hover", || {
                            if *is_hovered {
                                this.hovered_control = Some(pkh.clone());
                            } else if this.hovered_control.as_ref() == Some(&pkl) {
                                this.hovered_control = None;
                            }
                            cx.notify();
                        });
                    }))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            guard("palette cycle", || {
                                this.palette_idx = (this.palette_idx + 1) % PALETTES.len();
                                cx.notify();
                            });
                            cx.stop_propagation();
                        }),
                    )
                    .child(palette.name),
            )
            .child(swatches)
            .child(div().w(px(1.0)).h(px(18.0)).bg(pal.border))
            .child(widths);

        if has_ctx {
            bar = bar
                .child(div().w(px(1.0)).h(px(18.0)).bg(pal.border))
                .child(ctx_group);
        }

        bar = bar
            .child(div().w(px(1.0)).h(px(18.0)).bg(pal.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.0))
                    .child(
                        div()
                            .text_size(px(11.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(pal.text_muted)
                            .child("Frame"),
                    )
                    .child(frames),
            );

        div()
            .flex_none()
            .h(px(BOTTOM_DOCK_H))
            .w_full()
            .px(px(12.0))
            .flex()
            .items_center()
            .justify_center()
            .child(bar)
    }
}

impl Focusable for MarkupView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for MarkupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        guard("markup studio render", || {
        self.flush_stale_images(window, cx);
        let vp = window.viewport_size();
        let vw = f32::from(vp.width).max(600.0);
        let vh = f32::from(vp.height).max(400.0);
        self.canvas_origin = (0.0, TITLEBAR_H + TOP_DOCK_H);
        self.canvas_size = (vw, (vh - TITLEBAR_H - TOP_DOCK_H - BOTTOM_DOCK_H).max(160.0));

        let pal = CapturePalette::of(self.look);
        let body_font = theme::typeface(self.look.font, self.loaded).family;
        let (dx, dy, dw, dh, _) = self.image_layout();

        let mut canvas_area = div()
            .id("markup-canvas-area")
            .relative()
            .flex_1()
            .w_full()
            .overflow_hidden()
            .bg(pal.studio_bg)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev, window, cx| {
                    guard("markup canvas down", || this.on_canvas_mouse_down(ev, window, cx));
                }),
            )
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(|this, ev, window, cx| {
                    guard("markup canvas pan down", || this.on_canvas_mouse_down(ev, window, cx));
                }),
            )
            .on_mouse_move(cx.listener(|this, ev, window, cx| {
                guard("markup canvas move", || this.on_canvas_mouse_move(ev, window, cx));
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, ev, window, cx| {
                    guard("markup canvas up", || this.on_canvas_mouse_up(ev, window, cx));
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, ev, window, cx| {
                    guard("markup canvas up out", || this.on_canvas_mouse_up(ev, window, cx));
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, ev, window, cx| {
                    guard("markup canvas pan up", || this.on_canvas_mouse_up(ev, window, cx));
                }),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(|this, ev, window, cx| {
                    guard("markup canvas pan up out", || {
                        this.on_canvas_mouse_up(ev, window, cx)
                    });
                }),
            )
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                guard("markup zoom wheel", || {
                    let dy = f32::from(ev.delta.pixel_delta(px(36.0)).y);
                    this.step_zoom(if dy > 0.0 { 0.1 } else { -0.1 }, cx);
                });
            }));

        if let Some(image) = &self.rendered_image {
            let mut img_box = div()
                .absolute()
                .left(px(dx))
                .top(px(dy))
                .w(px(dw))
                .h(px(dh))
                .rounded(px(4.0))
                .child(img(image.clone()).size_full().object_fit(ObjectFit::Fill));
            // Do not double-stack a GPUI BoxShadow when the rasterized OutputFrame::Shadow already bakes a shadow.
            if self.frame != OutputFrame::Shadow {
                img_box = img_box.shadow(vec![BoxShadow {
                    color: hsla(0.0, 0.0, 0.0, if pal.is_light { 0.14 } else { 0.50 }),
                    offset: gpui_kit::point(px(0.0), px(10.0)),
                    blur_radius: px(28.0),
                    spread_radius: px(0.0),
                    inset: false,
                }]);
            }
            canvas_area = canvas_area.child(img_box);
        }

        // Selected annotation dashed outline in Select mode.
        if self.tool == Tool::Select {
            if let Some(idx) = self.selected_index {
                if let Some(ann) = self.annotations.get(idx) {
                    let b = edit::bounds(ann);
                    let (rx, ry, rw, rh) = self.image_to_canvas_rect(b);
                    canvas_area = canvas_area.child(
                        div()
                            .absolute()
                            .left(px(rx - 4.0))
                            .top(px(ry - 4.0))
                            .w(px((rw + 8.0).max(16.0)))
                            .h(px((rh + 8.0).max(16.0)))
                            .rounded(px(4.0))
                            .border_2()
                            .border_color(pal.focus_ring),
                    );
                }
            }
        }

        // Crop draft box: 4 dark exterior scrim panels over the image, clean interior, 4 corner brackets, floating Apply/Cancel bar.
        if let Some((cx0, cy0, cw, ch)) = self.crop_draft {
            let (rx, ry, rw, rh) = self.image_to_canvas_rect(Rect {
                x: cx0 as f32,
                y: cy0 as f32,
                w: cw as f32,
                h: ch as f32,
            });
            let rw = rw.max(4.0);
            let rh = rh.max(4.0);
            let crop_scrim = hsla(0.0, 0.0, 0.0, 0.56);
            let top_h = (ry - dy).clamp(0.0, dh);
            let bot_y = (ry + rh).clamp(dy, dy + dh);
            let bot_h = ((dy + dh) - bot_y).max(0.0);
            let left_w = (rx - dx).clamp(0.0, dw);
            let right_x = (rx + rw).clamp(dx, dx + dw);
            let right_w = ((dx + dw) - right_x).max(0.0);

            canvas_area = canvas_area
                // Exterior dark scrim panels (cropped-out region dims; kept region stays crystal clear)
                .child(div().absolute().left(px(dx)).top(px(dy)).w(px(dw)).h(px(top_h)).bg(crop_scrim))
                .child(div().absolute().left(px(dx)).top(px(bot_y)).w(px(dw)).h(px(bot_h)).bg(crop_scrim))
                .child(div().absolute().left(px(dx)).top(px(ry)).w(px(left_w)).h(px(rh)).bg(crop_scrim))
                .child(div().absolute().left(px(right_x)).top(px(ry)).w(px(right_w)).h(px(rh)).bg(crop_scrim))
                // Crisp 1.5px white border
                .child(
                    div()
                        .absolute()
                        .left(px(rx))
                        .top(px(ry))
                        .w(px(rw))
                        .h(px(rh))
                        .border_2()
                        .border_color(rgb(0xFFFFFF)),
                )
                // 4 corner L-brackets
                .child(div().absolute().left(px(rx - 1.0)).top(px(ry - 1.0)).w(px(14.0)).h(px(3.0)).bg(rgb(0xFFFFFF)))
                .child(div().absolute().left(px(rx - 1.0)).top(px(ry - 1.0)).w(px(3.0)).h(px(14.0)).bg(rgb(0xFFFFFF)))
                .child(div().absolute().left(px(rx + rw - 13.0)).top(px(ry - 1.0)).w(px(14.0)).h(px(3.0)).bg(rgb(0xFFFFFF)))
                .child(div().absolute().left(px(rx + rw - 2.0)).top(px(ry - 1.0)).w(px(3.0)).h(px(14.0)).bg(rgb(0xFFFFFF)))
                .child(div().absolute().left(px(rx - 1.0)).top(px(ry + rh - 2.0)).w(px(14.0)).h(px(3.0)).bg(rgb(0xFFFFFF)))
                .child(div().absolute().left(px(rx - 1.0)).top(px(ry + rh - 13.0)).w(px(3.0)).h(px(14.0)).bg(rgb(0xFFFFFF)))
                .child(div().absolute().left(px(rx + rw - 13.0)).top(px(ry + rh - 2.0)).w(px(14.0)).h(px(3.0)).bg(rgb(0xFFFFFF)))
                .child(div().absolute().left(px(rx + rw - 2.0)).top(px(ry + rh - 13.0)).w(px(3.0)).h(px(14.0)).bg(rgb(0xFFFFFF)))
                .child(
                    div()
                        .absolute()
                        .left(px(rx.clamp(16.0, (vw - 260.0).max(16.0))))
                        .top(px((ry + rh + 10.0).min(self.canvas_size.1 - 46.0)))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(9.0))
                        .bg(pal.surface_elevated)
                        .border_1()
                        .border_color(pal.border_strong)
                        .shadow(vec![BoxShadow {
                            color: hsla(0.0, 0.0, 0.0, if pal.is_light { 0.16 } else { 0.45 }),
                            offset: gpui_kit::point(px(0.0), px(6.0)),
                            blur_radius: px(18.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                        .flex()
                        .items_center()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(pal.text_muted)
                                .child(format!("Crop {cw} × {ch}")),
                        )
                        .child(self.chrome_button(
                            "mk-crop-apply",
                            SharedString::from("Apply"),
                            None,
                            true,
                            false,
                            &pal,
                            cx,
                            Box::new(|this, cx| this.apply_crop_draft(cx)),
                        ))
                        .child(self.chrome_button(
                            "mk-crop-cancel",
                            SharedString::from("Cancel"),
                            None,
                            false,
                            false,
                            &pal,
                            cx,
                            Box::new(|this, cx| {
                                this.crop_draft = None;
                                cx.notify();
                            }),
                        )),
                );
        }

        // Inline Text draft floating pill.
        if let Some((pt, ref text)) = self.text_draft {
            let (rx, ry, _, _) = self.image_to_canvas_rect(Rect {
                x: pt.x,
                y: pt.y,
                w: 1.0,
                h: 1.0,
            });
            canvas_area = canvas_area.child(
                div()
                    .absolute()
                    .left(px(rx))
                    .top(px(ry))
                    .px(px(10.0))
                    .py(px(6.0))
                    .rounded(px(8.0))
                    .bg(pal.surface_elevated)
                    .border_2()
                    .border_color(pal.focus_ring)
                    .text_size(px(13.0))
                    .text_color(pal.text)
                    .child(if text.is_empty() {
                        SharedString::from("Type label, Enter to place...")
                    } else {
                        SharedString::from(format!("{text}|"))
                    }),
            );
        }

        // Unsaved close confirmation banner.
        if self.confirm_close {
            canvas_area = canvas_area.child(
                div()
                    .absolute()
                    .top(px(12.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(14.0))
                            .py(px(8.0))
                            .rounded(px(10.0))
                            .bg(pal.surface_elevated)
                            .border_1()
                            .border_color(pal.border_strong)
                            .flex()
                            .items_center()
                            .gap(px(10.0))
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(pal.text)
                                    .child("Discard annotations and close?"),
                            )
                            .child(self.chrome_button(
                                "mk-confirm-copy",
                                SharedString::from("Copy & Close"),
                                None,
                                true,
                                false,
                                &pal,
                                cx,
                                Box::new(|this, cx| this.copy_and_close(cx)),
                            ))
                            .child(self.chrome_button(
                                "mk-confirm-discard",
                                SharedString::from("Discard"),
                                None,
                                false,
                                false,
                                &pal,
                                cx,
                                Box::new(|this, cx| this.request_close(true, cx)),
                            )),
                    ),
            );
        } else if let Some(msg) = &self.status {
            canvas_area = canvas_area.child(
                div()
                    .absolute()
                    .bottom(px(12.0))
                    .left(px(0.0))
                    .right(px(0.0))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(px(12.0))
                            .py(px(5.0))
                            .rounded(px(8.0))
                            .bg(pal.surface_elevated)
                            .border_1()
                            .border_color(pal.border_strong)
                            .text_size(px(12.0))
                            .text_color(pal.text)
                            .child(msg.clone()),
                    ),
            );
        }

        div()
            .id("markup-window-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(pal.studio_bg)
            .font_family(body_font)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev, window, cx| {
                guard("markup key", || this.on_key_down(ev, window, cx));
            }))
            .child(self.render_titlebar(&pal, cx))
            .child(self.render_tool_dock(&pal, cx))
            .child(canvas_area)
            .child(self.render_inspector_dock(&pal, cx))
        })
    }
}

/// Opens the native 13-tool GPUI Markup studio window.
pub fn open_markup_window(
    core: Option<&'static flashrail_core::core::Core>,
    look: Look,
    loaded: Loaded,
    prefs: ScreenshotPrefs,
    base_png: Vec<u8>,
    editable: Option<EditableMarkup>,
    on_close: Option<Arc<dyn Fn(isize) + Send + Sync>>,
    cx: &mut App,
) -> Result<OpenedMarkup, String> {
    // Decode BEFORE creating the Win32 window so a corrupt PNG never leaks a hidden window.
    let base = decode_png_rgba(&base_png)?;

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(MARKUP_SIZE.0 as f32), px(MARKUP_SIZE.1 as f32)),
            cx,
        ))),
        titlebar: Some(TitlebarOptions {
            title: Some(MARKUP_WINDOW_TITLE.into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        kind: WindowKind::Normal,
        focus: true,
        show: false,
        is_movable: true,
        is_resizable: true,
        is_minimizable: true,
        window_background: WindowBackgroundAppearance::Opaque,
        ..Default::default()
    };

    let mut raw_hwnd: isize = 0;
    let close_for_view = on_close.clone();

    let handle = cx
        .open_window(options, |window, cx| {
            if let Ok(wh) = HasWindowHandle::window_handle(window) {
                if let RawWindowHandle::Win32(win32) = wh.as_raw() {
                    raw_hwnd = win32.hwnd.get();
                }
            }
            let view = cx.new(|cx| {
                let mut v = MarkupView::new_decoded(
                    core,
                    look,
                    loaded,
                    &prefs,
                    base_png,
                    base,
                    editable,
                    close_for_view,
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
                guard("markup close", || {
                    if let Some(v) = view_weak.upgrade() {
                        if v.read(cx).should_confirm_close() {
                            v.update(cx, |view, cx| {
                                view.confirm_close = true;
                                cx.notify();
                            });
                            return false;
                        }
                        v.update(cx, |view, cx| view.will_close(window, cx));
                    }
                    if let Some(cb) = &close_cb {
                        cb(raw_hwnd);
                    }
                    true
                })
            });
            view
        })
        .map_err(|e| format!("could not open markup window: {e}"))?;

    let view = handle
        .entity(cx)
        .map_err(|e| format!("markup view handle lost: {e}"))?;
    Ok(OpenedMarkup {
        window: handle.into(),
        view,
        hwnd: raw_hwnd,
    })
}
