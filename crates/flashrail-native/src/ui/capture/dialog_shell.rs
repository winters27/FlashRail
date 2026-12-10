//! Shared dialog chrome, surface canvas, and title-strip routing for the
//! Convert dialogs.
//!
//! Pure software model with zero OS window calls: [`DialogShell`] manages the
//! DPI plan, title strip (FlashRail mark, heading, Minimize and Close buttons),
//! glass light field (`Expression::PrimarySmall`), and sprite cache, while
//! [`Page`] renders body controls and returns the opaque and dense glass faces
//! presented by `aux_host::GlassHost`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use flashrail_core::display_map::to_device;

use crate::ui::capture::backdrop::look::base::{Expression, LightField};
use crate::ui::capture::backdrop::look::glass::{self, Faces, Opaque};
use crate::ui::capture::backdrop::look::paint::{self as lp, BoxSpec, Mask, Rgba, Sprite};
use crate::ui::capture::backdrop::look::spectral::snap;
use crate::ui::capture::backdrop::look::strip::stroke;
use crate::ui::capture::backdrop::look::widgets::{self, Key as WKey, Sprites, State};
use crate::ui::capture::backdrop::look::{self, text, Look};
use crate::ui::capture::chrome::Dpi;
use crate::ui::capture::pixels::{PixelWriter, Pixels, Scaled};
use crate::ui::capture::text_ui::{self as ui, Curve, Style, Weight};

/// `(x, y, width, height)` in a dialog body's logical pixels.
pub type Rect = (i32, i32, i32, i32);

/// Height of a dialog title strip in logical pixels.
pub const DIALOG_H: i32 = 44;

/// Shared Settings-group layout metrics used by both Convert forms.
pub const STACK_GAP: i32 = 20;
pub const GROUP_LABEL_H: i32 = 17;
pub const GROUP_LABEL_GAP: i32 = 8;
pub const ROW_H: i32 = 56;
pub const ROW_PAD_X: i32 = 18;

/// Slider value bubble dimensions.
pub const BUBBLE_H: i32 = 22;
pub const BUBBLE_GAP: i32 = 6;

const STRIP_BUTTON: (i32, i32) = (34, 30);

/// The glass expression used by both Convert dialogs: Primary, small light, no fringe.
const EXPRESSION: Expression = Expression::PrimarySmall;

/// Whether `p` falls in `r` (left and top edges in, right and bottom out).
pub fn inside(r: Rect, p: (i32, i32)) -> bool {
    let (x, y, w, h) = r;
    p.0 >= x && p.0 < x + w && p.1 >= y && p.1 < y + h
}

/// Intersection of two `(x, y, w, h)` rectangles, if non-empty.
pub fn meet(a: Rect, b: Rect) -> Option<Rect> {
    let (x0, y0) = (a.0.max(b.0), a.1.max(b.1));
    let (x1, y1) = ((a.0 + a.2).min(b.0 + b.2), (a.1 + a.3).min(b.1 + b.3));
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
}

/// Top-left corner that centers `size` on a screen at `origin` of `extent`,
/// never above or left of the screen when the window is larger.
pub fn centred(origin: (i32, i32), extent: (i32, i32), size: (i32, i32)) -> (i32, i32) {
    let x = origin.0 + (extent.0 - size.0) / 2;
    let y = origin.1 + (extent.1 - size.1) / 2;
    (x.max(origin.0), y.max(origin.1))
}

/// Text styles shared by both Convert dialogs.
pub fn group_style() -> Style {
    Style::new(13.0, Weight::SemiBold)
}

pub fn label_style() -> Style {
    Style::new(13.5, Weight::Medium)
}

pub fn sub_style() -> Style {
    Style::new(12.0, Weight::Regular)
}

pub fn button_style() -> Style {
    Style::new(13.0, Weight::SemiBold)
}

pub fn ghost_style() -> Style {
    Style::new(12.5, Weight::Medium)
}

pub fn status_style() -> Style {
    Style::new(12.5, Weight::Regular)
}

pub fn ghost_w(word: &str) -> i32 {
    ui::width(word, ghost_style()).ceil() as i32 + 24
}

/// Slider thumb interaction state.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Grip {
    #[default]
    Rest,
    Hot,
    Held,
}

/// Slider pill thumb size: 22x14 at rest, 24x16 while hovered or dragged.
pub fn thumb_size(grip: Grip) -> (i32, i32) {
    if grip == Grip::Rest {
        (22, 14)
    } else {
        (24, 16)
    }
}

