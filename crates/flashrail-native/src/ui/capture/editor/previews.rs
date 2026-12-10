//! Pictures of the chrome to judge by eye, written to `target/` by ignored
//! tests: `cargo test --release -p flashrail-native preview -- --ignored`.

use std::time::Duration;

use flashrail_core::markup::Rgba as Color;
use flashrail_core::markup::{
    Annotation, Palettes, Point2, StepLook, StepPart, StepShape, Stroke, Tool,
};
use image::{ImageBuffer, Rgba};

use super::chrome::{
    draw_action_panel, draw_color_loupe, draw_dimension_chip, draw_flyout, draw_magnifier,
    draw_notice_bar, draw_selection_frame, draw_tool_panel, draw_tooltip, ColumnLook, FlyoutFrame,
    InkSlot,
};
use super::dock::{draw_dock, draw_reading_frame, draw_target, DockAnim, ReadLook};
use super::flyout::{flyout_layout, spectrum_color};
use super::paint::Canvas;
use super::panels::{
    slot_rect, slot_tip, tool_panel_dims, tool_panel_origin, tool_tip_spot, widest_slot_tip,
    EDITOR_SLOTS, LOCKED_ACTIONS,
};
use super::pick::{self, Look, PickMode};
use super::video::draw_timeline_bar;

/// Save a framebuffer as `target/<name>`, `zoom` times bigger.
fn save(px: &[u32], w: usize, h: usize, zoom: u32, name: &str) {
    let img = image::RgbImage::from_fn(w as u32, h as u32, |x, y| {
        let p = px[y as usize * w + x as usize];
        image::Rgb([(p >> 16) as u8, (p >> 8) as u8, p as u8])
    });
    let img = image::imageops::resize(
        &img,
        w as u32 * zoom,
        h as u32 * zoom,
        image::imageops::FilterType::Nearest,
    );
    img.save(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target")
            .join(name),
    )
    .unwrap();
}

/// A busy dimmed screen to draw over: blocks, with stripes like text.
fn busy(
    w: usize,
    h: usize,
    blocks: (usize, usize),
    colors: [u32; 2],
    stripes: Option<u32>,
) -> Vec<u32> {
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            match stripes {
                Some(ink) if y % 24 < 3 && x % 320 < 250 => ink,
                _ => colors[(x / blocks.0 + y / blocks.1) % 2],
            }
        })
        .collect()
}

/// The selection on a light page at 2x: mid-drag (frame and size chip, no
/// handles), settled with handles (record region), and a box against the
/// top of the screen whose chip sits inside: `target/selection.png`.
#[test]
#[ignore]
fn preview_selection() {
    let (w, h) = (900usize, 420usize);
    let mut px = busy(
        w,
        h,
        (90, 60),
        [0x00_EB_EE_F2, 0x00_D2_DC_EB],
        Some(0x00_28_32_46),
    );
    let mut c = Canvas::new(&mut px, w, h);
    let screen = (0, 0, w as i32, h as i32);
    for (sel, handles) in [((40, 80, 360, 220), false), ((480, 80, 360, 220), true)] {
        draw_selection_frame(
            &mut c,
            (sel.0, sel.1, sel.0 + sel.2, sel.1 + sel.3),
            handles,
            true,
        );
        draw_dimension_chip(&mut c, screen, sel, sel.2 as u32, sel.3 as u32, true);
    }
    let top = (120, 330, 300, 80);
    let low_screen = (0, 330, w as i32, 90);
    draw_selection_frame(
        &mut c,
        (top.0, top.1, top.0 + top.2, top.1 + top.3),
        false,
        true,
    );
    draw_dimension_chip(&mut c, low_screen, top, top.2 as u32, top.3 as u32, true);
    save(&px, w, h, 2, "selection.png");
}

/// The capture dock at moments of its animations (still, mid sweep, mid
/// decode with Tab down, the record version), a tip and a notice; the
/// editor is always Mono: `target/capture-ui.png`.
#[test]
#[ignore]
fn preview_capture_ui() {
    super::glass::set_blur(true);
    let (w, h) = (1100usize, 680usize);
    let still = DockAnim {
        sweep: None,
        decode: None,
        pressed: false,
        cursor_on: true,
    };
    // The last two: the record picker as it opens (Region) and with Screen picked.
    let moments = [
        (false, PickMode::Auto, Some(PickMode::Screen), still),
        (
            false,
            PickMode::Auto,
            None,
            DockAnim {
                sweep: Some(0.35),
                ..still
            },
        ),
        (
            false,
            PickMode::Screen,
            None,
            DockAnim {
                decode: Some(Duration::from_millis(200)),
                pressed: true,
                cursor_on: false,
                ..still
            },
        ),
        (true, PickMode::Auto, None, still),
        (true, PickMode::Screen, Some(PickMode::AllScreens), still),
    ];
    let mut px = busy(w, h, (90, 70), [0x00_2A_30_3A, 0x00_3C_3A_34], None);
    let mut c = Canvas::new(&mut px, w, h);
    for (i, (record, current, over, anim)) in moments.iter().enumerate() {
        let band = (0, 40 + i as i32 * 120, w as i32, 100 + pick::DOCK_MARGIN);
        let dock = pick::dock_layout(band, &PickMode::offered(2, !*record), *record);
        draw_dock(&mut c, &dock, *current, *over, anim);
    }
    draw_tooltip(
        &mut c,
        (0, 0, w as i32, h as i32),
        "Undo [Ctrl]+[Z]",
        40,
        4,
        true,
    );
    draw_notice_bar(
        &mut c,
        &[
            "Throw away 2 annotations?",
            "[Esc] again to discard  //  any other key keeps editing",
        ],
        None,
        None,
        (560, -30, 540, 200),
        0x00_FF_B0_20,
        true,
    );
    save(&px, w, h, 1, "capture-ui.png");
}

/// A busy mid-grey screen: blocks a step apart, stripes like text, and a
/// few colors, so glass, wells and white marks are all judged on something.
fn mid_grey(w: usize, h: usize) -> Vec<u32> {
    (0..w * h)
        .map(|i| {
            let (x, y) = (i % w, i / w);
            if y % 26 < 3 && x % 210 < 150 {
                return 0x00_2C_30_38;
            }
            if (x / 60 + y / 50) % 7 == 3 {
                return [0x00_C0_5A_4A, 0x00_4A_8A_C0, 0x00_D8_C0_60][(x / 60) % 3];
            }
            if (x / 70 + y / 55) % 2 == 0 {
                0x00_80_82_86
            } else {
                0x00_6C_6E_74
            }
        })
        .collect()
}

/// A picture to put in the lenses: the busy grey with a small red dot
/// under the pointer `at`, a dark line over it and a white one beside it,
/// so the lens has detail to show.
fn lens_shot(w: u32, h: u32, at: (i32, i32)) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    let grey = mid_grey(w as usize, h as usize);
    ImageBuffer::from_fn(w, h, |x, y| {
        let (dx, dy) = (x as i32 - at.0, y as i32 - at.1);
        let p = if dx * dx + dy * dy <= 10 {
            0x00_FF_3B_5C
        } else if (-8..=8).contains(&dx) && dy == -6 {
            0x00_1A_1C_22
        } else if dx == 5 && (-3..=6).contains(&dy) {
            0x00_F4_F4_F6
        } else {
            grey[(y * w + x) as usize]
        };
        Rgba([(p >> 16) as u8, (p >> 8) as u8, p as u8, 255])
    })
}

