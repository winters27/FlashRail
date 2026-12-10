//! Pinned images: pure model and software renderer for floating always-on-top
//! screenshot windows.
//!
//! Choosing Pin in the editor hands the cropped bitmap (and, when annotated,
//! the clean base picture plus its live annotations) here. Dragging with the
//! left button moves the window; hovering reveals a quiet top-right pill with
//! Edit, Copy and Close; double-clicking or pressing E / Enter unpins the image
//! back into the editor at its current spot; Ctrl+C copies the bitmap; Esc,
//! right click, middle click or Close dismisses it.

use std::time::{Duration, Instant};

use flashrail_core::display_map::{sample_index, sanitize_scale, to_device};
use flashrail_core::markup::{Annotation, Tool};
use image::{ImageBuffer, Rgba};

use crate::ui::capture::backdrop::look::{paint as lp, spectral as sp, text};
pub use crate::ui::capture::editor::{PinEditable, PinPayload};
use crate::ui::capture::icons::{render_icon, IconKind};
use crate::ui::capture::pixels::{mix, Pixels};

pub type Bitmap = ImageBuffer<Rgba<u8>, Vec<u8>>;
pub type Rect = (i32, i32, i32, i32);

/// Near-black background shown when a pin holds an empty bitmap.
pub const EMPTY_FILL: u32 = 0x0010_1014;
/// Maximum elapsed time between two left presses to count as a double-click.
pub const DOUBLE_CLICK_TIME: Duration = Duration::from_millis(350);
/// Maximum pointer drift in pixels between two left presses for a double-click.
pub const DOUBLE_CLICK_PX: i32 = 8;

/// What the host should do after a pin handles one input event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinAction {
    Stay,
    Close,
    Edit,
    Copy,
}

/// Interactive buttons inside the top-right hover pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinBtn {
    Edit,
    Copy,
    Close,
}

impl PinBtn {
    pub const ALL: [PinBtn; 3] = [PinBtn::Edit, PinBtn::Copy, PinBtn::Close];

    pub fn icon(self) -> IconKind {
        match self {
            PinBtn::Edit => IconKind::Tool(Tool::Pen),
            PinBtn::Copy => IconKind::Copy,
            PinBtn::Close => IconKind::Close,
        }
    }
}

/// Cursor shape requested by the pin surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinCursor {
    Move,
    Pointer,
}

/// Mouse button pressed on a pin window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinMouseButton {
    Left,
    Right,
    Middle,
}

/// Logical key pressed while a pin window has focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinKey {
    Escape,
    Enter,
    Char(char),
}

/// Active modifier keys for a pin key press.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PinMods {
    pub control: bool,
    pub alt: bool,
    pub shift: bool,
}

/// Window events routed into the pure [`PinView`] state machine.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PinEvent {
    CloseRequested,
    CursorMoved(i32, i32),
    CursorLeft,
    MousePressed {
        button: PinMouseButton,
        at: (i32, i32),
        now: Instant,
    },
    KeyPressed {
        key: PinKey,
        mods: PinMods,
    },
    ScaleChanged(f32),
    Redraw,
}

/// Outcome of processing one [`PinEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PinStep {
    pub action: PinAction,
    pub cursor: PinCursor,
    pub repaint: bool,
    pub begin_drag: bool,
}

/// Pure state and pixel renderer for one pinned screenshot window.
pub struct PinView {
    bitmap: Bitmap,
    source: Option<Box<PinEditable>>,
    scale: f32,
    hovered: bool,
    cursor: (i32, i32),
    hot: Option<PinBtn>,
    last_left_press: Option<(Instant, (i32, i32))>,
}

impl PinView {
    pub fn new(payload: PinPayload, scale: f32) -> Self {
        Self {
            bitmap: payload.rendered,
            source: payload.source,
            scale: sanitize_scale(scale),
            hovered: false,
            cursor: (0, 0),
            hot: None,
            last_left_press: None,
        }
    }

    /// Physical pixel dimensions of the pinned bitmap (locked across DPI changes).
    pub fn size(&self) -> (u32, u32) {
        self.bitmap.dimensions()
    }

    pub fn scale(&self) -> f32 {
        self.scale
    }

    pub fn bitmap(&self) -> &Bitmap {
        &self.bitmap
    }

    pub fn hovered(&self) -> bool {
        self.hovered
    }

    pub fn hot(&self) -> Option<PinBtn> {
        self.hot
    }

    pub fn has_editable(&self) -> bool {
        self.source.is_some()
    }