/// Title-strip action buttons.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StripButton {
    Minimize,
    Close,
}

/// Where Minimize and Close sit in a strip `width` by `height`.
pub fn strip_buttons(width: i32, height: i32) -> [(StripButton, Rect); 2] {
    let y = (height - STRIP_BUTTON.1) / 2;
    let close_x = width - 10 - STRIP_BUTTON.0;
    [
        (
            StripButton::Minimize,
            (
                close_x - 2 - STRIP_BUTTON.0,
                y,
                STRIP_BUTTON.0,
                STRIP_BUTTON.1,
            ),
        ),
        (
            StripButton::Close,
            (close_x, y, STRIP_BUTTON.0, STRIP_BUTTON.1),
        ),
    ]
}

/// The strip button under `p`, if any.
pub fn strip_hit(width: i32, height: i32, p: (i32, i32)) -> Option<StripButton> {
    strip_buttons(width, height)
        .into_iter()
        .find(|(_, r)| inside(*r, p))
        .map(|(b, _)| b)
}

/// Cursor shapes requested by Convert dialogs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DialogCursor {
    #[default]
    Default,
    Pointer,
}

/// Raw host events routed into [`DialogShell`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DialogEvent {
    CloseRequested,
    Escape,
    PointerMoved(i32, i32),
    PointerLeft,
    LeftDown(i32, i32),
    LeftUp,
    DpiChanged {
        scale: f32,
        work: Option<(i32, i32, i32, i32)>,
    },
}

/// Reduced event delivered to a Convert form after [`DialogShell`] handles the title strip.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShellInput {
    Close,
    Moved { strip_changed: bool },
    Left { strip_changed: bool },
    Press,
    Release,
    Minimize,
    BeginDrag,
    Rescaled((u32, u32)),
    Nothing,
}

/// Pure dialog shell state: DPI plan, title-strip highlight, light field, and sprite cache.
pub struct DialogShell {
    dpi: Dpi,
    hot_strip: Option<StripButton>,
    heading: &'static str,
    spare: Vec<u32>,
    cache: Sprites,
    field: Option<Rc<LightField>>,
    /// Pointer in body logical coordinates: `(0, 0)` is just under the title strip.
    pub cursor: (i32, i32),
    glass: bool,
}

impl DialogShell {
    /// Creates a dialog shell whose body is `body` logical pixels (strip added on top).
    pub fn new(
        heading: &'static str,
        body: (u32, u32),
        scale: f64,
        work: Option<(i32, i32, i32, i32)>,
        glass: bool,
    ) -> Self {
        let logical = (body.0, body.1 + DIALOG_H as u32);
        let dpi = Dpi::plan(scale, logical, work);
        Self {
            dpi,
            hot_strip: None,
            heading,
            spare: Vec::new(),
            cache: Sprites::default(),
            field: None,
            cursor: (0, -DIALOG_H - 1),
            glass,
        }
    }

    pub fn dpi(&self) -> Dpi {
        self.dpi
    }

    pub fn device_size(&self) -> (u32, u32) {
        self.dpi.device()
    }

    pub fn logical_size(&self) -> (u32, u32) {
        self.dpi.logical()
    }

    pub fn hot_strip(&self) -> Option<StripButton> {
        self.hot_strip
    }

    /// Processes a raw host event: strip hover/minimize/close/drag are handled here;
    /// body events are returned to the dialog model.
    pub fn input(&mut self, event: DialogEvent) -> ShellInput {
        match event {
            DialogEvent::CloseRequested | DialogEvent::Escape => ShellInput::Close,
            DialogEvent::PointerLeft => {
                let strip_changed = self.hot_strip.take().is_some();
                ShellInput::Left { strip_changed }
            }
            DialogEvent::PointerMoved(dx, dy) => {
                let at = self.dpi.to_logical((f64::from(dx), f64::from(dy)));
                let now = strip_hit(self.dpi.logical().0 as i32, DIALOG_H, at);
                let strip_changed = now != self.hot_strip;
                self.hot_strip = now;
                self.cursor = (at.0, at.1 - DIALOG_H);
                ShellInput::Moved { strip_changed }
            }
            DialogEvent::LeftDown(dx, dy) => {
                let at = self.dpi.to_logical((f64::from(dx), f64::from(dy)));
                self.cursor = (at.0, at.1 - DIALOG_H);
                if self.cursor.1 >= 0 {
                    ShellInput::Press
                } else {
                    match strip_hit(self.dpi.logical().0 as i32, DIALOG_H, at) {
                        Some(StripButton::Close) => ShellInput::Close,
                        Some(StripButton::Minimize) => ShellInput::Minimize,
                        None => ShellInput::BeginDrag,
                    }
                }
            }
            DialogEvent::LeftUp => ShellInput::Release,
            DialogEvent::DpiChanged { scale, work } => {
                let before = self.dpi.s;
                let new_size = self.dpi.rescale(f64::from(scale), work);
                if (self.dpi.s - before).abs() > 1e-4 {
                    self.field = None;
                }
                ShellInput::Rescaled(new_size)
            }
        }
    }