/// The editor's other surfaces on the look, each on a busy mid-grey screen
/// at 2x: Pen's, Step's and Highlight's flyouts (fully out, with the
/// pointer to their buttons; Pen's with the spectrum's marker), the
/// eyedropper's loupe with
/// its hint, the magnifier, the capture dock (a hovered chip, the sweep,
/// a decode with Tab down, the record version) with the hover target and
/// the reading look, and the video timeline with a select-mode pick:
/// `target/renders/editor-{flyout-pen,flyout-step,flyout-highlight,loupe,magnifier,dock,timeline}.png`.
#[test]
#[ignore]
fn preview_editor_surfaces() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/renders");
    std::fs::create_dir_all(&dir).unwrap();

    for tool in [Tool::Pen, Tool::Step, Tool::Highlight] {
        let layout = flyout_layout(tool);
        let (w, h) = ((layout.w + 60) as usize, (layout.h + 40) as usize);
        let mut px = mid_grey(w, h);
        let step = StepLook::recipe(StepShape::ALL[2], Palettes::ALL[0].colors[3]);
        // Pen's color is the one under the spectrum's marker, so it shows.
        let color = match tool {
            Tool::Step => step.accent(),
            Tool::Highlight => Palettes::ALL[0].colors[3],
            _ => spectrum_color(0.3, 0.4),
        };
        let values = layout.sliders.iter().map(|_| 9.0).collect();
        let frame = FlyoutFrame {
            rect: (40, 20, layout.w, layout.h),
            on_right: true,
            pointer_y: 60,
            layout,
            values,
            color,
            palette: 0,
            open: 1.0,
            picking: false,
            spectrum_at: (tool == Tool::Pen).then_some((0.3, 0.4)),
            step: (tool == Tool::Step).then_some((step, StepPart::Body)),
            mark: (tool == Tool::Highlight).then_some(flashrail_core::markup::MarkLook {
                color,
                ..Default::default()
            }),
            shadow: false,
            grip: None,
            sample: None,
        };
        let mut c = Canvas::new(&mut px, w, h);
        // The column's edge the pointer reaches across to.
        c.fill(0, 40, 34, 120, 0x00_1C_1C_20);
        draw_flyout(&mut c, &frame);
        let name = match tool {
            Tool::Step => "flyout-step",
            Tool::Highlight => "flyout-highlight",
            _ => "flyout-pen",
        };
        save(&px, w, h, 2, &format!("renders/editor-{name}.png"));
    }

    let (w, h) = (520usize, 300usize);
    let pointer = (120, 40);
    let shot = lens_shot(w as u32, h as u32, pointer);
    let mut px = mid_grey(w, h);
    draw_color_loupe(
        &mut Canvas::new(&mut px, w, h),
        (0, 0, w as i32, h as i32),
        &shot,
        pointer,
        (0, 0),
        false,
        true,
    );
    save(&px, w, h, 2, "renders/editor-loupe.png");

    let (w, h) = (300usize, 220usize);
    let pointer = (70, 30);
    let shot = lens_shot(w as u32, h as u32, pointer);
    let mut px = mid_grey(w, h);
    draw_magnifier(
        &mut Canvas::new(&mut px, w, h),
        (0, 0, w as i32, h as i32),
        &shot,
        pointer,
        (0, 0),
    );
    save(&px, w, h, 2, "renders/editor-magnifier.png");

    let (w, h) = (1100usize, 660usize);
    let mut px = mid_grey(w, h);
    let mut c = Canvas::new(&mut px, w, h);
    let still = DockAnim {
        sweep: None,
        decode: None,
        pressed: false,
        cursor_on: true,
    };
    let moments = [
        (false, PickMode::Auto, Some(PickMode::Screen), still),
        (
            false,
            PickMode::Auto,
            None,
            DockAnim {
                sweep: Some(0.45),
                ..still
            },
        ),
        (
            false,
            PickMode::Screen,
            None,
            DockAnim {
                decode: Some(Duration::from_millis(160)),
                pressed: true,
                cursor_on: false,
                ..still
            },
        ),
        (true, PickMode::Auto, None, still),
    ];
    for (i, (record, current, over, anim)) in moments.iter().enumerate() {
        let band = (0, 300 + i as i32 * 72, w as i32, 44 + pick::DOCK_MARGIN);
        let dock = pick::dock_layout(band, &PickMode::offered(2, !*record), *record);
        draw_dock(&mut c, &dock, *current, *over, anim);
    }
    draw_target(&mut c, (40, 60, 360, 200), "Notepad", (720, 400));
    let look = ReadLook {
        kind: Look::Qr,
        reading: Some(Duration::from_millis(560)),
        sweep: Some(0.45),
        links_open: true,
    };
    draw_reading_frame(
        &mut c,
        (520, 60, 300, 200),
        &look,
        Some("Ticket 4417 - Mail"),
    );
    save(&px, w, h, 2, "renders/editor-dock.png");

    let (w, h) = (760usize, 200usize);
    let mut px = mid_grey(w, h);
    let mut c = Canvas::new(&mut px, w, h);
    super::glass::draw_pick(&mut c, (60, 20, 260, 110), 1.0);
    draw_timeline_bar(
        &mut c,
        (0, 0, w as i32, h as i32),
        47.0,
        125.0,
        "5s",
        &[12.0, 47.0, 90.0],
        super::glass::Grip::Held,
    );
    save(&px, w, h, 2, "renders/editor-timeline.png");
}

