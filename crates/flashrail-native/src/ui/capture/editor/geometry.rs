//! Rectangles and placement: where the editor window opens, where a toast
//! lands, how a crop or a selection reshapes under the pointer. All pure
//! arithmetic on `(x, y, w, h)` rectangles; nothing here touches a window.

use flashrail_core::display_map as vdesk;
use flashrail_core::markup::Edge;
use image::{ImageBuffer, Rgba};

use super::flyout::{FLYOUT_GAP, FLYOUT_W};
use super::panels::{
    action_panel_dims, tool_panel_dims, tooltip_size, EDITOR_SLOTS, LOCKED_ACTIONS, PANEL_OFFSET,
    TOOLTIP_GAP,
};
use super::{ChosenRegion, EditorPlacement, TallChosen};

/// `(x, y, w, h)`.
pub(super) type Rect4 = (i32, i32, i32, i32);

/// The picture's margin in the editor window on the sides without panels.
pub(super) const EDITOR_EDGE: i32 = 14;

/// Headroom kept above the picture in the editor window when the monitor has
/// spare height, so notices (Select mode, Esc confirm) float above the
/// screenshot instead of covering it. Cut away by `window_shape` when idle.
pub(super) const NOTICE_ROOM: i32 = 76;

pub(super) fn rect_contains((x, y, w, h): Rect4, (px, py): (i32, i32)) -> bool {
    (x..x + w).contains(&px) && (y..y + h).contains(&py)
}

/// The rectangle with `a` and `b` as opposite corners.
pub(super) fn rect_from(a: (i32, i32), b: (i32, i32)) -> Rect4 {
    (
        a.0.min(b.0),
        a.1.min(b.1),
        (a.0 - b.0).abs(),
        (a.1 - b.1).abs(),
    )
}

/// The box `r` as its frame line is drawn around it, the line `t` pixels
/// just outside: a side at its screen's edge, or past it by `slack` at most
/// (a maximized window's hidden border), moves in so the line stays on that
/// screen instead of landing on the one beside it. A side well past the edge
/// (a box spanning two screens) stays where it is.
pub(super) fn line_on_screen(r: Rect4, screen: Rect4, t: i32, slack: i32) -> Rect4 {
    let side = |lo: i32, len: i32, s_lo: i32, s_len: i32| {
        let (hi, s_hi) = (lo + len, s_lo + s_len);
        let a = if lo < s_lo + t && lo >= s_lo - slack {
            s_lo + t
        } else {
            lo
        };
        let b = if hi > s_hi - t && hi <= s_hi + slack {
            s_hi - t
        } else {
            hi
        };
        if b > a {
            (a, b - a)
        } else {
            (lo, len)
        }
    };
    let ((x, w), (y, h)) = (
        side(r.0, r.2, screen.0, screen.2),
        side(r.1, r.3, screen.1, screen.3),
    );
    (x, y, w, h)
}

/// `r` (device pixels) in chrome space at `s`, rounded outward (left and top
/// down, right and bottom up), so chrome placed outside it never covers a
/// pixel of it.
pub(super) fn to_chrome(r: Rect4, s: f32) -> Rect4 {
    if s == 1.0 {
        return r;
    }
    let lo = |v: i32| (v as f32 / s).floor() as i32;
    let hi = |v: i32| (v as f32 / s).ceil() as i32;
    let (x0, y0, x1, y1) = (lo(r.0), lo(r.1), hi(r.0 + r.2), hi(r.1 + r.3));
    (x0, y0, x1 - x0, y1 - y0)
}

/// The chrome-space pixel at `s` whose device block holds device pixel `p`
/// (blocks start at `round(v * s)`).
pub(super) fn chrome_point(p: (i32, i32), s: f32) -> (i32, i32) {
    if s == 1.0 {
        return p;
    }
    let one = |v: i32| ((v as f32 + 0.5) / s).ceil() as i32 - 1;
    (one(p.0), one(p.1))
}

/// `r` (chrome space at `s`) back in device pixels: its blocks' edges.
pub(super) fn to_device_rect(r: Rect4, s: f32) -> Rect4 {
    flashrail_core::display_map::to_device_rect(r, s)
}