    /// Begins a fresh frame sized `(width, height)` device pixels on glass.
    pub fn page(&mut self, width: u32, height: u32) -> Option<Page> {
        if width == 0 || height == 0 {
            return None;
        }
        let s = self.dpi.s;
        if !self
            .field
            .as_ref()
            .is_some_and(|f| f.fits(width, height, s, EXPRESSION))
        {
            self.field = Some(Rc::new(LightField::new(width, height, s, EXPRESSION)));
        }
        let field = self.field.clone()?;
        let px = std::mem::take(&mut self.spare);
        let mut cache = std::mem::take(&mut self.cache);
        cache.set_scale(s);
        let logical = self.dpi.logical();
        Some(Page::on_glass(
            px,
            (width as i32, height as i32),
            (logical.0 as i32, logical.1 as i32),
            s,
            look::current(),
            cache,
            field,
        ))
    }

    /// Draws the title strip onto `page`, applies premultiplied glass alpha into `out`,
    /// and retains the backing buffer and sprite cache for the next frame.
    pub fn present(&mut self, mut page: Page, out: &mut [u32]) {
        page.strip(self.heading, self.hot_strip);
        let fw = page.dev.w.max(1) as usize;
        let (opaque, dense) = page.faces_in_frame();
        let opacity = page.look.glass().opacity;
        let s = page.s;
        self.cache = std::mem::take(&mut page.cache);
        let n = out.len().min(page.dev.px.len());
        out[..n].copy_from_slice(&page.dev.px[..n]);
        let faces = Faces {
            opaque: &opaque,
            dense: &dense,
        };
        glass::present_at(&mut out[..n], fw, opacity, self.glass, faces, s);
        self.spare = page.dev.px;
    }
}

/// FlashRail's embedded 64 px logo averaged down to `round(size * k)` device pixels,
/// cached per `(size, scale)` on the UI thread.
fn brand_logo_at(size: u32, k: f32) -> Rc<Sprite> {
    thread_local! {
        static CACHE: RefCell<Vec<((u32, u32), Rc<Sprite>)>> = const { RefCell::new(Vec::new()) };
    }
    let key = (size, k.to_bits());
    CACHE.with(|cache| {
        if let Some((_, sp)) = cache.borrow().iter().find(|(at, _)| *at == key) {
            return sp.clone();
        }
        let raw = include_bytes!("../../../res/brand/png/icon-64.png");
        let src = image::load_from_memory(raw)
            .map(|i| i.to_rgba8())
            .unwrap_or_else(|_| image::RgbaImage::new(64, 64));
        let side = ((size as f32 * k).round().max(1.0)) as u32;
        let scaled = if src.dimensions() == (side, side) {
            src
        } else {
            averaged_rgba(&src, side, side)
        };
        let mut sp = Sprite::new(side as usize, side as usize, 0, 0);
        sp.k = k;
        for (i, p) in scaled.pixels().enumerate() {
            let a = f32::from(p[3]) / 255.0;
            sp.px[i] = [
                (f32::from(p[0]) / 255.0) * a,
                (f32::from(p[1]) / 255.0) * a,
                (f32::from(p[2]) / 255.0) * a,
                a,
            ];
        }
        let sp = Rc::new(sp.freeze());
        cache.borrow_mut().push((key, sp.clone()));
        sp
    })
}

