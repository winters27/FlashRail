//! The editor's chrome kept as fingerprints at 100 % (every surface drawn
//! over a busy picture, on a keyed editor frame and over a capture), and the
//! same frames at 125 to 200 %: the chrome laid out in chrome space and drawn
//! through the scaled writer, what frames the picture in device pixels, as
//! `render` draws them. So per-monitor scaling is proven to leave 100 %
//! exactly as it was, and to make nothing at another scale for another.

use flashrail_core::markup::Rgba as Color;
use flashrail_core::markup::{MarkLook, StepLook, StepPart, StepShape, Tool};
use image::{ImageBuffer, Rgba};

use super::chrome::*;
use super::dock::{draw_dock, draw_reading_frame_at, draw_target_at, DockAnim, ReadLook};
use super::flyout::{flyout_layout, has_flyout};
use super::geometry::{chrome_point, to_chrome, Rect4};
use super::paint::Canvas;
use super::panels::*;
use super::pick::{self, Look, PickMode};
use crate::ui::capture::backdrop::look::fingerprint;
use crate::ui::capture::pixels::{PixelWriter, Scaled};

/// A drawn frame: its pixels, its size, and what its scaled writers counted
/// (sprites made for another scale, pixels read back through logical blocks).
pub(super) struct Frame {
    pub px: Vec<u32>,
    pub w: usize,
    pub h: usize,
    pub counts: (u64, u64),
}

fn d(v: i32, s: f32) -> i32 {
    flashrail_core::display_map::to_device(v as f32, s)
}

/// A rect laid out at 1x, as the device rect it is at `s` (the picture and
/// the screens are device pixels; a scene keeps its proportions).
fn dr(r: Rect4, s: f32) -> Rect4 {
    flashrail_core::display_map::to_device_rect(r, s)
}

/// `f` drawn in chrome space at `s` over `c`, its counts added to `counts`.
fn chrome(c: &mut Canvas, s: f32, counts: &mut (u64, u64), f: impl FnOnce(&mut dyn PixelWriter)) {
    let mut out = Scaled::new(c, s);
    f(&mut out);
    let (a, b) = out.counts();
    counts.0 += a;
    counts.1 += b;
}

/// A busy picture: blocks in two colours with dark stripes like text.
fn busy(w: usize, h: usize) -> Vec<u32> {
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            if y % 24 < 3 && x % 320 < 250 {
                0x00_28_32_46
            } else if (x / 90 + y / 60) % 2 == 0 {
                0x00_EB_EE_F2
            } else {
                0x00_4A_5C_7A
            }
        })
        .collect()
}

/// A capture with every pixel its own, for the lenses.
fn shot(w: u32, h: u32) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    ImageBuffer::from_fn(w, h, |x, y| {
        Rgba([
            (x * 7 % 256) as u8,
            (y * 5 % 256) as u8,
            ((x + y) * 3 % 256) as u8,
            255,
        ])
    })
}

fn flyout_for(tool: Tool, rect: (i32, i32, i32, i32), shadow: bool) -> FlyoutFrame {
    let layout = flyout_layout(tool);
    let values = layout
        .sliders
        .iter()
        .map(|(s, _)| (s.range().0 * 2.0 + s.range().1) / 3.0)
        .collect();
    let color = Color::new_opaque(0xFF, 0x3B, 0x5C);
    FlyoutFrame {
        rect,
        on_right: true,
        pointer_y: 60,
        layout,
        values,
        color,
        palette: 1,
        open: 1.0,
        picking: tool == Tool::Pen,
        spectrum_at: None,
        step: (tool == Tool::Step)
            .then_some((StepLook::recipe(StepShape::ALL[2], color), StepPart::Body)),
        mark: (tool == Tool::Highlight).then_some(MarkLook {
            color,
            ..MarkLook::default()
        }),
        shadow,
        grip: None,
        sample: None,
    }
}