/// A logical length at `s`, in device pixels.
fn dev(v: i32, s: f32) -> i32 {
    flashrail_core::display_map::to_device(v as f32, s)
}

/// Width kept beside the picture for the tool column and the flyout that
/// slides out of it, in chrome pixels.
fn tool_room() -> i32 {
    let (column_w, _) = tool_panel_dims(&EDITOR_SLOTS);
    PANEL_OFFSET + column_w + FLYOUT_GAP + FLYOUT_W + EDITOR_EDGE
}

/// Height kept under the picture for the action row and the tips that hang
/// under its buttons (Brandon 2026-11-20: "underneath it and not overlapping
/// it"), in chrome pixels. The scrolling editor keeps the same room at the
/// foot of its page.
pub(super) fn action_room() -> i32 {
    let (_, row_h) = action_panel_dims(&LOCKED_ACTIONS);
    let tip_h = tooltip_size("Copy [Ctrl]+[C]").1;
    PANEL_OFFSET + row_h + TOOLTIP_GAP + tip_h + EDITOR_EDGE
}

/// [`action_room`] in device pixels at the chrome's scale `s`.
pub(super) fn action_room_at(s: f32) -> i32 {
    dev(action_room(), s)
}

/// `picture`, cut from `pic` (virtual-screen pixels), with its editor
/// window placed on the monitor under its center, its chrome at `s` (that
/// monitor's scale). `None` sends the region back to be edited in place on
/// the frozen desktop: no monitor holds its center, the window would not
/// fit there, or the picture is not the whole region (the capture was cut
/// short).
pub fn chosen_for(
    picture: ImageBuffer<Rgba<u8>, Vec<u8>>,
    pic: Rect4,
    monitors: &[vdesk::MonitorRect],
    s: f32,
) -> Option<ChosenRegion> {
    let center = (pic.0 + pic.2 / 2, pic.1 + pic.3 / 2);
    let monitor = monitors
        .iter()
        .copied()
        .find(|m| rect_contains((m.x, m.y, m.width as i32, m.height as i32), center))?;
    let placement = editor_placement(pic, monitor, s)?;
    let whole = (picture.width() as i32, picture.height() as i32) == (pic.2, pic.3);
    whole.then_some(ChosenRegion { picture, placement })
}

/// A scrolling capture's `picture`, taken at `pic_x` across, ready for the
/// scrolling editor in the work area `work` (`left, top, right, bottom`),
/// its chrome at `s`. `None` when even that window is too wide for the
/// screen.
pub fn tall_for(
    picture: ImageBuffer<Rgba<u8>, Vec<u8>>,
    pic_x: i32,
    work: Rect4,
    s: f32,
) -> Option<TallChosen> {
    let s = flashrail_core::display_map::sanitize_scale(s);
    let placement = crate::ui::capture::page_map::tall_placement(
        pic_x,
        picture.width() as i32,
        work,
        dev(EDITOR_EDGE, s),
        dev(tool_room(), s),
        s,
    )?;
    Some(TallChosen { picture, placement })
}

