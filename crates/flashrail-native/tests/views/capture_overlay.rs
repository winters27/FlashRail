//! The capture overlay's view in a test window: what it hands the editor and what it presents.
//!
//! These prove the view's wiring: the editor's own drawing and rules are held by the editor's
//! unit tests, so a case here compares frames and reads the editor through its public API,
//! never fixed rectangles of the dock or the columns.

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::display_map::DesktopGeometry;
use flashrail_core::markup::Tool;
use flashrail_core::preferences::{AfterCapture, Screenshot};
use flashrail_native::ui::capture::editor::event::EdEvent;
use flashrail_native::ui::capture::editor::host::HostFacts;
use flashrail_native::ui::capture::editor::{
    ChosenRegion, EditorPlacement, Overlay, OverlayOutcome,
};
use flashrail_native::ui::capture::overlay::{OverlayView, Wake};
use flashrail_native::ui::capture::tiles::PaddedTile;
use gpui::{
    point, px, size, Entity, Keystroke, Modifiers, MouseButton, TestAppContext, VisualTestContext,
};
use image::{ImageBuffer, Rgba};

/// A view in a small test window, with the context that drives it.
pub struct Seat {
    pub view: Entity<OverlayView>,
    pub cx: VisualTestContext,
    pub device: (u32, u32),
}

/// Settings under which a released drag keeps editing in place and Copy closes.
pub fn plain() -> Screenshot {
    let mut settings = Screenshot::default();
    settings.after = AfterCapture::Edit;
    settings.capture.copy_and_edit = false;
    settings.capture.close_after_copy = true;
    settings.capture.confirm_on_close = false;
    settings
}

/// The capture screen over a made-up desktop, in a window of `logical` size at display scale
/// `scale`.
pub fn open_picker(
    cx: &mut TestAppContext,
    logical: (u32, u32),
    scale: f32,
    settings: Screenshot,
) -> Seat {
    let device = (
        (logical.0 as f32 * scale).round() as u32,
        (logical.1 as f32 * scale).round() as u32,
    );
    let handle = cx.open_window(
        size(px(logical.0 as f32), px(logical.1 as f32)),
        move |_, cx| {
            let shot = ImageBuffer::from_fn(device.0, device.1, |x, y| {
                Rgba([(x % 251) as u8, (y % 241) as u8, ((x + y) % 239) as u8, 255])
            });
            let mut host = HostFacts::headless((0, 0), device);
            host.scale = f64::from(scale);
            let overlay = Overlay::new(
                host,
                None,
                DesktopGeometry::bitmap(device.0, device.1),
                shot,
                None,
                settings,
            );
            OverlayView::new(overlay, Wake::new(), cx)
        },
    );
    seated(cx, handle, device, scale)
}

/// The editor window over a 400 x 300 picture, in a 900 x 700 window at scale 1.
pub fn open_editor(cx: &mut TestAppContext, settings: Screenshot) -> Seat {
    let handle = cx.open_window(size(px(900.0), px(700.0)), move |_, cx| {
        let picture = ImageBuffer::from_pixel(400, 300, Rgba([200, 120, 40, 255]));
        let placement = EditorPlacement {
            pos: (100, 80),
            size: (900, 700),
            picture_at: (250, 200),
            scale: 1.0,
        };
        let host = HostFacts::headless((100, 80), (900, 700));
        let overlay =
            Overlay::new_for_editor(host, None, ChosenRegion { picture, placement }, settings);
        OverlayView::new(overlay, Wake::new(), cx)
    });
    seated(cx, handle, (900, 700), 1.0)
}

fn seated(
    cx: &mut TestAppContext,
    handle: gpui::WindowHandle<OverlayView>,
    device: (u32, u32),
    scale: f32,
) -> Seat {
    let view = handle.entity(cx).expect("the window's view");
    let mut seat = Seat {
        view,
        cx: VisualTestContext::from_window(handle.into(), cx),
        device,
    };
    seat.cx.simulate_scale_factor_change(scale);
    seat.cx.simulate_window_hover(true);
    seat.focus();
    seat.settle();
    seat
}

impl Seat {
    /// Draws what is dirty and runs what is queued.
    pub fn settle(&mut self) {
        self.cx.update(|window, _| window.refresh());
        self.cx.run_until_parked();
    }

    pub fn focus(&mut self) {
        let view = self.view.clone();
        self.cx
            .update(|window, cx| view.update(cx, |view, cx| view.focus(window, cx)));
        self.settle();
    }