/// The editor window's busy picture, its device rect at `s`.
pub(super) fn editor_picture(s: f32) -> Rect4 {
    dr((60, 60, 700, 560), s)
}

/// The busiest editor window: the column with a tool in hand and one lit,
/// the row with one lit, a tip, Step's flyout, the discard question, the
/// frame line with its handles and the size readout, on the keyed frame.
pub(super) fn editor_frame(s: f32) -> Frame {
    const KEY: u32 = super::EDITOR_CLEAR;
    let (w, h) = (d(1280, s) as usize, d(800, s) as usize);
    let screen_d = (0, 0, w as i32, h as i32);
    let pic_d = editor_picture(s);
    let mut px = vec![KEY; w * h];
    let art = busy(pic_d.2 as usize, pic_d.3 as usize);
    for y in 0..pic_d.3 {
        for x in 0..pic_d.2 {
            px[(y + pic_d.1) as usize * w + (x + pic_d.0) as usize] =
                art[(y * pic_d.2 + x) as usize];
        }
    }
    let mut counts = (0, 0);
    let (screen, pic) = (to_chrome(screen_d, s), to_chrome(pic_d, s));
    {
        let mut c = Canvas::keyed(&mut px, w, h, KEY);
        chrome(&mut c, s, &mut counts, |c| {
            let look = ColumnLook {
                active: Some(Tool::Step),
                moving: false,
                ink: InkSlot {
                    color: 0xFF3B5C,
                    live: true,
                },
                can_undo: true,
                can_redo: false,
                shadow: false,
            };
            draw_tool_panel(c, &EDITOR_SLOTS, screen, pic, look, |i| {
                if i == 3 {
                    1.0
                } else if i == 4 {
                    0.4
                } else {
                    0.0
                }
            });
            draw_action_panel(c, screen, pic, &LOCKED_ACTIONS, false, |i| {
                if i == 1 {
                    1.0
                } else {
                    0.0
                }
            });
            draw_tooltip(
                c,
                screen,
                "Copy [Ctrl] + [C]  //  hold [Shift] to copy its text",
                520,
                700,
                false,
            );
            let origin = tool_panel_origin(&EDITOR_SLOTS, screen, pic);
            let layout = flyout_layout(Tool::Step);
            let rect = (
                origin.0 + tool_panel_dims(&EDITOR_SLOTS).0 + super::flyout::FLYOUT_GAP,
                origin.1,
                layout.w,
                layout.h,
            );
            draw_flyout(c, &flyout_for(Tool::Step, rect, false));
            draw_notice_bar(
                c,
                &[
                    "Close without saving your marks?",
                    "[Esc] again to discard  //  any other key keeps editing",
                ],
                Some(pic),
                Some((origin.0, origin.1, 42, 543)),
                screen,
                0x00_FF_B0_20,
                false,
            );
        });
        draw_selection_frame_at(
            &mut c,
            (pic_d.0, pic_d.1, pic_d.0 + pic_d.2, pic_d.1 + pic_d.3),
            true,
            false,
            s,
        );
        draw_dimension_chip_at(
            &mut c,
            pic_d,
            (pic_d.0 + d(40, s), pic_d.1 + d(40, s), 300, 200),
            300,
            200,
            false,
            s,
        );
    }
    Frame { px, w, h, counts }
}

