//! Scrolling capture HUD model: dashed 1 px frame with solid corner brackets
//! around the captured area, a top tag ("Scrolling capture · 4,210 px") with
//! the busy spectrum sweep, and a bottom hint tag (or lost-scroll warning).

use std::time::Instant;

use flashrail_core::display_map::to_device;

use crate::ui::capture::backdrop::look::{
    busy::{self, Glyph},
    paint::{self as lp, BoxSpec, Rgba},
    spectral as sp, text, Scheme,
};
use crate::ui::capture::editor::glass;
use crate::ui::capture::mark;
use crate::ui::capture::pixels::{self, inside_rounded, Pixels, Rect as ShapeRect};
use crate::ui::capture::text_ui::{self as ui, Curve, Style, Weight};

const TAG_H: i32 = 26;
const TAG_RADIUS: i32 = 6;
const TAG_PAD_X: i32 = 10;
const GAP: i32 = 10;
const OUT: i32 = 2;
const ARM: i32 = 12;

pub const BUSY: &str = "Scrolling capture";
pub const DOT: &str = " \u{00B7} ";
pub const HINT: &str = "Scroll the page // [Enter] or click to finish // [Esc] to cancel";
pub const LOST_HINT: &str = "Too fast to follow: scroll back a little";
const WIDEST_COUNT: &str = "999,999 px";

const DASH: u32 = 0xE6E6E6;
const DASH_GAP: u32 = sp::CANVAS;
const BRACKET: u32 = 0xFFFFFF;

const GLYPH_GAP: i32 = 8;
const MARK: i32 = 14;
const MARK_ROOM: i32 = MARK + 6;

fn busy_style() -> Style {
    Style::new(12.5, Weight::SemiBold)
}

fn count_style() -> Style {
    Style::new(12.5, Weight::Medium).tabular()
}

fn width(s: &str, style: Style) -> i32 {
    ui::width(s, style).ceil() as i32
}

fn hint_w(lost: bool) -> i32 {
    let words = if lost {
        MARK_ROOM + width(LOST_HINT, glass::tip_style())
    } else {
        glass::label_width(HINT)
    };
    words + 2 * TAG_PAD_X
}

fn top_w() -> i32 {
    2 * TAG_PAD_X
        + busy::GLYPH
        + GLYPH_GAP
        + width(BUSY, busy_style())
        + width(&format!("{DOT}{WIDEST_COUNT}"), count_style())
}

fn d(v: i32, s: f32) -> i32 {
    to_device(v as f32, s)
}

/// Inputs that govern window and tag placement: captured area (desktop pixels),
/// its screen's work area `(left, top, right, bottom)`, and tag scale.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub area: (i32, i32, i32, i32),
    pub work: (i32, i32, i32, i32),
    pub s: f32,
}

/// Window rect on desktop, area origin inside window, upper tag corner, lower tag corner.
pub type Layout = ((i32, i32, i32, i32), (i32, i32), (i32, i32), (i32, i32));

/// Computes desktop window bounds and internal origins for the frame and both tags.
pub fn geometry(p: Place) -> Layout {
    let Place {
        area: (x, y, w, h),
        work: (left, top, right, bottom),
        s,
    } = p;
    let (th, gap) = (d(TAG_H, s), d(GAP, s));
    let (upper_w, lower_w) = (d(top_w(), s), d(hint_w(false).max(hint_w(true)), s));
    let along = |tw: i32| (x - 1).clamp(left, (right - tw).max(left));
    let upper_y = if y - OUT - gap - th >= top {
        y - OUT - gap - th
    } else {
        y.max(top) + gap
    };
    let lower_y = if y + h + OUT + gap + th <= bottom {
        y + h + OUT + gap
    } else {
        (y + h).min(bottom) - gap - th
    };
    let (upper_x, lower_x) = (along(upper_w), along(lower_w));
    let (wx, wy) = ((x - OUT).min(upper_x).min(lower_x), (y - OUT).min(upper_y));
    let wr = (x + w + OUT).max(upper_x + upper_w).max(lower_x + lower_w);
    let wb = (y + h + OUT).max(upper_y + th).max(lower_y + th);
    (
        (wx, wy, wr - wx, wb - wy),
        (x - wx, y - wy),
        (upper_x - wx, upper_y - wy),
        (lower_x - wx, lower_y - wy),
    )
}

