//! The capture screen before a region exists: the dock that names the
//! capture modes and the keys, the highlight on what a click would take,
//! and the look of the reading modes (TEXT and QR, and SCROLL's hint), all
//! on the editor's glass (`glass`, always Mono on Soft).

use std::time::Duration;

use crate::ui::capture::pixels::PixelWriter;
use crate::ui::capture::text_ui::{self as ui, Curve, Style, Weight};

use super::geometry::Rect4;
use super::glass::{self, hair_px, td, View};
#[cfg(test)]
use super::paint::Canvas;
use super::pick::{self, Dock, Look, PickMode};
use crate::ui::capture::backdrop::look::busy::{self, Glyph};
use crate::ui::capture::backdrop::look::text;
use crate::ui::capture::backdrop::look::widgets::{Key, State};

/// The dock's animation state, as far as how it looks goes: the step the
/// sweep and the decode are on, Tab held down, the cursor lit. `tick`
/// redraws only when this changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct DockFrame {
    pub sweep: Option<u32>,
    pub decode: Option<u32>,
    pub pressed: bool,
    pub cursor_on: bool,
}

/// What the dock draws this frame: how far the opening sweep has gone (0
/// to 1), how long the new mode has been decoding, Tab held down, the
/// cursor lit.
#[derive(Debug, Clone, Copy)]
pub(super) struct DockAnim {
    pub sweep: Option<f32>,
    pub decode: Option<Duration>,
    pub pressed: bool,
    pub cursor_on: bool,
}

/// The ink on the picked mode's white button: the surface's dark, as on every white button.
const ON_CHIP: u32 = crate::ui::capture::backdrop::look::spectral::SURFACE;

/// The tags on the highlight and the reading look: glass, 26 px, radius 6,
/// kept this far from the box they name.
const TAG_H: i32 = 26;
const TAG_PAD_X: i32 = 10;
const TAG_GAP: i32 = 10;
const TAG_RADIUS: f32 = 6.0;

fn tag_style() -> Style {
    Style::new(12.5, Weight::Medium)
}

fn width(s: &str, style: Style) -> i32 {
    ui::width(s, style).ceil() as i32
}

/// A mode chip's label, centered in its chip `r` as `label` would be: the
/// letters already settled in `ink`, the noise still decoding after them a
/// step quieter. The noise's letters are not all as wide as the label's,
/// so it starts where the label does and is cut at the chip's edge, and
/// neither the chip nor the settled letters ever move.
fn chip_label(
    c: &mut dyn PixelWriter,
    r: Rect4,
    label: &str,
    shown: &str,
    ink: u32,
    noise: u32,
    curve: Curve,
) {
    let style = pick::chip_style();
    // Tracking follows the last letter too; centered without it.
    let real = ui::width(label, style) - style.tracking * style.px;
    let x = (r.0 as f32 + (r.2 as f32 - real) / 2.0).round();
    let top = r.1 + ((r.3 as f32 - ui::line_height(style)) / 2.0).round() as i32;
    let settled = shown
        .chars()
        .zip(label.chars())
        .take_while(|(a, b)| a == b)
        .count();
    let split = shown
        .char_indices()
        .nth(settled)
        .map_or(shown.len(), |(i, _)| i);
    let size = PixelWriter::size(c);
    let mut v = View {
        out: c,
        origin: (0, 0),
        size,
        cols: (r.0 + 2, r.0 + r.2 - 2),
    };
    let pen = x + ui::draw_top(&mut v, x, top, &shown[..split], style, ink, curve);
    ui::draw_top(&mut v, pen, top, &shown[split..], style, noise, curve);
}