/// Over a capture, glass blurred: the picker's column and row, a tip, a
/// notice, the frame with handles and the readout, the magnifier, the
/// loupe, the dock, a hover target, the QR look while reading, the
/// timeline and select mode's pick.
pub(super) fn capture_frame(s: f32) -> Frame {
    let (w, h) = (d(1600, s) as usize, d(1000, s) as usize);
    let screen_d = (0, 0, w as i32, h as i32);
    let sel_d = dr((420, 260, 520, 360), s);
    let mut px = busy(w, h);
    let picture = shot(w as u32, h as u32);
    let mut counts = (0, 0);
    let (screen, sel) = (to_chrome(screen_d, s), to_chrome(sel_d, s));
    super::glass::set_blur(true);
    {
        let mut c = Canvas::new(&mut px, w, h);
        chrome(&mut c, s, &mut counts, |c| {
            let slots = ToolSet::Picker.slots();
            let look = ColumnLook {
                active: Some(Tool::Arrow),
                moving: false,
                ink: InkSlot {
                    color: 0x2080FF,
                    live: true,
                },
                can_undo: true,
                can_redo: true,
                shadow: true,
            };
            draw_tool_panel(
                c,
                slots,
                screen,
                sel,
                look,
                |i| if i == 5 { 1.0 } else { 0.0 },
            );
            draw_action_panel(c, screen, sel, &CAPTURE_ACTIONS, true, |i| {
                if i == 3 {
                    0.6
                } else {
                    0.0
                }
            });
            draw_tooltip(c, screen, "Rectangle [R]", 960, 300, true);
            draw_notice_bar(
                c,
                &["Select mode", "click ink to move it  //  [Del] removes"],
                None,
                None,
                screen,
                crate::ui::capture::backdrop::look::text::PRIMARY,
                true,
            );
        });
        draw_selection_frame_at(
            &mut c,
            (sel_d.0, sel_d.1, sel_d.0 + sel_d.2, sel_d.1 + sel_d.3),
            true,
            true,
            s,
        );
        draw_dimension_chip_at(
            &mut c,
            screen_d,
            sel_d,
            sel_d.2 as u32,
            sel_d.3 as u32,
            true,
            s,
        );
        chrome(&mut c, s, &mut counts, |c| {
            draw_magnifier(c, screen, &picture, (d(200, s), d(120, s)), (0, 0));
            draw_color_loupe(
                c,
                screen,
                &picture,
                (d(1100, s), d(650, s)),
                (0, 0),
                false,
                true,
            );
            let dock = pick::dock_layout(screen, &PickMode::offered(2, true), false);
            let anim = DockAnim {
                sweep: None,
                decode: None,
                pressed: true,
                cursor_on: true,
            };
            draw_dock(c, &dock, PickMode::Screen, Some(PickMode::Auto), &anim);
        });
        let screen = {
            let (w, h) = PixelWriter::size(&c);
            (0, 0, w, h)
        };
        draw_target_at(
            &mut c,
            dr((60, 640, 300, 200), s),
            screen,
            "Notepad",
            (300, 200),
            s,
        );
        let read = ReadLook {
            kind: Look::Qr,
            reading: Some(std::time::Duration::from_millis(400)),
            sweep: Some(0.2),
            links_open: true,
        };
        draw_reading_frame_at(
            &mut c,
            dr((1100, 120, 300, 260), s),
            screen,
            &read,
            Some("Browser"),
            s,
        );
        chrome(&mut c, s, &mut counts, |c| {
            super::video::draw_timeline_bar(
                c,
                to_chrome(dr((0, 760, 1600, 240), s), s),
                30.0,
                90.0,
                "End",
                &[10.0, 30.0],
                super::glass::Grip::Rest,
            );
        });
        let pick = dr((600, 700, 160, 120), s);
        super::glass::draw_pick(
            &mut c,
            (pick.0, pick.1, pick.0 + pick.2, pick.1 + pick.3),
            s,
        );
    }
    super::glass::set_blur(false);
    Frame { px, w, h, counts }
}