    pub fn cursor(&self) -> PinCursor {
        if self.hot.is_some() {
            PinCursor::Pointer
        } else {
            PinCursor::Move
        }
    }

    /// Replaces the displayed bitmap and optional editable source in place.
    pub fn replace_payload(&mut self, payload: PinPayload) {
        self.bitmap = payload.rendered;
        self.source = payload.source;
        self.last_left_press = None;
        self.hot = if self.hovered {
            self.hit_btn(self.cursor)
        } else {
            None
        };
    }

    /// Consumes the pin and returns the clean base image plus any live annotations
    /// to reopen in the editor.
    pub fn into_editable(self) -> (Bitmap, Vec<Annotation>) {
        match self.source {
            Some(src) => (src.base, src.ink),
            None => (self.bitmap, Vec::new()),
        }
    }

    /// Extracts the clean base image plus any live annotations without dropping
    /// the view (used by reference-counted Win32 hosts during unpin).
    pub fn take_editable(&mut self) -> (Bitmap, Vec<Annotation>) {
        match self.source.take() {
            Some(src) => (src.base, src.ink),
            None => (self.bitmap.clone(), Vec::new()),
        }
    }

    pub fn pill_layout(&self) -> Option<(Rect, [(PinBtn, Rect); 3])> {
        let (w, h) = self.bitmap.dimensions();
        pill_layout(w as i32, h as i32, self.scale)
    }

    pub fn hit_btn(&self, p: (i32, i32)) -> Option<PinBtn> {
        let (_, btns) = self.pill_layout()?;
        btns.into_iter().find(|(_, r)| inside(*r, p)).map(|(b, _)| b)
    }

    /// Handles one window event and returns the action, cursor, repaint, and drag request.
    pub fn handle_event(&mut self, event: PinEvent) -> PinStep {
        let mut step = PinStep {
            action: PinAction::Stay,
            cursor: self.cursor(),
            repaint: false,
            begin_drag: false,
        };
        match event {
            PinEvent::CloseRequested => {
                step.action = PinAction::Close;
            }
            PinEvent::KeyPressed { key, mods } => match key {
                PinKey::Escape => step.action = PinAction::Close,
                PinKey::Enter => step.action = PinAction::Edit,
                PinKey::Char(c)
                    if c.eq_ignore_ascii_case(&'e') && !mods.control && !mods.alt =>
                {
                    step.action = PinAction::Edit;
                }
                PinKey::Char(c) if c.eq_ignore_ascii_case(&'c') && mods.control => {
                    step.action = PinAction::Copy;
                }
                _ => {}
            },
            PinEvent::CursorMoved(x, y) => {
                let p = (x, y);
                self.cursor = p;
                let next_hot = self.hit_btn(p);
                let changed = !self.hovered || self.hot != next_hot;
                self.hovered = true;
                self.hot = next_hot;
                step.cursor = self.cursor();
                step.repaint = changed;
            }
            PinEvent::CursorLeft => {
                if self.hovered || self.hot.is_some() {
                    self.hovered = false;
                    self.hot = None;
                    step.cursor = PinCursor::Move;
                    step.repaint = true;
                }
            }
            PinEvent::MousePressed { button, at, now } => {
                self.cursor = at;
                match button {
                    PinMouseButton::Right | PinMouseButton::Middle => {
                        step.action = PinAction::Close;
                    }
                    PinMouseButton::Left => {
                        if let Some(btn) = self.hit_btn(at) {
                            self.last_left_press = None;
                            step.action = match btn {
                                PinBtn::Edit => PinAction::Edit,
                                PinBtn::Copy => PinAction::Copy,
                                PinBtn::Close => PinAction::Close,
                            };
                        } else if is_double_click(self.last_left_press, now, at) {
                            self.last_left_press = None;
                            step.action = PinAction::Edit;
                        } else {
                            self.last_left_press = Some((now, at));
                            step.begin_drag = true;
                        }
                    }
                }
            }
            PinEvent::ScaleChanged(next_scale) => {
                let s = sanitize_scale(next_scale);
                if (s - self.scale).abs() > 1e-3 {
                    self.scale = s;
                    if self.hovered {
                        self.hot = self.hit_btn(self.cursor);
                    }
                    step.cursor = self.cursor();
                    step.repaint = true;
                }
            }
            PinEvent::Redraw => {
                step.repaint = true;
            }
        }
        step
    }

    /// Renders this pin into a fresh `0x00RRGGBB` frame of `width` by `height`.
    pub fn render(&self, width: usize, height: usize) -> Vec<u32> {
        let mut frame = vec![0u32; width * height];
        self.paint_into(&mut frame, width, height);
        frame
    }