/// The states a polish pass judges, eight cells of one sheet: an action-bar
/// tip with two keycaps (Copy's), the Esc confirmation and the Select cue,
/// the tool column flipped to the left of the selection, the action bar
/// flipped above it, the ink slot dimmed (Pixelate in hand), the Record-only
/// bar, a hovered white Copy at 2x, and the overlay flyout with its shadow:
/// `target/renders/editor-states.png` (and each cell as `editor-states-N.png`,
/// 1 to 8, to look at one at a time).
#[test]
#[ignore]
fn preview_editor_states() {
    super::glass::set_blur(true);
    use super::chrome::draw_tool_panel as column;
    use super::geometry::Rect4;
    use super::panels::{
        action_panel_dims, action_panel_origin, action_rects, action_tip, action_tip_spot, Action,
        ToolSlot, CAPTURE_ACTIONS, RECORD_ACTIONS,
    };
    use crate::ui::capture::text_ui::{Style, Weight};

    const CELL: (i32, i32) = (760, 700);
    const CAPTION: i32 = 28;
    let (w, h) = ((2 * CELL.0) as usize, (4 * CELL.1) as usize);
    let mut px = mid_grey(w, h);
    let cell = |i: usize| -> Rect4 {
        (
            (i % 2) as i32 * CELL.0,
            (i / 2) as i32 * CELL.1,
            CELL.0,
            CELL.1,
        )
    };
    // The "monitor" of a cell: under its caption strip.
    let mon = |i: usize| -> Rect4 {
        let b = cell(i);
        (b.0, b.1 + CAPTION, b.2, b.3 - CAPTION)
    };
    // A picture to select: the board's gradient.
    let picture = |px: &mut [u32], sel: Rect4| {
        for y in sel.1..sel.1 + sel.3 {
            for x in sel.0..sel.0 + sel.2 {
                let t = ((x - sel.0) + (y - sel.1)) as f32 / (sel.2 + sel.3) as f32;
                let lerp = |a: u32, b: u32| (a as f32 + (b as f32 - a as f32) * t) as u32;
                px[y as usize * w + x as usize] =
                    (lerp(0x2E, 0x56) << 16) | (lerp(0x45, 0x3A) << 8) | lerp(0x66, 0x4E);
            }
        }
    };
    let captions = [
        "1  Copy's tip: two keycaps, a word after each",
        "2  The Esc confirmation and the Select cue",
        "3  The column flipped to the left of the selection",
        "4  The action bar flipped above the selection",
        "5  The ink slot dimmed: Pixelate in hand",
        "6  The Record-only bar, with its tip",
        "7  A hovered white Copy, 2x",
        "8  The overlay flyout with its shadow (Step)",
    ];
    for (i, text) in captions.iter().enumerate() {
        let b = cell(i);
        let mut c = Canvas::new(&mut px, w, h);
        c.fill(b.0, b.1, b.0 + b.2, b.1 + CAPTION, 0x00_10_10_12);
        super::glass::text_mid(
            &mut c,
            (b.0 + 12) as f32,
            b.1 + CAPTION / 2,
            text,
            Style::new(12.5, Weight::SemiBold),
            0x00_F4_F4_F6,
        );
        // A dark rule between the cells.
        c.fill(b.0, b.1 + b.3 - 2, b.0 + b.2, b.1 + b.3, 0x00_10_10_12);
        c.fill(b.0 + b.2 - 2, b.1, b.0 + b.2, b.1 + b.3, 0x00_10_10_12);
    }
    let ink = InkSlot {
        color: 0xFF3B5C,
        live: true,
    };
    let col_look = |active, ink, shadow| ColumnLook {
        active: Some(active),
        moving: false,
        ink,
        can_undo: true,
        can_redo: false,
        shadow,
    };

    // 1: Copy hovered with its long tip, under the bar.
    {
        // As tall as the column, so the column stands beside it and the bar
        // and its tip have the room under it a real capture gives them.
        let (m, sel) = (mon(0), (mon(0).0 + 100, mon(0).1 + 44, 520, 520));
        picture(&mut px, sel);
        let mut c = Canvas::new(&mut px, w, h);
        draw_selection_frame(
            &mut c,
            (sel.0, sel.1, sel.0 + sel.2, sel.1 + sel.3),
            false,
            false,
        );
        draw_dimension_chip(&mut c, m, sel, sel.2 as u32, sel.3 as u32, false);
        column(
            &mut c,
            &EDITOR_SLOTS,
            m,
            sel,
            col_look(Tool::Arrow, ink, false),
            |_| 0.0,
        );
        draw_action_panel(&mut c, m, sel, &LOCKED_ACTIONS, false, |i| {
            if i == 2 {
                1.0
            } else {
                0.0
            }
        });
        let origin = action_panel_origin(m, sel, &LOCKED_ACTIONS);
        let (pw, ph) = action_panel_dims(&LOCKED_ACTIONS);
        let label = action_tip(Action::Copy, false, false);
        let (x, y) = action_tip_spot(
            action_rects(origin, &LOCKED_ACTIONS)[2],
            (origin.0, origin.1, pw, ph),
            label,
            m,
        );
        draw_tooltip(&mut c, m, label, x, y, false);
    }

    // 2: the two notices, each placed as in a capture over a monitor.
    {
        let b = mon(1);
        let mut c = Canvas::new(&mut px, w, h);
        let confirm = [
            "Close without saving your marks?",
            "[Esc] again to discard  //  any other key keeps editing",
        ];
        let select = [
            "Select mode",
            "click ink to move it  //  [Del] removes  //  [S] or a tool key exits",
        ];
        draw_notice_bar(
            &mut c,
            &confirm,
            None,
            None,
            (b.0, b.1 - 10, b.2, 200),
            0x00_FF_B0_20,
            true,
        );
        draw_notice_bar(
            &mut c,
            &select,
            None,
            None,
            (b.0, b.1 + 190, b.2, 200),
            0x00_ED_ED_EF,
            true,
        );
        // And inside the editor window (a picture to sit on).
        let pic = (b.0 + 40, b.1 + 400, 680, 170);
        picture(&mut px, pic);
        let mut c = Canvas::new(&mut px, w, h);
        draw_notice_bar(&mut c, &confirm, Some(pic), None, b, 0x00_FF_B0_20, false);
    }

    // 3: a selection near the right edge: the column goes to its left.
    {
        let (m, b) = (mon(2), mon(2));
        let sel = (b.0 + 400, b.1 + 90, 320, 400);
        picture(&mut px, sel);
        let mut c = Canvas::new(&mut px, w, h);
        draw_selection_frame(
            &mut c,
            (sel.0, sel.1, sel.0 + sel.2, sel.1 + sel.3),
            false,
            false,
        );
        column(
            &mut c,
            &EDITOR_SLOTS,
            m,
            sel,
            col_look(Tool::Rectangle, ink, false),
            |_| 0.0,
        );
        draw_action_panel(&mut c, m, sel, &LOCKED_ACTIONS, false, |_| 0.0);
    }

    // 4: a selection at the monitor's foot: the bar goes above it.
    {
        let (m, sel) = (mon(3), (mon(3).0 + 100, mon(3).1 + 120, 440, 520));
        picture(&mut px, sel);
        let mut c = Canvas::new(&mut px, w, h);
        draw_selection_frame(
            &mut c,
            (sel.0, sel.1, sel.0 + sel.2, sel.1 + sel.3),
            false,
            false,
        );
        draw_dimension_chip(&mut c, m, sel, sel.2 as u32, sel.3 as u32, false);
        column(
            &mut c,
            &EDITOR_SLOTS,
            m,
            sel,
            col_look(Tool::Arrow, ink, false),
            |_| 0.0,
        );
        draw_action_panel(&mut c, m, sel, &CAPTURE_ACTIONS, false, |_| 0.0);
    }

    // 5: Pixelate takes no color, so the ink slot is dim and does not light.
    {
        let (m, sel) = (mon(4), (mon(4).0 + 100, mon(4).1 + 40, 480, 520));
        picture(&mut px, sel);
        let mut c = Canvas::new(&mut px, w, h);
        draw_selection_frame(
            &mut c,
            (sel.0, sel.1, sel.0 + sel.2, sel.1 + sel.3),
            false,
            false,
        );
        let dim = InkSlot {
            color: 0xFF3B5C,
            live: false,
        };
        let ink_at = EDITOR_SLOTS
            .iter()
            .position(|s| *s == ToolSlot::Ink)
            .unwrap();
        column(
            &mut c,
            &EDITOR_SLOTS,
            m,
            sel,
            col_look(Tool::Pixelate, dim, false),
            |i| if i == ink_at { 1.0 } else { 0.0 },
        );
        draw_action_panel(&mut c, m, sel, &LOCKED_ACTIONS, false, |_| 0.0);
    }

    // 6: picking a region to record: the bar is Record and Close.
    {
        let (m, sel) = (mon(5), (mon(5).0 + 120, mon(5).1 + 100, 480, 300));
        picture(&mut px, sel);
        let mut c = Canvas::new(&mut px, w, h);
        draw_selection_frame(
            &mut c,
            (sel.0, sel.1, sel.0 + sel.2, sel.1 + sel.3),
            true,
            false,
        );
        draw_dimension_chip(&mut c, m, sel, sel.2 as u32, sel.3 as u32, false);
        draw_action_panel(&mut c, m, sel, &RECORD_ACTIONS, false, |i| {
            if i == 0 {
                1.0
            } else {
                0.0
            }
        });
        let origin = action_panel_origin(m, sel, &RECORD_ACTIONS);
        let (pw, ph) = action_panel_dims(&RECORD_ACTIONS);
        let label = action_tip(Action::Record, false, true);
        let (x, y) = action_tip_spot(
            action_rects(origin, &RECORD_ACTIONS)[0],
            (origin.0, origin.1, pw, ph),
            label,
            m,
        );
        draw_tooltip(&mut c, m, label, x, y, false);
    }

    // 7: the hovered white Copy, drawn small and shown at 3x.
    {
        let (sw, sh) = (300usize, 70usize);
        let mut small = mid_grey(sw, sh);
        let bounds = (0, 0, sw as i32, sh as i32);
        draw_action_panel(
            &mut Canvas::new(&mut small, sw, sh),
            bounds,
            (10, -50, 280, 46),
            &LOCKED_ACTIONS,
            false,
            |i| if i == 2 { 1.0 } else { 0.0 },
        );
        let b = mon(6);
        for y in 0..sh * 2 {
            for x in 0..sw * 2 {
                px[(b.1 as usize + 20 + y) * w + b.0 as usize + 20 + x] =
                    small[(y / 2) * sw + x / 2];
            }
        }
    }

    // 8: the column and Step's flyout, both casting shadows over the screen.
    {
        let b = mon(7);
        let (cw, ch) = tool_panel_dims(&EDITOR_SLOTS);
        // A selection whose right side puts the column at 40 px, its foot
        // placing the top of the column 10 px down.
        let sel = (b.0 - 300, b.1 + 10, 326, ch - 1);
        let mut c = Canvas::new(&mut px, w, h);
        column(
            &mut c,
            &EDITOR_SLOTS,
            b,
            sel,
            col_look(Tool::Step, ink, true),
            |_| 0.0,
        );
        let origin = tool_panel_origin(&EDITOR_SLOTS, b, sel);
        let step_at = EDITOR_SLOTS
            .iter()
            .position(|s| *s == ToolSlot::Tool(Tool::Step))
            .unwrap();
        let button = slot_rect(&EDITOR_SLOTS, origin, step_at);
        let layout = flyout_layout(Tool::Step);
        let look = StepLook::recipe(StepShape::ALL[2], Palettes::ALL[0].colors[3]);
        let rect = (
            origin.0 + cw + super::flyout::FLYOUT_GAP,
            origin.1,
            layout.w,
            layout.h,
        );
        let frame = FlyoutFrame {
            rect,
            on_right: true,
            pointer_y: button.1 + button.3 / 2 - rect.1,
            layout,
            values: vec![],
            color: look.accent(),
            palette: 0,
            open: 1.0,
            picking: false,
            spectrum_at: None,
            step: Some((look, StepPart::Body)),
            mark: None,
            shadow: true,
            grip: None,
            sample: None,
        };
        draw_flyout(&mut c, &frame);
    }

    save(&px, w, h, 1, "renders/editor-states.png");
    for i in 0..8 {
        let b = cell(i);
        let part: Vec<u32> = (b.1..b.1 + b.3)
            .flat_map(|y| (b.0..b.0 + b.2).map(move |x| (x, y)))
            .map(|(x, y)| px[y as usize * w + x as usize])
            .collect();
        save(
            &part,
            b.2 as usize,
            b.3 as usize,
            1,
            &format!("renders/editor-states-{}.png", i + 1),
        );
    }
}