/// The editor window for a picture cut from `pic` (virtual-screen pixels)
/// on `monitor`, placed so the picture stays exactly where it was on
/// screen, pushed inward only as far as the monitor's edge needs.
///
/// The tools go on the picture's right. When that would shift the picture
/// (it sits near the monitor's right edge) they go on its left instead:
/// the window then has no room on the right, and the tool column and its
/// flyout flip over on their own. `None` when the picture with its tools
/// cannot fit on the monitor at all. The room kept for the chrome is at
/// `s`, the scale the window's chrome is drawn at; the picture is 1:1.
pub fn editor_placement(
    pic: Rect4,
    monitor: vdesk::MonitorRect,
    s: f32,
) -> Option<EditorPlacement> {
    let s = flashrail_core::display_map::sanitize_scale(s);
    let (_, column_h) = tool_panel_dims(&EDITOR_SLOTS);
    let (mw, mh) = (monitor.width as i32, monitor.height as i32);
    let (edge, room) = (dev(EDITOR_EDGE, s), dev(tool_room(), s));
    // The column stands on the picture's bottom edge, so a picture shorter
    // than the column needs headroom for the rest of it. When the monitor also
    // has spare vertical room, keep `NOTICE_ROOM` above the picture so notices
    // (Select mode, Esc confirm) sit above the screenshot instead of on it.
    let base_above = edge + (dev(column_h, s) - pic.3).max(0);
    let want_above = base_above.max(dev(NOTICE_ROOM, s));
    let above = if want_above + pic.3 + action_room_at(s) <= mh {
        want_above
    } else {
        base_above
    };
    let height = above + pic.3 + action_room_at(s);
    if pic.2 <= 0 || pic.3 <= 0 || height > mh {
        return None;
    }
    let top = (pic.1 - above).clamp(monitor.y, monitor.y + mh - height);
    let fit = |left: i32, right: i32| {
        let width = left + pic.2 + right;
        (width <= mw).then(|| {
            let x = (pic.0 - left).clamp(monitor.x, monitor.x + mw - width);
            EditorPlacement {
                pos: (x, top),
                size: (width as u32, height as u32),
                picture_at: (pic.0 - x, pic.1 - top),
                scale: s,
            }
        })
    };
    let unmoved = |p: &EditorPlacement| p.pos.0 + p.picture_at.0 == pic.0;
    let tools_right = fit(edge, room);
    if let Some(p) = tools_right.filter(unmoved) {
        return Some(p);
    }
    fit(room, edge).filter(unmoved).or(tools_right)
}

/// Where a toast for a picture at `pic` lands (virtual-screen pixels): under
/// it, else just over its bottom edge, inside `monitor`, its margins at `s`
/// (the scale of the screen it lands on).
pub fn toast_spot(pic: Rect4, monitor: vdesk::MonitorRect, size: (u32, u32), s: f32) -> (i32, i32) {
    spot_under(
        pic,
        (
            monitor.x,
            monitor.y,
            monitor.width as i32,
            monitor.height as i32,
        ),
        size,
        s,
    )
}

/// A box `size` big centered under `r`, or tucked just inside `r`'s bottom
/// edge when `screen` ends first, always at least 12 px (at `s`) inside
/// `screen`.
pub(super) fn spot_under(r: Rect4, screen: Rect4, size: (u32, u32), s: f32) -> (i32, i32) {
    let margin = dev(12, s);
    let (w, h) = (size.0 as i32, size.1 as i32);
    let (sx, sy, sw, sh) = screen;
    let keep_in = |v: i32, start: i32, span: i32, len: i32| {
        v.clamp(
            start + margin,
            (start + span - len - margin).max(start + margin),
        )
    };
    let x = keep_in(r.0 + (r.2 - w) / 2, sx, sw, w);
    let under = r.1 + r.3 + margin;
    let y = if under + h <= sy + sh - margin {
        under
    } else {
        r.1 + r.3 - h - margin
    };
    (x, keep_in(y, sy, sh, h))
}

/// Where what follows the pointer may draw (the Highlight note, the loupe,
/// the magnifier, a crop's size readout): over a capture, `near_pointer`
/// (the monitor); in the editor window, the picture, so sweeping across it
/// never changes the window's cut; in the scrolling editor, the picture's
/// part in the visible slice (`view`: its top and height in page pixels).
pub(super) fn pointer_space(
    editor: bool,
    picture: Option<Rect4>,
    view: Option<(i32, i32)>,
    near_pointer: Rect4,
) -> Rect4 {
    let Some(pic) = picture.filter(|_| editor) else {
        return near_pointer;
    };
    match view {
        None => pic,
        Some((top, h)) => {
            let y0 = pic.1.max(top);
            let y1 = (pic.1 + pic.3).min(top + h);
            (pic.0, y0, pic.2, (y1 - y0).max(0))
        }
    }
}