/// Every tool's flyout, fully out, on the keyed frame, the record dock and
/// a loupe without its hint beside them.
pub(super) fn flyouts_frame(s: f32) -> Frame {
    const KEY: u32 = super::EDITOR_CLEAR;
    let (w, h) = (d(2400, s) as usize, d(900, s) as usize);
    let mut px = busy(w, h);
    let mut counts = (0, 0);
    {
        let mut c = Canvas::keyed(&mut px, w, h, KEY);
        let picture = shot(w as u32, h as u32);
        chrome(&mut c, s, &mut counts, |c| {
            let mut x = 20;
            for tool in Tool::ALL.into_iter().filter(|&t| has_flyout(t)) {
                let l = flyout_layout(tool);
                draw_flyout(c, &flyout_for(tool, (x, 20, l.w, l.h), false));
                x += l.w + 30;
            }
            draw_color_loupe(
                c,
                (0, 0, 2400, 900),
                &picture,
                (d(300, s), d(560, s)),
                (0, 0),
                true,
                false,
            );
            let dock = pick::dock_layout((600, 500, 1200, 400), &PickMode::offered(1, false), true);
            draw_dock(
                c,
                &dock,
                PickMode::Auto,
                None,
                &DockAnim {
                    sweep: None,
                    decode: None,
                    pressed: false,
                    cursor_on: true,
                },
            );
        });
    }
    Frame { px, w, h, counts }
}

/// The scrolling editor's page map, in device pixels at `s`.
pub(super) fn page_map_frame(s: f32) -> Frame {
    let (w, h) = (d(1300, s) as usize, d(900, s) as usize);
    let mut px = busy(w, h);
    let map = crate::ui::capture::page_map::map_rect(w as i32, h as i32, true, s);
    let size = crate::ui::capture::page_map::thumb_size((1064, 10845), map, s);
    let thumb = ImageBuffer::from_fn(size.0, size.1, |x, y| {
        Rgba([(x * 9 % 256) as u8, (y % 256) as u8, 120, 255])
    });
    let view = crate::ui::capture::page_map::View {
        doc_h: 11000,
        view_h: h as i32,
        y: 3000,
    };
    crate::ui::capture::page_map::draw(
        &mut Canvas::keyed(&mut px, w, h, super::EDITOR_CLEAR),
        map,
        &thumb,
        view,
        14,
        10845,
        crate::ui::capture::backdrop::look::text::SELECTED,
        true,
        s,
    );
    Frame {
        px,
        w,
        h,
        counts: (0, 0),
    }
}

/// The editor's chrome at 100 %, pixel for pixel as before per-monitor
/// scaling came in.
#[test]
fn the_editor_chrome_keeps_its_golden_pixels() {
    let got = [
        editor_frame(1.0),
        capture_frame(1.0),
        flyouts_frame(1.0),
        page_map_frame(1.0),
    ]
    .map(|f| fingerprint(&f.px));
    // Retaken 2026-11-29 when the overlay's glass stepped up from near black
    // (#09090B) to graphite (#1E1E22) for OLED screens, and again the same day
    // for the white button's new edge, the small controls laid as white over
    // the glass, the captions and disabled ink that keep their contrast on it,
    // and the cut-out colour off the grey axis; the page map has none of these.
    // Retaken again that day for Brandon's picks: slider B (the capture's
    // timeline and the flyouts) and the reading tag's glyph and plain words.
    // Retaken after 2.0.0 when Move joined the column (the first two only).
    // Retaken when the words went through skrifa's hinted outlines instead of
    // ab_glyph's (the first three only).
    assert_eq!(
        got,
        [
            15483370284995903079,
            5235300077113179088,
            15878536755085899591,
            8760299531919591237
        ],
        "the editor's chrome changed at 100 %"
    );
}

/// At Brandon's 150 % and 200 %, and the fractions that round both ways,
/// every frame's chrome is made at its scale (no sprite for another) and
/// nothing is blended through logical blocks (which would flatten the text
/// under it into blocks); the frame is the size the scale makes it.
#[test]
fn every_chrome_frame_draws_at_every_scale() {
    for s in [1.25f32, 1.5, 1.75, 2.0] {
        for (name, f) in [
            ("editor", editor_frame(s)),
            ("capture", capture_frame(s)),
            ("flyouts", flyouts_frame(s)),
        ] {
            assert_eq!(
                f.counts,
                (0, 0),
                "{name} at {s}: (made for another scale, read through blocks)"
            );
            assert_eq!(f.px.len(), f.w * f.h);
        }
    }
}