/// The editor's tool column beside a picture with a spotlight, a lens and
/// an arrow on it: `target/editor-tools.png`.
#[test]
#[ignore]
fn preview_editor_tools() {
    let (w, h) = (900usize, 640usize);
    let mut pic = ImageBuffer::from_fn(w as u32, h as u32, |x, y| {
        let paper = if (x / 120 + y / 90) % 2 == 0 {
            [235u8, 238, 242, 255]
        } else {
            [210, 220, 235, 255]
        };
        Rgba(if y % 22 < 3 && x % 300 < 240 {
            [40, 50, 70, 255]
        } else {
            paper
        })
    });
    let stroke = Stroke {
        color: Color::new_opaque(255, 60, 90),
        thickness: 4.0,
    };
    let drawn = |mut a: Annotation, to: (f32, f32)| {
        a.extend(Point2::new(to.0, to.1));
        a
    };
    let ink = [
        drawn(
            Annotation::spotlight(Point2::new(80.0, 120.0)),
            (420.0, 330.0),
        ),
        drawn(
            Annotation::magnify(stroke, Point2::new(560.0, 200.0), 2),
            (640.0, 200.0),
        ),
        drawn(
            Annotation::arrow(stroke, Point2::new(520.0, 480.0)),
            (400.0, 330.0),
        ),
    ];
    let pristine = pic.clone();
    crate::ui::capture::painter::render_all(
        &mut crate::ui::capture::painter::ImageSurface(&mut pic),
        ink.iter(),
        &crate::ui::capture::painter::Pass {
            source: Some(&pristine),
            src_offset: (0, 0),
            bounds: (0, 0, 760, h as i32),
        },
    );
    let mut px: Vec<u32> = pic
        .pixels()
        .map(|p| (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2]))
        .collect();
    // Arrow fully hovered, Ellipse halfway through easing lit, Copy hovered
    // in the action row under the picture.
    let mut c = Canvas::new(&mut px, w, h);
    let (screen, sel) = ((0, 0, w as i32, h as i32), (20, 20, 760, 560));
    let look = ColumnLook {
        active: Some(Tool::Magnify),
        moving: false,
        ink: InkSlot {
            color: 0xFF3B5C,
            live: true,
        },
        can_undo: true,
        can_redo: false,
        shadow: true,
    };
    draw_tool_panel(&mut c, &EDITOR_SLOTS, screen, sel, look, |i| {
        [0.0, 0.0, 1.0, 0.0, 0.5].get(i).copied().unwrap_or(0.0)
    });
    draw_action_panel(&mut c, screen, sel, &LOCKED_ACTIONS, true, |i| {
        if i == 1 {
            1.0
        } else {
            0.0
        }
    });
    save(&px, w, h, 1, "editor-tools.png");
}

/// The Editor board's scene, drawn by the editor: a dimmed desktop, the
/// picture at (240, 170) 640 x 420, its frame and size chip, the column
/// with Arrow in hand and Rectangle hovered with its tip, and the action
/// bar under it. Once with shadows (a capture over the desktop) and once
/// as the editor window draws it, without: `target/renders/editor-board-{overlay,window}.png`.
#[test]
#[ignore]
fn preview_editor_board() {
    let (w, h) = (1280usize, 800usize);
    for (name, shadow) in [("overlay", true), ("window", false)] {
        let mut px: Vec<u32> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                let t = (x + y) / (w + h) as f32;
                let lerp = |a: u32, b: u32| ((a as f32 + (b as f32 - a as f32) * t) * 0.4) as u32;
                (lerp(0x22, 0x3A) << 16) | (lerp(0x32, 0x2A) << 8) | lerp(0x4A, 0x36)
            })
            .collect();
        let sel = (240, 170, 640, 420);
        for y in sel.1..sel.1 + sel.3 {
            for x in sel.0..sel.0 + sel.2 {
                let t = ((x - sel.0) + (y - sel.1)) as f32 / (sel.2 + sel.3) as f32;
                let lerp = |a: u32, b: u32| (a as f32 + (b as f32 - a as f32) * t) as u32;
                px[y as usize * w + x as usize] =
                    (lerp(0x2E, 0x56) << 16) | (lerp(0x45, 0x3A) << 8) | lerp(0x66, 0x4E);
            }
        }
        let mut c = Canvas::new(&mut px, w, h);
        let screen = (0, 0, w as i32, h as i32);
        draw_selection_frame(
            &mut c,
            (sel.0, sel.1, sel.0 + sel.2, sel.1 + sel.3),
            false,
            shadow,
        );
        draw_dimension_chip(&mut c, screen, sel, 1280, 840, shadow);
        let look = ColumnLook {
            active: Some(Tool::Arrow),
            moving: false,
            ink: InkSlot {
                color: 0xFF3B5C,
                live: true,
            },
            can_undo: true,
            can_redo: false,
            shadow,
        };
        draw_tool_panel(&mut c, &EDITOR_SLOTS, screen, sel, look, |i| {
            if i == 3 {
                1.0
            } else {
                0.0
            }
        });
        draw_action_panel(&mut c, screen, sel, &LOCKED_ACTIONS, shadow, |_| 0.0);
        let origin = tool_panel_origin(&EDITOR_SLOTS, screen, sel);
        let (cw, ch) = tool_panel_dims(&EDITOR_SLOTS);
        let label = slot_tip(EDITOR_SLOTS[3]);
        let (x, y) = tool_tip_spot(
            slot_rect(&EDITOR_SLOTS, origin, 3),
            (origin.0, origin.1, cw, ch),
            label,
            widest_slot_tip(&EDITOR_SLOTS),
            screen,
        );
        draw_tooltip(&mut c, screen, label, x, y, shadow);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/renders");
        std::fs::create_dir_all(&dir).unwrap();
        save(&px, w, h, 1, &format!("renders/editor-board-{name}.png"));
    }
}