    pub fn read<R>(&mut self, f: impl FnOnce(&OverlayView) -> R) -> R {
        self.view.read_with(&self.cx, |view, _| f(view))
    }

    /// Hands the editor `event` as the window's input would.
    pub fn send(&mut self, event: EdEvent) {
        let view = self.view.clone();
        self.cx
            .update(|_, cx| view.update(cx, |view, cx| view.send(event, cx)));
        self.settle();
    }

    pub fn moved(&mut self, x: f32, y: f32, held: bool) {
        let button = held.then_some(MouseButton::Left);
        self.cx
            .simulate_mouse_move(point(px(x), px(y)), button, Modifiers::none());
        self.settle();
    }

    pub fn pressed(&mut self, x: f32, y: f32) {
        self.cx
            .simulate_mouse_down(point(px(x), px(y)), MouseButton::Left, Modifiers::none());
        self.settle();
    }

    pub fn released(&mut self, x: f32, y: f32) {
        self.cx
            .simulate_mouse_up(point(px(x), px(y)), MouseButton::Left, Modifiers::none());
        self.settle();
    }

    /// A press at `from`, dragged to `to`, not yet let go (logical pixels).
    pub fn drag(&mut self, from: (f32, f32), to: (f32, f32)) {
        self.moved(from.0, from.1, false);
        self.pressed(from.0, from.1);
        self.moved(to.0, to.1, true);
    }

    /// The Text tool with a caret placed on the picture: the editor is typing.
    pub fn start_typing(&mut self) {
        self.cx
            .simulate_keystrokes(&Tool::Text.shortcut().to_string());
        self.moved(400.0, 300.0, false);
        self.pressed(400.0, 300.0);
        self.released(400.0, 300.0);
        assert!(self.read(|view| view.typing()), "the Text tool is typing");
    }

    pub fn keystroke(&mut self, keystroke: Keystroke) {
        self.cx
            .update(|window, cx| window.dispatch_keystroke(keystroke, cx));
        self.settle();
    }

    pub fn outcomes(&mut self) -> Vec<OverlayOutcome> {
        let view = self.view.clone();
        self.cx
            .update(|_, cx| view.update(cx, |view, _| view.take_outcomes()))
    }