    /// Paints this pin's bitmap (and hover pill when hovered) into `frame`.
    pub fn paint_into(&self, frame: &mut [u32], width: usize, height: usize) {
        paint(&self.bitmap, frame, width, height);
        if self.hovered {
            paint_hover_pill(frame, width, height, self.scale, self.hot);
        }
    }
}

fn inside((x, y, w, h): Rect, (px, py): (i32, i32)) -> bool {
    px >= x && px < x + w && py >= y && py < y + h
}

pub fn is_double_click(
    prev: Option<(Instant, (i32, i32))>,
    now: Instant,
    at: (i32, i32),
) -> bool {
    let Some((t0, p0)) = prev else {
        return false;
    };
    now.duration_since(t0) <= DOUBLE_CLICK_TIME
        && (at.0 - p0.0).abs() <= DOUBLE_CLICK_PX
        && (at.1 - p0.1).abs() <= DOUBLE_CLICK_PX
}

/// Top-right hover pill geometry in device pixels: `(pill_rect, [(btn, btn_rect); 3])`.
/// Returns `None` when the pin is too small to hold the pill cleanly.
pub fn pill_layout(width: i32, height: i32, scale: f32) -> Option<(Rect, [(PinBtn, Rect); 3])> {
    let scale = sanitize_scale(scale);
    let d = |v: i32| to_device(v as f32, scale).max(1);
    let (btn_s, pad, gap, margin) = (d(26), d(4), d(2), d(8));
    let pw = 2 * pad + 3 * btn_s + 2 * gap;
    let ph = 2 * pad + btn_s;
    if width < pw + 2 * margin || height < ph + 2 * margin {
        return None;
    }
    let px = width - margin - pw;
    let py = margin;
    let pill = (px, py, pw, ph);
    let mut btns = [(PinBtn::Edit, (0, 0, 0, 0)); 3];
    for (i, b) in PinBtn::ALL.into_iter().enumerate() {
        let bx = px + pad + i as i32 * (btn_s + gap);
        btns[i] = (b, (bx, py + pad, btn_s, btn_s));
    }
    Some((pill, btns))
}

pub fn paint_hover_pill(
    frame: &mut [u32],
    width: usize,
    height: usize,
    scale: f32,
    hot: Option<PinBtn>,
) {
    let Some((pill, btns)) = pill_layout(width as i32, height as i32, scale) else {
        return;
    };
    let scale = sanitize_scale(scale);
    let radius = 8.0 * scale;
    let mut box_spec = lp::BoxSpec::new(
        pill.2 as f32,
        pill.3 as f32,
        radius,
        lp::Rgba::hexa(sp::snap::OVERLAY_TINT, 0.91),
        lp::Rgba::hexa(sp::snap::OVERLAY_TINT, 0.91),
    );
    box_spec.border = Some((lp::Rgba::hex(sp::BORDER), lp::Rgba::hex(sp::EDGE_LIT)));
    let mut sprite = box_spec.render();
    sprite.k = 1.0;
    lp::blit(
        &mut Pixels::new(frame, width, height),
        &sprite,
        pill.0,
        pill.1,
        1.0,
    );

    for (btn, r) in btns {
        let is_hot = hot == Some(btn);
        if is_hot {
            let mut hbox = lp::BoxSpec::new(
                r.2 as f32,
                r.3 as f32,
                5.0 * scale,
                lp::Rgba::white(0.14),
                lp::Rgba::white(0.14),
            );
            hbox.border = None;
            let mut hs = hbox.render();
            hs.k = 1.0;
            lp::blit(
                &mut Pixels::new(frame, width, height),
                &hs,
                r.0,
                r.1,
                1.0,
            );
        }
        let fg_rgb = if is_hot {
            text::PRIMARY
        } else {
            mix(text::SUBLINE, text::PRIMARY, 160)
        };
        let fg = [(fg_rgb >> 16) as u8, (fg_rgb >> 8) as u8, fg_rgb as u8, 255];
        render_icon(
            frame,
            width,
            height,
            r.0,
            r.1,
            r.0 + r.2,
            r.1 + r.3,
            btn.icon(),
            fg,
            None,
        );
    }
}