/// The panels with the whole screen captured (less its taskbar), together at
/// its bottom right, at 150 %, and the flash running through them:
/// `target/renders/flash-{page}-NNN.png`, the bottom right of the screen.
/// Prints what the flash costs a frame.
#[test]
#[ignore]
fn preview_flash() {
    use super::panels::{action_panel_dims, action_panel_origin, ToolSet, CAPTURE_ACTIONS};
    super::glass::set_blur(true);
    let s = 1.5f32;
    let (dw, dh) = (1800usize, 1260usize);
    let screen = (0, 0, 1200, 840);
    let sel = (0, 0, 1200, 800);
    let slots = ToolSet::Picker.slots();
    std::fs::create_dir_all(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/renders"),
    )
    .unwrap();
    for (page, colors, stripes) in [
        ("light", [0xF4F4F6, 0xE6E8EC], Some(0x5A5F6A)),
        ("dark", [0x1B1D22, 0x23262D], Some(0x8A8F9A)),
    ] {
        for (i, t) in [0.0f32, 0.2, 0.35, 0.5, 0.65, 0.8, 1.0]
            .into_iter()
            .enumerate()
        {
            let mut px = busy(dw, dh, (300, 180), colors, stripes);
            let mut c = Canvas::new(&mut px, dw, dh);
            let mut ch = crate::ui::capture::pixels::Scaled::new(&mut c, s);
            let look = ColumnLook {
                active: Some(Tool::Arrow),
                moving: false,
                ink: InkSlot {
                    color: 0xFF3B5C,
                    live: true,
                },
                can_undo: false,
                can_redo: false,
                shadow: true,
            };
            draw_tool_panel(&mut ch, slots, screen, sel, look, |_| 0.0);
            draw_action_panel(&mut ch, screen, sel, &CAPTURE_ACTIONS, true, |_| 0.0);
            let of = |(x, y): (i32, i32), (w, h): (i32, i32)| (x, y, w, h);
            let column = of(
                tool_panel_origin(slots, screen, sel),
                tool_panel_dims(slots),
            );
            let row = of(
                action_panel_origin(screen, sel, &CAPTURE_ACTIONS),
                action_panel_dims(&CAPTURE_ACTIONS),
            );
            let t0 = std::time::Instant::now();
            super::flash::draw(&mut ch, column, super::flash::Way::Down, t);
            super::flash::draw(&mut ch, row, super::flash::row_way(row, Some(column)), t);
            println!("{page} {t}: {:?}", t0.elapsed());
            drop(ch);
            drop(c);
            // Its bottom right, where the panels are.
            let (x0, w) = (dw - 900, 900usize);
            let cut: Vec<u32> = (0..dh)
                .flat_map(|y| px[y * dw + x0..y * dw + x0 + w].to_vec())
                .collect();
            save(&cut, w, dh, 1, &format!("renders/flash-{page}-{i}.png"));
        }
        // The capture type bar, one under another through its flash.
        let mut px = busy(dw, dh, (300, 180), colors, stripes);
        let mut c = Canvas::new(&mut px, dw, dh);
        let mut ch = crate::ui::capture::pixels::Scaled::new(&mut c, s);
        for (i, t) in [0.0f32, 0.2, 0.35, 0.5, 0.65, 0.8, 1.0]
            .into_iter()
            .enumerate()
        {
            let dock = pick::dock_layout(
                (0, 20 + i as i32 * 110, 1200, 60 + pick::DOCK_MARGIN),
                &PickMode::offered(2, true),
                false,
            );
            draw_dock(
                &mut ch,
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
            super::flash::draw(&mut ch, dock.rect, super::flash::Way::Right, t);
        }
        drop(ch);
        drop(c);
        save(&px, dw, dh, 1, &format!("renders/flash-{page}-bar.png"));
    }
}

/// The overlay's panels (the tool column, the action bar and the mode bar,
/// with the glass blurring what is under it) over a blue, a colourful, a
/// white and a neutral capture, dimmed outside the selection as the overlay
/// dims it: `target/renders/overlay-panels-{blue,colourful,white,neutral}.png`.
/// Prints each panel's plain glass (a patch of its padding) to judge its
/// colour by number.
#[test]
#[ignore]
fn preview_overlay_panels() {
    super::glass::set_blur(true);
    let (w, h) = (1280usize, 800usize);
    type Capture = (&'static str, fn(usize, usize) -> u32);
    let captures: [Capture; 4] = [
        ("blue", |x, y| {
            let t = (x + y) as f32 / 2080.0;
            let l = |a: f32, b: f32| (a + (b - a) * t) as u32;
            (l(0.0, 40.0) << 16) | (l(40.0, 120.0) << 8) | l(120.0, 230.0)
        }),
        ("colourful", |x, _| {
            [
                0xE62828, 0xFAA014, 0xFAE628, 0x28C850, 0x1EB4E6, 0x3C50E6, 0xAA3CDC, 0xF050AA,
            ][(x / 80) % 8]
        }),
        ("white", |x, y| {
            if y % 24 < 3 && x % 320 < 250 {
                0x40_46_50
            } else {
                0xF5_F5_F5
            }
        }),
        ("neutral", |_, _| 0x80_80_80),
    ];
    let sel = (240, 170, 640, 420);
    let inside = |x: usize, y: usize| {
        (x as i32) >= sel.0
            && (x as i32) < sel.0 + sel.2
            && (y as i32) >= sel.1
            && (y as i32) < sel.1 + sel.3
    };
    for (name, capture) in captures {
        let mut px: Vec<u32> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let c = capture(x, y);
                // The overlay's dim outside the selection keeps 55 % of each channel.
                if inside(x, y) {
                    c
                } else {
                    [16, 8, 0]
                        .iter()
                        .fold(0, |a, s| a | ((c >> s & 0xFF) * 55 / 100) << s)
                }
            })
            .collect();
        let mut c = Canvas::new(&mut px, w, h);
        let screen = (0, 0, w as i32, h as i32);
        draw_selection_frame(
            &mut c,
            (sel.0, sel.1, sel.0 + sel.2, sel.1 + sel.3),
            false,
            true,
        );
        draw_dimension_chip(&mut c, screen, sel, sel.2 as u32, sel.3 as u32, true);
        let look = ColumnLook {
            active: Some(Tool::Arrow),
            moving: false,
            ink: InkSlot {
                color: 0xFF3B5C,
                live: true,
            },
            can_undo: true,
            can_redo: false,
            shadow: true,
        };
        draw_tool_panel(&mut c, &EDITOR_SLOTS, screen, sel, look, |_| 0.0);
        draw_action_panel(&mut c, screen, sel, &LOCKED_ACTIONS, true, |_| 0.0);
        let band = (0, h as i32 - 150, w as i32, 100 + pick::DOCK_MARGIN);
        let dock = pick::dock_layout(band, &PickMode::offered(2, true), false);
        draw_dock(
            &mut c,
            &dock,
            PickMode::Auto,
            Some(PickMode::Screen),
            &DockAnim {
                sweep: None,
                decode: None,
                pressed: false,
                cursor_on: true,
            },
        );
        // Plain glass: the column's padding beside its middle, the dock's left end.
        let origin = tool_panel_origin(&EDITOR_SLOTS, screen, sel);
        let (_, ch) = tool_panel_dims(&EDITOR_SLOTS);
        let mean = |x0: i32, y0: i32| {
            let mut s = [0u32; 3];
            for y in y0..y0 + 4 {
                for x in x0..x0 + 3 {
                    let p = px[y as usize * w + x as usize];
                    for (k, sh) in [16, 8, 0].iter().enumerate() {
                        s[k] += p >> sh & 0xFF;
                    }
                }
            }
            s.map(|v| v / 12)
        };
        let column = mean(origin.0 + 1, origin.1 + ch / 2);
        let bar = mean(dock.rect.0 + 3, dock.mid_y - 2);
        println!("{name}: column glass {column:?}, mode bar glass {bar:?}");
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/renders");
        std::fs::create_dir_all(&dir).unwrap();
        save(&px, w, h, 1, &format!("renders/overlay-panels-{name}.png"));
    }
}

/// The record picker on a dimmed blue capture: as it opens (Region, a
/// window lit), on Screen (the whole screen lit), both over the record mode
/// bar (Region, Screen, All screens, Enter to start), and a dragged region
/// with its Record and Close bar (Record lit), the bar gone as it is once a
/// drag starts: `target/renders/record-picker-{open,screen,picked}.png`.
#[test]
#[ignore]
fn preview_record_picker() {
    use super::panels::RECORD_ACTIONS;
    super::glass::set_blur(true);
    let (w, h) = (1280usize, 800usize);
    let screen = (0, 0, w as i32, h as i32);
    let window = (300, 160, 560, 340);
    for (name, lit, mode, picked) in [
        ("open", window, PickMode::Auto, false),
        ("screen", screen, PickMode::Screen, false),
        ("picked", window, PickMode::Auto, true),
    ] {
        let inside = |x: usize, y: usize| {
            (x as i32) >= lit.0
                && (x as i32) < lit.0 + lit.2
                && (y as i32) >= lit.1
                && (y as i32) < lit.1 + lit.3
        };
        let mut px: Vec<u32> = (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                let t = (x + y) as f32 / 2080.0;
                let l = |a: f32, b: f32| (a + (b - a) * t) as u32;
                let c = if y % 26 < 3 && x % 210 < 150 {
                    0x00_D8_E0_F0
                } else {
                    (l(10.0, 40.0) << 16) | (l(40.0, 110.0) << 8) | l(110.0, 220.0)
                };
                if inside(x, y) {
                    c
                } else {
                    [16, 8, 0]
                        .iter()
                        .fold(0, |a, s| a | ((c >> s & 0xFF) * 55 / 100) << s)
                }
            })
            .collect();
        let mut c = Canvas::new(&mut px, w, h);
        if picked {
            draw_selection_frame(
                &mut c,
                (lit.0, lit.1, lit.0 + lit.2, lit.1 + lit.3),
                true,
                true,
            );
            draw_dimension_chip(&mut c, screen, lit, lit.2 as u32, lit.3 as u32, true);
            draw_action_panel(&mut c, screen, lit, &RECORD_ACTIONS, true, |i| {
                if i == 0 {
                    1.0
                } else {
                    0.0
                }
            });
        } else {
            draw_target(
                &mut c,
                lit,
                if mode == PickMode::Screen {
                    "Screen"
                } else {
                    "Notepad"
                },
                (lit.2, lit.3),
            );
            let band = (0, h as i32 - 150, w as i32, 100 + pick::DOCK_MARGIN);
            let dock = pick::dock_layout(band, &PickMode::offered(2, false), true);
            draw_dock(
                &mut c,
                &dock,
                mode,
                None,
                &DockAnim {
                    sweep: None,
                    decode: None,
                    pressed: false,
                    cursor_on: true,
                },
            );
        }
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/renders");
        std::fs::create_dir_all(&dir).unwrap();
        save(&px, w, h, 1, &format!("renders/record-picker-{name}.png"));
    }
}

/// TEXT and QR's look on a dimmed screen: a highlight with its window's
/// name, a TEXT box being read, a QR box with its reticle, one being read
/// with links flipped, and a box at the screen's top:
/// `target/reading-look.png`.
#[test]
#[ignore]
fn preview_reading_look() {
    let (w, h) = (1100usize, 620usize);
    let mut px = busy(
        w,
        h,
        (140, 100),
        [0x00_3A_3D_44, 0x00_30_34_3C],
        Some(0x00_6A_70_80),
    );
    let mut c = Canvas::new(&mut px, w, h);
    let look = |kind, reading: Option<u64>, links_open| ReadLook {
        kind,
        reading: reading.map(Duration::from_millis),
        sweep: reading
            .map(|ms| crate::ui::capture::backdrop::look::busy::phase(Duration::from_millis(ms))),
        links_open,
    };
    let idle = look(Look::Text, None, false);
    draw_reading_frame(&mut c, (40, 70, 300, 180), &idle, Some("Notepad"));
    draw_reading_frame(
        &mut c,
        (400, 70, 320, 200),
        &look(Look::Text, Some(560), false),
        None,
    );
    draw_reading_frame(
        &mut c,
        (780, 70, 220, 220),
        &look(Look::Qr, None, true),
        None,
    );
    draw_reading_frame(
        &mut c,
        (40, 360, 260, 200),
        &look(Look::Qr, Some(320), false),
        None,
    );
    draw_reading_frame(&mut c, (420, 0, 400, 140), &idle, None);
    save(&px, w, h, 1, "reading-look.png");
}