    /// A hash of the frame the editor last drew.
    pub fn frame_hash(&mut self) -> u64 {
        self.read(|view| {
            view.overlay()
                .frame()
                .pixels()
                .iter()
                .flat_map(|word| word.to_le_bytes())
                .fold(0xcbf2_9ce4_8422_2325u64, |hash, byte| {
                    (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
                })
        })
    }

    /// Every tile has an entry in the window's atlas: it was painted.
    pub fn painted(&mut self, tiles: &[PaddedTile]) -> bool {
        self.cx.update(|window, _| {
            !tiles.is_empty()
                && tiles
                    .iter()
                    .all(|tile| window.has_image_atlas_entry(&tile.image))
        })
    }

    pub fn tiles(&mut self) -> Vec<PaddedTile> {
        self.read(|view| view.tiles().to_vec())
    }
}

/// The tiles are inside `w` x `h`, touch no other tile and add up to all of it.
fn covers(tiles: &[PaddedTile], w: u32, h: u32) -> bool {
    let area: u64 = tiles
        .iter()
        .map(|tile| u64::from(tile.w) * u64::from(tile.h))
        .sum();
    let inside = tiles.iter().all(|tile| {
        tile.x >= 0 && tile.y >= 0 && tile.x as u32 + tile.w <= w && tile.y as u32 + tile.h <= h
    });
    let apart = tiles.iter().enumerate().all(|(i, a)| {
        tiles[i + 1..].iter().all(|b| {
            a.x + a.w as i32 <= b.x
                || b.x + b.w as i32 <= a.x
                || a.y + a.h as i32 <= b.y
                || b.y + b.h as i32 <= a.y
        })
    });
    inside && apart && area == u64::from(w) * u64::from(h)
}

#[gpui::test]
fn the_first_paint_presents_tiles_over_the_window_and_an_unchanged_frame_rebuilds_none(
    cx: &mut TestAppContext,
) {
    let mut seat = open_picker(cx, (600, 400), 1.0, plain());
    let first = seat.tiles();
    assert!(covers(&first, 600, 400), "the tiles cover the window");
    assert!(seat.painted(&first), "every tile was painted");
    assert_eq!(seat.read(|view| view.rebuilt()), first.len());

    // The mode dock's flash is over after 700 ms; frames drawn after it are the same.
    std::thread::sleep(Duration::from_millis(900));
    seat.send(EdEvent::Redraw);
    let settled = seat.tiles();
    seat.send(EdEvent::Redraw);
    assert_eq!(
        seat.read(|view| view.rebuilt()),
        0,
        "a frame like the last rebuilds no tile"
    );
    let again = seat.tiles();
    assert!(settled
        .iter()
        .zip(&again)
        .all(|(a, b)| Arc::ptr_eq(&a.image, &b.image)));
    assert!(seat.painted(&again));
}

#[gpui::test]
fn a_drag_lands_on_the_device_pixels_its_scale_maps_it_to_and_the_tiles_cover_the_window(
    cx: &mut TestAppContext,
) {
    for scale in [1.0f32, 1.25, 1.5, 1.75, 2.0] {
        let mut seat = open_picker(cx, (400, 300), scale, plain());
        let device = seat.device;
        assert_eq!(
            seat.read(|view| view.overlay().frame().size()),
            device,
            "the editor draws at the window's device size, scale {scale}"
        );
        seat.drag((100.0, 80.0), (300.0, 200.0));
        let at = |logical: f32| (logical * scale).round() as i32;
        assert_eq!(
            seat.read(|view| view.overlay().picker_rect()),
            Some((at(100.0), at(80.0), at(200.0), at(120.0))),
            "the dragged rectangle in device pixels, scale {scale}"
        );
        let tiles = seat.tiles();
        assert!(
            covers(&tiles, device.0, device.1),
            "the tiles cover the window with no gap or overlap, scale {scale}"
        );
        assert!(
            seat.painted(&tiles),
            "every tile was painted, scale {scale}"
        );
    }
}

#[gpui::test]
fn after_a_drag_the_frame_differs_and_copy_answers_copied(cx: &mut TestAppContext) {
    let mut seat = open_picker(cx, (400, 300), 1.0, plain());
    let before = seat.frame_hash();
    seat.drag((100.0, 80.0), (300.0, 200.0));
    seat.released(300.0, 200.0);
    assert_ne!(seat.frame_hash(), before, "the selection changes the frame");
    assert!(
        seat.outcomes().is_empty(),
        "letting go keeps editing in place"
    );

    seat.cx.simulate_modifiers_change(Modifiers::control());
    seat.cx.simulate_keystrokes("ctrl-c");
    let outcomes = seat.outcomes();
    assert!(
        matches!(outcomes.as_slice(), [OverlayOutcome::Copied(picture)] if picture.dimensions() == (200, 120)),
        "Ctrl+C copies the 200 x 120 selection"
    );
}

#[gpui::test]
fn holding_the_switch_key_changes_the_frame_while_qr_is_the_mode(cx: &mut TestAppContext) {
    let mut seat = open_picker(cx, (400, 300), 1.0, plain());
    seat.moved(200.0, 150.0, false);
    seat.cx.simulate_keystrokes("tab tab tab");
    std::thread::sleep(Duration::from_millis(900));
    seat.send(EdEvent::Redraw);
    let at_rest = seat.frame_hash();

    seat.cx.simulate_modifiers_change(Modifiers::control());
    seat.settle();
    assert_ne!(
        seat.frame_hash(),
        at_rest,
        "QR's switch key flips what letting go does, and the frame says so"
    );

    seat.cx.simulate_modifiers_change(Modifiers::none());
    seat.settle();
    assert_eq!(seat.frame_hash(), at_rest, "and back when it is let go");
}

#[gpui::test]
fn altgr_q_types_an_at_sign_while_the_text_tool_is_typing(cx: &mut TestAppContext) {
    let mut seat = open_editor(cx, plain());
    let nothing_to_lose = seat
        .view
        .update(&mut seat.cx, |view, _| view.overlay_mut().ask_to_close());
    assert!(nothing_to_lose, "no ink yet");
    seat.start_typing();

    let altgr = Modifiers {
        control: true,
        alt: true,
        ..Modifiers::none()
    };
    seat.cx.simulate_modifiers_change(altgr);
    seat.keystroke(Keystroke {
        modifiers: altgr,
        key: "q".to_owned(),
        key_char: Some("@".to_owned()),
    });
    seat.cx.simulate_modifiers_change(Modifiers::none());
    seat.cx.simulate_keystrokes("enter");

    assert!(!seat.read(|view| view.typing()), "Enter keeps the text");
    let kept = seat
        .view
        .update(&mut seat.cx, |view, _| view.overlay_mut().ask_to_close());
    assert!(!kept, "the @ was typed once and kept as ink");
    assert!(seat.outcomes().is_empty(), "typing answers nothing");
}