fn averaged_rgba(src: &image::RgbaImage, dst_w: u32, dst_h: u32) -> image::RgbaImage {
    let (sw, sh) = src.dimensions();
    let mut out = image::RgbaImage::new(dst_w, dst_h);
    if sw == 0 || sh == 0 || dst_w == 0 || dst_h == 0 {
        return out;
    }
    let (nx, ny) = (sw as f32 / dst_w as f32, sh as f32 / dst_h as f32);
    for y in 0..dst_h {
        let (y0, y1) = (y as f32 * ny, (y + 1) as f32 * ny);
        for x in 0..dst_w {
            let (x0, x1) = (x as f32 * nx, (x + 1) as f32 * nx);
            let mut sum = [0.0f32; 4];
            let mut weight = 0.0f32;
            for sy in y0.floor() as u32..(y1.ceil() as u32).min(sh) {
                let wy = (y1.min(sy as f32 + 1.0) - y0.max(sy as f32)).max(0.0);
                for sx in x0.floor() as u32..(x1.ceil() as u32).min(sw) {
                    let wx = (x1.min(sx as f32 + 1.0) - x0.max(sx as f32)).max(0.0);
                    let w = wx * wy;
                    let p = src.get_pixel(sx, sy);
                    for c in 0..4 {
                        sum[c] += f32::from(p[c]) * w;
                    }
                    weight += w;
                }
            }
            if weight > 0.0 {
                out.put_pixel(
                    x,
                    y,
                    image::Rgba([
                        (sum[0] / weight).round().clamp(0.0, 255.0) as u8,
                        (sum[1] / weight).round().clamp(0.0, 255.0) as u8,
                        (sum[2] / weight).round().clamp(0.0, 255.0) as u8,
                        (sum[3] / weight).round().clamp(0.0, 255.0) as u8,
                    ]),
                );
            }
        }
    }
    out
}

/// Draws the dialog title strip across the top `height` logical pixels of `out`.
pub fn draw_strip(
    out: &mut dyn PixelWriter,
    cache: &mut Sprites,
    width: i32,
    height: i32,
    title: &str,
    look: Look,
    hot: Option<StripButton>,
) {
    let k = out.scale();
    let mark = brand_logo_at(22, k);
    let my = (height - 22) / 2;
    lp::blit(out, &mark, 18, my, 1.0);
    let style = Style::new(13.5, Weight::SemiBold);
    let base = height / 2 + (ui::ascent(style) * 0.36).round() as i32;
    ui::draw(
        out,
        18.0 + 22.0 + 10.0,
        base,
        title,
        style,
        text::PRIMARY,
        Curve::Light,
    );
    for (b, r) in strip_buttons(width, height) {
        if hot == Some(b) {
            let slab = widgets::sprite(cache, WKey::Slab { w: r.2, h: r.3 }, look);
            lp::blit(out, &slab, r.0, r.1, 1.0);
        }
        let mut m = Mask::new_at(12, 12, k);
        match b {
            StripButton::Minimize => stroke(&mut m, (2.0, 6.0), (10.0, 6.0), 1.4),
            StripButton::Close => {
                stroke(&mut m, (2.5, 2.5), (9.5, 9.5), 1.4);
                stroke(&mut m, (9.5, 2.5), (2.5, 9.5), 1.4);
            }
        }
        let mut icon = Sprite::new_like(&m, 0, 0);
        let color = if hot == Some(b) {
            text::PRIMARY
        } else {
            text::CAPTION
        };
        icon.paint(&m, &move |_, _| Rgba::hex(color));
        lp::blit(out, &icon, r.0 + (r.2 - 12) / 2, r.1 + (r.3 - 12) / 2, 1.0);
    }
}

/// A dialog frame being painted: the full window's `0x00RRGGBB` device pixels,
/// with `(0, 0)` of its [`PixelWriter`] positioned directly under the title strip.
pub struct Page {
    dev: Frame,
    s: f32,
    w: i32,
    h: i32,
    frame: (i32, i32),
    look: Look,
    cache: Sprites,
    opaque: Vec<Opaque>,
    dense: Vec<Opaque>,
    field: Rc<LightField>,
}

impl Page {
    fn on_glass(
        mut px: Vec<u32>,
        device: (i32, i32),
        frame: (i32, i32),
        s: f32,
        look: Look,
        cache: Sprites,
        field: Rc<LightField>,
    ) -> Page {
        let (fw, fh) = (device.0.max(0) as usize, device.1.max(0) as usize);
        px.clear();
        px.resize(fw * fh, 0);
        field.draw(&mut Pixels::new(&mut px, fw, fh), look.glass().tint);
        Page {
            dev: Frame::new(px, device.0.max(0), device.1.max(0)),
            s,
            w: frame.0,
            h: (frame.1 - DIALOG_H).max(0),
            frame,
            look,
            cache,
            opaque: Vec::new(),
            dense: Vec::new(),
            field,
        }
    }

    /// Creates an offscreen page at 1x scale for testing.
    pub fn offscreen(w: u32, h: u32, look: Look) -> Page {
        Page::offscreen_at(w, h, look, 1.0)
    }