/// Step's flyout (or Highlight's, with `FF_TOOL=Highlight`), twice the
/// size: `target/step-flyout.png`. `FF_STEP` names the shape to show.
#[test]
#[ignore]
fn preview_step_flyout() {
    let tool = if std::env::var("FF_TOOL").as_deref() == Ok("Highlight") {
        Tool::Highlight
    } else {
        Tool::Step
    };
    let layout = flyout_layout(tool);
    let (w, h) = ((layout.w + 20) as usize, (layout.h + 20) as usize);
    let mut px = vec![0x00_30_30_34u32; w * h];
    let shape = std::env::var("FF_STEP")
        .ok()
        .and_then(|name| StepShape::ALL.into_iter().find(|s| s.label() == name))
        .unwrap_or(StepShape::Disc);
    let look = StepLook::recipe(shape, Palettes::ALL[0].colors[0]);
    let frame = FlyoutFrame {
        rect: (10, 10, layout.w, layout.h),
        on_right: true,
        pointer_y: 40,
        layout,
        values: vec![],
        color: look.accent(),
        palette: 0,
        open: 1.0,
        picking: false,
        spectrum_at: None,
        step: (tool == Tool::Step).then_some((look, StepPart::Body)),
        mark: (tool == Tool::Highlight).then_some(flashrail_core::markup::MarkLook::default()),
        shadow: false,
        grip: None,
        sample: None,
    };
    draw_flyout(&mut Canvas::new(&mut px, w, h), &frame);
    save(
        &px,
        w,
        h,
        2,
        if tool == Tool::Highlight {
            "highlight-flyout.png"
        } else {
            "step-flyout.png"
        },
    );
}

/// A picture the glass renders sit on: 0 a night photo (near black, a faint
/// glow, a few lights), 1 a document (white with text rows), else busy
/// blocks and stripes.
fn backdrop(kind: u8, w: usize, h: usize) -> Vec<u32> {
    match kind {
        0 => (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32 / w as f32, (i / w) as f32 / h as f32);
                let glow = (1.0 - ((x - 0.7).powi(2) + (y - 0.3).powi(2)).sqrt() * 2.0).max(0.0);
                let v = (6.0 + 22.0 * glow) as u32;
                let light = (i % 97 == 0 && (i / w) % 53 < 2) as u32 * 200;
                ((v + light).min(255) << 16) | ((v + light / 2).min(255) << 8) | (v + 4).min(255)
            })
            .collect(),
        1 => (0..w * h)
            .map(|i| {
                let (x, y) = (i % w, i / w);
                if y % 28 < 4 && x % 400 < 320 {
                    0x00_3A_3A_40
                } else {
                    0x00_FA_FA_F7
                }
            })
            .collect(),
        _ => busy(
            w,
            h,
            (90, 60),
            [0x00_EB_EE_F2, 0x00_4A_5C_7A],
            Some(0x00_28_32_46),
        ),
    }
}

/// Slider B and the reading tags (Brandon 2026-11-29) for the polish pass,
/// over a dark, a bright and a busy picture at 100 and 150 %:
/// `target/renders/sliders-{bg}@{100,150}.png` (Marker's flyout at rest,
/// its Size slider hovered, then held with its value over the thumb; the
/// timeline held) and `target/renders/tags-{bg}@{100,150}.png` (each
/// reading tag idle and busy mid-pass, and Highlight's busy tip).
#[test]
#[ignore]
fn slider_and_tag_renders() {
    use super::glass::Grip;
    use crate::ui::capture::pixels::Scaled;
    let d = |v: i32, s: f32| flashrail_core::display_map::to_device(v as f32, s);
    for (bg_name, kind) in [("dark", 0u8), ("bright", 1), ("busy", 2)] {
        for s in [1.0f32, 1.5] {
            let tag = (s * 100.0).round();
            // The sliders.
            let (w, h) = (d(900, s) as usize, d(470, s) as usize);
            let mut px = backdrop(kind, w, h);
            {
                let mut c = Canvas::new(&mut px, w, h);
                let mut out = Scaled::new(&mut c, s);
                let layout = flyout_layout(Tool::Marker);
                for (i, grip) in [None, Some(Grip::Hover), Some(Grip::Held)]
                    .into_iter()
                    .enumerate()
                {
                    let layout = flyout_layout(Tool::Marker);
                    let values = vec![9.0, 180.0];
                    let frame = FlyoutFrame {
                        rect: (30 + i as i32 * 290, 40, layout.w, layout.h),
                        on_right: true,
                        pointer_y: 30,
                        layout,
                        values,
                        color: Color::new_opaque(0xFF, 0x3B, 0x5C),
                        palette: 0,
                        open: 1.0,
                        picking: false,
                        spectrum_at: None,
                        step: None,
                        mark: None,
                        shadow: true,
                        grip: grip.map(|g| (super::flyout::Slider::Width, g)),
                        sample: None,
                    };
                    draw_flyout(&mut out, &frame);
                }
                let bar_space = (0, 40 + layout.h, 900, 470 - 40 - layout.h);
                draw_timeline_bar(
                    &mut out,
                    bar_space,
                    47.0,
                    125.0,
                    "5s",
                    &[12.0, 90.0],
                    Grip::Held,
                );
            }
            save(
                &px,
                w,
                h,
                1,
                &format!("renders/sliders-{bg_name}@{tag}.png"),
            );

            // The reading tags.
            let (w, h) = (d(980, s) as usize, d(420, s) as usize);
            let mut px = backdrop(kind, w, h);
            {
                let mut c = Canvas::new(&mut px, w, h);
                let ms = |v: u64| Some(Duration::from_millis(v));
                let looks = [
                    (Look::Text, None, None, false, None),
                    (Look::Qr, None, None, false, None),
                    // A highlight names the window under it, a step quieter
                    // after the words (a realistic title, so it never reads
                    // as the opener said twice).
                    (Look::Qr, None, None, true, Some("Ticket 4417 - Mail")),
                    (Look::Text, ms(900), Some(0.45), false, None),
                    (Look::Qr, ms(400), Some(0.7), false, None),
                    (Look::Scroll, None, None, false, Some("Downloads")),
                ];
                for (i, (kind, reading, sweep, links_open, name)) in looks.into_iter().enumerate() {
                    let (col, row) = (i as i32 % 3, i as i32 / 3);
                    let r = (
                        d(30 + col * 320, s),
                        d(60 + row * 180, s),
                        d(270, s),
                        d(100, s),
                    );
                    let look = ReadLook {
                        kind,
                        reading,
                        sweep,
                        links_open,
                    };
                    super::dock::draw_reading_frame_at(
                        &mut c,
                        r,
                        (0, 0, w as i32, h as i32),
                        &look,
                        name,
                        s,
                    );
                }
                super::chrome::draw_busy_tooltip(
                    &mut Scaled::new(&mut c, s),
                    (0, 0, 980, 420),
                    "Reading the text...",
                    (30, 380),
                    true,
                    Some(0.5),
                );
            }
            save(&px, w, h, 1, &format!("renders/tags-{bg_name}@{tag}.png"));
        }
    }
}