/// Result of painting one frame into the host buffer.
pub struct RenderOutcome {
    pub re_cut: Option<Vec<ShapeRect>>,
}

/// Pure state and painter for the scrolling capture HUD.
pub struct ScrollHudModel {
    place: Place,
    height: u32,
    lost: bool,
    cut_lost: bool,
    opened: Instant,
    drawn_sweep: u32,
    whole: bool,
}

impl ScrollHudModel {
    pub fn new(
        area: (i32, i32, i32, i32),
        work: (i32, i32, i32, i32),
        scale: f32,
        now: Instant,
    ) -> Self {
        Self {
            place: Place {
                area,
                work,
                s: scale,
            },
            height: area.3.max(0) as u32,
            lost: false,
            cut_lost: false,
            opened: now,
            drawn_sweep: 0,
            whole: true,
        }
    }

    pub fn place(&self) -> Place {
        self.place
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn lost(&self) -> bool {
        self.lost
    }

    pub fn window_rect(&self) -> (i32, i32, i32, i32) {
        geometry(self.place).0
    }

    pub fn shape(&self) -> Vec<ShapeRect> {
        shape(self.place, self.lost)
    }

    pub fn set_height(&mut self, h: u32) -> bool {
        if h == self.height {
            return false;
        }
        self.height = h;
        self.whole = true;
        true
    }

    pub fn set_lost(&mut self, lost: bool) -> bool {
        if lost == self.lost {
            return false;
        }
        self.lost = lost;
        self.whole = true;
        true
    }

    pub fn needs_tick_redraw(&self, now: Instant) -> bool {
        busy::frame_key(now.saturating_duration_since(self.opened)) != self.drawn_sweep
    }

    pub fn next_frame_change(&self, now: Instant) -> Option<Instant> {
        busy::next_change(self.opened, now)
    }

    pub fn render_into(
        &mut self,
        buf: &mut [u32],
        w: usize,
        h: usize,
        now: Instant,
        has_prev_frame: bool,
    ) -> RenderOutcome {
        let t = now.saturating_duration_since(self.opened);
        self.drawn_sweep = busy::frame_key(t);
        let sweep = busy::sweep(t);
        if !self.whole && self.cut_lost == self.lost && has_prev_frame {
            let (top_tag, _) = tags(self.place, self.lost);
            draw_top_tag(buf, w, h, top_tag, self.height, sweep, self.place.s);
            return RenderOutcome { re_cut: None };
        }
        self.whole = false;
        draw(buf, w, h, self.place, self.height, self.lost, sweep);
        let re_cut = if self.cut_lost != self.lost {
            self.cut_lost = self.lost;
            Some(shape(self.place, self.lost))
        } else {
            None
        };
        RenderOutcome { re_cut }
    }
}

/// Formats stitched pixel height with thousands separators (`4,210 px`).
pub fn count(height: u32) -> String {
    let n = height.to_string();
    let mut grouped = String::new();
    for (i, c) in n.chars().enumerate() {
        if i > 0 && (n.len() - i) % 3 == 0 {
            grouped.push(',');
        }
        grouped.push(c);
    }
    format!("{grouped} px")
}

/// Tag positions `(x, y, logical_w)` inside the window for the upper and lower tags.
pub fn tags(p: Place, lost: bool) -> ((i32, i32, i32), (i32, i32, i32)) {
    let (_, _, (ux, uy), (lx, ly)) = geometry(p);
    ((ux, uy, top_w()), (lx, ly, hint_w(lost)))
}

fn brackets(p: Place) -> Vec<((i32, i32, i32, i32), u32)> {
    let (_, (ax, ay), _, _) = geometry(p);
    let (aw, ah) = (p.area.2, p.area.3);
    let arm = ARM.min(aw / 2 + 2).min(ah / 2 + 2);
    let (lo, li, to, ti) = (ax - 2, ax - 1, ay - 2, ay - 1);
    let (ri, ro, bi, bo) = (ax + aw, ax + aw + 1, ay + ah, ay + ah + 1);
    let mut out = Vec::new();
    for (row_in, row_out, col_in, col_out, down, right) in [
        (ti, to, li, lo, true, true),
        (ti, to, ri, ro, true, false),
        (bi, bo, li, lo, false, true),
        (bi, bo, ri, ro, false, false),
    ] {
        let x0 = if right { lo } else { ro + 1 - arm };
        let y0 = if down { to } else { bo + 1 - arm };
        out.push(((x0, row_out, arm, 1), DASH_GAP));
        out.push(((col_out, y0, 1, arm), DASH_GAP));
        let (xi, yi) = (
            if right { li } else { ro + 1 - arm },
            if down { ti } else { bo + 1 - arm },
        );
        let (wi, hi) = (arm - 1, arm - 1);
        out.push(((xi, row_in, wi, 1), BRACKET));
        out.push(((col_in, yi, 1, hi), BRACKET));
    }
    out
}

fn tag_px(tw: i32, s: f32) -> (i32, i32, i32) {
    (d(tw, s), d(TAG_H, s), d(TAG_RADIUS, s))
}

fn tag_shape((x, y, w): (i32, i32, i32), s: f32) -> Vec<ShapeRect> {
    let (tw, th, r) = tag_px(w, s);
    pixels::rounded(tw, th, r)
        .into_iter()
        .map(|(x0, y0, x1, y1)| (x + x0, y + y0, x + x1, y + y1))
        .collect()
}

/// Exclusive window region rectangles covering only the frame, brackets, and tags.
pub fn shape(p: Place, lost: bool) -> Vec<ShapeRect> {
    let (_, (ax, ay), _, _) = geometry(p);
    let (_, _, w, h) = p.area;
    let s = p.s;
    let (t, b) = tags(p, lost);
    let (fx, fy, fw, fh) = (ax - 1, ay - 1, w + 2, h + 2);
    let corners = |(x, y, w, h): (i32, i32, i32, i32)| (x, y, x + w, y + h);
    let mut out: Vec<ShapeRect> = [
        (fx, fy, fw, 1),
        (fx, fy + fh - 1, fw, 1),
        (fx, fy, 1, fh),
        (fx + fw - 1, fy, 1, fh),
    ]
    .into_iter()
    .chain(brackets(p).into_iter().map(|(r, _)| r))
    .map(corners)
    .collect();
    out.extend(tag_shape(t, s));
    out.extend(tag_shape(b, s));
    out
}

fn fill(buf: &mut [u32], w: usize, h: usize, (x, y, rw, rh): (i32, i32, i32, i32), c: u32) {
    for yy in y.max(0)..(y + rh).min(h as i32) {
        for xx in x.max(0)..(x + rw).min(w as i32) {
            buf[yy as usize * w + xx as usize] = c;
        }
    }
}

fn tag(buf: &mut [u32], w: usize, h: usize, (x, y, tw): (i32, i32, i32), s: f32) {
    let tint = sp::snap::OVERLAY_TINT;
    let (dw, dh, r) = tag_px(tw, s);
    fill(buf, w, h, (x, y, dw, dh), tint);
    let mut face = BoxSpec::new(
        tw as f32,
        TAG_H as f32,
        TAG_RADIUS as f32,
        Rgba::hex(tint),
        Rgba::hex(tint),
    )
    .at(s);
    face.border = Some((Rgba::hex(sp::BORDER), Rgba::hex(sp::EDGE_LIT)));
    let mut face = face.render();
    face.k = 1.0;
    lp::blit(&mut Pixels::new(buf, w, h), &face, x, y, 1.0);
    for yy in 0..dh {
        for xx in 0..dw {
            if !inside_rounded(xx, yy, dw, dh, r) {
                fill(buf, w, h, (x + xx, y + yy, 1, 1), 0);
            }
        }
    }
}

/// Paints only the upper tag (glyph, busy sweep words, and pixel height count).
pub fn draw_top_tag(
    buf: &mut [u32],
    w: usize,
    h: usize,
    t: (i32, i32, i32),
    height: u32,
    sweep: Option<f32>,
    s: f32,
) {
    tag(buf, w, h, t, s);
    let mut out = Pixels::new(buf, w, h);
    glass::at_device(&mut out, s, (t.0, t.1), (t.2, TAG_H), |out, (tx, ty)| {
        let mid = ty + TAG_H / 2;
        let line_top = |style: Style| mid - (ui::line_height(style) / 2.0).round() as i32;
        let gx = tx + TAG_PAD_X;
        busy::glyph(
            out,
            Glyph::Scroll,
            (gx, mid - busy::GLYPH / 2),
            busy::GLYPH as usize,
            text::PRIMARY,
        );
        let x = gx + busy::GLYPH + GLYPH_GAP;
        let pen = x as f32
            + busy::draw_top(
                out,
                x as f32,
                line_top(busy_style()),
                BUSY,
                busy_style(),
                text::PRIMARY,
                sweep,
            );
        let count_str = format!("{DOT}{}", count(height));
        ui::draw_top(
            out,
            pen.ceil(),
            line_top(count_style()),
            &count_str,
            count_style(),
            text::SUBLINE,
            Curve::Light,
        );
    });
}

/// Paints the entire scrolling HUD frame, corner brackets, and both tags.
pub fn draw(
    buf: &mut [u32],
    w: usize,
    h: usize,
    p: Place,
    height: u32,
    lost: bool,
    sweep: Option<f32>,
) {
    buf.fill(0);
    let (_, (ax, ay), _, _) = geometry(p);
    let (_, _, aw, ah) = p.area;
    let s = p.s;
    let (fx, fy, fw, fh) = (ax - 1, ay - 1, aw + 2, ah + 2);
    let dash = |i: i32| if (i / 3) % 2 == 0 { DASH } else { DASH_GAP };
    for i in 0..fw {
        fill(buf, w, h, (fx + i, fy, 1, 1), dash(i));
        fill(buf, w, h, (fx + i, fy + fh - 1, 1, 1), dash(i));
    }
    for i in 0..fh {
        fill(buf, w, h, (fx, fy + i, 1, 1), dash(i));
        fill(buf, w, h, (fx + fw - 1, fy + i, 1, 1), dash(i));
    }
    for (r, c) in brackets(p) {
        fill(buf, w, h, r, c);
    }

    let (t, b) = tags(p, lost);
    draw_top_tag(buf, w, h, t, height, sweep, s);
    tag(buf, w, h, b, s);
    let mut out = Pixels::new(buf, w, h);
    glass::at_device(&mut out, s, (b.0, b.1), (b.2, TAG_H), |out, (bx, by)| {
        let mid = by + TAG_H / 2;
        if lost {
            let warn = Scheme::Mono.warn();
            mark::mark(
                out,
                bx + TAG_PAD_X,
                mid - MARK / 2,
                MARK as usize,
                true,
                warn,
            );
            let ts = glass::tip_style();
            let top = mid - (ui::line_height(ts) / 2.0).round() as i32;
            ui::draw_top(
                out,
                (bx + TAG_PAD_X + MARK_ROOM) as f32,
                top,
                LOST_HINT,
                ts,
                warn,
                Curve::Light,
            );
        } else {
            glass::draw_label(out, bx + TAG_PAD_X, mid, HINT, text::SUBLINE);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROOMY: (i32, i32, i32, i32) = (-100_000, -100_000, 100_000, 100_000);

    fn at(area: (i32, i32, i32, i32), s: f32) -> Place {
        Place {
            area,
            work: ROOMY,
            s,
        }
    }

    #[test]
    fn the_count_groups_thousands() {
        assert_eq!(count(480), "480 px");
        assert_eq!(count(10_791), "10,791 px");
        assert_eq!(count(1_234_567), "1,234,567 px");
    }

    #[test]
    fn every_tag_lands_on_the_areas_own_screen() {
        let portrait = (-1800, 0, 0, 2784);
        let main = (0, 0, 3840, 2088);
        for (work, s, area) in [
            (portrait, 2.0, (-1800, 0, 1800, 2784)),
            (portrait, 2.0, (-1800, 2400, 900, 384)),
            (portrait, 2.0, (-260, 40, 260, 900)),
            (main, 1.5, (0, 0, 3840, 2088)),
            (main, 1.5, (100, 3, 900, 700)),
            (main, 1.5, (3500, 1500, 340, 588)),
            (main, 1.5, (3780, 600, 60, 300)),
        ] {
            let p = Place { area, work, s };
            let ((wx, wy, ww, wh), _, _, _) = geometry(p);
            for lost in [false, true] {
                let (t, b) = tags(p, lost);
                for (x, y, w) in [t, b] {
                    let (dx, dy) = (wx + x, wy + y);
                    let on = dx >= work.0
                        && dy >= work.1
                        && dx + d(w, s) <= work.2
                        && dy + d(TAG_H, s) <= work.3;
                    assert!(on, "{area:?} at {s}: a tag at ({dx}, {dy}) leaves {work:?}");
                    assert!(
                        x >= 0 && y >= 0 && x + d(w, s) <= ww && y + d(TAG_H, s) <= wh,
                        "{area:?}: a tag leaves the window"
                    );
                }
            }
        }
    }

    #[test]
    fn the_window_is_wide_enough_for_the_hint_over_a_narrow_area() {
        let area = (300, 300, 60, 200);
        for s in [1.0, 1.5, 2.0] {
            let ((_, _, ww, _), _, _, _) = geometry(at(area, s));
            for lost in [false, true] {
                let (t, b) = tags(at(area, s), lost);
                for (x, _, w) in [t, b] {
                    assert!(
                        x + d(w, s) <= ww,
                        "a tag ends inside the window at {s}: {} > {ww}",
                        x + d(w, s)
                    );
                }
            }
        }
    }

    #[test]
    fn the_window_leaves_the_area_itself_uncovered() {
        for area in [(500, 300, 800, 600), (100, 5, 400, 300), (40, 60, 8, 8)] {
            let ((wx, wy, _, _), _, _, _) = geometry(at(area, 1.0));
            for (x0, y0, x1, y1) in shape(at(area, 1.0), false)
                .into_iter()
                .chain(shape(at(area, 1.0), true))
            {
                assert!(
                    x1 > x0 && y1 > y0,
                    "a shape rectangle is corners, not a size: {:?}",
                    (x0, y0, x1, y1)
                );
                let (dx0, dy0, dx1, dy1) = (wx + x0, wy + y0, wx + x1, wy + y1);
                let inside_x = dx0 < area.0 + area.2 && dx1 > area.0;
                let inside_y = dy0 < area.1 + area.3 && dy1 > area.1;
                assert!(
                    !(inside_x && inside_y),
                    "{:?} covers part of {area:?}",
                    (dx0, dy0, dx1, dy1)
                );
            }
            assert!(
                shape(at(area, 1.0), false).len() <= pixels::MAX_RECTS,
                "the shape stays exact"
            );
        }
    }

    #[test]
    fn everything_drawn_is_inside_the_window_shape() {
        for (area, s) in [
            ((500, 300, 800, 600), 1.0f32),
            ((100, 5, 400, 300), 1.0),
            ((500, 300, 800, 600), 1.5),
            ((100, 5, 400, 300), 2.0),
        ] {
            for lost in [false, true] {
                let ((_, _, ww, wh), _, _, _) = geometry(at(area, s));
                let (w, h) = (ww as usize, wh as usize);
                let mut buf = vec![0u32; w * h];
                draw(&mut buf, w, h, at(area, s), 12_345, lost, Some(0.5));
                let shaped = shape(at(area, s), lost);
                assert!(
                    shaped.len() <= pixels::MAX_RECTS,
                    "the shape stays exact at {s}"
                );
                let kept = |x: i32, y: i32| {
                    shaped
                        .iter()
                        .any(|(x0, y0, x1, y1)| x >= *x0 && x < *x1 && y >= *y0 && y < *y1)
                };
                let mut lit = 0;
                for y in 0..h {
                    for x in 0..w {
                        let (xi, yi) = (x as i32, y as i32);
                        if buf[y * w + x] == 0 {
                            assert!(!kept(xi, yi), "{area:?}: kept pixel ({x}, {y}) is undrawn");
                            continue;
                        }
                        lit += 1;
                        assert!(kept(xi, yi), "{area:?}: drawn pixel ({x}, {y}) is cut away");
                    }
                }
                assert!(lit > 1000, "the frame and both tags are drawn");
            }
        }
    }

    #[test]
    fn the_sweep_moves_nothing_but_the_busy_words() {
        for s in [1.0f32, 1.5] {
            let area = at((200, 200, 520, 300), s);
            let ((_, _, ww, wh), _, _, _) = geometry(area);
            let (w, h) = (ww as usize, wh as usize);
            let (mut rest, mut mid) = (vec![0u32; w * h], vec![0u32; w * h]);
            draw(&mut rest, w, h, area, 4_210, false, None);
            draw(&mut mid, w, h, area, 4_210, false, Some(0.5));
            let (t, _) = tags(area, false);
            let x0 = t.0 + d(TAG_PAD_X + busy::GLYPH + GLYPH_GAP, s);
            let x1 = x0 + d(width(BUSY, busy_style()) + 2, s);
            for y in 0..h {
                for x in 0..w {
                    if rest[y * w + x] != mid[y * w + x] {
                        assert!(
                            (x0..x1).contains(&(x as i32)),
                            "({x}, {y}) changed with the sweep at {s}"
                        );
                    }
                }
            }
            assert_ne!(rest, mid, "the band shows mid-pass");
            draw_top_tag(&mut rest, w, h, t, 4_210, Some(0.5), s);
            assert_eq!(
                rest, mid,
                "the tag alone redraws to the whole frame's pixels at {s}"
            );
        }
    }

    #[test]
    fn the_tag_says_scrolling_capture_in_plain_words() {
        assert!(!BUSY.contains('>'));
        assert_eq!(
            format!("{BUSY}{DOT}{}", count(4_210)),
            "Scrolling capture \u{00B7} 4,210 px"
        );
    }

    #[test]
    fn model_updates_height_and_recuts_when_lost_changes() {
        let t0 = Instant::now();
        let mut model = ScrollHudModel::new((200, 200, 500, 300), ROOMY, 1.0, t0);
        let (_, _, ww, wh) = model.window_rect();
        let (w, h) = (ww as usize, wh as usize);
        let mut buf = vec![0u32; w * h];
        let first = model.render_into(&mut buf, w, h, t0, false);
        assert!(first.re_cut.is_none());

        assert!(model.set_height(4_210));
        assert!(!model.set_height(4_210));
        assert!(model.set_lost(true));
        let lost_out = model.render_into(&mut buf, w, h, t0, true);
        assert!(
            lost_out.re_cut.is_some(),
            "switching to lost hint recuts the lower tag"
        );

        assert!(model.set_lost(false));
        let back_out = model.render_into(&mut buf, w, h, t0, true);
        assert!(
            back_out.re_cut.is_some(),
            "returning from lost hint recuts the lower tag"
        );
    }
}