/// Where a toast `size` big goes while the editor stays open, all in one
/// space (virtual-screen pixels): the first of above the selection `sel`,
/// below it, left of the action bar `row`, right of it, that sits 12 px
/// inside `screen` (the monitor) and clear of the bar wherever the bar
/// flipped to; else inside the selection at the end away from the bar.
#[cfg(test)]
pub(super) fn spot_open(sel: Rect4, row: Rect4, screen: Rect4, size: (i32, i32)) -> (i32, i32) {
    spot_open_clear_of(sel, row, None, screen, size, 1.0)
}

/// `spot_open`, also clear of the tool `column` (a small picture's column
/// rises above it, where a centered toast would cover the tools), its
/// margins at `s`.
pub(super) fn spot_open_clear_of(
    sel: Rect4,
    row: Rect4,
    column: Option<Rect4>,
    screen: Rect4,
    size: (i32, i32),
    s: f32,
) -> (i32, i32) {
    let m = dev(12, s);
    let (w, h) = size;
    let (sx, sy, sw, sh) = screen;
    let fits = |(x, y): (i32, i32)| {
        x >= sx + m && y >= sy + m && x + w <= sx + sw - m && y + h <= sy + sh - m
    };
    let off = |(x, y): (i32, i32), r: Rect4| {
        !(x < r.0 + r.2 && r.0 < x + w && y < r.1 + r.3 && r.1 < y + h)
    };
    let clear = |p: (i32, i32)| off(p, row) && column.is_none_or(|c| off(p, c));
    let cx = (sel.0 + (sel.2 - w) / 2).clamp(sx + m, (sx + sw - w - m).max(sx + m));
    let row_mid = row.1 + (row.3 - h) / 2;
    let tries = [
        (cx, sel.1 - m - h),
        (cx, sel.1 + sel.3 + m),
        (row.0 - m - w, row_mid),
        (row.0 + row.2 + m, row_mid),
    ];
    if let Some(&p) = tries.iter().find(|&&p| fits(p) && clear(p)) {
        return p;
    }
    let bar_below = row.1 + row.3 / 2 >= sel.1 + sel.3 / 2;
    let y = if bar_below {
        sel.1 + m
    } else {
        sel.1 + sel.3 - m - h
    };
    (cx, y.clamp(sy + m, (sy + sh - h - m).max(sy + m)))
}

/// Which sides of a rectangle an edge or corner grab moves, as
/// `(left, top, right, bottom)`.
fn sides(e: Edge) -> (bool, bool, bool, bool) {
    use Edge::*;
    (
        matches!(e, Left | TopLeft | BottomLeft),
        matches!(e, Top | TopLeft | TopRight),
        matches!(e, Right | TopRight | BottomRight),
        matches!(e, Bottom | BottomLeft | BottomRight),
    )
}

/// The selection `sel` with the grabbed `edge` moved to the pointer `p`.
/// Dragged past the opposite side it turns inside out rather than going
/// negative, and it never gets thinner than 4 px either way.
pub(super) fn resized(sel: Rect4, edge: Edge, p: (i32, i32)) -> Rect4 {
    let (l, t, r, b) = sides(edge);
    let (mut x0, mut y0, mut x1, mut y1) = (sel.0, sel.1, sel.0 + sel.2, sel.1 + sel.3);
    if l {
        x0 = p.0;
    }
    if r {
        x1 = p.0;
    }
    if t {
        y0 = p.1;
    }
    if b {
        y1 = p.1;
    }
    let (x, y) = (x0.min(x1), y0.min(y1));
    (x, y, (x1 - x0).abs().max(4), (y1 - y0).abs().max(4))
}

/// A crop being dragged in the editor window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CropDrag {
    /// The crop when the button went down: Esc returns to it, and the undo
    /// step runs from it.
    pub before: Rect4,
    pub grab: CropGrab,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CropGrab {
    /// A fresh rectangle, from this corner.
    New((i32, i32)),
    /// One of the crop's edges or corners.
    Edge(Edge),
}