    /// Creates an offscreen page at scale `s` for testing.
    pub fn offscreen_at(w: u32, h: u32, look: Look, s: f32) -> Page {
        let frame = (w as i32, h as i32 + DIALOG_H);
        let device = (to_device(frame.0 as f32, s), to_device(frame.1 as f32, s));
        let field = Rc::new(LightField::new(
            device.0 as u32,
            device.1 as u32,
            s,
            EXPRESSION,
        ));
        let mut cache = Sprites::default();
        cache.set_scale(s);
        Page::on_glass(Vec::new(), device, frame, s, look, cache, field)
    }

    fn body_origin(&self) -> (i32, i32) {
        (0, to_device(DIALOG_H as f32, self.s))
    }

    fn body(&mut self) -> Scaled<'_> {
        let (origin, size, s) = (self.body_origin(), (self.w, self.h), self.s);
        Scaled::at(&mut self.dev, s, origin, size)
    }

    /// Returns `(mismatched_sprites, logical_reads)` for scale-fidelity checks.
    pub fn counts(&self) -> (u64, u64) {
        (self.dev.mismatched.get(), self.dev.logical_reads.get())
    }

    /// Renders the strip and returns `(drawn_pixels, device_size)` for tests.
    pub fn finish_offscreen(
        mut self,
        heading: &str,
        hot: Option<StripButton>,
    ) -> (Vec<u32>, (usize, usize)) {
        self.strip(heading, hot);
        let size = (self.dev.w as usize, self.dev.h as usize);
        (self.dev.px, size)
    }

    pub fn look(&self) -> Look {
        self.look
    }

    fn strip(&mut self, heading: &str, hot: Option<StripButton>) {
        let (frame, s) = (self.frame, self.s);
        let mut out = Scaled::at(&mut self.dev, s, (0, 0), frame);
        draw_strip(
            &mut out,
            &mut self.cache,
            frame.0,
            DIALOG_H,
            heading,
            self.look,
            hot,
        );
        let (m, r) = out.counts();
        self.dev.mismatched.set(self.dev.mismatched.get() + m);
        self.dev.logical_reads.set(self.dev.logical_reads.get() + r);
    }

    pub fn faces_in_frame(&self) -> (Vec<Opaque>, Vec<Opaque>) {
        let shift = |v: &[Opaque]| {
            v.iter()
                .map(|&(x, y, w, h, r)| (x, y + DIALOG_H, w, h, r))
                .collect()
        };
        (shift(&self.opaque), shift(&self.dense))
    }

    pub fn blit(&mut self, key: WKey, x: i32, y: i32) {
        let s = widgets::sprite(&mut self.cache, key, self.look);
        lp::blit(self, &s, x, y, 1.0);
    }

    pub fn text(&mut self, x: i32, top: i32, s: &str, style: Style, color: u32) -> i32 {
        (x as f32 + ui::draw_top(self, x as f32, top, s, style, color, Curve::Light)).ceil() as i32
    }

    pub fn text_mid(&mut self, x: i32, r: Rect, s: &str, style: Style, color: u32) -> i32 {
        let top = r.1 + ((r.3 as f32 - ui::line_height(style)) / 2.0).round() as i32;
        self.text(x, top, s, style, color)
    }

    pub fn centered(&mut self, r: Rect, s: &str, style: Style, color: u32) {
        let w = ui::width(s, style);
        self.text_mid(
            (r.0 as f32 + (r.2 as f32 - w) / 2.0).round() as i32,
            r,
            s,
            style,
            color,
        );
    }

    pub fn button(&mut self, r: Rect, caption: &str, primary: bool, state: State) {
        if primary {
            self.blit(
                WKey::White {
                    w: r.2,
                    h: r.3,
                    state,
                },
                r.0,
                r.1,
            );
            let ink = self.look.scheme.on_white();
            let w = ui::width(caption, button_style());
            let top = r.1 + ((r.3 as f32 - ui::line_height(button_style())) / 2.0).round() as i32;
            ui::draw_top(
                self,
                (r.0 as f32 + (r.2 as f32 - w) / 2.0).round(),
                top,
                caption,
                button_style(),
                ink,
                Curve::Linear,
            );
        } else {
            self.blit(
                WKey::Ghost {
                    w: r.2,
                    h: r.3,
                    state,
                },
                r.0,
                r.1,
            );
            let ink = if state == State::Disabled {
                text::DISABLED_CONTROL
            } else {
                text::GHOST
            };
            self.centered(r, caption, ghost_style(), ink);
        }
        self.opaque
            .push((r.0, r.1, r.2, r.3, snap::radius::CONTROL));
    }

    #[allow(clippy::too_many_arguments)]
    pub fn slider(
        &mut self,
        track: Rect,
        share: f32,
        fade: f32,
        grip: Grip,
        value: &str,
        style: Style,
        room: (i32, i32),
    ) {
        const H: i32 = 4;
        let (tx, ty, tw, th) = track;
        if tw <= 0 {
            return;
        }
        let y = ty + (th - H) / 2;
        let k = self.s;
        let line = Rgba::white(0.14);
        lp::blit(
            self,
            &BoxSpec::new(tw as f32, H as f32, H as f32 / 2.0, line, line)
                .at(k)
                .render(),
            tx,
            y,
            fade,
        );
        let cx = tx + ((tw - 1) as f32 * share.clamp(0.0, 1.0)).round() as i32;
        let fill = Rgba::hex(text::PRIMARY);
        let len = (cx - tx + 1).max(H);
        lp::blit(
            self,
            &BoxSpec::new(len as f32, H as f32, H as f32 / 2.0, fill, fill)
                .at(k)
                .render(),
            tx,
            y,
            fade,
        );
        let (w, h) = thumb_size(grip);
        let state = if grip == Grip::Rest {
            State::Rest
        } else {
            State::Hover
        };
        let thumb = (cx - w / 2, ty + th / 2 - h / 2);
        let s = widgets::sprite(&mut self.cache, WKey::White { w, h, state }, self.look);
        lp::blit(self, &s, thumb.0, thumb.1, fade);
        if fade >= 1.0 {
            self.opaque
                .push((thumb.0, thumb.1, w, h, snap::radius::CONTROL));
        }
        if grip == Grip::Held {
            let ww = ui::width(value, style).ceil() as i32;
            let bw = ww + 18;
            let bx = (cx - bw / 2).clamp(room.0, (room.1 - bw).max(room.0));
            let by = thumb.1 - BUBBLE_GAP - BUBBLE_H;
            lp::blit(self, &widgets::value_bubble(bw, BUBBLE_H, k), bx, by, 1.0);
            self.text_mid(
                bx + (bw - ww) / 2,
                (bx, by, bw, BUBBLE_H),
                value,
                style,
                text::PRIMARY,
            );
            self.opaque
                .push((bx, by, bw, BUBBLE_H, BUBBLE_H as f32 / 2.0));
        }
    }

    pub fn group(&mut self, tile: Rect, title: &str) {
        let tint = self.look.glass().tint;
        let (field, frame, s) = (self.field.clone(), self.frame, self.s);
        let mut whole = Scaled::at(&mut self.dev, s, (0, 0), frame);
        field.draw_smooth(
            &mut whole,
            tint,
            (tile.0, tile.1 + DIALOG_H, tile.2, tile.3),
        );
        if !title.is_empty() {
            let top = tile.1 - GROUP_LABEL_H - GROUP_LABEL_GAP;
            self.text(tile.0 + ROW_PAD_X, top, title, group_style(), text::PRIMARY);
        }
        self.blit(
            WKey::Tile {
                w: tile.2,
                h: tile.3,
                on: tint,
            },
            tile.0,
            tile.1,
        );
        if let Some(r) = meet(tile, (0, 0, self.w, self.h)) {
            self.dense.push((r.0, r.1, r.2, r.3, look::radius::TILE));
        }
        let rows = (tile.3 - 1) / (ROW_H + 1);
        for i in 1..rows {
            let row_y = tile.1 + 1 + i * (ROW_H + 1);
            look::lighten(self, tile.0 + 1, row_y - 1, tile.2 - 2, 1, 0.055);
        }
    }

    pub fn row_words(&mut self, r: Rect, label: &str, helper: Option<(&str, u32)>, dimmed: bool) {
        let ls = label_style();
        let lh = ui::line_height(ls).round() as i32;
        let (x, mid) = (r.0 + ROW_PAD_X, r.1 + r.3 / 2);
        let top = if helper.is_some() {
            mid - (lh + 2 + 16) / 2
        } else {
            mid - lh / 2
        };
        self.text(
            x,
            top,
            label,
            ls,
            if dimmed { text::HINT } else { text::PRIMARY },
        );
        if let Some((words, ink)) = helper {
            self.text(
                x,
                top + lh + 2,
                words,
                sub_style(),
                if dimmed { text::HINT } else { ink },
            );
        }
    }

    pub fn segmented(
        &mut self,
        right: i32,
        mid: i32,
        words: &[&str],
        picked: usize,
        active_idx: Option<usize>,
        off: bool,
    ) -> Vec<Rect> {
        const DIMMED_UNSELECTED_INK: u32 = 0x6E6E76;
        let (look, mut cache) = (self.look, std::mem::take(&mut self.cache));
        let fade = if off { widgets::DIM } else { 1.0 };
        let (well, segs) = widgets::segment_rects(words, right, mid);
        lp::blit(
            self,
            &widgets::sprite(
                &mut cache,
                WKey::Track {
                    w: well.2,
                    h: 34,
                },
                look,
            ),
            well.0,
            well.1,
            fade,
        );
        let style = widgets::segment_style();
        for (i, (r, word)) in segs.iter().zip(words).enumerate() {
            let is_picked = i == picked;
            if is_picked {
                lp::blit(
                    self,
                    &widgets::sprite(
                        &mut cache,
                        WKey::Segment { w: r.2, h: r.3 },
                        look,
                    ),
                    r.0,
                    r.1,
                    fade,
                );
            }
            let color = if off && is_picked {
                text::HINT
            } else if off {
                DIMMED_UNSELECTED_INK
            } else if is_picked || active_idx == Some(i) {
                text::PRIMARY
            } else {
                text::NAV_IDLE
            };
            let w = ui::width(word, style);
            let top = r.1 + ((r.3 as f32 - ui::line_height(style)) / 2.0).round() as i32;
            ui::draw_top(
                self,
                r.0 as f32 + ((r.2 as f32 - w) / 2.0).round(),
                top,
                word,
                style,
                color,
                Curve::Light,
            );
        }
        self.cache = cache;
        if let Some(r) = segs.get(picked).filter(|_| !off) {
            self.opaque
                .push((r.0, r.1, r.2, r.3, snap::radius::SEGMENT));
        }
        segs
    }
}