/// The dock (`pick::dock_layout`) on Secondary glass: the Tab key, a chip
/// per mode (the picked one the white button, Brandon 2026-11-28), a divider, the
/// finishing keys with their words, and the lit caret. Nothing on it moves
/// but Tab's key (no light sweep, no scrambled names, no blink).
pub(super) fn draw_dock(
    c: &mut dyn PixelWriter,
    dock: &Dock,
    picked: PickMode,
    hovered: Option<PickMode>,
    anim: &DockAnim,
) {
    let mid = dock.mid_y;
    glass::glass(c, dock.rect, pick::DOCK_RADIUS, true);
    glass::keycap(c, dock.tab.0, mid, "Tab", anim.pressed);
    for &(mode, r) in &dock.chips {
        let current = mode == picked;
        let hot = !current && hovered == Some(mode);
        let state = if hot { State::Hover } else { State::Rest };
        let key = if current {
            Key::White {
                w: r.2,
                h: r.3,
                state: State::Rest,
            }
        } else {
            Key::Chip {
                w: r.2,
                h: r.3,
                picked: false,
                state,
            }
        };
        glass::blit_key(c, key, r.0, r.1, 1.0);
        let label = mode.dock_label();
        // The picked mode dark on its white button; the others in the
        // secondary (a hover lifts the chip's fill, not its words).
        let (ink, curve) = if current {
            (ON_CHIP, Curve::Linear)
        } else {
            (text::CHIP, Curve::Light)
        };
        chip_label(c, r, label, label, ink, text::HINT, curve);
    }
    // The action bar's separator: a faint line 20 px tall.
    glass::vline(c, dock.divider_x, mid - 10, 20, 0x00_FF_FF_FF, 20);
    for (name, words, r, words_x) in &dock.keys {
        glass::draw_label(c, r.0, mid, &format!("[{name}]"), text::SUBLINE);
        glass::text_mid(
            c,
            *words_x as f32,
            mid,
            words,
            pick::word_style(),
            text::SUBLINE,
        );
    }
    // No caret after Close: on the bar it read as a stray text cursor; the
    // reading tags keep theirs.
    let _ = anim.cursor_on;
}

/// Where a tag `size` device pixels big goes for the box `r` (both in the
/// device frame, at the chrome's scale `k`): above the box, flush with its
/// line, [`TAG_GAP`] away; with no room above inside `screen` (the box's
/// own monitor's work area), just inside its top left corner. Then slid in
/// from the screen's sides and ends, so all of it is always on that screen
/// (Brandon 2026-11-29: the size tag "clips off of the screen area so you
/// cant even see anything"): the frame spans every monitor, and with screens
/// of different sizes or a window reaching past its screen's edge, the
/// frame alone kept tags where no screen shows them.
pub(super) fn tag_spot(r: Rect4, screen: Rect4, size: (i32, i32), k: f32) -> (i32, i32) {
    let (t, gap) = (hair_px(k), td(TAG_GAP, k));
    let (x, y) = if r.1 - gap - size.1 >= screen.1 {
        (r.0 - t, r.1 - gap - size.1)
    } else {
        (r.0 + gap, r.1 + gap)
    };
    (
        x.clamp(screen.0, (screen.0 + screen.2 - size.0).max(screen.0)),
        y.clamp(screen.1, (screen.1 + screen.3 - size.1).max(screen.1)),
    )
}

/// The hover highlight: the selection's own 1 px white frame (so a click
/// looks like it simply keeps what is lit), kept on the screen, and a glass
/// tag naming what a click takes and how big it is (`size`, the target's
/// own, not the glide's). The tag sits above the frame, outside it, so it
/// never covers what is captured; a target at the top of the screen has no
/// room there and gets it just inside its corner, as the size chip does.
#[cfg(test)]
pub(super) fn draw_target(c: &mut dyn PixelWriter, r: Rect4, label: &str, size: (i32, i32)) {
    let (fw, fh) = PixelWriter::size(c);
    draw_target_at(c, r, (0, 0, fw, fh), label, size, 1.0);
}