/// The busiest editor window at 200 % still cuts to a region of whole
/// rectangles under the cap (its rounded corners are twice as many rows).
#[test]
fn the_busiest_editor_frame_cuts_under_the_cap_at_every_scale() {
    for s in [1.5f32, 2.0] {
        let f = editor_frame(s);
        let pic = editor_picture(s);
        let keep = Some((pic.0, pic.1, pic.0 + pic.2, pic.1 + pic.3));
        let rects =
            crate::ui::capture::pixels::drawn_rects(&f.px, f.w, f.h, keep, super::EDITOR_CLEAR);
        assert!(
            rects.len() <= crate::ui::capture::pixels::MAX_RECTS,
            "{} rectangles at {s}",
            rects.len()
        );
        assert!(
            !f.px.contains(&super::EDITOR_CLEAR) || rects.len() > 1,
            "cut to shape at {s}"
        );
    }
}

/// The editor window placed at a scale has room for its column and every
/// flyout at that scale: laid out in chrome space and back in device pixels,
/// they end inside the window (a short picture, its column taller than it).
#[test]
fn the_editor_window_has_room_for_its_chrome_at_its_scale() {
    let m = flashrail_core::display_map::MonitorRect::new(0, 0, 3840, 2160);
    for s in [1.0f32, 1.5, 2.0] {
        for pic in [(600, 400, 900, 700), (600, 900, 300, 80)] {
            let p = super::geometry::editor_placement(pic, m, s).unwrap();
            let window = (0, 0, p.size.0 as i32, p.size.1 as i32);
            let pic_d = (p.picture_at.0, p.picture_at.1, pic.2, pic.3);
            let (screen, sel) = (to_chrome(window, s), to_chrome(pic_d, s));
            let origin = tool_panel_origin(&EDITOR_SLOTS, screen, sel);
            let (cw, ch) = tool_panel_dims(&EDITOR_SLOTS);
            let fits = |r: Rect4, what: &str| {
                let d = flashrail_core::display_map::to_device_rect(r, s);
                assert!(
                    d.0 >= 0 && d.1 >= 0 && d.0 + d.2 <= window.2 && d.1 + d.3 <= window.3,
                    "{what} {d:?} outside {window:?} at {s} for {pic:?}"
                );
            };
            fits((origin.0, origin.1, cw, ch), "the column");
            for tool in Tool::ALL.into_iter().filter(|&t| has_flyout(t)) {
                let l = flyout_layout(tool);
                // Kept on the window down the way, as `flyout_rect` keeps it.
                let h = l.h.min(screen.3);
                let (x, _) =
                    super::tools::flyout_side(origin.0, cw, l.w, (screen.0, screen.2), true);
                fits((x, origin.1.clamp(0, screen.3 - h), l.w, h), "a flyout");
            }
            let row = action_panel_origin(screen, sel, &LOCKED_ACTIONS);
            let (rw, rh) = action_panel_dims(&LOCKED_ACTIONS);
            fits((row.0, row.1, rw, rh), "the action row");
        }
    }
}

/// A device rect taken outward into chrome space covers the device rect
/// whole, so a panel placed outside it never lands on a picture pixel.
#[test]
fn a_rect_taken_into_chrome_space_rounds_outward() {
    for s in [1.25f32, 1.5, 1.75, 2.0] {
        for r in [
            (0, 0, 1, 1),
            (7, 13, 101, 37),
            (61, 59, 700, 561),
            (-31, 5, 9, 2),
        ] {
            let back = flashrail_core::display_map::to_device_rect(to_chrome(r, s), s);
            assert!(
                back.0 <= r.0
                    && back.1 <= r.1
                    && back.0 + back.2 >= r.0 + r.2
                    && back.1 + back.3 >= r.1 + r.3,
                "{r:?} at {s}: {back:?}"
            );
            // And by less than a chrome pixel each side.
            assert!(
                r.0 - back.0 < s.ceil() as i32 + 1
                    && back.0 + back.2 - r.0 - r.2 < s.ceil() as i32 + 1,
                "{r:?} at {s}"
            );
        }
    }
    assert_eq!(to_chrome((7, 13, 101, 37), 1.0), (7, 13, 101, 37));
}