struct Frame {
    px: Vec<u32>,
    w: i32,
    h: i32,
    mismatched: Cell<u64>,
    logical_reads: Cell<u64>,
}

impl Frame {
    fn new(px: Vec<u32>, w: i32, h: i32) -> Frame {
        Frame {
            px,
            w,
            h,
            mismatched: Cell::new(0),
            logical_reads: Cell::new(0),
        }
    }
}

impl PixelWriter for Frame {
    fn size(&self) -> (i32, i32) {
        (self.w, self.h)
    }

    fn read(&self, x: i32, y: i32) -> u32 {
        self.px[(y * self.w + x) as usize]
    }

    fn put(&mut self, x: i32, y: i32, color: u32) {
        self.px[(y * self.w + x) as usize] = color & 0x00FF_FFFF;
    }

    fn fill_run(&mut self, x0: i32, x1: i32, y: i32, color: u32) {
        if y < 0 || y >= self.h {
            return;
        }
        let (a, b) = (x0.max(0), x1.min(self.w));
        if a >= b {
            return;
        }
        let row = (y * self.w) as usize;
        self.px[row + a as usize..row + b as usize].fill(color & 0x00FF_FFFF);
    }

    fn scale(&self) -> f32 {
        1.0
    }

    fn device(&mut self) -> Option<&mut dyn PixelWriter> {
        None
    }