/// [`draw_target`] on the device frame `c` (`r` and `screen`, the box's own
/// monitor's work area, in its pixels) at the chrome's scale `k`: the frame
/// on the box's own device edge, the tag drawn at `k` flush with its line
/// and kept on `screen` ([`tag_spot`]).
pub(super) fn draw_target_at(
    c: &mut dyn PixelWriter,
    r: Rect4,
    screen: Rect4,
    label: &str,
    size: (i32, i32),
    k: f32,
) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    let (fw, fh) = PixelWriter::size(c);
    let (x0, y0, x1, y1) = (r.0, r.1, r.0 + r.2, r.1 + r.3);
    let t = hair_px(k);
    // The same metal frame and opal glow the selection wears (the picker is
    // always over a capture), kept on the screen.
    glass::draw_selection_px(
        c,
        (x0.max(t), y0.max(t), x1.min(fw - t), y1.min(fh - t)),
        false,
        true,
        k,
    );

    let dims = format!("{} \u{00D7} {}", size.0, size.1);
    let (name_style, dims_style) = (tag_style(), tag_style().tabular());
    let (name_w, dims_w) = (width(label, name_style), width(&dims, dims_style));
    let tag_w = 2 * TAG_PAD_X + name_w + 10 + dims_w;
    // Flush with the frame's line, just outside the box, on its screen.
    let (tx, ty) = tag_spot(r, screen, (td(tag_w, k), td(TAG_H, k)), k);
    glass::at_device(c, k, (tx, ty), (tag_w, TAG_H), |c, (tx, ty)| {
        glass::glass(c, (tx, ty, tag_w, TAG_H), TAG_RADIUS, false);
        let mid = ty + TAG_H / 2;
        glass::text_mid(
            c,
            (tx + TAG_PAD_X) as f32,
            mid,
            label,
            name_style,
            text::PRIMARY,
        );
        // The size a step quieter than the name.
        glass::text_mid(
            c,
            (tx + TAG_PAD_X + name_w + 10) as f32,
            mid,
            &dims,
            dims_style,
            text::SUBLINE,
        );
    });
}

/// How often the reading look's scan line steps, and how long one pass
/// along the box takes. The busy words' sweep moves at the same pace, so
/// its frames ride on the scan's.
pub(super) const READ_STEP: Duration = busy::FRAME;
const READ_SCAN: Duration = Duration::from_millis(900);

/// SCROLL's words beside the highlight: what a click there does (the part
/// that scrolls is lit, or the whole window when nothing does).
pub(super) const SCROLL_HINT: &str = "click, then scroll it yourself";

/// What the reading look draws this frame.
#[derive(Debug, Clone, Copy)]
pub(super) struct ReadLook {
    pub kind: Look,
    /// How long the picture has been read, once it is.
    pub reading: Option<Duration>,
    /// While it is read, the busy words' band (`busy::sweep`; `None` plain
    /// white).
    pub sweep: Option<f32>,
    /// QR: a link in the code will open rather than be copied (the
    /// setting, turned around while the switch key is held).
    pub links_open: bool,
}

/// The reading tag's glyph and words (Brandon 2026-11-29, tag "1 glyph"):
/// what the mode does in white, then for QR what letting go does with the
/// link, a step quieter; while the picture is read, the busy words.
fn read_words(
    kind: Look,
    links_open: bool,
    reading: bool,
) -> (Glyph, &'static str, Option<&'static str>) {
    match (kind, reading) {
        (Look::Text, false) => (Glyph::Text, "Read text", None),
        (Look::Text, true) => (Glyph::Text, "Reading text", None),
        (Look::Qr, false) => (
            Glyph::Qr,
            "QR code",
            Some(if links_open {
                "opens in Browser"
            } else {
                "copies the link"
            }),
        ),
        (Look::Qr, true) => (Glyph::Qr, "Reading QR code", None),
        (Look::Scroll, _) => (Glyph::Scroll, "Scroll capture", None),
    }
}

/// Between the glyph and the words, and before the window's name.
const GLYPH_GAP: i32 = 8;
const NAME_GAP: i32 = 10;
/// " · " between the words and what letting go does.
const DOT: &str = " \u{00B7} ";

fn lead_style() -> Style {
    Style::new(12.5, Weight::SemiBold)
}