/// The crop for `drag` with the pointer at `p`: kept inside the picture
/// `pic`, an edge never closer than 8 px to the one opposite, and at least
/// 1 px each way (a sliver is undone when the button comes up).
pub(super) fn crop_rect(drag: CropDrag, p: (i32, i32), pic: Rect4) -> Rect4 {
    const NARROWEST: i32 = 8;
    let inside =
        |(x, y): (i32, i32)| (x.clamp(pic.0, pic.0 + pic.2), y.clamp(pic.1, pic.1 + pic.3));
    let (px, py) = inside(p);
    let b = drag.before;
    let [mut x0, mut y0, mut x1, mut y1] = [b.0, b.1, b.0 + b.2, b.1 + b.3];
    match drag.grab {
        CropGrab::New(start) => {
            let (ax, ay) = inside(start);
            (x0, y0, x1, y1) = (ax.min(px), ay.min(py), ax.max(px), ay.max(py));
        }
        CropGrab::Edge(e) => {
            let (l, t, r, btm) = sides(e);
            if l {
                x0 = px.min(x1 - NARROWEST);
            }
            if r {
                x1 = px.max(x0 + NARROWEST);
            }
            if t {
                y0 = py.min(y1 - NARROWEST);
            }
            if btm {
                y1 = py.max(y0 + NARROWEST);
            }
        }
    }
    let ((x0, y0), (x1, y1)) = (inside((x0, y0)), inside((x1, y1)));
    (x0, y0, (x1 - x0).max(1), (y1 - y0).max(1))
}

/// The part of `src` under `r`, clamped to the image and never smaller
/// than 1 px each way.
pub(crate) fn crop(
    src: &ImageBuffer<Rgba<u8>, Vec<u8>>,
    r: Rect4,
) -> ImageBuffer<Rgba<u8>, Vec<u8>> {
    let span = |start: i32, len: i32, size: u32| {
        let size = size as i32;
        let from = start.clamp(0, size);
        let to = (start + len).clamp(0, size);
        (from as u32, (to - from).max(1) as u32)
    };
    let (x, w) = span(r.0, r.2, src.width());
    let (y, h) = span(r.1, r.3, src.height());
    ImageBuffer::from_fn(w, h, |i, j| *src.get_pixel(x + i, y + j))
}

#[cfg(test)]
mod tests {
    use super::super::panels::tool_panel_origin;
    use super::*;

    fn monitor(x: i32, y: i32, w: u32, h: u32) -> vdesk::MonitorRect {
        vdesk::MonitorRect {
            x,
            y,
            width: w,
            height: h,
        }
    }

    /// Where the picture lands on screen once its window is placed.
    fn on_screen(p: &EditorPlacement) -> (i32, i32) {
        (p.pos.0 + p.picture_at.0, p.pos.1 + p.picture_at.1)
    }

    #[test]
    fn the_picture_opens_exactly_where_it_was_cut() {
        let screen = monitor(0, 0, 2560, 1440);
        let (column_w, column_h) = tool_panel_dims(&EDITOR_SLOTS);
        // Taller than the tool column: `EDITOR_EDGE` left and `NOTICE_ROOM`
        // above so notices float above the screenshot instead of on it.
        let p = editor_placement((600, 350, 900, column_h + 80), screen, 1.0).unwrap();
        assert_eq!(on_screen(&p), (600, 350));
        assert_eq!(p.picture_at, (EDITOR_EDGE, NOTICE_ROOM));
        assert!(
            p.size.0 as i32 >= EDITOR_EDGE + 900 + PANEL_OFFSET + column_w,
            "room for the column"
        );
        // Shorter: the window grows upward for the column, the picture stays.
        let p = editor_placement((600, 800, 900, 200), screen, 1.0).unwrap();
        assert_eq!(on_screen(&p), (600, 800));
        assert_eq!(p.picture_at.1, EDITOR_EDGE + column_h - 200);
    }

    #[test]
    fn the_window_is_pushed_back_onto_its_monitor() {
        // A monitor left of and above the primary one, the picture against
        // its right and bottom edges.
        let m = monitor(-1080, -801, 1080, 1920);
        let p = editor_placement((-400, 900, 390, 200), m, 1.0).unwrap();
        assert!(p.pos.0 >= m.x && p.pos.0 + p.size.0 as i32 <= m.x + m.width as i32);
        assert!(p.pos.1 >= m.y && p.pos.1 + p.size.1 as i32 <= m.y + m.height as i32);
        let (_, column_h) = tool_panel_dims(&EDITOR_SLOTS);
        assert!(
            p.size.1 as i32 >= column_h + 2 * EDITOR_EDGE,
            "tall enough for the column"
        );
    }