/// Fills `frame` (`width` by `height`, `0x00RRGGBB` pixels) with `bitmap` scaled
/// to fit. An empty bitmap paints [`EMPTY_FILL`].
pub fn paint(bitmap: &Bitmap, frame: &mut [u32], width: usize, height: usize) {
    let (src_w, src_h) = bitmap.dimensions();
    if src_w == 0 || src_h == 0 {
        frame.fill(EMPTY_FILL);
        return;
    }
    let pixels = bitmap.as_raw();
    let src_stride = src_w as usize * 4;
    let columns: Vec<usize> = (0..width)
        .map(|x| sample_index(x as u32, width as u32, src_w) as usize * 4)
        .collect();
    for (y, out_row) in frame.chunks_exact_mut(width).take(height).enumerate() {
        let row_start = sample_index(y as u32, height as u32, src_h) as usize * src_stride;
        let src_row = &pixels[row_start..row_start + src_stride];
        for (out, &at) in out_row.iter_mut().zip(&columns) {
            let [r, g, b] = [src_row[at], src_row[at + 1], src_row[at + 2]].map(u32::from);
            *out = r << 16 | g << 8 | b;
        }
    }
}

#[cfg(test)]
mod checks {
    use super::{
        is_double_click, paint, paint_hover_pill, pill_layout, sample_index, Bitmap, Duration,
        ImageBuffer, Instant, PinAction, PinBtn, PinCursor, PinEvent, PinKey, PinMods,
        PinMouseButton, PinPayload, PinView, Rgba, DOUBLE_CLICK_PX, DOUBLE_CLICK_TIME, EMPTY_FILL,
    };

    fn bitmap(w: u32, h: u32, colour: impl Fn(u32, u32) -> [u8; 4]) -> Bitmap {
        ImageBuffer::from_fn(w, h, |x, y| Rgba(colour(x, y)))
    }

    #[test]
    fn same_size_is_a_straight_copy_without_alpha() {
        let src = bitmap(3, 2, |x, y| [x as u8 * 10, y as u8 * 20, 7, 128]);
        let mut frame = vec![0u32; 6];
        paint(&src, &mut frame, 3, 2);
        assert_eq!(
            frame,
            [
                0x00_00_07, 0x0A_00_07, 0x14_00_07, 0x00_14_07, 0x0A_14_07, 0x14_14_07
            ]
        );
    }

    #[test]
    fn a_larger_window_repeats_source_pixels() {
        let src = bitmap(2, 1, |x, _| {
            if x == 0 {
                [255, 0, 0, 255]
            } else {
                [0, 0, 255, 255]
            }
        });
        let mut frame = vec![0u32; 8];
        paint(&src, &mut frame, 4, 2);
        let red = 0xFF_00_00;
        let blue = 0x00_00_FF;
        assert_eq!(frame, [red, red, blue, blue, red, red, blue, blue]);
    }

    #[test]
    fn every_pixel_matches_sample_index() {
        let src = bitmap(5, 3, |x, y| [x as u8, y as u8, (x * y) as u8, 255]);
        let (w, h) = (7usize, 4usize);
        let mut frame = vec![0u32; w * h];
        paint(&src, &mut frame, w, h);
        for y in 0..h {
            for x in 0..w {
                let sx = sample_index(x as u32, w as u32, 5);
                let sy = sample_index(y as u32, h as u32, 3);
                let p = src.get_pixel(sx, sy).0;
                let want = u32::from(p[0]) << 16 | u32::from(p[1]) << 8 | u32::from(p[2]);
                assert_eq!(frame[y * w + x], want, "({x}, {y})");
            }
        }
    }

    #[test]
    fn an_empty_bitmap_paints_the_background() {
        let src = Bitmap::new(0, 0);
        let mut frame = vec![1u32; 4];
        paint(&src, &mut frame, 2, 2);
        assert!(frame.iter().all(|&p| p == EMPTY_FILL));
    }

    #[test]
    fn hover_pill_fits_top_right_and_skips_tiny_pins() {
        assert!(pill_layout(60, 40, 1.0).is_none(), "too tiny for pill");
        let (pill, btns) = pill_layout(300, 200, 1.5).expect("fits");
        assert!(pill.0 >= 0 && pill.1 >= 0 && pill.0 + pill.2 <= 300 && pill.1 + pill.3 <= 200);
        assert_eq!(
            btns.map(|(b, _)| b),
            [PinBtn::Edit, PinBtn::Copy, PinBtn::Close]
        );
        let mut frame = vec![0x20_20_24u32; 300 * 200];
        paint_hover_pill(&mut frame, 300, 200, 1.5, Some(PinBtn::Edit));
        assert!(frame.iter().any(|&p| p != 0x20_20_24), "pill painted");
    }