/// The column and the row drawn at 150 % beside a picture leave every one of
/// its device pixels as it was.
#[test]
fn panels_beside_a_device_picture_never_cover_it() {
    for s in [1.5f32, 1.75, 2.0] {
        let (w, h) = (d(1280, s) as usize, d(800, s) as usize);
        // A picture whose edges fall mid-block.
        let pic_d = (d(60, s) + 1, d(60, s) + 1, d(700, s) - 1, d(560, s) - 1);
        let mut px = vec![0x00_10_10_10u32; w * h];
        for y in pic_d.1..pic_d.1 + pic_d.3 {
            for x in pic_d.0..pic_d.0 + pic_d.2 {
                px[y as usize * w + x as usize] = 0x00_5A_78_A0;
            }
        }
        let before = px.clone();
        {
            let mut c = Canvas::new(&mut px, w, h);
            let mut out = Scaled::new(&mut c, s);
            let (screen, pic) = (
                to_chrome((0, 0, w as i32, h as i32), s),
                to_chrome(pic_d, s),
            );
            let look = ColumnLook {
                active: Some(Tool::Pen),
                moving: false,
                ink: InkSlot {
                    color: 0xFF3B5C,
                    live: true,
                },
                can_undo: true,
                can_redo: true,
                shadow: false,
            };
            draw_tool_panel(&mut out, &EDITOR_SLOTS, screen, pic, look, |_| 0.0);
            draw_action_panel(&mut out, screen, pic, &LOCKED_ACTIONS, false, |_| 0.0);
        }
        for y in pic_d.1..pic_d.1 + pic_d.3 {
            for x in pic_d.0..pic_d.0 + pic_d.2 {
                let i = y as usize * w + x as usize;
                assert_eq!(
                    px[i], before[i],
                    "a panel covers picture pixel ({x}, {y}) at {s}"
                );
            }
        }
        assert_ne!(px, before, "the panels are drawn at {s}");
    }
}

/// Hit tests land where the buttons are drawn: at 150 % and 175 % every
/// device pixel of a column button's and an action button's drawn box
/// (bar its outermost ring, where a button's sprite and its block can part
/// by a pixel) picks that button through the pointer's chrome pixel, and
/// the pixels just past the column pick none.
#[test]
fn chrome_hit_tests_land_where_the_buttons_are_drawn() {
    for s in [1.5f32, 1.75] {
        let (screen, pic) = (
            to_chrome((0, 0, d(1280, s), d(800, s)), s),
            to_chrome(editor_picture(s), s),
        );
        let origin = tool_panel_origin(&EDITOR_SLOTS, screen, pic);
        for i in 0..EDITOR_SLOTS.len() {
            let b =
                flashrail_core::display_map::to_device_box(slot_rect(&EDITOR_SLOTS, origin, i), s);
            for y in b.1 + 1..b.1 + b.3 - 1 {
                for x in b.0 + 1..b.0 + b.2 - 1 {
                    assert_eq!(
                        slot_at(&EDITOR_SLOTS, origin, chrome_point((x, y), s)).map(|(j, _)| j),
                        Some(i),
                        "slot {i} at ({x}, {y}) at {s}"
                    );
                }
            }
        }
        let (cw, ch) = tool_panel_dims(&EDITOR_SLOTS);
        let col = flashrail_core::display_map::to_device_rect((origin.0, origin.1, cw, ch), s);
        for y in (col.1..col.1 + col.3).step_by(7) {
            for x in [col.0 - 2, col.0 + col.2 + 1] {
                assert!(
                    slot_at(&EDITOR_SLOTS, origin, chrome_point((x, y), s)).is_none(),
                    "past the column at ({x}, {y}) at {s}"
                );
            }
        }
        let row = action_panel_origin(screen, pic, &LOCKED_ACTIONS);
        for (i, r) in action_rects(row, &LOCKED_ACTIONS).into_iter().enumerate() {
            let b = flashrail_core::display_map::to_device_box(r, s);
            for y in b.1 + 1..b.1 + b.3 - 1 {
                for x in b.0 + 1..b.0 + b.2 - 1 {
                    assert_eq!(
                        action_at(row, chrome_point((x, y), s), &LOCKED_ACTIONS).map(|(j, _)| j),
                        Some(i),
                        "action {i} at ({x}, {y}) at {s}"
                    );
                }
            }
        }
    }
}