/// A reading tag with its top left at `(x, y)`, kept on the window: the
/// white `glyph`, `lead` in 12.5/600 (white, with the band passing through
/// it per `sweep` while busy), then `rest` and the window's `name` a step
/// quieter. The tag's place is the device pixel `(x, y)` of `c`; it is
/// drawn at `k`.
#[allow(clippy::too_many_arguments)]
fn draw_read_tag(
    c: &mut dyn PixelWriter,
    (r, screen): (Rect4, Rect4),
    glyph: Glyph,
    lead: &str,
    rest: Option<&str>,
    name: Option<&str>,
    sweep: Option<f32>,
    k: f32,
) {
    let rest = rest.map(|r| format!("{DOT}{r}"));
    let name = name.filter(|n| !n.is_empty());
    let lead_w = width(lead, lead_style());
    let rest_w = rest.as_deref().map_or(0, |r| width(r, tag_style()));
    let name_room = name.map_or(0, |n| NAME_GAP + width(n, tag_style()));
    let w = 2 * TAG_PAD_X + busy::GLYPH + GLYPH_GAP + lead_w + rest_w + name_room;
    let (x, y) = tag_spot(r, screen, (td(w, k), td(TAG_H, k)), k);
    glass::at_device(c, k, (x, y), (w, TAG_H), |c, (x, y)| {
        glass::glass(c, (x, y, w, TAG_H), TAG_RADIUS, false);
        let mid = y + TAG_H / 2;
        let gx = x + TAG_PAD_X;
        busy::glyph(
            c,
            glyph,
            (gx, mid - busy::GLYPH / 2),
            busy::GLYPH as usize,
            text::PRIMARY,
        );
        let wx = gx + busy::GLYPH + GLYPH_GAP;
        let top = mid - (ui::line_height(lead_style()) / 2.0).round() as i32;
        busy::draw_top(c, wx as f32, top, lead, lead_style(), text::PRIMARY, sweep);
        if let Some(r) = &rest {
            glass::text_mid(c, (wx + lead_w) as f32, mid, r, tag_style(), text::SUBLINE);
        }
        if let Some(n) = name {
            glass::text_mid(
                c,
                (wx + lead_w + rest_w + NAME_GAP) as f32,
                mid,
                n,
                tag_style(),
                text::SUBLINE,
            );
        }
    });
}

/// The reading modes' look, on the selection or the hover highlight: a
/// dashed white outline with solid corner brackets, a glass tag naming the
/// mode over its top left (a glyph and plain words, then the window's name
/// on a highlight), a reticle in the middle for QR, and while the picture
/// is read a soft white scan line passing along it and the tag's words
/// busy.
#[cfg(test)]
pub(super) fn draw_reading_frame(
    c: &mut dyn PixelWriter,
    r: Rect4,
    look: &ReadLook,
    name: Option<&str>,
) {
    let (fw, fh) = PixelWriter::size(c);
    draw_reading_frame_at(c, r, (0, 0, fw, fh), look, name, 1.0);
}