/// The sample stroke card (Brandon 2026-11-29, thickness preview "B") beside
/// the flyout while its Size slider is hovered, for the polish pass: Pen at
/// 3 and 14 px, Marker at 4 px and half opacity, Rectangle at 6 px, Arrow
/// at 8 px, and a Pen flyout at the screen's right edge whose card flips
/// past the column; over a dark, a bright and a busy picture at 100 % and
/// 150 %: `target/renders/sample-card-{dark,bright,busy}@{100,150}.png`.
#[test]
#[ignore]
fn sample_card_renders() {
    use super::flyout::{
        card_size, mark_height, mark_width, sample_card_rect, SampleCard, Slider, FLYOUT_GAP,
    };
    use super::glass::Grip;
    use crate::ui::capture::pixels::Scaled;
    let d = |v: i32, s: f32| flashrail_core::display_map::to_device(v as f32, s);
    /// A tool, its Size, Marker's opacity, its colour.
    type Case = (Tool, f32, u8, (u8, u8, u8));
    let cases: [Case; 6] = [
        (Tool::Pen, 3.0, 255, (0xFF, 0x3B, 0x5C)),
        (Tool::Pen, 14.0, 255, (0xFF, 0x3B, 0x5C)),
        (Tool::Marker, 4.0, 128, (0xFF, 0xD6, 0x00)),
        (Tool::Rectangle, 6.0, 255, (0x22, 0xC5, 0x5E)),
        (Tool::Arrow, 8.0, 255, (0x3B, 0x82, 0xF6)),
        (Tool::Pen, 9.0, 255, (0xFF, 0xFF, 0xFF)),
    ];
    for (bg_name, kind) in [("dark", 0u8), ("bright", 1), ("busy", 2)] {
        for s in [1.0f32, 1.5] {
            let (cw, ch) = (1500, 820);
            let (w, h) = (d(cw, s) as usize, d(ch, s) as usize);
            let mut px = backdrop(kind, w, h);
            {
                let mut c = Canvas::new(&mut px, w, h);
                let mut out = Scaled::new(&mut c, s);
                let bounds = (0, 0, cw, ch);
                for (i, &(tool, size, opacity, (r, g, b))) in cases.iter().enumerate() {
                    let layout = flyout_layout(tool);
                    // The last at the screen's right edge, its column to its left.
                    let at = if i == 5 {
                        (cw - layout.w - 4, 420)
                    } else {
                        (60 + (i as i32 % 3) * 480, 20 + (i as i32 / 3) * 400)
                    };
                    let column = (at.0 - FLYOUT_GAP - 52, at.1 - 40, 52, 360);
                    let flyout = (at.0, at.1, layout.w, layout.h);
                    let color = Color::new_opaque(r, g, b);
                    let stroke = Stroke {
                        color,
                        thickness: size,
                    };
                    let values: Vec<f32> = layout
                        .sliders
                        .iter()
                        .map(|(sl, _)| {
                            if *sl == Slider::Opacity {
                                f32::from(opacity)
                            } else {
                                size
                            }
                        })
                        .collect();
                    let row = super::flyout::shifted(layout.sliders[0].1, (at.0, at.1));
                    let line = mark_width(tool, stroke, opacity) / s;
                    let rect = sample_card_rect(
                        flyout,
                        true,
                        column,
                        row,
                        card_size(mark_height(tool, line)),
                        bounds,
                    )
                    .expect("room for the card");
                    let frame = FlyoutFrame {
                        rect: flyout,
                        on_right: true,
                        pointer_y: 30,
                        layout,
                        values,
                        color,
                        palette: 0,
                        open: 1.0,
                        picking: false,
                        spectrum_at: None,
                        step: None,
                        mark: None,
                        shadow: true,
                        grip: Some((Slider::Width, Grip::Hover)),
                        sample: Some(SampleCard {
                            rect,
                            tool,
                            stroke,
                            opacity,
                        }),
                    };
                    draw_flyout(&mut out, &frame);
                }
                assert_eq!(
                    out.counts(),
                    (0, 0),
                    "the card drawn at {s} made something for another scale"
                );
            }
            save(
                &px,
                w,
                h,
                1,
                &format!("renders/sample-card-{bg_name}@{}.png", (s * 100.0).round()),
            );
        }
    }
}

/// Freehand strokes before and after smoothing (Brandon 2026-11-29: "i see
/// distinct straight line turns when trying to draw something like a
/// circle"): a fast circle (a pointer sample a frame), a slow scribble (a
/// sample every few pixels) and fast handwriting (loops), each as the
/// samples' polyline (left, before) and as drawn now (right), at 100 % and
/// at 150 % (the hand's path 1.5 times as many device pixels):
/// `target/renders/freehand-{100,150}.png`.
#[test]
#[ignore]
fn freehand_renders() {
    use flashrail_core::markup::AnnotationKind;
    let tau = std::f32::consts::TAU;
    for s in [1.0f32, 1.5] {
        let (w, h) = ((1020.0 * s) as usize, (330.0 * s) as usize);
        let mut px = vec![0x00_F4_F3_EF; w * h];
        let at = |x: f32, y: f32| Point2::new((x * s).round(), (y * s).round());
        // The fast circle: 18 samples round it.
        let circle: Vec<Point2> = (0..=18)
            .map(|i| {
                let a = i as f32 / 18.0 * tau;
                at(110.0 + 80.0 * a.cos(), 120.0 + 80.0 * a.sin())
            })
            .collect();
        // The slow scribble: a wave sampled every 3 px or so.
        let scribble: Vec<Point2> = (0..=90)
            .map(|i| {
                let t = i as f32 / 90.0;
                at(
                    20.0 + 200.0 * t,
                    260.0 + 28.0 * (t * tau * 2.5).sin() + 6.0 * (t * tau * 9.0).sin(),
                )
            })
            .collect();
        // Fast handwriting: four loops, 9 samples each.
        let writing: Vec<Point2> = (0..=36)
            .map(|i| {
                let t = i as f32 / 9.0 * tau;
                at(
                    250.0 + 14.0 * t / tau * 4.5 - 16.0 * t.sin(),
                    150.0 - 34.0 * t.cos().mul_add(0.5, 0.5),
                )
            })
            .collect();
        {
            let mut surf =
                crate::ui::capture::painter::U32Surface::new(&mut px, w as i32, h as i32);
            let ink = Color::new_opaque(0x20, 0x24, 0x2C);
            let stroke = Stroke {
                color: ink,
                thickness: (4.0 * s).round(),
            };
            for (dx, smooth) in [(0.0f32, false), (510.0, true)] {
                for pts in [&circle, &scribble, &writing] {
                    let moved: Vec<Point2> = pts
                        .iter()
                        .map(|p| Point2::new(p.x + (dx * s).round(), p.y))
                        .collect();
                    if smooth {
                        let pen = Annotation {
                            kind: AnnotationKind::Pen {
                                stroke,
                                points: moved,
                            },
                            time: None,
                        };
                        crate::ui::capture::painter::render_annotation(&mut surf, &pen, None);
                    } else {
                        crate::ui::capture::painter::polyline(
                            &mut surf,
                            &moved,
                            stroke.thickness,
                            ink,
                        );
                    }
                }
            }
        }
        save(
            &px,
            w,
            h,
            1,
            &format!("renders/freehand-{}.png", (s * 100.0).round()),
        );
    }
}

/// Shaky strokes, as a hand draws them quickly: a slow wobble along the way
/// (bulges and kinks) and a pixel or two of jitter at every sample, the
/// samples a few pixels apart (the mouse's own reports). Left, the curve
/// through the samples (what `b78684c` drew); right, steadied (what is
/// drawn now): a circle, a figure 8 and handwriting, at 100 % and 150 %:
/// `target/renders/freehand-steady-{100,150}.png`.
#[test]
#[ignore]
fn freehand_steady_renders() {
    use flashrail_core::markup::AnnotationKind;
    let tau = std::f32::consts::TAU;
    let mut seed = 0x9E37_79B9u32;
    let mut noise = move || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        (seed % 2001) as f32 / 1000.0 - 1.0
    };
    for s in [1.0f32, 1.5] {
        let (w, h) = ((1480.0 * s) as usize, (300.0 * s) as usize);
        let mut px = vec![0x00_F4_F3_EF; w * h];
        // A path `f(t)` for t in 0..1, sampled `n` times, wobbling and shaking.
        let mut shaky = |n: usize, f: &dyn Fn(f32) -> (f32, f32)| -> Vec<Point2> {
            let (p1, p2) = (noise() * 3.0, noise() * 3.0);
            (0..=n)
                .map(|i| {
                    let t = i as f32 / n as f32;
                    let (x, y) = f(t);
                    let wob = 2.6 * (t * tau * 7.0 + p1).sin() + 1.4 * (t * tau * 17.0 + p2).sin();
                    Point2::new(
                        ((x + wob + 1.2 * noise()) * s).round(),
                        ((y - wob + 1.2 * noise()) * s).round(),
                    )
                })
                .collect()
        };
        let circle = shaky(160, &|t| {
            (
                130.0 + 95.0 * (t * tau).cos(),
                150.0 + 95.0 * (t * tau).sin(),
            )
        });
        let eight = shaky(220, &|t| {
            (
                330.0 + 80.0 * (t * tau).sin(),
                150.0 + 110.0 * (t * tau).sin() * (t * tau).cos(),
            )
        });
        let writing = shaky(240, &|t| {
            let a = t * tau * 4.0;
            (
                430.0 + 60.0 * t * 4.5 - 18.0 * a.sin(),
                150.0 - 40.0 * a.cos().mul_add(0.5, 0.5),
            )
        });
        {
            let mut surf =
                crate::ui::capture::painter::U32Surface::new(&mut px, w as i32, h as i32);
            let ink = Color::new_opaque(0xE0, 0x24, 0x2C);
            let stroke = Stroke {
                color: ink,
                thickness: (3.0 * s).round(),
            };
            for (dx, steady) in [(0.0f32, false), (740.0, true)] {
                for pts in [&circle, &eight, &writing] {
                    let moved: Vec<Point2> = pts
                        .iter()
                        .map(|p| Point2::new(p.x + (dx * s).round(), p.y))
                        .collect();
                    if steady {
                        let pen = Annotation {
                            kind: AnnotationKind::Pen {
                                stroke,
                                points: moved,
                            },
                            time: None,
                        };
                        crate::ui::capture::painter::render_annotation(&mut surf, &pen, None);
                    } else {
                        crate::ui::capture::painter::polyline(
                            &mut surf,
                            &flashrail_core::markup::freehand::curve(&moved),
                            stroke.thickness,
                            ink,
                        );
                    }
                }
            }
        }
        save(
            &px,
            w,
            h,
            1,
            &format!("renders/freehand-steady-{}.png", (s * 100.0).round()),
        );
    }
}