    #[test]
    fn the_column_stands_on_the_bottom_right_corner() {
        let slots = &EDITOR_SLOTS;
        let (_, column_h) = tool_panel_dims(slots);
        let p = editor_placement((600, 700, 300, 120), monitor(0, 0, 2560, 1440), 1.0).unwrap();
        assert_eq!(on_screen(&p), (600, 700));
        let window = (0, 0, p.size.0 as i32, p.size.1 as i32);
        let pic = (p.picture_at.0, p.picture_at.1, 300, 120);
        let (_, top) = tool_panel_origin(slots, window, pic);
        assert_eq!(
            top + column_h,
            pic.1 + pic.3 + 1,
            "its foot on the frame line under the picture"
        );
        assert!(top >= 0);
        // On the frozen desktop too, for a tall selection.
        let desk = (0, 0, 2560, 1440);
        assert_eq!(
            tool_panel_origin(slots, desk, (100, 100, 900, 1000)).1 + column_h,
            1101
        );
        // Near the top of the screen it keeps an 8 px edge inset and runs down.
        assert_eq!(tool_panel_origin(slots, desk, (100, 10, 400, 80)).1, 8);
    }

    #[test]
    fn a_720p_monitor_still_opens_the_editor_window() {
        let m = monitor(0, 0, 1280, 720);
        // A small capture: the window is as tall as the column needs.
        let p = editor_placement((500, 300, 200, 120), m, 1.0)
            .expect("a small capture opens the editor window");
        assert!(p.size.1 <= 720, "{p:?}");
        // The tallest picture that still fits with the action bar's room.
        assert!(
            editor_placement((100, 20, 600, 720 - EDITOR_EDGE - action_room()), m, 1.0).is_some()
        );
        assert_eq!(action_room(), 14 + 40 + 6 + 30 + 14);
    }

    #[test]
    fn too_big_or_empty_pictures_stay_on_the_frozen_desktop() {
        let m = monitor(0, 0, 2560, 1440);
        assert_eq!(editor_placement((0, 0, 2560, 1440), m, 1.0), None);
        assert_eq!(editor_placement((0, 0, 0, 10), m, 1.0), None);
    }

    #[test]
    fn near_the_right_edge_the_tools_move_to_the_left() {
        let p = editor_placement((1720, 300, 800, 500), monitor(0, 0, 2560, 1440), 1.0).unwrap();
        assert_eq!(on_screen(&p).0, 1720);
        assert!(p.picture_at.0 > EDITOR_EDGE, "the tools are on its left");
        assert!(p.pos.0 + p.size.0 as i32 <= 2560);
    }

    #[test]
    fn a_picture_cut_short_or_off_every_monitor_is_not_handed_off() {
        let screens = [monitor(0, 0, 1920, 1080)];
        let picture = |w, h| ImageBuffer::from_pixel(w, h, Rgba([1, 2, 3, 255]));
        assert!(chosen_for(picture(300, 200), (100, 100, 300, 200), &screens, 1.0).is_some());
        assert!(chosen_for(picture(299, 200), (100, 100, 300, 200), &screens, 1.0).is_none());
        assert!(chosen_for(picture(300, 200), (5000, 100, 300, 200), &screens, 1.0).is_none());
    }

    #[test]
    fn toasts_go_under_the_picture_or_over_its_foot() {
        let m = monitor(0, 0, 1920, 1080);
        assert_eq!(
            toast_spot((100, 100, 400, 300), m, (180, 32), 1.0),
            (210, 412)
        );
        let (_, y) = toast_spot((100, 900, 400, 170), m, (180, 32), 1.0);
        assert_eq!(y, 900 + 170 - 32 - 12);
        // Never past the monitor's margin, even for a picture off its left.
        assert_eq!(toast_spot((-500, 100, 100, 100), m, (180, 32), 1.0).0, 12);
    }