/// The pointer's chrome pixel is the logical pixel whose device block holds
/// it, at every scale.
#[test]
fn the_pointer_lands_in_the_block_that_holds_it() {
    for s in [1.25f32, 1.5, 1.75, 2.0] {
        for v in 0..60 {
            let block = d(v, s)..d(v + 1, s);
            for p in block {
                assert_eq!(chrome_point((p, p), s), (v, v), "{p} at {s}");
            }
        }
    }
    assert_eq!(chrome_point((-3, 9), 1.0), (-3, 9));
}

/// The selection at 150 %, 175 % and 200 %: its line a hairline just
/// outside the box on every side, its handles centred on the line, and
/// every handle pixel grabbing the side or corner it is drawn on at the
/// grab's reach for that scale.
#[test]
fn the_selection_draws_on_the_device_edge_and_its_handles_grab_what_they_show() {
    use flashrail_core::markup::{hit_test_edge_scaled, Edge};
    for s in [1.5f32, 1.75, 2.0] {
        let (w, h) = (400usize, 300usize);
        let mut px = vec![0u32; w * h];
        let sel = (80, 60, 321, 241);
        super::glass::draw_selection_px(
            &mut crate::ui::capture::pixels::Pixels::new(&mut px, w, h),
            sel,
            true,
            false,
            s,
        );
        let t = crate::ui::capture::backdrop::look::paint::hair(s) as i32;
        let side = super::glass::handle_side(s);
        let lit = |x: i32, y: i32| px[y as usize * w + x as usize] & 0xFF >= 0xB0;
        // The line: on the corner just outside the box, `t` thick, never inside.
        for j in 0..t {
            assert!(lit(sel.0 - 1 - j, sel.1 - 1 - j), "corner at {s}");
        }
        assert!(
            !lit(sel.0 - 1 - t - side, sel.1 + 40),
            "nothing well outside at {s}"
        );
        assert!(
            !lit(sel.0, sel.1 + 40) && !lit(sel.0 + 30, sel.1),
            "nothing inside at {s}"
        );
        // The top left handle: `side` across, as far past the line on one
        // side as on the other, and nothing lit just before it.
        let (ax, ay) = (sel.0 - t, sel.1 - t);
        let (hx, hy) = (ax + (t - side).div_euclid(2), ay + (t - side).div_euclid(2));
        assert_eq!(
            ax - hx,
            hx + side - (ax + t),
            "centred on the {t} px line at {s}"
        );
        for x in hx..hx + side {
            assert!(lit(x, sel.1 - 1), "handle column {x} at {s}");
        }
        assert!(
            !lit(hx - 1, sel.1 - 1) && !lit(sel.0 + 2, hy - 1),
            "the handle ends where it should at {s}"
        );
        let rect = (
            sel.0 as f32,
            sel.1 as f32,
            (sel.2 - sel.0) as f32,
            (sel.3 - sel.1) as f32,
        );
        for dy in 0..side {
            for dx in 0..side {
                let p = ((hx + dx) as f32, (hy + dy) as f32);
                assert!(
                    lit(hx + dx, hy + dy),
                    "handle pixel ({dx}, {dy}) drawn at {s}"
                );
                assert_eq!(
                    hit_test_edge_scaled(rect, p, s),
                    Edge::TopLeft,
                    "handle pixel ({dx}, {dy}) at {s}"
                );
            }
        }
    }
}
