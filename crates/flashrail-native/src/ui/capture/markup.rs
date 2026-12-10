//! The editor of the detached editor window, and the pieces that run it without one.
//!
//! - `detached` runs one `Overlay` from the window's events and hands what it asked of the
//!   window and what it answered to the host that owns the window.
//! - `win_input` turns window messages into the editor's events.
//! - `EditorView` is the same editor in a GPUI view, for tests that drive it with events.
//! - `drive` builds the events a person's hands make on it.
//! - `scene` draws a synthetic desktop for screenshots and tests.

use std::rc::Rc;

use flashrail_core::display_map::MonitorRect;
use flashrail_core::preferences::Screenshot;
use gpui_kit::{div, prelude::*, Context, IntoElement, Window};

use self::detached::DetachedMarkup;
use crate::ui::capture::editor::event::{EdButton, EdEvent, EdKey, Mods, NamedKey};
use crate::ui::capture::editor::host::{HostAsk, HostFacts};
use crate::ui::capture::editor::wake::Jobs;
use crate::ui::capture::editor::{chosen_for, Overlay, OverlayOutcome};
use crate::ui::capture::outcome::Opening;
use crate::ui::guard::guard;

/// The detached editor in a GPUI view, run only by the events it is handed: the same `Overlay`
/// the editor window runs, with nothing drawn on screen.
pub struct EditorView {
    editor: DetachedMarkup,
    asks: Vec<HostAsk>,
    picture_at: (i32, i32),
}

impl EditorView {
    /// The editor over `picture`, in a window centred on a 1920 by 1080 screen at scale 1, as
    /// the editor window opens for a picture of that size. `None` when no window fits it.
    pub fn over(picture: image::RgbaImage, settings: Screenshot) -> Option<Self> {
        let screen = MonitorRect::new(0, 0, 1920, 1080);
        let (width, height) = (picture.width() as i32, picture.height() as i32);
        let pic = ((1920 - width) / 2, (1080 - height) / 2, width, height);
        let chosen = chosen_for(picture, pic, &[screen], 1.0)?;
        let placement = chosen.placement;
        let facts = HostFacts::headless(placement.pos, placement.size);
        let mut view = Self::new(Opening::Region(Box::new(chosen)), facts, None, settings);
        view.picture_at = placement.picture_at;
        Some(view)
    }

    /// The window pixel that shows picture pixel `(x, y)`.
    pub fn at(&self, x: i32, y: i32) -> (i32, i32) {
        (self.picture_at.0 + x, self.picture_at.1 + y)
    }

    /// The last drawn frame as a PNG, when it is one that was not handed over yet.
    pub fn frame_png(&mut self) -> Option<Vec<u8>> {
        let (pixels, (width, height)) = self.fresh_frame()?;
        let shot = image::RgbImage::from_fn(width, height, |x, y| {
            let p = pixels[(y * width + x) as usize];
            image::Rgb([(p >> 16) as u8, (p >> 8) as u8, p as u8])
        });
        let mut png = std::io::Cursor::new(Vec::new());
        shot.write_to(&mut png, image::ImageFormat::Png).ok()?;
        Some(png.into_inner())
    }

    /// The editor for `opening`, started: what it asked of its window at opening is waiting in
    /// [`EditorView::take_asks`].
    pub fn new(
        opening: Opening,
        facts: HostFacts,
        jobs: Option<Rc<dyn Jobs>>,
        settings: Screenshot,
    ) -> Self {
        let mut editor = DetachedMarkup::open(opening, facts, jobs, settings);
        let asks = editor.run(Vec::new());
        EditorView {
            editor,
            asks,
            picture_at: (0, 0),
        }
    }

    /// Runs `events` through the editor, then its pass for what moves without events.
    pub fn run(&mut self, events: Vec<EdEvent>) {
        let asks = self.editor.run(events);
        self.asks.extend(asks);
    }

    /// [`EditorView::run`], and the view is told it changed.
    pub fn send(&mut self, events: Vec<EdEvent>, cx: &mut Context<Self>) {
        self.run(events);
        cx.notify();
    }

    /// What the editor asked of its window since the last call, in order.
    pub fn take_asks(&mut self) -> Vec<HostAsk> {
        std::mem::take(&mut self.asks)
    }

    /// What the editor answered since the last call, in order.
    pub fn take_outcomes(&mut self) -> Vec<OverlayOutcome> {
        self.editor.take_outcomes()
    }

    /// The editor.
    pub fn overlay(&self) -> &Overlay {
        self.editor.overlay()
    }

    /// The editor, to change.
    pub fn overlay_mut(&mut self) -> &mut Overlay {
        self.editor.overlay_mut()
    }

    /// The last drawn frame, when it is one that was not handed over yet: its pixels and size.
    pub fn fresh_frame(&mut self) -> Option<(Vec<u32>, (u32, u32))> {
        self.editor
            .fresh_frame()
            .map(|(pixels, size)| (pixels.to_vec(), size))
    }
}

impl Render for EditorView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        guard("the headless editor view", || div().size_full())
    }
}

/// The events a person's hands make on the editor, for tests and screenshots that drive it.
pub mod drive {
    use super::*;
    use flashrail_core::markup::Tool;

    fn key(key: EdKey, text: Option<String>, pressed: bool) -> EdEvent {
        EdEvent::Key { key, text, pressed }
    }

    fn character(c: char, pressed: bool) -> EdEvent {
        key(EdKey::Character(c.to_string()), Some(c.to_string()), pressed)
    }

    /// The key that picks `tool`, pressed and let go.
    pub fn pick(tool: Tool) -> Vec<EdEvent> {
        let c = tool.shortcut();
        vec![character(c, true), character(c, false)]
    }

    /// `c` with Ctrl held, pressed and let go.
    pub fn ctrl(c: char) -> Vec<EdEvent> {
        let held = Mods {
            control: true,
            ..Mods::default()
        };
        vec![
            EdEvent::ModifiersChanged(held),
            key(EdKey::Character(c.to_string()), None, true),
            key(EdKey::Character(c.to_string()), None, false),
            EdEvent::ModifiersChanged(Mods::default()),
        ]
    }

    /// Enter, pressed and let go.
    pub fn enter() -> Vec<EdEvent> {
        vec![
            key(EdKey::Named(NamedKey::Enter), None, true),
            key(EdKey::Named(NamedKey::Enter), None, false),
        ]
    }