    #[test]
    fn what_follows_the_pointer_stays_in_the_picture_in_editor_windows() {
        let monitor = (0, 0, 1920, 1080);
        let pic = (14, 60, 900, 9000);
        assert_eq!(
            pointer_space(false, Some(pic), None, monitor),
            monitor,
            "over a capture: the monitor"
        );
        assert_eq!(
            pointer_space(true, Some((14, 14, 600, 400)), None, monitor),
            (14, 14, 600, 400)
        );
        // The scrolling editor: the picture's part in the visible slice.
        assert_eq!(
            pointer_space(true, Some(pic), Some((3000, 1000)), monitor),
            (14, 3000, 900, 1000)
        );
        assert_eq!(
            pointer_space(true, Some(pic), Some((0, 1000)), monitor),
            (14, 60, 900, 940)
        );
        assert_eq!(pointer_space(true, None, None, monitor), monitor);
    }

    #[test]
    fn a_toast_for_an_open_editor_never_covers_the_action_bar() {
        let screen = (0, 0, 1920, 1080);
        let size = (260, 62);
        let overlap = |(x, y): (i32, i32), r: Rect4| {
            x < r.0 + r.2 && r.0 < x + size.0 && y < r.1 + r.3 && r.1 < y + size.1
        };
        let inside = |(x, y): (i32, i32)| {
            x >= 12 && y >= 12 && x + size.0 <= 1920 - 12 && y + size.1 <= 1080 - 12
        };
        // Bar under the selection, room above: centered over the selection.
        let (sel, row) = ((400, 300, 600, 400), (700, 714, 300, 40));
        assert_eq!(spot_open(sel, row, screen, size), (570, 300 - 12 - 62));
        // Bar flipped above a selection near the foot: never on the bar.
        let (sel, row) = ((400, 700, 600, 370), (639, 646, 361, 40));
        let spot = spot_open(sel, row, screen, size);
        assert!(!overlap(spot, row) && inside(spot), "{spot:?}");
        // Against the top, the bar under it (so "below" is the bar's place):
        // left of the bar, level with it.
        let (sel, row) = ((400, 20, 600, 400), (700, 434, 300, 40));
        let spot = spot_open(sel, row, screen, size);
        assert_eq!(spot, (700 - 12 - 260, 434 + (40 - 62) / 2));
        assert!(!overlap(spot, row));
        // Bar beside a tall selection: left of the bar or right of it.
        let (sel, row) = ((300, 12, 600, 1060), (540, 500, 361, 40));
        let spot = spot_open(sel, row, screen, size);
        assert!(!overlap(spot, row) && inside(spot), "{spot:?}");
        // A small picture whose column rises above it: clear of the tools too.
        let (sel, row, column) = ((800, 500, 60, 40), (639, 554, 221, 40), (874, 0, 42, 543));
        let spot = spot_open_clear_of(sel, row, Some(column), screen, size, 1.0);
        assert!(
            !overlap(spot, row) && !overlap(spot, column) && inside(spot),
            "{spot:?}"
        );
        // The whole screen selected, the bar pinned at its top: inside the
        // selection, at the foot, on the monitor.
        let (sel, row) = ((0, 0, 1920, 1080), (1559, 0, 361, 40));
        let spot = spot_open(sel, row, screen, size);
        assert!(!overlap(spot, row) && inside(spot), "{spot:?}");
        assert_eq!(spot.1, 1080 - 12 - 62);
    }