    fn device_origin(&self) -> (i32, i32) {
        (0, 0)
    }

    fn device_clip(&self) -> (i32, i32, i32, i32) {
        (0, 0, self.w, self.h)
    }

    fn mismatch(&self) {
        self.mismatched.set(self.mismatched.get() + 1);
    }
}

impl PixelWriter for Page {
    fn size(&self) -> (i32, i32) {
        (self.w, self.h)
    }

    fn read(&self, x: i32, y: i32) -> u32 {
        if self.s != 1.0 {
            self.dev.logical_reads.set(self.dev.logical_reads.get() + 1);
        }
        let (o, s) = (self.body_origin(), self.s);
        let d = |v: i32| to_device(v as f32, s);
        self.dev.read(
            (o.0 + d(x)).clamp(0, (self.dev.w - 1).max(0)),
            (o.1 + d(y)).clamp(0, (self.dev.h - 1).max(0)),
        )
    }

    fn put(&mut self, x: i32, y: i32, color: u32) {
        self.body().put(x, y, color);
    }

    fn fill_run(&mut self, x0: i32, x1: i32, y: i32, color: u32) {
        self.body().fill_run(x0, x1, y, color);
    }

    fn scale(&self) -> f32 {
        self.s
    }

    fn device(&mut self) -> Option<&mut dyn PixelWriter> {
        Some(&mut self.dev)
    }