    /// The left button down at `from`, dragged through `via`, and let go at `to`.
    pub fn drag(from: (i32, i32), via: &[(i32, i32)], to: (i32, i32)) -> Vec<EdEvent> {
        let mut events = vec![
            EdEvent::CursorMoved(from.0, from.1),
            EdEvent::Mouse {
                button: EdButton::Left,
                pressed: true,
            },
        ];
        events.extend(via.iter().map(|&(x, y)| EdEvent::CursorMoved(x, y)));
        events.push(EdEvent::CursorMoved(to.0, to.1));
        events.push(EdEvent::Mouse {
            button: EdButton::Left,
            pressed: false,
        });
        events
    }
}

/// A synthetic desktop: a dashboard window and an inspector on a plain backdrop, in a dark or a
/// light look, for screenshots and tests that need a picture with something in it.
pub mod scene {
    use flashrail_core::markup::{Rect, Rgba};
    use tiny_skia::{
        BlendMode, Color, FillRule, LineCap, LineJoin, Paint, PathBuilder, Pixmap,
        Stroke as SkiaStroke, Transform,
    };

    /// The desktop as a straight-alpha picture; every pixel is opaque.
    pub fn desktop(width: u32, height: u32, light: bool) -> image::RgbaImage {
        let pixmap = drawn(width, height, light);
        image::RgbaImage::from_raw(width, height, pixmap.data().to_vec())
            .expect("a pixmap holds width * height * 4 bytes")
    }

    /// The desktop encoded as PNG.
    pub fn desktop_png(width: u32, height: u32, light: bool) -> Vec<u8> {
        drawn(width, height, light)
            .encode_png()
            .expect("a pixmap of a valid size encodes as PNG")
    }

    /// `picture` encoded as PNG.
    pub fn png_of(picture: &image::RgbaImage) -> Vec<u8> {
        let mut png = std::io::Cursor::new(Vec::new());
        picture
            .write_to(&mut png, image::ImageFormat::Png)
            .expect("a picture encodes as PNG in memory");
        png.into_inner()
    }

    fn opaque(r: u8, g: u8, b: u8) -> Rgba {
        Rgba::new(r, g, b, 255)
    }