/// The tool glass as people see it over a dark, a bright and a busy picture:
/// the editor window (solid glass, its cut-away canvas showing the desktop,
/// here the same picture) and the overlay over a capture (blurred glass), the
/// column with a tool in hand, Pen's flyout and the action row, at 100 % and
/// 150 %: `target/renders/glass-{window,capture}-{dark,bright,busy}@{100,150}.png`.
#[test]
#[ignore]
fn glass_renders() {
    use crate::ui::capture::pixels::Scaled;
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/renders");
    std::fs::create_dir_all(&dir).unwrap();
    let d = |v: i32, s: f32| flashrail_core::display_map::to_device(v as f32, s);
    for (bg_name, kind) in [("dark", 0u8), ("bright", 1), ("busy", 2)] {
        for s in [1.0f32, 1.5] {
            let (w, h) = (d(980, s) as usize, d(660, s) as usize);
            let picture = backdrop(kind, w, h);
            for editor in [true, false] {
                const KEY: u32 = super::EDITOR_CLEAR;
                let pic_d = (d(40, s), d(40, s), d(560, s), d(440, s));
                let mut px = if editor {
                    vec![KEY; w * h]
                } else {
                    picture.clone()
                };
                if editor {
                    for y in pic_d.1..pic_d.1 + pic_d.3 {
                        for x in pic_d.0..pic_d.0 + pic_d.2 {
                            let i = y as usize * w + x as usize;
                            px[i] = picture[i];
                        }
                    }
                }
                super::glass::set_blur(!editor);
                {
                    let mut c = if editor {
                        Canvas::keyed(&mut px, w, h, KEY)
                    } else {
                        Canvas::new(&mut px, w, h)
                    };
                    let mut out = Scaled::new(&mut c, s);
                    let screen = super::geometry::to_chrome((0, 0, w as i32, h as i32), s);
                    let sel = super::geometry::to_chrome(pic_d, s);
                    let look = ColumnLook {
                        active: Some(Tool::Pen),
                        moving: false,
                        ink: InkSlot {
                            color: 0xFF3B5C,
                            live: true,
                        },
                        can_undo: true,
                        can_redo: false,
                        shadow: !editor,
                    };
                    draw_tool_panel(&mut out, &EDITOR_SLOTS, screen, sel, look, |i| {
                        if i == 3 {
                            1.0
                        } else {
                            0.0
                        }
                    });
                    draw_action_panel(&mut out, screen, sel, &LOCKED_ACTIONS, !editor, |_| 0.0);
                    let origin = tool_panel_origin(&EDITOR_SLOTS, screen, sel);
                    let layout = flyout_layout(Tool::Pen);
                    let rect = (
                        origin.0 + tool_panel_dims(&EDITOR_SLOTS).0 + super::flyout::FLYOUT_GAP,
                        origin.1,
                        layout.w,
                        layout.h,
                    );
                    let values = layout
                        .sliders
                        .iter()
                        .map(|(sl, _)| (sl.range().0 + sl.range().1) / 2.0)
                        .collect();
                    let frame = FlyoutFrame {
                        rect,
                        on_right: true,
                        pointer_y: 30,
                        layout,
                        values,
                        color: Color::new_opaque(0xFF, 0x3B, 0x5C),
                        palette: 0,
                        open: 1.0,
                        picking: false,
                        spectrum_at: None,
                        step: None,
                        mark: None,
                        shadow: !editor,
                        grip: None,
                        sample: None,
                    };
                    draw_flyout(&mut out, &frame);
                }
                super::glass::set_blur(false);
                // The editor window's cut-away canvas shows what is behind it.
                if editor {
                    for (p, &b) in px.iter_mut().zip(&picture) {
                        if *p == KEY {
                            *p = b;
                        }
                    }
                }
                let img = image::RgbImage::from_fn(w as u32, h as u32, |x, y| {
                    let p = px[y as usize * w + x as usize];
                    image::Rgb([(p >> 16) as u8, (p >> 8) as u8, p as u8])
                });
                let kind_name = if editor { "window" } else { "capture" };
                img.save(dir.join(format!(
                    "glass-{kind_name}-{bg_name}@{}.png",
                    (s * 100.0).round()
                )))
                .unwrap();
            }
        }
    }
}

/// The white buttons' outline styles side by side on the overlay's glass,
/// for Brandon to pick from: a Copy-sized button and a tool button in each
/// style, a row each, at 100 % and 150 % over a dark and a bright picture:
/// `target/renders/white-outlines-{dark,bright}@{100,150}.png`.
#[test]
#[ignore]
fn white_outline_renders() {
    use crate::ui::capture::backdrop::look::widgets::{white_with, Outline};
    use crate::ui::capture::pixels::{PixelWriter, Scaled};
    use crate::ui::capture::text_ui::{self as ui, Curve, Style, Weight};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/renders");
    std::fs::create_dir_all(&dir).unwrap();
    let styles = [
        ("A  today: split", Outline::Split),
        ("G  corner + edge", Outline::CornerRing),
        ("H  clean edge, thin", Outline::CleanEdge(false)),
        ("I  clean edge, bold", Outline::CleanEdge(true)),
    ];
    for (bg_name, bg) in [("dark", 0x00_0C_0C_10u32), ("bright", 0x00_F4_F4_F0)] {
        for s in [1.0f32, 1.5] {
            let d = |v: i32| flashrail_core::display_map::to_device(v as f32, s);
            let (w, h) = (d(420) as usize, d(64 * styles.len() as i32 + 16) as usize);
            let mut px = vec![bg; w * h];
            {
                let mut c = Canvas::new(&mut px, w, h);
                let mut out = Scaled::new(&mut c, s);
                for (i, (name, style)) in styles.iter().enumerate() {
                    let y = 8 + 64 * i as i32;
                    super::glass::glass(&mut out, (8, y, 404, 56), 10.0, false);
                    ui::draw_top(
                        &mut out,
                        20.0,
                        y + 21,
                        name,
                        Style::new(12.5, Weight::Medium),
                        crate::ui::capture::backdrop::look::text::SUBLINE,
                        Curve::Light,
                    );
                    let copy = white_with(84, 32, s, *style);
                    crate::ui::capture::backdrop::look::paint::blit(
                        &mut out,
                        &copy,
                        150,
                        y + 12,
                        1.0,
                    );
                    ui::draw_top(
                        &mut out,
                        176.0,
                        y + 20,
                        "Copy",
                        Style::new(12.5, Weight::SemiBold),
                        0x0A0A0C,
                        Curve::Linear,
                    );
                    let tool = white_with(36, 36, s, *style);
                    crate::ui::capture::backdrop::look::paint::blit(
                        &mut out,
                        &tool,
                        262,
                        y + 10,
                        1.0,
                    );
                    let wide = white_with(84, 36, s, *style);
                    crate::ui::capture::backdrop::look::paint::blit(
                        &mut out,
                        &wide,
                        314,
                        y + 10,
                        1.0,
                    );
                }
                assert_eq!(out.counts(), (0, 0));
                let _ = out.size();
            }
            let img = image::RgbImage::from_fn(w as u32, h as u32, |x, y| {
                let p = px[y as usize * w + x as usize];
                image::Rgb([(p >> 16) as u8, (p >> 8) as u8, p as u8])
            });
            img.save(dir.join(format!(
                "white-outlines-{bg_name}@{}.png",
                (s * 100.0).round()
            )))
            .unwrap();
            // And twice the size, pixel for pixel, to judge the edges.
            if s == 1.5 {
                save(
                    &px,
                    w,
                    h,
                    2,
                    &format!("renders/white-outlines-{bg_name}@150-zoom2.png"),
                );
            }
        }
    }
}

/// The editor's busiest frames at 100 %, 150 % and 200 % in device pixels,
/// for the polish pass on per-monitor scaling:
/// `target/renders/editor-{window,capture,flyouts,page-map}@{100,150,200}.png`.
#[test]
#[ignore]
fn editor_renders() {
    use super::goldens::{capture_frame, editor_frame, flyouts_frame, page_map_frame, Frame};
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/renders");
    std::fs::create_dir_all(&dir).unwrap();
    type Scene = fn(f32) -> Frame;
    let scenes: [(&str, Scene); 4] = [
        ("window", editor_frame),
        ("capture", capture_frame),
        ("flyouts", flyouts_frame),
        ("page-map", page_map_frame),
    ];
    for (name, scene) in scenes {
        for s in [1.0f32, 1.5, 2.0] {
            let f = scene(s);
            let img = image::RgbImage::from_fn(f.w as u32, f.h as u32, |x, y| {
                let p = f.px[y as usize * f.w + x as usize];
                image::Rgb([(p >> 16) as u8, (p >> 8) as u8, p as u8])
            });
            img.save(dir.join(format!("editor-{name}@{}.png", (s * 100.0).round())))
                .unwrap();
        }
    }
}