/// [`draw_reading_frame`] on the device frame `c` (`r` and `screen`, the
/// box's own monitor's work area, in its pixels) at the chrome's scale `k`:
/// its lines hairlines, its brackets, reticle and scan as long and thick as
/// `k` makes them, its tag drawn at `k` and kept on `screen`.
pub(super) fn draw_reading_frame_at(
    c: &mut dyn PixelWriter,
    r: Rect4,
    screen: Rect4,
    look: &ReadLook,
    name: Option<&str>,
    k: f32,
) {
    if r.2 <= 0 || r.3 <= 0 {
        return;
    }
    let (fw, fh) = PixelWriter::size(c);
    let (x0, y0, x1, y1) = (r.0, r.1, r.0 + r.2, r.1 + r.3);
    let line = hair_px(k);
    // While the picture is read: a short white light running along a row
    // just outside the frame's top edge (its bottom edge when the box
    // touches the top of the screen), never over the region itself
    // (Spectral: what is captured is never tinted).
    if let Some(t) = look.reading {
        let pass = (t.as_millis() % READ_SCAN.as_millis()) as f32 / READ_SCAN.as_millis() as f32;
        let row = if y0 - td(3, k) >= 0 {
            y0 - td(3, k)
        } else {
            y1 + td(2, k)
        };
        let len = (r.2 as f32 * 0.3).max(12.0 * k);
        let head = x0 as f32 - len + pass * (r.2 as f32 + len);
        for row in (row..row + line).filter(|row| (0..fh).contains(row)) {
            for x in x0.max(0)..x1.min(fw) {
                let along = (x as f32 - head) / len;
                if !(0.0..=1.0).contains(&along) {
                    continue;
                }
                // Soft at both ends, brightest at its middle.
                let k = 1.0 - (2.0 * along - 1.0).abs();
                glass::lay_white(
                    c,
                    x,
                    row,
                    (0.85 * k * k * (3.0 - 2.0 * k) * 255.0).round() as u32,
                );
            }
        }
    }
    // Just outside the box, where the hover target's frame and the
    // selection's line sit, so Tab switching modes never moves the line.
    let (ox0, oy0, ox1, oy1) = (x0 - line, y0 - line, x1 + line, y1 + line);
    glass::frame_px(c, (ox0, oy0, ox1, oy1), 230, true, k);
    // Corner brackets, 2 px thick at 1x, so where the box ends reads on any
    // picture.
    let (arm, thick) = (td(12, k).min(r.2 / 2).min(r.3 / 2), td(2, k));
    let fill = |c: &mut dyn PixelWriter, (xa, ya, xb, yb): (i32, i32, i32, i32)| {
        for y in ya.max(0)..yb.min(fh) {
            c.fill_run(xa, xb, y, 0x00_FF_FF_FF);
        }
    };
    for (cx, cy, right, down) in [
        (ox0, oy0, true, true),
        (ox1 - 1, oy0, false, true),
        (ox0, oy1 - 1, true, false),
        (ox1 - 1, oy1 - 1, false, false),
    ] {
        let (along_x0, along_x1) = if right {
            (cx, cx + arm)
        } else {
            (cx - arm + 1, cx + 1)
        };
        let (along_y0, along_y1) = if down {
            (cy, cy + arm)
        } else {
            (cy - arm + 1, cy + 1)
        };
        let (thick_y0, thick_y1) = if down {
            (cy, cy + thick)
        } else {
            (cy - thick + 1, cy + 1)
        };
        let (thick_x0, thick_x1) = if right {
            (cx, cx + thick)
        } else {
            (cx - thick + 1, cx + 1)
        };
        fill(c, (along_x0, thick_y0, along_x1, thick_y1));
        fill(c, (thick_x0, along_y0, thick_x1, along_y1));
    }
    // QR: a reticle in the middle, open in its center so it hides nothing
    // of the code.
    if look.kind == Look::Qr && r.2 > td(60, k) && r.3 > td(60, k) {
        let (mx, my) = (x0 + r.2 / 2, y0 + r.3 / 2);
        for (a, b) in [(-16, -5), (5, 16)] {
            for d in td(a, k)..td(b, k) {
                for j in 0..line {
                    glass::lay_white(c, mx + d, my + j, 153);
                    glass::lay_white(c, mx + j, my + d, 153);
                }
            }
        }
    }
    // The tag sits where the hover target's does: flush with the frame's
    // line, TAG_GAP above it, or just inside the corner with no room, on
    // the box's own screen ([`tag_spot`]).
    let (glyph, lead, rest) = read_words(look.kind, look.links_open, look.reading.is_some());
    let sweep = look.sweep.filter(|_| look.reading.is_some());
    draw_read_tag(c, (r, screen), glyph, lead, rest, name, sweep, k);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tags_say_in_plain_words_what_letting_go_does() {
        assert_eq!(
            read_words(Look::Qr, false, false),
            (Glyph::Qr, "QR code", Some("copies the link"))
        );
        assert_eq!(
            read_words(Look::Qr, true, false),
            (Glyph::Qr, "QR code", Some("opens in Browser"))
        );
        assert_eq!(
            read_words(Look::Qr, true, true),
            (Glyph::Qr, "Reading QR code", None)
        );
        assert_eq!(
            read_words(Look::Text, true, false),
            (Glyph::Text, "Read text", None)
        );
        assert_eq!(
            read_words(Look::Text, false, true),
            (Glyph::Text, "Reading text", None)
        );
        assert_eq!(
            read_words(Look::Scroll, false, false),
            (Glyph::Scroll, "Scroll capture", None)
        );
        // No command-line prompt is left anywhere on them.
        for kind in [Look::Text, Look::Qr, Look::Scroll] {
            for (open, reading) in [(false, false), (true, false), (false, true)] {
                let (_, lead, rest) = read_words(kind, open, reading);
                assert!(
                    !lead.contains('>')
                        && !lead.contains("--")
                        && !rest.unwrap_or("").contains("--"),
                    "{lead}"
                );
            }
        }
    }

    /// Brandon's screens in frame pixels (the frame starts at the portrait
    /// screen's left, -1800 on the desktop): the 200 % portrait one 1800 x
    /// 2880, the 150 % main one 3840 x 2160 beside it with its taskbar
    /// (2088 of work area). A tag at any scale, for a box on any edge or
    /// corner of either (a maximized window reaching 8 px past its screen
    /// too), lands wholly on that box's own screen.
    #[test]
    fn a_tag_always_lands_wholly_on_its_boxs_own_screen() {
        let portrait = (0, 0, 1800, 2880);
        let main = (1800, 0, 3840, 2088);
        for k in [1.0f32, 1.5, 2.0] {
            let tag = (td(260, k), td(TAG_H, k));
            for (screen, boxes) in [
                (
                    main,
                    vec![
                        (1792, -8, 3856, 2104),
                        (1800, 0, 300, 200),
                        (5340, 0, 300, 200),
                        (5600, 900, 40, 40),
                        (1800, 1900, 300, 188),
                        (5400, 1950, 240, 138),
                        (3000, 30, 400, 300),
                        (1800, 40, 20, 20),
                    ],
                ),
                (
                    portrait,
                    vec![
                        (0, 0, 1800, 2880),
                        (0, 2600, 400, 280),
                        (1700, 2700, 100, 180),
                        (1500, 0, 300, 120),
                        (0, 1200, 60, 60),
                    ],
                ),
            ] {
                for r in boxes {
                    let (x, y) = tag_spot(r, screen, tag, k);
                    let on = x >= screen.0
                        && y >= screen.1
                        && x + tag.0 <= screen.0 + screen.2
                        && y + tag.1 <= screen.1 + screen.3;
                    assert!(
                        on,
                        "at {k}, box {r:?}: the tag at ({x}, {y}) leaves {screen:?}"
                    );
                }
            }
            // With room, it sits above the box, flush with its line.
            let r = (3000, 400, 400, 300);
            assert_eq!(
                tag_spot(r, main, tag, k),
                (r.0 - hair_px(k), r.1 - td(TAG_GAP, k) - tag.1)
            );
        }
    }

    #[test]
    fn the_target_tag_stays_on_screen_at_the_top() {
        let (w, h) = (400usize, 300usize);
        let mut px = vec![0x00_80_80_80u32; w * h];
        draw_target(
            &mut Canvas::new(&mut px, w, h),
            (0, 0, 400, 300),
            "Screen",
            (400, 300),
        );
        // No room above: the tag hangs inside the top left corner, glass
        // over the grey.
        let tag = px[(TAG_GAP + TAG_H / 2) as usize * w + (TAG_GAP + 3) as usize];
        assert!(tag >> 8 & 0xFF < 0x30, "glass: {tag:#08x}");
        assert_eq!(
            px[(TAG_GAP - 3) as usize * w + (TAG_GAP + 3) as usize],
            0x00_80_80_80,
            "outside it"
        );
        // The frame of a whole-screen target stays on the screen: its metal
        // (the inner face, the outer one falls off the screen) on both edges,
        // well above the grey under it.
        assert!(
            px[150 * w] >> 8 & 0xFF > 0x90,
            "the left edge is metal: {:#08x}",
            px[150 * w]
        );
        assert!(
            px[150 * w + w - 1] >> 8 & 0xFF > 0x88,
            "the right edge too: {:#08x}",
            px[150 * w + w - 1]
        );
        let mut px = vec![0u32; w * h];
        draw_target(
            &mut Canvas::new(&mut px, w, h),
            (50, 0, 0, 10),
            "Nothing",
            (0, 10),
        );
        assert!(px.iter().all(|&p| p == 0), "an empty target draws nothing");
    }

    #[test]
    fn the_target_tag_sits_above_a_box_with_room() {
        let (w, h) = (600usize, 400usize);
        let mut px = vec![0x00_80_80_80u32; w * h];
        draw_target(
            &mut Canvas::new(&mut px, w, h),
            (100, 120, 300, 200),
            "Notepad",
            (300, 200),
        );
        let tag_mid = 120 - TAG_GAP - TAG_H / 2;
        assert!(
            px[tag_mid as usize * w + 103] >> 8 & 0xFF < 0x30,
            "glass above the box"
        );
        assert_eq!(
            px[(120 + 20) * w + 140],
            0x00_80_80_80,
            "nothing over what is captured"
        );
    }

    #[test]
    fn the_reading_look_keeps_the_hover_targets_line_and_tag_place() {
        let (w, h) = (600usize, 400usize);
        let look = ReadLook {
            kind: Look::Text,
            reading: None,
            sweep: None,
            links_open: false,
        };
        let mut px = vec![0x00_80_80_80u32; w * h];
        draw_reading_frame(
            &mut Canvas::new(&mut px, w, h),
            (100, 120, 300, 200),
            &look,
            None,
        );
        let tag_mid = (120 - TAG_GAP - TAG_H / 2) as usize;
        assert!(
            px[tag_mid * w + 102] >> 8 & 0xFF < 0x30,
            "the tag starts on the frame's line, x0 - 1"
        );
        assert_eq!(px[tag_mid * w + 97], 0x00_80_80_80, "and not before it");
        assert_eq!(
            px[(120 - TAG_GAP) as usize * w + 140],
            0x00_80_80_80,
            "TAG_GAP clear above the line, as the hover tag"
        );
        assert_eq!(
            px[119 * w + 99] & 0xFF_FFFF,
            0xFF_FFFF,
            "a bracket on the corner one pixel outside the box"
        );
        assert_eq!(
            px[130 * w + 110],
            0x00_80_80_80,
            "nothing over what is captured"
        );
    }

    #[test]
    fn the_docks_keys_are_the_editors_keycaps() {
        for name in ["Tab", "Enter", "Esc"] {
            assert_eq!(pick::key_w(name), glass::keycap_width(name), "{name}");
        }
    }

    /// The picked chip, sampled clear of its letters, stands well above the others; the old
    /// opening sweep and decode no longer change a pixel; the caret is lit and Tab still goes
    /// down when pressed.
    #[test]
    fn the_dock_picks_a_lit_chip_and_nothing_sweeps_or_scrambles() {
        let (w, h) = (1280usize, 200usize);
        let dock = pick::dock_layout(
            (0, 0, w as i32, h as i32),
            &PickMode::offered(2, true),
            false,
        );
        let still = DockAnim {
            sweep: None,
            decode: None,
            pressed: false,
            cursor_on: false,
        };
        let draw = |anim: DockAnim, picked: PickMode| {
            let mut px = vec![0x00_30_30_30u32; w * h];
            draw_dock(&mut Canvas::new(&mut px, w, h), &dock, picked, None, &anim);
            px
        };
        let at = |px: &[u32], x: i32, y: i32| px[y as usize * w + x as usize] >> 8 & 0xFF;
        let px = draw(still, PickMode::Screen);
        let (screen, region) = (dock.chips[1].1, dock.chips[0].1);
        assert_eq!(dock.chips[1].0, PickMode::Screen);
        assert!(
            at(&px, screen.0 + 3, screen.1 + 3) >= at(&px, region.0 + 3, region.1 + 3) + 0x18,
            "the picked chip stands out"
        );
        for anim in [
            DockAnim {
                sweep: Some(0.5),
                ..still
            },
            DockAnim {
                decode: Some(Duration::from_millis(90)),
                ..still
            },
        ] {
            assert_eq!(
                draw(anim, PickMode::Screen),
                px,
                "decoration drawn: {anim:?}"
            );
        }
        assert_eq!(
            draw(
                DockAnim {
                    cursor_on: true,
                    ..still
                },
                PickMode::Screen
            ),
            px,
            "a caret on the bar"
        );
        assert_ne!(
            draw(
                DockAnim {
                    pressed: true,
                    ..still
                },
                PickMode::Screen
            ),
            px,
            "Tab held looks held"
        );
    }
}