    fn hex(rgb: u32) -> Rgba {
        opaque((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    fn skia_color(c: Rgba) -> Color {
        Color::from_rgba8(c.r, c.g, c.b, c.a)
    }

    fn paint_of(color: Rgba) -> Paint<'static> {
        let mut paint = Paint::default();
        paint.set_color(skia_color(color));
        paint.anti_alias = true;
        paint.blend_mode = BlendMode::SourceOver;
        paint
    }

    fn rounded_rect_path(r: Rect, radius: f32) -> Option<tiny_skia::Path> {
        if r.w <= 0.5 || r.h <= 0.5 {
            return None;
        }
        let rad = radius.clamp(0.0, (r.w * 0.5).min(r.h * 0.5));
        let (x0, y0, x1, y1) = (r.x, r.y, r.x + r.w, r.y + r.h);
        let mut pb = PathBuilder::new();
        if rad <= 0.5 {
            pb.move_to(x0, y0);
            pb.line_to(x1, y0);
            pb.line_to(x1, y1);
            pb.line_to(x0, y1);
            pb.close();
        } else {
            let k = rad * 0.552_284_8;
            pb.move_to(x0 + rad, y0);
            pb.line_to(x1 - rad, y0);
            pb.cubic_to(x1 - rad + k, y0, x1, y0 + rad - k, x1, y0 + rad);
            pb.line_to(x1, y1 - rad);
            pb.cubic_to(x1, y1 - rad + k, x1 - rad + k, y1, x1 - rad, y1);
            pb.line_to(x0 + rad, y1);
            pb.cubic_to(x0 + rad - k, y1, x0, y1 - rad + k, x0, y1 - rad);
            pb.line_to(x0, y0 + rad);
            pb.cubic_to(x0, y0 + rad - k, x0 + rad - k, y0, x0 + rad, y0);
            pb.close();
        }
        pb.finish()
    }

    fn fill_rect(pixmap: &mut Pixmap, r: Rect, color: Rgba, radius: f32) {
        if let Some(path) = rounded_rect_path(r, radius) {
            pixmap.fill_path(
                &path,
                &paint_of(color),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }

    fn stroke_rect(pixmap: &mut Pixmap, r: Rect, color: Rgba, width: f32) {
        if let Some(path) = rounded_rect_path(r, 3.0) {
            let stroke = SkiaStroke {
                width: width.max(1.5),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..SkiaStroke::default()
            };
            pixmap.stroke_path(&path, &paint_of(color), &stroke, Transform::identity(), None);
        }
    }

    fn drawn(width: u32, height: u32, light: bool) -> Pixmap {
        let mut pixmap = Pixmap::new(width, height).expect("valid dimensions");
        pixmap.fill(if light {
            Color::from_rgba8(236, 240, 246, 255)
        } else {
            Color::from_rgba8(18, 20, 26, 255)
        });

        let card = Rect {
            x: (width as f32) * 0.08,
            y: (height as f32) * 0.10,
            w: (width as f32) * 0.58,
            h: (height as f32) * 0.74,
        };
        let card_bg = if light {
            opaque(252, 253, 255)
        } else {
            opaque(26, 29, 38)
        };
        let card_border = if light {
            opaque(205, 212, 224)
        } else {
            opaque(52, 56, 70)
        };
        fill_rect(&mut pixmap, card, card_bg, 12.0);
        stroke_rect(&mut pixmap, card, card_border, 1.5);

        fill_rect(
            &mut pixmap,
            Rect {
                x: card.x + 16.0,
                y: card.y + 16.0,
                w: 140.0,
                h: 14.0,
            },
            if light {
                opaque(34, 42, 58)
            } else {
                opaque(216, 222, 234)
            },
            4.0,
        );
        let bar_colors = [
            hex(0x0A84FF),
            hex(0x34C759),
            hex(0xFF9F0A),
            hex(0xBF5AF2),
            hex(0xFF453A),
        ];
        for i in 0..8 {
            let y = card.y + 58.0 + (i as f32) * 34.0;
            if y + 20.0 > card.y + card.h - 24.0 {
                break;
            }
            let col = bar_colors[i % bar_colors.len()];
            fill_rect(
                &mut pixmap,
                Rect {
                    x: card.x + 20.0,
                    y,
                    w: 72.0 + ((i * 29) % 110) as f32,
                    h: 14.0,
                },
                col.with_alpha(if light { 210 } else { 190 }),
                4.0,
            );
            fill_rect(
                &mut pixmap,
                Rect {
                    x: card.x + 210.0,
                    y,
                    w: 120.0 + ((i * 43) % 140) as f32,
                    h: 14.0,
                },
                if light {
                    opaque(222, 227, 236)
                } else {
                    opaque(44, 48, 62)
                },
                4.0,
            );
        }

        let side = Rect {
            x: (width as f32) * 0.70,
            y: (height as f32) * 0.16,
            w: (width as f32) * 0.24,
            h: (height as f32) * 0.62,
        };
        fill_rect(&mut pixmap, side, card_bg, 12.0);
        stroke_rect(&mut pixmap, side, card_border, 1.5);
        for j in 0..4 {
            let y = side.y + 24.0 + (j as f32) * 58.0;
            if y + 40.0 > side.y + side.h - 14.0 {
                break;
            }
            fill_rect(
                &mut pixmap,
                Rect {
                    x: side.x + 14.0,
                    y,
                    w: side.w - 28.0,
                    h: 42.0,
                },
                if light {
                    opaque(238, 242, 248)
                } else {
                    opaque(34, 38, 50)
                },
                8.0,
            );
        }
        pixmap
    }
}

/// The editor of the detached editor window: one `Overlay` run from the window's events, with
/// what it asked of the window and what it answered handed to the host that owns the window.
pub mod detached {
    use std::collections::VecDeque;
    use std::rc::Rc;
    use std::time::Instant;

    use flashrail_core::preferences::Screenshot;

    use crate::ui::capture::editor::event::{EdEvent, EdIme};
    use crate::ui::capture::editor::host::{HostAsk, HostFacts};
    use crate::ui::capture::editor::wake::Jobs;
    use crate::ui::capture::editor::{Overlay, OverlayOutcome};
    use crate::ui::capture::outcome::Opening;

    /// Where an editor window opens: its top left in virtual-screen pixels, its size in device
    /// pixels, and the scale its chrome was laid out for.
    #[derive(Debug, Clone, Copy, PartialEq)]
    pub struct Placement {
        pub origin: (i32, i32),
        pub size: (u32, u32),
        pub scale: f32,
    }

    /// The window `opening` goes in.
    pub fn placement_of(opening: &Opening) -> Placement {
        match opening {
            Opening::Region(chosen) => Placement {
                origin: chosen.placement.pos,
                size: chosen.placement.size,
                scale: chosen.placement.scale,
            },
            Opening::Tall(tall) => Placement {
                origin: tall.placement.pos,
                size: tall.placement.size,
                scale: tall.placement.scale,
            },
        }
    }

    /// The frames one pass draws for the redraws the editor asks for as it goes.
    const MOST_REDRAWS: u32 = 8;

    pub struct DetachedMarkup {
        overlay: Overlay,
        placement: Placement,
        outcomes: Vec<OverlayOutcome>,
        typing: bool,
        shown: u64,
    }

    impl DetachedMarkup {
        /// The editor for `opening`, in a window whose facts are `facts`.
        pub fn open(
            opening: Opening,
            facts: HostFacts,
            jobs: Option<Rc<dyn Jobs>>,
            settings: Screenshot,
        ) -> DetachedMarkup {
            let placement = placement_of(&opening);
            let overlay = match opening {
                Opening::Region(chosen) => Overlay::new_for_editor(facts, jobs, *chosen, settings),
                Opening::Tall(tall) => Overlay::new_for_tall_editor(facts, jobs, *tall, settings),
            };
            DetachedMarkup {
                overlay,
                placement,
                outcomes: Vec::new(),
                typing: false,
                shown: 0,
            }
        }

        pub fn placement(&self) -> Placement {
            self.placement
        }

        pub fn overlay(&self) -> &Overlay {
            &self.overlay
        }

        pub fn overlay_mut(&mut self) -> &mut Overlay {
            &mut self.overlay
        }

        /// The editor is typing text, so the input method is on.
        pub fn typing(&self) -> bool {
            self.typing
        }

        /// `events` through the editor, then its pass for what moves without events. What it
        /// asks of the window comes back in order, its redraws already drawn.
        pub fn run(&mut self, events: Vec<EdEvent>) -> Vec<HostAsk> {
            let mut asks = Vec::new();
            self.pump(events, &mut asks);
            self.overlay.tick();
            self.pump(Vec::new(), &mut asks);
            asks
        }

        fn pump(&mut self, events: Vec<EdEvent>, asks: &mut Vec<HostAsk>) {
            let mut queue: VecDeque<EdEvent> = events.into();
            let mut redraws = 0;
            loop {
                if let Some(event) = queue.pop_front() {
                    let outcome = self.overlay.handle_event(event);
                    if !matches!(outcome, OverlayOutcome::Continue) {
                        self.outcomes.push(outcome);
                    }
                }
                for ask in self.overlay.take_asks() {
                    match ask {
                        HostAsk::Redraw => {
                            if redraws < MOST_REDRAWS && !queue.contains(&EdEvent::Redraw) {
                                redraws += 1;
                                queue.push_back(EdEvent::Redraw);
                            }
                        }
                        HostAsk::ImeAllowed(on) => {
                            if on != self.typing {
                                queue.push_back(EdEvent::Ime(if on {
                                    EdIme::Enabled
                                } else {
                                    EdIme::Disabled
                                }));
                            }
                            self.typing = on;
                            asks.push(HostAsk::ImeAllowed(on));
                        }
                        other => asks.push(other),
                    }
                }
                if queue.is_empty() {
                    break;
                }
            }
        }

        /// The last drawn frame and its size, when it is one the host has not been given.
        pub fn fresh_frame(&mut self) -> Option<(&[u32], (u32, u32))> {
            let frame = self.overlay.frame();
            if frame.presented() == self.shown {
                return None;
            }
            self.shown = frame.presented();
            Some((frame.pixels(), frame.size()))
        }

        /// When the editor next changes by itself; `None` while it is at rest.
        pub fn next_change(&self, now: Instant) -> Option<Instant> {
            self.overlay.next_frame_change(now)
        }

        /// What the editor answered since the host last took it, in order.
        pub fn take_outcomes(&mut self) -> Vec<OverlayOutcome> {
            std::mem::take(&mut self.outcomes)
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use crate::ui::capture::editor::{ChosenRegion, EditorPlacement};
        use crate::ui::capture::markup::win_input::{Held, Message, Win32Input};
        use flashrail_core::markup::Tool;
        use image::{ImageBuffer, Rgba};

        const PICTURE: (u32, u32) = (400, 300);

        fn picture() -> ImageBuffer<Rgba<u8>, Vec<u8>> {
            ImageBuffer::from_pixel(PICTURE.0, PICTURE.1, Rgba([200, 120, 40, 255]))
        }

        fn opened() -> DetachedMarkup {
            let placement = EditorPlacement {
                pos: (100, 80),
                size: (900, 700),
                picture_at: (250, 200),
                scale: 1.0,
            };
            let opening = Opening::Region(Box::new(ChosenRegion {
                picture: picture(),
                placement,
            }));
            DetachedMarkup::open(
                opening,
                HostFacts::headless((100, 80), (900, 700)),
                None,
                Screenshot::default(),
            )
        }

        fn message(id: u32, wparam: usize, lparam: isize) -> Message {
            Message { id, wparam, lparam }
        }

        fn at(x: i32, y: i32) -> isize {
            ((y as u32) << 16 | (x as u32 & 0xFFFF)) as i32 as isize
        }

        fn send(
            editor: &mut DetachedMarkup,
            input: &mut Win32Input,
            held: Held,
            message: Message,
        ) -> Vec<HostAsk> {
            let read = input.read(message, held, &mut |_| None);
            editor.run(read.events)
        }

        #[test]
        fn an_opened_editor_asks_for_its_window_its_cut_and_to_be_shown_in_that_order() {
            let mut editor = opened();
            assert_eq!(
                editor.placement(),
                Placement {
                    origin: (100, 80),
                    size: (900, 700),
                    scale: 1.0
                }
            );
            let asks = editor.run(Vec::new());
            for ask in [
                HostAsk::MoveTo(100, 80),
                HostAsk::KeepSize(900, 700),
                HostAsk::StripFrame,
            ] {
                assert!(asks.contains(&ask), "{ask:?} in {asks:?}");
            }
            let cut = asks.iter().position(|a| matches!(a, HostAsk::Region(_)));
            let first = asks.iter().position(|a| *a == HostAsk::FirstFrame);
            assert!(cut.is_some() && first.is_some(), "{asks:?}");
            assert!(cut < first, "the window is cut before it is shown: {asks:?}");
            assert!(!asks.contains(&HostAsk::Redraw), "redraws are drawn, not passed on");
            let (pixels, size) = editor.fresh_frame().expect("the first frame is there");
            assert_eq!(size, (900, 700));
            assert_eq!(pixels.len(), 900 * 700);
            assert!(editor.fresh_frame().is_none(), "a frame is handed over once");
        }

        #[test]
        fn an_idle_editor_wakes_nothing() {
            let mut editor = opened();
            editor.run(Vec::new());
            assert!(editor.next_change(Instant::now()).is_none());
            assert!(editor.take_outcomes().is_empty());
        }

        #[test]
        fn altgr_text_typed_through_the_windows_messages_lands_in_the_picture() {
            let mut editor = opened();
            let mut input = Win32Input::default();
            editor.run(Vec::new());
            let none = Held::default();
            let altgr = Held {
                shift: false,
                control: true,
                alt: true,
            };
            let key = Tool::Text.shortcut();
            send(&mut editor, &mut input, none, message(0x0100, key.to_ascii_uppercase() as usize, 0));
            send(&mut editor, &mut input, none, message(0x0102, key as usize, 0));
            let mut asks = send(&mut editor, &mut input, none, message(0x0200, 0, at(400, 300)));
            asks.extend(send(&mut editor, &mut input, none, message(0x0201, 1, at(400, 300))));
            asks.extend(send(&mut editor, &mut input, none, message(0x0202, 0, at(400, 300))));
            assert!(asks.contains(&HostAsk::ImeAllowed(true)), "{asks:?}");
            assert!(editor.typing());
            send(&mut editor, &mut input, altgr, message(0x0100, 0x51, 0));
            send(&mut editor, &mut input, altgr, message(0x0102, '@' as usize, 0));
            send(&mut editor, &mut input, none, message(0x0100, 0x0D, 0));
            send(&mut editor, &mut input, none, message(0x0102, 0x0D, 0));
            assert!(!editor.typing(), "Enter ends the typing");
            send(&mut editor, &mut input, none, message(0x0100, 0x0D, 0));
            let mut outcomes = editor.take_outcomes();
            let Some(OverlayOutcome::Accepted(done)) = outcomes.pop() else {
                panic!("Enter accepts the picture");
            };
            assert_eq!(done.dimensions(), PICTURE);
            assert!(done != picture(), "the typed text is in the picture");
        }

        #[test]
        fn ctrl_z_through_the_windows_messages_takes_a_stroke_back() {
            let mut editor = opened();
            let mut input = Win32Input::default();
            editor.run(Vec::new());
            let none = Held::default();
            let ctrl = Held {
                control: true,
                ..Held::default()
            };
            let key = Tool::Pen.shortcut();
            send(&mut editor, &mut input, none, message(0x0102, key as usize, 0));
            send(&mut editor, &mut input, none, message(0x0200, 0, at(400, 300)));
            send(&mut editor, &mut input, none, message(0x0201, 1, at(400, 300)));
            send(&mut editor, &mut input, none, message(0x0200, 1, at(430, 320)));
            send(&mut editor, &mut input, none, message(0x0200, 1, at(470, 330)));
            send(&mut editor, &mut input, none, message(0x0202, 0, at(470, 330)));
            let mut inked = ImageBuffer::new(0, 0);
            send(&mut editor, &mut input, ctrl, message(0x0100, 0x53, 0));
            if let Some(OverlayOutcome::Accepted(done)) = editor.take_outcomes().pop() {
                inked = done;
            }
            assert!(inked != picture(), "Ctrl+S accepts the picture with the stroke on it");
            send(&mut editor, &mut input, ctrl, message(0x0100, 0x5A, 0));
            send(&mut editor, &mut input, ctrl, message(0x0102, 0x1A, 0));
            send(&mut editor, &mut input, ctrl, message(0x0100, 0x53, 0));
            let Some(OverlayOutcome::Accepted(undone)) = editor.take_outcomes().pop() else {
                panic!("Ctrl+S accepts the picture");
            };
            assert!(undone == picture(), "Ctrl+Z took the stroke back");
        }
    }
}

/// Window messages as the editor's events, for the detached editor window: positions in client
/// pixels, keys as the layout names them, text only from the characters Windows sends.
pub mod win_input {
    use crate::ui::capture::editor::event::{
        EdButton, EdDelta, EdEvent, EdIme, EdKey, Mods, NamedKey,
    };

    pub const WM_MOVE: u32 = 0x0003;
    pub const WM_SIZE: u32 = 0x0005;
    pub const WM_KILLFOCUS: u32 = 0x0008;
    pub const WM_CLOSE: u32 = 0x0010;
    pub const WM_ERASEBKGND: u32 = 0x0014;
    pub const WM_KEYDOWN: u32 = 0x0100;
    pub const WM_KEYUP: u32 = 0x0101;
    pub const WM_CHAR: u32 = 0x0102;
    pub const WM_SYSKEYDOWN: u32 = 0x0104;
    pub const WM_SYSKEYUP: u32 = 0x0105;
    pub const WM_SYSCHAR: u32 = 0x0106;
    pub const WM_IME_STARTCOMPOSITION: u32 = 0x010D;
    pub const WM_IME_ENDCOMPOSITION: u32 = 0x010E;
    pub const WM_IME_COMPOSITION: u32 = 0x010F;
    pub const WM_MOUSEMOVE: u32 = 0x0200;
    pub const WM_LBUTTONDOWN: u32 = 0x0201;
    pub const WM_LBUTTONUP: u32 = 0x0202;
    pub const WM_RBUTTONDOWN: u32 = 0x0204;
    pub const WM_RBUTTONUP: u32 = 0x0205;
    pub const WM_MBUTTONDOWN: u32 = 0x0207;
    pub const WM_MBUTTONUP: u32 = 0x0208;
    pub const WM_MOUSEWHEEL: u32 = 0x020A;
    pub const WM_IME_CHAR: u32 = 0x0286;
    pub const WM_MOUSELEAVE: u32 = 0x02A3;

    /// What an input method's composition message says is in it.
    const GCS_COMPSTR: u32 = 0x0008;
    const GCS_RESULTSTR: u32 = 0x0800;

    /// The mouse buttons a message says are down.
    const MK_BUTTONS: usize = 0x0001 | 0x0002 | 0x0010;

    const VK_BACK: u32 = 0x08;
    const VK_TAB: u32 = 0x09;
    const VK_PAUSE: u32 = 0x13;
    const VK_RETURN: u32 = 0x0D;
    const VK_SHIFT: u32 = 0x10;
    const VK_CONTROL: u32 = 0x11;
    const VK_MENU: u32 = 0x12;
    const VK_CAPITAL: u32 = 0x14;
    const VK_ESCAPE: u32 = 0x1B;
    const VK_SPACE: u32 = 0x20;
    const VK_PRIOR: u32 = 0x21;
    const VK_NEXT: u32 = 0x22;
    const VK_END: u32 = 0x23;
    const VK_HOME: u32 = 0x24;
    const VK_LEFT: u32 = 0x25;
    const VK_UP: u32 = 0x26;
    const VK_RIGHT: u32 = 0x27;
    const VK_DOWN: u32 = 0x28;
    const VK_SNAPSHOT: u32 = 0x2C;
    const VK_INSERT: u32 = 0x2D;
    const VK_DELETE: u32 = 0x2E;
    const VK_LWIN: u32 = 0x5B;
    const VK_RWIN: u32 = 0x5C;
    const VK_APPS: u32 = 0x5D;
    const VK_F1: u32 = 0x70;
    const VK_F24: u32 = 0x87;
    const VK_NUMLOCK: u32 = 0x90;
    const VK_SCROLL: u32 = 0x91;
    const VK_LSHIFT: u32 = 0xA0;
    const VK_RSHIFT: u32 = 0xA1;
    const VK_LCONTROL: u32 = 0xA2;
    const VK_RCONTROL: u32 = 0xA3;
    const VK_LMENU: u32 = 0xA4;
    const VK_RMENU: u32 = 0xA5;

    /// The modifier keys the system says are down now.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
    pub struct Held {
        pub shift: bool,
        pub control: bool,
        pub alt: bool,
    }

    impl Held {
        /// What the editor reads: Control is not held while Alt is, since Ctrl+Alt is AltGr and
        /// types text.
        fn mods(self) -> Mods {
            Mods {
                shift: self.shift,
                control: self.control && !self.alt,
                alt: self.alt,
            }
        }
    }

    /// One window message.
    #[derive(Debug, Clone, Copy)]
    pub struct Message {
        pub id: u32,
        pub wparam: usize,
        pub lparam: isize,
    }

    /// What the window procedure answers after a message was read.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Reply {
        /// The system's own handling follows.
        Default,
        /// This value, and nothing of the system's own handling.
        Return(isize),
    }

    /// What the window does with the pointer's capture.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Grab {
        Keep,
        Take,
        Release,
    }

    /// The text an input method holds.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ImeText {
        /// The finished text of a composition.
        Result,
        /// The text still being composed.
        Composition,
    }

    /// What one message came to.
    #[derive(Debug, PartialEq)]
    pub struct Read {
        pub events: Vec<EdEvent>,
        pub reply: Reply,
        pub grab: Grab,
        /// The window is to be told when the pointer leaves it.
        pub track_leave: bool,
    }

    /// The state reading messages needs between them.
    #[derive(Debug, Default)]
    pub struct Win32Input {
        high: Option<u16>,
        composing: bool,
        space_typed: bool,
        mods: Mods,
        at: Option<(i32, i32)>,
        tracking: bool,
    }

    fn low(value: isize) -> i32 {
        i32::from((value as u32 & 0xFFFF) as u16 as i16)
    }

    fn high(value: isize) -> i32 {
        i32::from(((value as u32 >> 16) & 0xFFFF) as u16 as i16)
    }

    impl Win32Input {
        /// What `message` means to the editor. `held` is the modifier keys as the system has them
        /// now, and `ime` reads the text an input method holds when a composition message says
        /// there is some.
        pub fn read(
            &mut self,
            message: Message,
            held: Held,
            ime: &mut dyn FnMut(ImeText) -> Option<String>,
        ) -> Read {
            let mut read = Read {
                events: Vec::new(),
                reply: Reply::Default,
                grab: Grab::Keep,
                track_leave: false,
            };
            match message.id {
                WM_MOUSEMOVE => {
                    let spot = (low(message.lparam), high(message.lparam));
                    self.at = Some(spot);
                    read.events.push(EdEvent::CursorMoved(spot.0, spot.1));
                    if !self.tracking {
                        self.tracking = true;
                        read.track_leave = true;
                    }
                }
                WM_MOUSELEAVE => {
                    self.tracking = false;
                    self.at = None;
                    read.events.push(EdEvent::CursorLeft);
                }
                WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN
                | WM_MBUTTONUP => {
                    let (button, pressed) = match message.id {
                        WM_LBUTTONDOWN => (EdButton::Left, true),
                        WM_LBUTTONUP => (EdButton::Left, false),
                        WM_RBUTTONDOWN => (EdButton::Right, true),
                        WM_RBUTTONUP => (EdButton::Right, false),
                        WM_MBUTTONDOWN => (EdButton::Middle, true),
                        _ => (EdButton::Middle, false),
                    };
                    self.sync_mods(held, &mut read.events);
                    let spot = (low(message.lparam), high(message.lparam));
                    if self.at != Some(spot) {
                        self.at = Some(spot);
                        read.events.push(EdEvent::CursorMoved(spot.0, spot.1));
                    }
                    read.events.push(EdEvent::Mouse { button, pressed });
                    read.grab = if pressed {
                        Grab::Take
                    } else if message.wparam & MK_BUTTONS == 0 {
                        Grab::Release
                    } else {
                        Grab::Keep
                    };
                }
                WM_MOUSEWHEEL => {
                    let notches = f32::from(((message.wparam >> 16) & 0xFFFF) as u16 as i16) / 120.0;
                    if notches != 0.0 {
                        read.events.push(EdEvent::Wheel(EdDelta::Lines(notches)));
                    }
                    read.reply = Reply::Return(0);
                }
                WM_KEYDOWN | WM_SYSKEYDOWN | WM_KEYUP | WM_SYSKEYUP => {
                    const VK_PROCESSKEY: u32 = 0xE5;
                    let pressed = matches!(message.id, WM_KEYDOWN | WM_SYSKEYDOWN);
                    let vk = message.wparam as u32;
                    self.sync_mods(held, &mut read.events);
                    if !self.composing && vk != VK_PROCESSKEY {
                        self.space_typed = pressed && vk == VK_SPACE;
                        if let Some((key, text)) = key_of(vk, held, pressed) {
                            read.events.push(EdEvent::Key { key, text, pressed });
                        }
                    }
                }
                WM_CHAR | WM_SYSCHAR => {
                    self.sync_mods(held, &mut read.events);
                    read.reply = Reply::Return(0);
                    let unit = message.wparam as u16;
                    let space = std::mem::take(&mut self.space_typed) && unit == 0x20;
                    if self.composing || space {
                        return read;
                    }
                    let Some(typed) = self.character(unit) else {
                        return read;
                    };
                    if typed.is_control() {
                        return read;
                    }
                    let text = typed.to_string();
                    read.events.push(EdEvent::Key {
                        key: EdKey::Character(text.clone()),
                        text: Some(text),
                        pressed: true,
                    });
                }
                WM_IME_STARTCOMPOSITION => {
                    self.composing = true;
                    read.reply = Reply::Return(0);
                }
                WM_IME_COMPOSITION => {
                    let flags = message.lparam as u32;
                    if flags & (GCS_RESULTSTR | GCS_COMPSTR) != 0 {
                        self.composing = true;
                        read.reply = Reply::Return(0);
                    }
                    if flags & GCS_RESULTSTR != 0 {
                        if let Some(text) = ime(ImeText::Result).filter(|text| !text.is_empty()) {
                            read.events.push(EdEvent::Ime(EdIme::Commit(text)));
                        }
                    }
                    if flags & GCS_COMPSTR != 0 {
                        let text = ime(ImeText::Composition).unwrap_or_default();
                        read.events.push(EdEvent::Ime(EdIme::Preedit(text)));
                    }
                }
                WM_IME_ENDCOMPOSITION => {
                    self.composing = false;
                    read.events.push(EdEvent::Ime(EdIme::Preedit(String::new())));
                    read.reply = Reply::Return(0);
                }
                WM_IME_CHAR => read.reply = Reply::Return(0),
                WM_KILLFOCUS => {
                    self.composing = false;
                    self.high = None;
                    self.space_typed = false;
                    self.sync_mods(Held::default(), &mut read.events);
                }
                WM_CLOSE => {
                    read.events.push(EdEvent::CloseRequested);
                    read.reply = Reply::Return(0);
                }
                WM_MOVE => {
                    read.events
                        .push(EdEvent::Moved(low(message.lparam), high(message.lparam)));
                }
                WM_SIZE => {
                    if message.wparam != 1 {
                        read.events.push(EdEvent::Resized(
                            message.lparam as u32 & 0xFFFF,
                            (message.lparam as u32 >> 16) & 0xFFFF,
                        ));
                    }
                }
                WM_ERASEBKGND => read.reply = Reply::Return(1),
                _ => {}
            }
            read
        }

        /// Tells the editor the modifiers when they are not what it last heard.
        fn sync_mods(&mut self, held: Held, events: &mut Vec<EdEvent>) {
            let now = held.mods();
            if now != self.mods {
                self.mods = now;
                events.push(EdEvent::ModifiersChanged(now));
            }
        }

        /// The character a UTF-16 unit of a `WM_CHAR` completes: a high surrogate waits for its
        /// low one.
        fn character(&mut self, unit: u16) -> Option<char> {
            match unit {
                0xD800..=0xDBFF => {
                    self.high = Some(unit);
                    None
                }
                0xDC00..=0xDFFF => {
                    let first = self.high.take()?;
                    char::decode_utf16([first, unit]).next()?.ok()
                }
                _ => {
                    self.high = None;
                    char::from_u32(u32::from(unit))
                }
            }
        }
    }

    /// The key a virtual-key code names, and the text it types by itself. A key that types a
    /// character is the `WM_CHAR` that follows it, except under Ctrl without Alt, where no
    /// character comes and the letter is the key.
    fn key_of(vk: u32, held: Held, pressed: bool) -> Option<(EdKey, Option<String>)> {
        let named = |key| Some((EdKey::Named(key), None));
        match vk {
            VK_SHIFT | VK_LSHIFT | VK_RSHIFT => named(NamedKey::Shift),
            VK_CONTROL | VK_LCONTROL | VK_RCONTROL => named(NamedKey::Control),
            VK_MENU | VK_LMENU | VK_RMENU => named(NamedKey::Alt),
            VK_LWIN | VK_RWIN => named(NamedKey::Super),
            VK_ESCAPE => named(NamedKey::Escape),
            VK_RETURN => named(NamedKey::Enter),
            VK_BACK => named(NamedKey::Backspace),
            VK_DELETE => named(NamedKey::Delete),
            VK_TAB => named(NamedKey::Tab),
            VK_SPACE => Some((
                EdKey::Named(NamedKey::Space),
                pressed.then(|| " ".to_owned()),
            )),
            VK_LEFT => named(NamedKey::ArrowLeft),
            VK_RIGHT => named(NamedKey::ArrowRight),
            VK_UP => named(NamedKey::ArrowUp),
            VK_DOWN => named(NamedKey::ArrowDown),
            VK_HOME => named(NamedKey::Home),
            VK_END => named(NamedKey::End),
            VK_PRIOR => named(NamedKey::PageUp),
            VK_NEXT => named(NamedKey::PageDown),
            VK_CAPITAL => named(NamedKey::CapsLock),
            VK_NUMLOCK => named(NamedKey::NumLock),
            VK_SCROLL => named(NamedKey::ScrollLock),
            VK_PAUSE | VK_SNAPSHOT | VK_INSERT | VK_APPS | VK_F1..=VK_F24 => named(NamedKey::Other),
            0x30..=0x39 | 0x41..=0x5A if held.control && !held.alt => {
                let letter = char::from_u32(vk)?.to_ascii_lowercase();
                Some((EdKey::Character(letter.to_string()), None))
            }
            _ => None,
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        fn at(x: i32, y: i32) -> isize {
            ((y as u32) << 16 | (x as u32 & 0xFFFF)) as i32 as isize
        }

        fn message(id: u32, wparam: usize, lparam: isize) -> Message {
            Message { id, wparam, lparam }
        }

        fn read(input: &mut Win32Input, held: Held, m: Message) -> Read {
            input.read(m, held, &mut |_| None)
        }

        fn character(text: &str) -> EdEvent {
            EdEvent::Key {
                key: EdKey::Character(text.into()),
                text: Some(text.into()),
                pressed: true,
            }
        }

        const CTRL: Held = Held {
            shift: false,
            control: true,
            alt: false,
        };

        #[test]
        fn ctrl_z_with_alt_up_is_the_letter_and_its_control_code_is_dropped() {
            let mut input = Win32Input::default();
            let down = read(&mut input, CTRL, message(WM_KEYDOWN, 0x5A, 0));
            assert_eq!(
                down.events,
                [
                    EdEvent::ModifiersChanged(Mods {
                        shift: false,
                        control: true,
                        alt: false
                    }),
                    EdEvent::Key {
                        key: EdKey::Character("z".into()),
                        text: None,
                        pressed: true
                    },
                ]
            );
            let code = read(&mut input, CTRL, message(WM_CHAR, 0x1A, 0));
            assert!(code.events.is_empty(), "{:?}", code.events);
            assert_eq!(code.reply, Reply::Return(0));
        }

        #[test]
        fn altgr_q_is_the_text_at_with_control_not_held() {
            let mut input = Win32Input::default();
            let altgr = Held {
                shift: false,
                control: true,
                alt: true,
            };
            let down = read(&mut input, altgr, message(WM_KEYDOWN, 0x51, 0));
            assert_eq!(
                down.events,
                [EdEvent::ModifiersChanged(Mods {
                    shift: false,
                    control: false,
                    alt: true
                })],
                "no key: Ctrl with Alt is not a command"
            );
            let typed = read(&mut input, altgr, message(WM_CHAR, '@' as usize, 0));
            assert_eq!(typed.events, [character("@")]);
        }

        #[test]
        fn a_plain_letter_is_the_key_with_its_text_when_the_character_comes() {
            let mut input = Win32Input::default();
            let none = Held::default();
            assert!(read(&mut input, none, message(WM_KEYDOWN, 0x50, 0)).events.is_empty());
            assert_eq!(
                read(&mut input, none, message(WM_CHAR, 'p' as usize, 0)).events,
                [character("p")]
            );
        }

        #[test]
        fn an_input_method_result_commits_once_and_is_not_passed_on() {
            let mut input = Win32Input::default();
            let none = Held::default();
            let mut method = |what: ImeText| match what {
                ImeText::Result => Some("\u{3042}".to_owned()),
                ImeText::Composition => None,
            };
            let start = input.read(message(WM_IME_STARTCOMPOSITION, 0, 0), none, &mut method);
            assert_eq!(start.reply, Reply::Return(0));
            let commit = input.read(
                message(WM_IME_COMPOSITION, 0, GCS_RESULTSTR as isize),
                none,
                &mut method,
            );
            assert_eq!(
                commit.events,
                [EdEvent::Ime(EdIme::Commit("\u{3042}".into()))]
            );
            assert_eq!(commit.reply, Reply::Return(0), "the system does not send it on");
            let again = input.read(message(WM_IME_CHAR, 0x3042, 0), none, &mut method);
            assert!(again.events.is_empty() && again.reply == Reply::Return(0));
            let typed = input.read(message(WM_CHAR, 0x3042, 0), none, &mut method);
            assert!(typed.events.is_empty(), "{:?}", typed.events);
            let end = input.read(message(WM_IME_ENDCOMPOSITION, 0, 0), none, &mut method);
            assert_eq!(end.events, [EdEvent::Ime(EdIme::Preedit(String::new()))]);
            assert_eq!(
                input
                    .read(message(WM_CHAR, 'a' as usize, 0), none, &mut method)
                    .events,
                [character("a")],
                "typing goes on after the composition"
            );
        }

        #[test]
        fn a_composition_in_progress_is_the_preedit() {
            let mut input = Win32Input::default();
            let mut method = |what: ImeText| match what {
                ImeText::Result => None,
                ImeText::Composition => Some("ni".to_owned()),
            };
            let read = input.read(
                message(WM_IME_COMPOSITION, 0, GCS_COMPSTR as isize),
                Held::default(),
                &mut method,
            );
            assert_eq!(read.events, [EdEvent::Ime(EdIme::Preedit("ni".into()))]);
        }

        #[test]
        fn a_surrogate_pair_is_one_character() {
            let mut input = Win32Input::default();
            let none = Held::default();
            let first = read(&mut input, none, message(WM_CHAR, 0xD83D, 0));
            assert!(first.events.is_empty(), "the high half waits");
            let second = read(&mut input, none, message(WM_CHAR, 0xDE00, 0));
            assert_eq!(second.events, [character("\u{1F600}")]);
            let lone = read(&mut input, none, message(WM_CHAR, 0xDE00, 0));
            assert!(lone.events.is_empty(), "a low half alone is nothing");
            read(&mut input, none, message(WM_CHAR, 0xD83D, 0));
            let broken = read(&mut input, none, message(WM_CHAR, 'x' as usize, 0));
            assert_eq!(broken.events, [character("x")], "a lost pair does not stick");
        }

        #[test]
        fn space_is_one_key_with_its_text_and_its_character_is_dropped() {
            let mut input = Win32Input::default();
            let none = Held::default();
            let down = read(&mut input, none, message(WM_KEYDOWN, 0x20, 0));
            assert_eq!(
                down.events,
                [EdEvent::Key {
                    key: EdKey::Named(NamedKey::Space),
                    text: Some(" ".into()),
                    pressed: true
                }]
            );
            assert!(read(&mut input, none, message(WM_CHAR, 0x20, 0)).events.is_empty());
            assert_eq!(
                read(&mut input, none, message(WM_CHAR, 0x20, 0)).events,
                [character(" ")],
                "a space that no key made is text"
            );
        }

        #[test]
        fn a_bare_modifier_is_the_modifiers_then_its_key() {
            let mut input = Win32Input::default();
            let shift = Held {
                shift: true,
                ..Held::default()
            };
            let down = read(&mut input, shift, message(WM_KEYDOWN, 0x10, 0));
            assert_eq!(
                down.events,
                [
                    EdEvent::ModifiersChanged(Mods {
                        shift: true,
                        control: false,
                        alt: false
                    }),
                    EdEvent::Key {
                        key: EdKey::Named(NamedKey::Shift),
                        text: None,
                        pressed: true
                    },
                ]
            );
            let lost = read(&mut input, shift, message(WM_KILLFOCUS, 0, 0));
            assert_eq!(lost.events, [EdEvent::ModifiersChanged(Mods::default())]);
        }

        #[test]
        fn commands_are_named_and_their_control_characters_dropped() {
            let mut input = Win32Input::default();
            let none = Held::default();
            for (vk, key) in [
                (0x1B, NamedKey::Escape),
                (0x0D, NamedKey::Enter),
                (0x08, NamedKey::Backspace),
                (0x09, NamedKey::Tab),
                (0x2E, NamedKey::Delete),
                (0x25, NamedKey::ArrowLeft),
                (0x70, NamedKey::Other),
            ] {
                let down = read(&mut input, none, message(WM_KEYDOWN, vk, 0));
                assert_eq!(
                    down.events,
                    [EdEvent::Key {
                        key: EdKey::Named(key),
                        text: None,
                        pressed: true
                    }],
                    "{vk:#x}"
                );
            }
            for code in [0x1B, 0x0D, 0x08, 0x09, 0x7F] {
                assert!(read(&mut input, none, message(WM_CHAR, code, 0)).events.is_empty());
            }
            assert!(
                read(&mut input, none, message(WM_KEYDOWN, 0xE5, 0)).events.is_empty(),
                "a key an input method took is nothing"
            );
        }

        #[test]
        fn the_pointer_is_tracked_once_and_a_press_is_taken_and_given_back() {
            let mut input = Win32Input::default();
            let none = Held::default();
            let first = read(&mut input, none, message(WM_MOUSEMOVE, 0, at(10, 20)));
            assert_eq!(first.events, [EdEvent::CursorMoved(10, 20)]);
            assert!(first.track_leave);
            assert!(!read(&mut input, none, message(WM_MOUSEMOVE, 0, at(11, 20))).track_leave);
            let down = read(&mut input, none, message(WM_LBUTTONDOWN, 1, at(11, 20)));
            assert_eq!(
                down.events,
                [EdEvent::Mouse {
                    button: EdButton::Left,
                    pressed: true
                }]
            );
            assert_eq!(down.grab, Grab::Take);
            let up = read(&mut input, none, message(WM_LBUTTONUP, 0, at(-5, 20)));
            assert_eq!(
                up.events,
                [
                    EdEvent::CursorMoved(-5, 20),
                    EdEvent::Mouse {
                        button: EdButton::Left,
                        pressed: false
                    }
                ],
                "a release off the window's left edge keeps its sign"
            );
            assert_eq!(up.grab, Grab::Release);
            let both = read(&mut input, none, message(WM_RBUTTONUP, 1, at(-5, 20)));
            assert_eq!(both.grab, Grab::Keep, "the left button is still down");
            let gone = read(&mut input, none, message(WM_MOUSELEAVE, 0, 0));
            assert_eq!(gone.events, [EdEvent::CursorLeft]);
            assert!(read(&mut input, none, message(WM_MOUSEMOVE, 0, at(1, 1))).track_leave);
        }

        #[test]
        fn the_wheel_counts_notches_up_positive() {
            let mut input = Win32Input::default();
            let none = Held::default();
            let up = read(&mut input, none, message(WM_MOUSEWHEEL, (120u16 as usize) << 16, 0));
            assert_eq!(up.events, [EdEvent::Wheel(EdDelta::Lines(1.0))]);
            let down = read(
                &mut input,
                none,
                message(WM_MOUSEWHEEL, ((-240i16) as u16 as usize) << 16, 0),
            );
            assert_eq!(down.events, [EdEvent::Wheel(EdDelta::Lines(-2.0))]);
            assert_eq!(down.reply, Reply::Return(0));
        }

        #[test]
        fn the_window_says_where_it_is_and_how_big() {
            let mut input = Win32Input::default();
            let none = Held::default();
            assert_eq!(
                read(&mut input, none, message(WM_MOVE, 0, at(-1920, 40))).events,
                [EdEvent::Moved(-1920, 40)]
            );
            assert_eq!(
                read(&mut input, none, message(WM_SIZE, 0, at(900, 700))).events,
                [EdEvent::Resized(900, 700)]
            );
            assert!(read(&mut input, none, message(WM_SIZE, 1, 0)).events.is_empty());
            let closed = read(&mut input, none, message(WM_CLOSE, 0, 0));
            assert_eq!(closed.events, [EdEvent::CloseRequested]);
            assert_eq!(closed.reply, Reply::Return(0));
        }
    }
}