    #[test]
    fn double_click_requires_close_time_and_position() {
        let t0 = Instant::now();
        assert_eq!(DOUBLE_CLICK_TIME, Duration::from_millis(350));
        assert_eq!(DOUBLE_CLICK_PX, 8);
        assert!(is_double_click(
            Some((t0, (50, 50))),
            t0 + Duration::from_millis(350),
            (58, 42),
        ));
        assert!(!is_double_click(
            Some((t0, (50, 50))),
            t0 + Duration::from_millis(351),
            (50, 50),
        ));
        assert!(!is_double_click(
            Some((t0, (50, 50))),
            t0 + Duration::from_millis(100),
            (59, 50),
        ));
        assert!(!is_double_click(None, t0, (50, 50)));
    }

    #[test]
    fn pin_view_tracks_hover_buttons_keys_double_click_and_dpi_size_lock() {
        let src = bitmap(320, 220, |_, _| [32, 34, 40, 255]);
        let mut view = PinView::new(
            PinPayload {
                rendered: src,
                source: None,
            },
            1.0,
        );
        assert_eq!(view.size(), (320, 220));
        assert_eq!(view.cursor(), PinCursor::Move);

        // Moving onto the body reveals the hover pill and keeps Move cursor.
        let step = view.handle_event(PinEvent::CursorMoved(16, 16));
        assert!(step.repaint);
        assert_eq!(step.cursor, PinCursor::Move);
        assert!(view.hovered());

        // Moving onto the Copy button switches cursor to Pointer and clicks Copy.
        let (_, btns) = view.pill_layout().expect("pill fits");
        let copy_rect = btns[1].1;
        let copy_pt = (copy_rect.0 + copy_rect.2 / 2, copy_rect.1 + copy_rect.3 / 2);
        let step = view.handle_event(PinEvent::CursorMoved(copy_pt.0, copy_pt.1));
        assert!(step.repaint);
        assert_eq!(step.cursor, PinCursor::Pointer);
        assert_eq!(view.hot(), Some(PinBtn::Copy));

        let t0 = Instant::now();
        let click = view.handle_event(PinEvent::MousePressed {
            button: PinMouseButton::Left,
            at: copy_pt,
            now: t0,
        });
        assert_eq!(click.action, PinAction::Copy);
        assert!(!click.begin_drag);

        // First left press on body begins drag; second within 350ms & 8px triggers Edit.
        let first = view.handle_event(PinEvent::MousePressed {
            button: PinMouseButton::Left,
            at: (40, 40),
            now: t0,
        });
        assert_eq!(first.action, PinAction::Stay);
        assert!(first.begin_drag);
        let second = view.handle_event(PinEvent::MousePressed {
            button: PinMouseButton::Left,
            at: (46, 44),
            now: t0 + Duration::from_millis(200),
        });
        assert_eq!(second.action, PinAction::Edit);
        assert!(!second.begin_drag);

        // Keyboard shortcuts: E, Enter, Ctrl+C, Esc; right/middle click close.
        assert_eq!(
            view.handle_event(PinEvent::KeyPressed {
                key: PinKey::Char('e'),
                mods: PinMods::default(),
            })
            .action,
            PinAction::Edit
        );
        assert_eq!(
            view.handle_event(PinEvent::KeyPressed {
                key: PinKey::Enter,
                mods: PinMods::default(),
            })
            .action,
            PinAction::Edit
        );
        assert_eq!(
            view.handle_event(PinEvent::KeyPressed {
                key: PinKey::Char('c'),
                mods: PinMods {
                    control: true,
                    ..PinMods::default()
                },
            })
            .action,
            PinAction::Copy
        );
        assert_eq!(
            view.handle_event(PinEvent::KeyPressed {
                key: PinKey::Escape,
                mods: PinMods::default(),
            })
            .action,
            PinAction::Close
        );
        assert_eq!(
            view.handle_event(PinEvent::MousePressed {
                button: PinMouseButton::Right,
                at: (40, 40),
                now: t0,
            })
            .action,
            PinAction::Close
        );
        assert_eq!(
            view.handle_event(PinEvent::MousePressed {
                button: PinMouseButton::Middle,
                at: (40, 40),
                now: t0,
            })
            .action,
            PinAction::Close
        );

        // DPI scale change keeps physical bitmap size locked while rescaling hover pill.
        let pill_100 = view.pill_layout().expect("pill at 100%").0;
        let dpi_step = view.handle_event(PinEvent::ScaleChanged(1.5));
        assert!(dpi_step.repaint);
        assert_eq!(view.size(), (320, 220), "physical bitmap size never stretches");
        let pill_150 = view.pill_layout().expect("pill at 150%").0;
        assert!(pill_150.2 > pill_100.2, "hover pill scales up at 150%");
    }
}