    #[test]
    fn a_crop_stays_inside_the_picture_and_its_edges_move() {
        let pic = (10, 10, 400, 300);
        let fresh = CropDrag {
            before: pic,
            grab: CropGrab::New((50, 60)),
        };
        assert_eq!(
            crop_rect(fresh, (900, 900), pic),
            (50, 60, 360, 250),
            "stops at the picture's edge"
        );
        assert_eq!(
            crop_rect(fresh, (20, 20), pic),
            (20, 20, 30, 40),
            "up and left of the start"
        );
        let right = CropDrag {
            before: (50, 60, 200, 100),
            grab: CropGrab::Edge(Edge::Right),
        };
        assert_eq!(crop_rect(right, (150, 999), pic), (50, 60, 100, 100));
        assert_eq!(
            crop_rect(right, (0, 0), pic).2,
            8,
            "an edge can't pass the other one"
        );
        let corner = CropDrag {
            before: (50, 60, 200, 100),
            grab: CropGrab::Edge(Edge::TopLeft),
        };
        assert_eq!(crop_rect(corner, (30, 40), pic), (30, 40, 220, 120));
    }

    #[test]
    fn a_dragged_edge_turns_the_selection_inside_out_not_negative() {
        let sel = (100, 100, 200, 100);
        assert_eq!(resized(sel, Edge::Right, (250, 0)), (100, 100, 150, 100));
        assert_eq!(
            resized(sel, Edge::Left, (350, 0)),
            (300, 100, 50, 100),
            "past the right side"
        );
        assert_eq!(
            resized(sel, Edge::BottomRight, (101, 101)),
            (100, 100, 4, 4),
            "never thinner than 4 px"
        );
        assert_eq!(resized(sel, Edge::None, (0, 0)), sel);
        assert_eq!(resized(sel, Edge::TopLeft, (90, 80)), (90, 80, 210, 120));
    }

    #[test]
    fn crops_are_clamped_to_the_image() {
        let img = ImageBuffer::from_fn(10, 8, |x, y| Rgba([x as u8, y as u8, 0, 255]));
        let c = crop(&img, (-3, 2, 6, 100));
        assert_eq!(c.dimensions(), (3, 6));
        assert_eq!(c.get_pixel(0, 0).0, [0, 2, 0, 255]);
        // An empty rectangle still gives one pixel.
        assert_eq!(crop(&img, (4, 4, 0, -2)).dimensions(), (1, 1));
    }

    /// A 4K at the frame's (2160, 525) with a portrait screen to its left:
    /// no line of a box on the 4K lands on the portrait, and a box on both
    /// keeps its place.
    #[test]
    fn a_boxs_line_stays_on_its_own_screen() {
        let screen = (2160, 525, 3840, 2160);
        let kept = |r| line_on_screen(r, screen, 2, 24);
        assert_eq!(kept(screen), (2162, 527, 3836, 2156), "the whole screen");
        assert_eq!(
            kept((2149, 514, 3862, 2182)),
            (2162, 527, 3836, 2156),
            "a maximized window's border past every edge"
        );
        assert_eq!(
            kept((2160, 900, 500, 300)),
            (2162, 900, 498, 300),
            "only the side at the edge moves"
        );
        assert_eq!(
            kept((2161, 900, 500, 300)),
            (2162, 900, 499, 300),
            "its line would still cross"
        );
        assert_eq!(
            kept((3000, 900, 500, 300)),
            (3000, 900, 500, 300),
            "well inside"
        );
        assert_eq!(
            kept((1800, 900, 900, 300)),
            (1800, 900, 900, 300),
            "a box on both screens"
        );
        for r in [
            screen,
            (2160, 525, 40, 40),
            (5960, 2645, 40, 40),
            (2149, 514, 3862, 2182),
        ] {
            let b = kept(r);
            assert!(b.0 - 2 >= screen.0 && b.1 - 2 >= screen.1, "{r:?}");
            assert!(
                b.0 + b.2 + 2 <= screen.0 + screen.2 && b.1 + b.3 + 2 <= screen.1 + screen.3,
                "{r:?}"
            );
        }
        assert_eq!(
            kept((2160, 900, 1, 1)),
            (2160, 900, 1, 1),
            "never turned inside out"
        );
    }

    #[test]
    fn rectangles_are_half_open() {
        assert!(rect_contains((0, 0, 4, 4), (3, 3)));
        assert!(!rect_contains((0, 0, 4, 4), (4, 0)));
        assert_eq!(rect_from((10, 2), (4, 8)), (4, 2, 6, 6));
    }
}