    fn device_origin(&self) -> (i32, i32) {
        self.body_origin()
    }

    fn device_clip(&self) -> (i32, i32, i32, i32) {
        let o = self.body_origin();
        (0, o.1, self.dev.w, (self.dev.h - o.1).max(0))
    }

    fn mismatch(&self) {
        self.dev.mismatch();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_window_is_centred_and_kept_on_screen() {
        assert_eq!(centred((0, 0), (1920, 1080), (480, 312)), (720, 384));
        assert_eq!(centred((-1280, 0), (1280, 1024), (280, 200)), (-780, 412));
        assert_eq!(centred((100, 50), (400, 300), (800, 600)), (100, 50));
    }

    #[test]
    fn inside_counts_the_top_left_edges_only() {
        let r = (10, 20, 5, 4);
        assert!(inside(r, (10, 20)));
        assert!(inside(r, (14, 23)));
        assert!(!inside(r, (15, 20)));
        assert!(!inside(r, (10, 24)));
        assert!(!inside(r, (9, 21)));
    }

    #[test]
    fn the_buttons_sit_at_the_right_and_are_hit_where_drawn() {
        let [(_, min), (_, close)] = strip_buttons(720, DIALOG_H);
        assert_eq!(close, (720 - 10 - 34, 7, 34, 30));
        assert_eq!(min.0 + min.2 + 2, close.0);
        assert_eq!(
            strip_hit(720, DIALOG_H, (close.0 + 5, 20)),
            Some(StripButton::Close)
        );
        assert_eq!(
            strip_hit(720, DIALOG_H, (min.0 + 1, 12)),
            Some(StripButton::Minimize)
        );
        assert_eq!(strip_hit(720, DIALOG_H, (100, 20)), None);
    }

    #[test]
    fn the_body_lies_under_the_strip() {
        let mut page = Page::offscreen(100, 40, Look::EDITOR);
        page.put(3, 0, 0x00AB_CDEF);
        assert_eq!(page.dev.px[DIALOG_H as usize * 100 + 3], 0x00AB_CDEF);

        let mut big = Page::offscreen_at(100, 40, Look::EDITOR, 1.5);
        big.put(3, 0, 0x00AB_CDEF);
        assert_eq!((big.dev.w, big.dev.h), (150, 126));
        let at = |x: usize, y: usize| big.dev.px[y * 150 + x];
        assert!(at(5, 66) == 0x00AB_CDEF && at(4, 66) != 0x00AB_CDEF && at(5, 65) != 0x00AB_CDEF);

        assert_eq!(page.size(), (100, 40));
        page.button((10, 5, 30, 20), "Go", false, State::Rest);
        page.group((4, 30, 92, 20), "");
        assert_eq!(
            page.faces_in_frame(),
            (
                vec![(10, 5 + DIALOG_H, 30, 20, snap::radius::CONTROL)],
                vec![(4, 30 + DIALOG_H, 92, 10, look::radius::TILE)],
            )
        );
    }

    #[test]
    fn shell_routes_strip_drag_minimize_close_and_body_clicks() {
        let mut shell = DialogShell::new("Convert image", (720, 377), 1.0, None, true);
        assert_eq!(shell.device_size(), (720, 377 + DIALOG_H as u32));

        let [(_, min), (_, close)] = strip_buttons(720, DIALOG_H);
        assert_eq!(
            shell.input(DialogEvent::PointerMoved(close.0 + 4, close.1 + 4)),
            ShellInput::Moved {
                strip_changed: true
            }
        );
        assert_eq!(shell.hot_strip(), Some(StripButton::Close));
        assert_eq!(
            shell.input(DialogEvent::LeftDown(close.0 + 4, close.1 + 4)),
            ShellInput::Close
        );
        assert_eq!(
            shell.input(DialogEvent::LeftDown(min.0 + 4, min.1 + 4)),
            ShellInput::Minimize
        );
        assert_eq!(
            shell.input(DialogEvent::LeftDown(120, 12)),
            ShellInput::BeginDrag
        );
        assert_eq!(
            shell.input(DialogEvent::LeftDown(120, DIALOG_H + 10)),
            ShellInput::Press
        );
        assert_eq!(shell.cursor, (120, 10));
        assert_eq!(
            shell.input(DialogEvent::PointerLeft),
            ShellInput::Left {
                strip_changed: true
            }
        );
        assert_eq!(shell.hot_strip(), None);
        assert_eq!(shell.input(DialogEvent::Escape), ShellInput::Close);
    }
}
