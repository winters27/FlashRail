//! Drawing the editor's chrome: the tool column, the action bar, a tool's
//! flyout, tips, notice bars, the magnifier, the eyedropper's loupe and the
//! size chip. Layout lives in `panels` and `flyout`, the look in `glass`;
//! this only paints what they place.

use flashrail_core::markup::{
    MarkLook, MarkStyle, Palettes, Point2, Rect, Rgba as Color, StepLook, StepPart, StepShape, Tool,
};
use image::{ImageBuffer, Rgba};

use crate::ui::capture::pixels::PixelWriter;
use crate::ui::capture::text_ui::{self as ui, Style, Weight};

use super::flyout::{
    label_style, sample_mark, shadow_switch, shifted, slider_track, spectrum_color,
    step_tile_number, to_hsl, FlyoutLayout, SampleCard, Slider, CARD_PAD, FLYOUT_GAP, FLYOUT_PAD,
    FLYOUT_POINTER, FLYOUT_RADIUS, FLYOUT_W, PART_DOT, PART_DOT_GAP,
};
use super::geometry::Rect4;
use super::glass::{self, td, Grip, View};
use super::paint::word;
use super::panels::*;
use crate::ui::capture::backdrop::look::paint::{self as lp, Mask, Rgba as Paint};
use crate::ui::capture::backdrop::look::text;
use crate::ui::capture::backdrop::look::widgets::{Key, State as WState};
use crate::ui::capture::icons::IconKind;
use crate::ui::capture::painter;

type Image = ImageBuffer<Rgba<u8>, Vec<u8>>;

/// The magnifier before a region is picked: 17 source pixels across at 7x.
const MAG_ZOOM: i32 = 7;
const MAG_REACH: i32 = 8;
const MAG_PIXELS: i32 = 2 * MAG_REACH + 1;
const MAG_SIZE: i32 = MAG_PIXELS * MAG_ZOOM;
/// From the pointer to the lens's corner.
const MAG_OFFSET: i32 = 24;
/// The glass around a lens's pixels, and the pixels' own corners.
const LENS_FRAME: i32 = 6;
const LENS_RADIUS: f32 = 10.0;
const LENS_INNER_RADIUS: f32 = 4.0;
/// The magnifier's solid frame, its corners concentric with the pixels'.
const MAG_FRAME: i32 = 4;
const MAG_RADIUS: f32 = LENS_INNER_RADIUS + MAG_FRAME as f32;

/// The eyedropper's loupe: 17 source pixels across at 9x, beside a card.
const LOUPE_PIXELS: i32 = 17;
const LOUPE_ZOOM: i32 = 9;
const LOUPE_LENS: i32 = LOUPE_PIXELS * LOUPE_ZOOM + 2 * LENS_FRAME;
const LOUPE_CARD_W: i32 = 184;
const LOUPE_GAP: i32 = 6;
/// What the loupe says when a click picks.
const LOUPE_HINT: &str = "Click to pick  [Esc] cancels";

/// A label on the overlay's glass (a slider's name, "Shadow", the loupe's
/// rows): the secondary words, not the caption grey, which the lighter glass
/// over a bright picture takes under 4.5:1 (polish pass 2026-11-29: 3.4:1
/// over white); the white value beside it keeps the hierarchy.
const CAPTION_ON_GLASS: u32 = text::SUBLINE;

/// The ink slot this frame: the color it shows and whether a click does
/// anything (not while the tool in hand takes no color; it then shows the
/// last colored tool's color at 40 %).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct InkSlot {
    pub color: u32,
    pub live: bool,
}

/// What the column shows besides its layout.
#[derive(Debug, Clone, Copy)]
pub(super) struct ColumnLook {
    /// The tool in hand (none while no tool is, nor while marks are moved).
    pub active: Option<Tool>,
    /// Marks are moved (select mode): Move is lit.
    pub moving: bool,
    pub ink: InkSlot,
    pub can_undo: bool,
    pub can_redo: bool,
    /// Glass casts its shadow (never in the editor window).
    pub shadow: bool,
}

/// The box the icon renderer draws a 15 px icon in, centered at `(cx, cy)`:
/// its 36 unit grid holds an 18 unit icon, so the box is twice the icon.
fn icon_box_at(cx: i32, cy: i32, side: i32) -> Rect4 {
    (cx - side / 2, cy - side / 2, side, side)
}

/// The icon box for column button `r`: 26 px, so the icons carry about
/// 14.5 px of ink like the board's (a 30 px box drew them 40 % heavier).
fn icon_box(r: Rect4) -> Rect4 {
    icon_box_at(r.0 + r.2 / 2, r.1 + r.3 / 2, 26)
}

/// The tool column on glass: the groups with fading separators between
/// them, the tool in hand white, a hovered button on the slab, then the ink
/// slot, Undo and Redo (quiet when there is nothing to undo or redo).
/// `lit(i)` is how hovered button `i` is.
pub(super) fn draw_tool_panel(
    c: &mut dyn PixelWriter,
    slots: &[ToolSlot],
    bounds: Rect4,
    sel: Rect4,
    look: ColumnLook,
    lit: impl Fn(usize) -> f32,
) {
    draw_tool_panel_for(c, slots, bounds, sel, &[], look, lit);
}

/// `draw_tool_panel` for a session whose action row is `actions`, so the
/// column stands where that row's hit testing finds it.
pub(super) fn draw_tool_panel_for(
    c: &mut dyn PixelWriter,
    slots: &[ToolSlot],
    bounds: Rect4,
    sel: Rect4,
    actions: &[Action],
    look: ColumnLook,
    lit: impl Fn(usize) -> f32,
) {
    let origin = tool_panel_origin_for(slots, bounds, sel, actions);
    let (w, h) = tool_panel_dims(slots);
    glass::glass(
        c,
        (origin.0, origin.1, w, h),
        PANEL_RADIUS as f32,
        look.shadow,
    );
    for y in separator_ys(slots, origin) {
        glass::separator(c, origin.0 + PANEL_PAD + 6, y, PANEL_BTN - 12);
    }
    for (i, slot) in slots.iter().enumerate() {
        let r = slot_rect(slots, origin, i);
        let hot = lit(i);
        match *slot {
            ToolSlot::Move => {
                glass::tool_button(c, r, look.moving, hot);
                glass::icon(
                    c,
                    icon_box(r),
                    IconKind::Move,
                    glass::icon_ink(look.moving, hot, true),
                    None,
                );
            }
            ToolSlot::Tool(t) => {
                let picked = look.active == Some(t);
                glass::tool_button(c, r, picked, hot);
                glass::icon(
                    c,
                    icon_box(r),
                    IconKind::Tool(t),
                    glass::icon_ink(picked, hot, true),
                    None,
                );
            }
            ToolSlot::Ink => {
                if look.ink.live {
                    glass::tool_button(c, r, false, hot);
                }
                glass::ink_dot(c, r, look.ink.color, if look.ink.live { 1.0 } else { 0.4 });
            }
            ToolSlot::Undo | ToolSlot::Redo => {
                let (kind, enabled) = if *slot == ToolSlot::Undo {
                    (IconKind::Undo, look.can_undo)
                } else {
                    (IconKind::Redo, look.can_redo)
                };
                let hot = if enabled { hot } else { 0.0 };
                glass::tool_button(c, r, false, hot);
                glass::icon(
                    c,
                    icon_box(r),
                    kind,
                    glass::icon_ink(false, hot, enabled),
                    None,
                );
            }
        }
    }
}

/// The action bar on glass: labeled Pin, Save and Record, the white Copy
/// (Record's, where there is no Copy), a separator, and Close as its icon.
/// `lit(i)` is how hovered button `i` is.
pub(super) fn draw_action_panel(
    c: &mut dyn PixelWriter,
    bounds: Rect4,
    sel: Rect4,
    actions: &[Action],
    shadow: bool,
    lit: impl Fn(usize) -> f32,
) {
    use crate::ui::capture::text_ui::{self as ui, Curve};
    // The red of the recording indicator's dot, so Record is never taken
    // for Save.
    const RECORD_RED: [u8; 4] = [0xFF, 0x3A, 0x3A, 0xFF];
    let origin = action_panel_origin(bounds, sel, actions);
    let (w, h) = action_panel_dims(actions);
    glass::glass(c, (origin.0, origin.1, w, h), PANEL_RADIUS as f32, shadow);
    if let Some(x) = action_sep_x(origin, actions) {
        glass::vline(c, x, origin.1 + h / 2 - 10, 20, 0x00_FF_FF_FF, 20);
    }
    let primary = primary_action(actions);
    for (i, (&a, r)) in actions
        .iter()
        .zip(action_rects(origin, actions))
        .enumerate()
    {
        let white = primary == Some(a);
        let hot = lit(i);
        glass::button(c, r, white, hot);
        let (kind, accent) = match a {
            Action::Pin => (IconKind::Pin, None),
            Action::Copy => (IconKind::Copy, None),
            Action::Save => (IconKind::Save, None),
            Action::Record => (IconKind::Record, Some(RECORD_RED)),
            Action::Upload => (IconKind::Upload, None),
            Action::Close => (IconKind::Close, None),
        };
        let ink = if white {
            0x0A0A0C
        } else if hot >= 0.5 {
            crate::ui::capture::backdrop::look::text::PRIMARY
        } else if a == Action::Close {
            crate::ui::capture::backdrop::look::text::CAPTION
        } else {
            crate::ui::capture::backdrop::look::text::ACTION
        };
        // Icons a step smaller than the column's (about 13 px of ink beside
        // 12.5 px words); Close smaller still, the quietest action.
        let ix = r.0 + action_icon_x(a);
        let icon_box = if a == Action::Close {
            icon_box_at(r.0 + r.2 / 2, r.1 + r.3 / 2, 22)
        } else {
            icon_box_at(ix + 8, r.1 + r.3 / 2, 24)
        };
        glass::icon(c, icon_box, kind, ink, accent);
        if let Some(label) = action_label(a) {
            let style = action_style(white);
            let top = r.1 + ((r.3 as f32 - ui::line_height(style)) / 2.0).round() as i32;
            ui::draw_top(
                c,
                (ix + action_label_x(a)) as f32,
                top,
                label,
                style,
                ink,
                if white { Curve::Linear } else { Curve::Light },
            );
        }
    }
}

/// Everything the flyout shows this frame.
pub(super) struct FlyoutFrame {
    pub rect: Rect4,
    /// It hangs off the column's right side (else its left).
    pub on_right: bool,
    /// The tool button's middle, down from the flyout's top.
    pub pointer_y: i32,
    pub layout: FlyoutLayout,
    /// One value per slider row.
    pub values: Vec<f32>,
    pub color: Color,
    pub palette: usize,
    /// How far out it has slid, 0 to 1, eased.
    pub open: f32,
    /// The eyedropper is armed.
    pub picking: bool,
    /// Where the color was last taken from the spectrum.
    pub spectrum_at: Option<(f32, f32)>,
    /// Step: its look and the part the colors paint.
    pub step: Option<(StepLook, StepPart)>,
    /// Highlight: the look the next highlight takes.
    pub mark: Option<MarkLook>,
    /// Its glass casts a shadow (never in the editor window, as the column).
    pub shadow: bool,
    /// The slider under the pointer or being dragged, and which.
    pub grip: Option<(Slider, Grip)>,
    /// The sample stroke card beside it while a slider that shapes the line
    /// is hovered or dragged.
    pub sample: Option<SampleCard>,
}

/// The sample stroke card (`flyout::SampleCard`): the editor's glass, and on
/// it the tool's own mark drawn by the painter in device pixels, so it is
/// the line the picture will get, width, colour, opacity and steadying. Its
/// shadow, when it casts one, only on the frame's columns `shadow`.
pub(super) fn draw_sample_card(
    out: &mut dyn PixelWriter,
    card: &SampleCard,
    shadow: Option<(i32, i32)>,
) {
    let (x, y, w, h) = card.rect;
    if let Some(cols) = shadow {
        let size = PixelWriter::size(out);
        glass::glass_shadow(
            &mut View {
                out: &mut *out,
                origin: (0, 0),
                size,
                cols,
            },
            card.rect,
            FLYOUT_RADIUS,
        );
    }
    glass::glass(out, card.rect, FLYOUT_RADIUS, false);
    glass::on_frame(out, |dev, k, o| {
        let room = glass::dev_rect(
            (
                x + CARD_PAD,
                y + CARD_PAD,
                w - 2 * CARD_PAD,
                h - 2 * CARD_PAD,
            ),
            k,
            o,
        );
        let mark = sample_mark(
            card,
            (room.0 as f32, room.1 as f32, room.2 as f32, room.3 as f32),
            k,
        );
        painter::render_annotation(&mut DeviceInk(dev), &mark, None);
    });
}

/// A device frame as the painter's surface (opaque: the glass is under it).
struct DeviceInk<'a>(&'a mut dyn PixelWriter);

impl painter::Surface for DeviceInk<'_> {
    fn width(&self) -> i32 {
        self.0.size().0
    }
    fn height(&self) -> i32 {
        self.0.size().1
    }
    fn read(&self, x: i32, y: i32) -> [u8; 4] {
        let p = self.0.read(x, y);
        [(p >> 16) as u8, (p >> 8) as u8, p as u8, 255]
    }
    fn write(&mut self, x: i32, y: i32, rgba: [u8; 4]) {
        self.0.put(
            x,
            y,
            (u32::from(rgba[0]) << 16) | (u32::from(rgba[1]) << 8) | u32::from(rgba[2]),
        );
    }
}

/// The flyout, sliding out from under the tool column: drawn whole where
/// the slide has taken it, only the share past the column's side showing,
/// so it reads as a drawer pulled out rather than a box fading in. It is
/// drawn through a view on the frame, so the glass lands on the picture it
/// covers and a keyed frame keeps its rule.
pub(super) fn draw_flyout(out: &mut dyn PixelWriter, f: &FlyoutFrame) {
    let (fx, fy, fw, fh) = f.rect;
    if fw <= 0 || fh <= 0 {
        return;
    }
    let shown = (fw as f32 * f.open.clamp(0.0, 1.0)).round() as i32;
    if shown <= 0 {
        return;
    }
    // Where the whole flyout is at this point of the slide, and the frame's
    // columns that show it (extending under the tool column so it emerges smoothly).
    let (left, cols) = if f.on_right {
        (fx - (fw - shown), (fx - FLYOUT_GAP, fx + shown))
    } else {
        (fx + fw - shown, (fx + fw - shown, fx + fw + FLYOUT_GAP))
    };
    let size = PixelWriter::size(out);
    if f.shadow {
        // Cut only on the column's side: past the far side and under the
        // flyout it falls on the picture.
        let open_side = if f.on_right {
            (fx, i32::MAX)
        } else {
            (i32::MIN, fx + fw)
        };
        glass::glass_shadow(
            &mut View {
                out: &mut *out,
                origin: (0, 0),
                size,
                cols: open_side,
            },
            (left, fy, fw, fh),
            FLYOUT_RADIUS,
        );
    }
    let mut v = View {
        out: &mut *out,
        origin: (left, fy),
        size: (fw, fh),
        cols,
    };
    glass::glass(&mut v, (0, 0, fw, fh), FLYOUT_RADIUS, false);
    paint_flyout(&mut v, f);
    // The dragged slider's value floats above its thumb, free of the
    // flyout's clip, so the top row's can rise past the glass.
    if shown == fw {
        let held = f.grip.filter(|g| g.1 == Grip::Held).map(|g| g.0);
        let row = f
            .layout
            .sliders
            .iter()
            .zip(&f.values)
            .find(|((s, _), _)| Some(*s) == held);
        if let Some((&(slider, row), &value)) = row {
            let (lo, hi) = slider.range();
            let share = ((value - lo) / (hi - lo)).clamp(0.0, 1.0);
            let track = shifted(slider_track(row), (left, fy));
            glass::value_bubble(
                out,
                track,
                share,
                &slider.readout(value),
                label_style().tabular(),
                (left, left + fw),
            );
        }
        if let Some(card) = &f.sample {
            // Its shadow falls only away from the flyout (and the column
            // past it), so neither dims while the card shows; a card above
            // or below casts none.
            let c = card.rect;
            let away = if c.0 >= left + fw {
                Some((c.0, i32::MAX))
            } else if c.0 + c.2 <= left {
                Some((i32::MIN, c.0 + c.2))
            } else {
                None
            };
            draw_sample_card(out, card, away.filter(|_| f.shadow));
        }
    }

    // Once fully out, a small pointer across the gap, level with the
    // tool's button, says whose flyout it is.
    if f.open < 0.98 {
        return;
    }
    let corner = FLYOUT_RADIUS as i32;
    let at = f
        .pointer_y
        .clamp(corner + FLYOUT_POINTER, fh - corner - FLYOUT_POINTER);
    draw_pointer(
        out,
        if f.on_right { fx } else { fx + fw },
        fy + at,
        f.on_right,
    );
}

/// The pointer from the flyout's edge at `edge_x` across the gap toward the
/// column, centered on `mid`: the glass's own fill, its slanted sides edged
/// like the glass, and covering the glass's edge where the two meet so they
/// read as one piece.
fn draw_pointer(out: &mut dyn PixelWriter, edge_x: i32, mid: i32, on_right: bool) {
    const P: i32 = FLYOUT_POINTER;
    let k = out.scale();
    let (w, h) = ((P + 1) as usize, (2 * P + 1) as usize);
    let cy = h as f32 / 2.0;
    // Across from the apex, which is on the column's side.
    let along = |x: f32| if on_right { x } else { w as f32 - x };
    // Sampled at the frame's resolution, in its own units.
    let mut body = Mask::new_at(w, h, k);
    for y in 0..body.h {
        for x in 0..body.w {
            let mut n = 0;
            for sy in 0..4 {
                for sx in 0..4 {
                    let (px, py) = (
                        (x as f32 + (sx as f32 + 0.5) / 4.0) / k,
                        (y as f32 + (sy as f32 + 0.5) / 4.0) / k,
                    );
                    if (py - cy).abs() <= along(px) * cy / P as f32 {
                        n += 1;
                    }
                }
            }
            body.a[y * body.w + x] = n as f32 / 16.0;
        }
    }
    let (apex, base) = if on_right {
        (0.5, P as f32 + 0.5)
    } else {
        (w as f32 - 0.5, 0.5)
    };
    let mut edge = Mask::new_at(w, h, k);
    crate::ui::capture::backdrop::look::strip::stroke(&mut edge, (apex, cy), (base, 0.0), 1.0);
    crate::ui::capture::backdrop::look::strip::stroke(&mut edge, (apex, cy), (base, h as f32), 1.0);
    let fill = Paint::hex(crate::ui::capture::backdrop::look::spectral::snap::OVERLAY_TINT);
    let mut sp = lp::Sprite::new_like(&body, 0, 0);
    sp.paint(&body, &move |_, _| Paint(fill.0, fill.1, fill.2, 0.96));
    sp.paint(&edge.times(&body), &|_, _| Paint::white(0.07));
    // Its base covers the glass's edge column (a hairline of it), never more.
    let x0 = if on_right { edge_x - P } else { edge_x - 1 };
    let (edge, hair) = (td(edge_x, k), glass::hair_px(k));
    let dx = if on_right {
        edge + hair - sp.w as i32
    } else {
        edge - hair
    } - td(x0, k);
    lp::blit_inside(out, &sp, x0, mid - P, (dx, 0), 1.0);
}

/// The palette arrows' `<` or `>`, 1.4 px, centered in `r`.
fn chevron(out: &mut dyn PixelWriter, r: Rect4, left: bool, color: u32) {
    const S: usize = 12;
    let mut m = Mask::new_at(S, S, out.scale());
    let (tail, tip) = if left { (7.5, 4.5) } else { (4.5, 7.5) };
    crate::ui::capture::backdrop::look::strip::stroke(&mut m, (tail, 2.5), (tip, 6.0), 1.4);
    crate::ui::capture::backdrop::look::strip::stroke(&mut m, (tip, 6.0), (tail, 9.5), 1.4);
    crate::ui::capture::backdrop::look::icon::blit_mask(
        out,
        &m,
        r.0 + (r.2 - S as i32) / 2,
        r.1 + (r.3 - S as i32) / 2,
        color,
    );
}

/// Below this relative luminance a slider's fill in the tool's color reads
/// as an empty groove.
const DARK_INK: f32 = 0.08;

/// WCAG relative luminance of `0xRRGGBB`, 0 (black) to 1 (white).
fn relative_luminance(rgb: u32) -> f32 {
    let f = |shift: u32| {
        let v = ((rgb >> shift) & 0xFF) as f32 / 255.0;
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * f(16) + 0.7152 * f(8) + 0.0722 * f(0)
}

/// A Highlight look tile's corners.
const MARK_TILE_RADIUS: f32 = crate::ui::capture::backdrop::look::radius::ROW;

/// The flyout's insides, in its own coordinates.
fn paint_flyout(s: &mut View, f: &FlyoutFrame) {
    let ink = word(f.color);
    let ls = label_style();
    let mid = |r: Rect4| r.1 + r.3 / 2;

    // Highlight's looks, each on its scrap of paper; the picked one ringed
    // as a picked swatch is.
    if let (Some(tiles), Some(look)) = (&f.layout.looks, f.mark) {
        for (i, &r) in tiles.iter().enumerate() {
            let style = MarkStyle::ALL[i];
            let picked = style == look.style;
            if picked {
                glass::pick_ring(s, r, MARK_TILE_RADIUS);
            }
            draw_mark_tile(
                s,
                r,
                &MarkLook {
                    style,
                    seed: 3 + i as u32,
                    ..look
                },
                picked,
            );
        }
    }

    // The fading line across each change of topic.
    for &y in &f.layout.separators {
        glass::separator(s, FLYOUT_PAD + 6, y, FLYOUT_W - 2 * FLYOUT_PAD - 12);
    }

    if let (Some(panel), Some((look, part))) = (&f.layout.step, f.step) {
        // Each shape as it would come out, on a tile; the picked one ringed.
        for (i, &r) in panel.tiles.iter().enumerate() {
            let shape = StepShape::ALL[i];
            let picked = shape == look.shape;
            glass::step_tile(s, r);
            if picked {
                glass::pick_ring(s, r, crate::ui::capture::backdrop::look::radius::TILE);
            }
            let shown = if picked { look } else { look.with_shape(shape) };
            let n = step_tile_number(i);
            let (left, top, right, bottom) = flashrail_core::markup::step::extent(n, &shown);
            let cx = r.0 as f32 + r.2 as f32 / 2.0 - (left + right) / 2.0;
            let cy = r.1 as f32 + r.3 as f32 / 2.0 - (top + bottom) / 2.0;
            let at = Point2::new(cx.round(), cy.round());
            // Scaled: the marker drawn at the chrome's scale on the device
            // frame, its middle where the tile's is there.
            let drawn = crate::ui::capture::pixels::on_device(s, |dev, k, o| {
                let size = dev.size();
                let mut v = View {
                    out: dev,
                    origin: (0, 0),
                    size,
                    cols: (i32::MIN, i32::MAX),
                };
                painter::step_marker_at(
                    &mut v,
                    Point2::new(o.0 as f32 + at.x * k, o.1 as f32 + at.y * k),
                    n,
                    &shown,
                    k,
                );
            });
            if drawn.is_none() {
                painter::step_marker(s, at, n, &shown);
            }
        }
        // The parts as a segmented control, each with a dot of its color.
        // A disc has no ring.
        let wr = panel.parts_well;
        glass::blit_key(s, Key::Well { w: wr.2, h: wr.3 }, wr.0, wr.1, 1.0);
        for (i, &r) in panel.parts.iter().enumerate() {
            let p = StepPart::ALL[i];
            let usable = p != StepPart::Ring || look.shape.has_ring();
            let on = usable && p == part;
            if on {
                glass::blit_key(s, Key::Segment { w: r.2, h: r.3 }, r.0, r.1, 1.0);
            }
            let words = ui::width(p.label(), ls).ceil() as i32;
            let text_x = if usable {
                let x = r.0 + (r.2 - (PART_DOT + PART_DOT_GAP + words)) / 2;
                glass::rimmed_dot(s, x + PART_DOT / 2, mid(r), PART_DOT, word(look.part(p)));
                x + PART_DOT + PART_DOT_GAP
            } else {
                r.0 + (r.2 - words) / 2
            };
            let color = if !usable {
                0x686870
            } else if on {
                text::PRIMARY
            } else {
                text::NAV_IDLE
            };
            glass::text_mid(s, text_x as f32, mid(r), p.label(), ls, color);
        }
        let row = panel.shadow;
        glass::text_mid(s, row.0 as f32, mid(row), "Shadow", ls, CAPTION_ON_GLASS);
        let (px, py, ..) = shadow_switch(row);
        glass::switch(s, px, py, look.shadow);
    }

    if let Some(block) = &f.layout.colors {
        for (r, left) in [(block.prev, true), (block.next, false)] {
            glass::blit_key(
                s,
                Key::Ghost {
                    w: r.2,
                    h: r.3,
                    state: WState::Rest,
                },
                r.0,
                r.1,
                1.0,
            );
            chevron(s, r, left, text::ICON);
        }
        let palette = Palettes::get(f.palette);
        let name = block.name;
        let name_w = ui::width(palette.name, ls);
        glass::text_mid(
            s,
            name.0 as f32 + ((name.2 as f32 - name_w) / 2.0).round(),
            mid(name),
            palette.name,
            ls,
            text::SUBLINE,
        );
        // The tool's own color ringed: its swatch, or the current color
        // under the eyedropper when it is on no swatch.
        let picked = palette.colors.iter().position(|&c| c == f.color);
        for (i, (&r, &swatch)) in block.swatches.iter().zip(palette.colors.iter()).enumerate() {
            glass::swatch(s, r, word(swatch), picked == Some(i), false);
        }
        let e = block.eyedropper;
        // At rest the same flat small button as the palette arrows; armed,
        // the grainy white every selection wears.
        if f.picking {
            glass::blit_key(
                s,
                Key::White {
                    w: e.2,
                    h: e.3,
                    state: WState::Rest,
                },
                e.0,
                e.1,
                1.0,
            );
        } else {
            glass::blit_key(
                s,
                Key::Ghost {
                    w: e.2,
                    h: e.3,
                    state: WState::Rest,
                },
                e.0,
                e.1,
                1.0,
            );
        }
        glass::icon(
            s,
            e,
            IconKind::Eyedropper,
            if f.picking { 0x121215 } else { text::ICON },
            None,
        );
        glass::swatch(s, block.current, ink, picked.is_none(), false);
        let wr = block.spectrum_well;
        glass::blit_key(s, Key::Well { w: wr.2, h: wr.3 }, wr.0, wr.1, 1.0);
        let (x0, y0, w, h) = block.spectrum;
        let (du, dv) = ((w - 1).max(1) as f32, (h - 1).max(1) as f32);
        glass::lens_smooth(s, block.spectrum, LENS_INNER_RADIUS, |x, y| {
            word(spectrum_color(x / du, y / dv))
        });
        // Where the color came from, while the tool still draws in it.
        if let Some((u, v)) = f
            .spectrum_at
            .filter(|&(u, v)| spectrum_color(u, v) == f.color)
        {
            let mx = x0 + ((w - 1) as f32 * u).round() as i32;
            let my = y0 + ((h - 1) as f32 * v).round() as i32;
            glass::marker(s, mx, my, ink);
        }
    }

    // Each slider fills in the tool's color (a quiet grey for a tool that
    // draws in none) up to its knob; the label on the left, the value on
    // the right.
    // A very dark ink would vanish in the groove, so the fill falls back to
    // the quiet grey then.
    let fill = if f.layout.colors.is_some() && relative_luminance(ink) >= DARK_INK {
        ink
    } else {
        text::SUBLINE
    };
    let vs = ls.tabular();
    for (&(slider, row), &value) in f.layout.sliders.iter().zip(&f.values) {
        let (lo, hi) = slider.range();
        let share = ((value - lo) / (hi - lo)).clamp(0.0, 1.0);
        let grip = f.grip.filter(|g| g.0 == slider).map_or(Grip::Rest, |g| g.1);
        glass::slider(s, slider_track(row), share, fill, grip);
        glass::text_mid(
            s,
            row.0 as f32,
            mid(row),
            slider.label(),
            ls,
            CAPTION_ON_GLASS,
        );
        let readout = slider.readout(value);
        let readout_w = ui::width(&readout, vs);
        glass::text_mid(
            s,
            ((row.0 + row.2) as f32 - readout_w).round(),
            mid(row),
            &readout,
            vs,
            text::PRIMARY,
        );
    }
}

/// A Highlight look's tile: a scrap of paper with two lines of pretend
/// words, the first line highlighted in `look`.
pub(super) fn draw_mark_tile(c: &mut View, r: Rect4, look: &MarkLook, picked: bool) {
    // The picked one on bright paper, the rest on dimmer paper so the
    // selection reads at a glance.
    let (paper, words) = if picked {
        (0x00_F4_F3_EF, 0x00_4A_4A_50)
    } else {
        (0x00_B8_B7_B3, 0x00_3A_3A_40)
    };
    // Each line's words as (start, width); the lines are 42 px wide.
    const LINES: [[(i32, i32); 3]; 2] =
        [[(0, 14), (17, 9), (29, 16)], [(0, 10), (13, 18), (34, 8)]];
    const FIRST: i32 = 16;
    glass::lens(c, r, MARK_TILE_RADIUS, |_, _| paper);
    let left = r.0 + (r.2 - 42) / 2;
    for (row, line) in LINES.iter().enumerate() {
        let y = r.1 + FIRST + 15 * row as i32;
        for &(x, w) in line {
            for dy in 0..4 {
                c.fill_run(left + x, left + x + w, y + dy, words);
            }
        }
    }
    let (end_x, end_w) = LINES[0][2];
    let first = Rect {
        x: left as f32,
        y: (r.1 + FIRST) as f32 - 3.0,
        w: (end_x + end_w) as f32,
        h: 10.0,
    };
    // Scaled: the highlight over the words' device rows, drawn there.
    let drawn = crate::ui::capture::pixels::on_device(c, |dev, k, o| {
        let size = dev.size();
        let mut v = View {
            out: dev,
            origin: (0, 0),
            size,
            cols: (i32::MIN, i32::MAX),
        };
        let on_dev = Rect {
            x: o.0 as f32 + first.x * k,
            y: o.1 as f32 + first.y * k,
            w: first.w * k,
            h: first.h * k,
        };
        painter::text_mark_at(&mut v, &[on_dev], look, k);
    });
    if drawn.is_none() {
        painter::text_mark(c, &[first], look);
    }
}

/// Where a tip of `size` asked for at `(x, y)` goes: moved back inside
/// `bounds` (the monitor, or in the editor window the window) with 4 px to
/// spare; `None` when it can't fit at all.
pub(super) fn tip_spot(bounds: Rect4, size: (i32, i32), x: i32, y: i32) -> Option<(i32, i32)> {
    let (w, h) = size;
    let (bx, by, bw, bh) = bounds;
    if w + 8 > bw || h + 8 > bh {
        return None;
    }
    Some((
        x.clamp(bx + 4, bx + bw - w - 4),
        y.clamp(by + 4, by + bh - h - 4),
    ))
}

/// A tip at `(x, y)` on glass: 30 px, radius 6, the words with any `[Key]`
/// as a small keycap. Kept inside `bounds`; left out when it can't fit.
pub(super) fn draw_tooltip(
    c: &mut dyn PixelWriter,
    bounds: Rect4,
    label: &str,
    x: i32,
    y: i32,
    shadow: bool,
) {
    let size = tooltip_size(label);
    let Some((x, y)) = tip_spot(bounds, size, x, y) else {
        return;
    };
    glass::draw_tip(c, (x, y, size.0, size.1), label, shadow);
}

/// [`draw_tooltip`] for busy words (no keys in them): white, with the band
/// passing through them per `sweep` (`busy::sweep`).
pub(super) fn draw_busy_tooltip(
    c: &mut dyn PixelWriter,
    bounds: Rect4,
    label: &str,
    (x, y): (i32, i32),
    shadow: bool,
    sweep: Option<f32>,
) {
    let size = tooltip_size(label);
    let Some((x, y)) = tip_spot(bounds, size, x, y) else {
        return;
    };
    glass::draw_busy_tip(c, (x, y, size.0, size.1), label, shadow, sweep);
}

/// A notice on glass (`place_notice` says where): the first line in
/// `accent` (the warn color asks before work is lost), the rest quieter. A
/// space too small for it gets none rather than a clipped one.
pub(super) fn draw_notice_bar(
    c: &mut dyn PixelWriter,
    lines: &[&str],
    picture: Option<Rect4>,
    column: Option<Rect4>,
    space: Rect4,
    accent: u32,
    shadow: bool,
) {
    let Some((shown, r)) = place_notice(lines, picture, column, space, c.size()) else {
        return;
    };
    let shown: Vec<&str> = shown.iter().map(String::as_str).collect();
    glass::draw_notice(c, r, &shown, accent, shadow);
}

/// The lines a notice shows within `max_w` (its glass included): as given;
/// a line too wide split at its `  //  ` breaks; a part still too wide
/// wrapped at spaces (a `[Key]` never splits).
pub(super) fn wrap_notice(lines: &[&str], max_w: i32) -> Vec<String> {
    let fits = |l: &str| glass::notice_size(&[l]).0 <= max_w;
    let mut out = Vec::new();
    for &line in lines {
        if fits(line) {
            out.push(line.to_owned());
            continue;
        }
        for part in line.split("  //  ") {
            if fits(part) {
                out.push(part.to_owned());
                continue;
            }
            let mut now = String::new();
            for word in part.split(' ') {
                let next = if now.is_empty() {
                    word.to_owned()
                } else {
                    format!("{now} {word}")
                };
                if !now.is_empty() && !fits(&next) {
                    out.push(std::mem::replace(&mut now, word.to_owned()));
                } else {
                    now = next;
                }
            }
            if !now.is_empty() {
                out.push(now);
            }
        }
    }
    out
}

/// Where a notice goes and the lines it shows. When a `picture` / selection is
/// given, the notice floats **above** it (clear of the screenshot and clear of
/// the tool `column`) whenever `space` has room there; otherwise beside the
/// column when the picture is tiny, or as a last resort (when the picture
/// reaches the top edge of `space`) 12 px inside its top. With no `picture`,
/// 36 px down `space`, centered. Placed by the picture or the monitor, never
/// the pointer, so it holds still while shown. `None` when it can't fit.
pub(super) fn place_notice(
    lines: &[&str],
    picture: Option<Rect4>,
    column: Option<Rect4>,
    space: Rect4,
    frame: (i32, i32),
) -> Option<(Vec<String>, Rect4)> {
    const INSET: i32 = 12;
    const GAP: i32 = 10;
    const PAD: i32 = 8;
    if lines.is_empty() {
        return None;
    }
    let sized = |shown: Vec<String>| {
        let refs: Vec<&str> = shown.iter().map(String::as_str).collect();
        let size = glass::notice_size(&refs);
        (shown, size)
    };
    let Some(pic) = picture else {
        let (shown, (w, h)) = sized(wrap_notice(lines, space.2 - 2 * INSET));
        let (x, y) = notice_spot(space, (w, h), frame)?;
        return Some((shown, (x, y, w, h)));
    };
    let clear_of = |r: Rect4| {
        column.is_none_or(|c| {
            !(r.0 < c.0 + c.2 && c.0 < r.0 + r.2 && r.1 < c.1 + c.3 && c.1 < r.1 + r.3)
        })
    };
    let in_bounds = |r: Rect4| {
        r.0 >= space.0 + PAD
            && r.1 >= space.1 + PAD
            && r.0 + r.2 <= space.0 + space.2 - PAD
            && r.1 + r.3 <= space.1 + space.3 - PAD
            && r.0 >= 0
            && r.1 >= 0
            && r.0 + r.2 <= frame.0
            && r.1 + r.3 <= frame.1
    };

    // Priority 1: cleanly above the screenshot, never covering it.
    let above_room = pic.1 - GAP - (space.1 + PAD);
    if above_room > 0 {
        let max_w = (space.2 - 2 * PAD).min(frame.0 - 2 * PAD);
        for shown in [
            lines.iter().map(|l| (*l).to_owned()).collect(),
            wrap_notice(lines, pic.2.max(320).min(max_w)),
        ] {
            let (shown, (w, h)) = sized(shown);
            if h > above_room || w > max_w {
                continue;
            }
            let lo_x = (space.0 + PAD).max(PAD);
            let hi_x = ((space.0 + space.2 - PAD).min(frame.0 - PAD) - w).max(lo_x);
            let cx = (pic.0 + (pic.2 - w) / 2).clamp(lo_x, hi_x);
            let y = pic.1 - GAP - h;
            let cand = (cx, y, w, h);
            if in_bounds(cand) && clear_of(cand) {
                return Some((shown, cand));
            }
            // If a tall tool column overlaps horizontally above a short picture,
            // slide to the clear side of the column while staying above `pic`.
            if let Some(col) = column {
                let left_x = col.0 - GAP - w;
                let right_x = col.0 + col.2 + GAP;
                for alt_x in [left_x, right_x] {
                    let alt = (alt_x, y, w, h);
                    if in_bounds(alt) && clear_of(alt) {
                        return Some((shown, alt));
                    }
                }
            }
        }
    }

    // Priority 2: when there is no room above a full-height picture, fall back
    // inside its top edge (never clipped), or beside the column for tiny ones.
    for shown in [
        lines.iter().map(|l| (*l).to_owned()).collect(),
        wrap_notice(lines, pic.2 - 2 * INSET),
    ] {
        let (shown, (w, h)) = sized(shown);
        if w + 2 * INSET <= pic.2 && h + 2 * INSET <= pic.3 {
            let cand = (pic.0 + (pic.2 - w) / 2, pic.1 + INSET, w, h);
            if clear_of(cand) {
                return Some((shown, cand));
            }
        }
    }
    let (shown, (w, h)) = sized(wrap_notice(lines, frame.0 - 16));
    let top = ((frame.0 - w) / 2, 8, w, h);
    if w + 16 <= frame.0 && h + 16 <= frame.1 && clear_of(top) {
        return Some((shown, top));
    }
    // The room beside the column (the flyout's), on its wider side.
    let col = column?;
    let (right, left) = (frame.0 - (col.0 + col.2) - 16, col.0 - 16);
    let (x0, room) = if right >= left {
        (col.0 + col.2 + 8, right)
    } else {
        (8, left)
    };
    let (shown, (w, h)) = sized(wrap_notice(lines, room));
    (w <= room && h + 16 <= frame.1).then(|| (shown, (x0 + (room - w) / 2, 8, w, h)))
}

/// A notice's top left: centered, 36 px down from the top of `bounds`, or
/// `None` when it doesn't fit there or on the window `frame`.
pub(super) fn notice_spot(
    bounds: Rect4,
    size: (i32, i32),
    frame: (i32, i32),
) -> Option<(i32, i32)> {
    /// Down from the space's top.
    const DROP: i32 = 36;
    let (w, h) = size;
    let (bx, by, bw, bh) = bounds;
    let (x, y) = (bx + (bw - w) / 2, by + DROP);
    let fits_space = x >= bx && y + h <= by + bh;
    let fits_window = x >= 0 && y >= 0 && x + w <= frame.0 && y + h <= frame.1;
    (fits_space && fits_window).then_some((x, y))
}

/// The captured pixel under frame point `p`, opaque, read through
/// `offset` (where the frame's origin sits in the capture). `None` off it.
pub(super) fn pixel_at(shot: &Image, p: (i32, i32), offset: (i32, i32)) -> Option<Color> {
    let (x, y) = (p.0 + offset.0, p.1 + offset.1);
    let on = x >= 0 && y >= 0 && (x as u32) < shot.width() && (y as u32) < shot.height();
    on.then(|| {
        let [r, g, b, _] = shot.get_pixel(x as u32, y as u32).0;
        Color::new_opaque(r, g, b)
    })
}

/// The magnifier's side, frame and all.
pub(super) const MAG_SIDE: i32 = MAG_SIZE + 2 * MAG_FRAME;

/// The capture around `pointer` in a lens: each source pixel a `zoom` px
/// square, filling `r` (`reach` pixels either side of the pointer's),
/// its corners rounded. Read through `offset`; off the capture is black.
fn lens_pixels(
    c: &mut dyn PixelWriter,
    r: Rect4,
    shot: &Image,
    pointer: (i32, i32),
    offset: (i32, i32),
    reach: i32,
    zoom: i32,
) {
    glass::lens(c, r, LENS_INNER_RADIUS, |x, y| {
        let at = (pointer.0 + x / zoom - reach, pointer.1 + y / zoom - reach);
        pixel_at(shot, at, offset).map_or(0, word)
    });
}

/// A source pixel's square `cell` framed so it reads on any picture: a
/// dark ring right around it and a white 90 % one outside that, each a
/// hairline at full resolution.
fn frame_cell(c: &mut dyn PixelWriter, cell: Rect4) {
    glass::on_frame(c, |c, s, o| {
        frame_cell_px(c, glass::dev_rect(cell, s, o), glass::hair_px(s))
    });
}

/// [`frame_cell`] on a device frame around the device `cell`, its rings `t`
/// pixels each.
fn frame_cell_px(c: &mut dyn PixelWriter, (x, y, w, h): Rect4, t: i32) {
    for d in 1..=2 * t {
        let ring = (x - d, y - d, x + w + d, y + h + d);
        if d <= t {
            let (x0, y0, x1, y1) = ring;
            for px in x0..x1 {
                glass::blend_at(c, px, y0, 0, 200);
                glass::blend_at(c, px, y1 - 1, 0, 200);
            }
            for py in y0 + 1..y1 - 1 {
                glass::blend_at(c, x0, py, 0, 200);
                glass::blend_at(c, x1 - 1, py, 0, 200);
            }
        } else {
            glass::frame(c, ring, 230, false);
        }
    }
}

/// The magnifier's cross on a device frame over the device `lens`: each arm
/// a white 90 % line `t` wide through the middle of `cell`'s row and column,
/// dark either side, stopping short of the cell and at the lens's edge.
fn mag_cross_px(c: &mut dyn PixelWriter, l: Rect4, cb: Rect4, t: i32) {
    let (mx, my) = (cb.0 + (cb.2 - t) / 2, cb.1 + (cb.3 - t) / 2);
    let arms = [(l.0, cb.0 - 2 * t), (cb.0 + cb.2 + 2 * t, l.0 + l.2)];
    let arms_y = [(l.1, cb.1 - 2 * t), (cb.1 + cb.3 + 2 * t, l.1 + l.3)];
    for (a, b) in arms {
        for px in a..b {
            for j in 0..t {
                glass::blend_at(c, px, my - t + j, 0, 110);
                glass::blend_at(c, px, my + t + j, 0, 110);
                glass::lay_white(c, px, my + j, 230);
            }
        }
    }
    for (a, b) in arms_y {
        for py in a..b {
            for j in 0..t {
                glass::blend_at(c, mx - t + j, py, 0, 110);
                glass::blend_at(c, mx + t + j, py, 0, 110);
                glass::lay_white(c, mx + j, py, 230);
            }
        }
    }
}

/// The magnifier drawn on a device frame at `s` with its top left the device
/// pixel `at`: every source pixel the same `cell` device pixels square (an
/// even grid, as at 1x), laid out from the middle cell so the lens keeps its
/// size at every scale (the outer ring of cells cut by the frame where the
/// cells do not divide it), the frame and the cross at the scale.
#[allow(clippy::too_many_arguments)]
fn magnifier_px(
    dev: &mut dyn PixelWriter,
    at: (i32, i32),
    s: f32,
    cell: i32,
    shot: &Image,
    pointer: (i32, i32),
    offset: (i32, i32),
) {
    let (lens, frame) = (td(MAG_SIZE, s), td(MAG_FRAME, s));
    // Where the middle cell (the pointer's pixel) starts in the lens.
    let mid = (lens - cell) / 2;
    let side = lens + 2 * frame;
    let face = Paint::hex(crate::ui::capture::backdrop::look::spectral::ELEVATED);
    let mut b = lp::BoxSpec::new(side as f32 / s, side as f32 / s, MAG_RADIUS, face, face).at(s);
    b.border = Some((Paint::white(0.10), Paint::white(0.10)));
    // Made in the device frame's own pixels.
    let mut sp = b.render();
    sp.k = 1.0;
    lp::blit(dev, &sp, at.0, at.1, 1.0);
    let (lx, ly) = (at.0 + frame, at.1 + frame);
    let m = Mask::rrect(
        lens as usize,
        lens as usize,
        (0.0, 0.0, lens as f32, lens as f32),
        LENS_INNER_RADIUS * s,
    );
    let (fw, fh) = dev.size();
    for j in 0..lens {
        for i in 0..lens {
            let (tx, ty, a) = (lx + i, ly + j, m.a[(j * lens + i) as usize]);
            if tx < 0 || ty < 0 || tx >= fw || ty >= fh || a <= 0.0 {
                continue;
            }
            let src = (
                pointer.0 + (i - mid).div_euclid(cell),
                pointer.1 + (j - mid).div_euclid(cell),
            );
            let c = pixel_at(shot, src, offset).map_or(0, word);
            let v = if a >= 0.999 {
                c
            } else {
                crate::ui::capture::pixels::mix(dev.read(tx, ty), c, (a * 255.0).round() as u32)
            };
            dev.put(tx, ty, v);
        }
    }
    let cb = (lx + mid, ly + mid, cell, cell);
    let t = glass::hair_px(s);
    mag_cross_px(dev, (lx, ly, lens, lens), cb, t);
    frame_cell_px(dev, cb, t);
}

/// Where the chrome drawn on `out` places what follows the device pointer
/// `p`: the logical pixel whose block holds it (the pointer itself at 1x).
fn chrome_at(out: &dyn PixelWriter, p: (i32, i32)) -> (i32, i32) {
    super::geometry::chrome_point(p, out.scale())
}

/// The lens that helps place a selection's edge to the pixel: the capture
/// around the pointer, each pixel a 7 px square, in a solid graphite frame
/// (a thin glass band took the capture's colour). A thin white
/// cross (edged dark, so it reads on any picture) runs up to the pixel
/// under the pointer, which is framed rather than covered. Down and right
/// of the pointer, flipped either way to stay on the monitor `bounds`, and
/// left out when it fits neither way. The capture is read through
/// `offset`, without which a multi-monitor desktop showed pixels from
/// somewhere else entirely.
pub(super) fn draw_magnifier(
    c: &mut dyn PixelWriter,
    bounds: Rect4,
    shot: &Image,
    pointer: (i32, i32),
    offset: (i32, i32),
) {
    // Scaled: whole device cells (11 px each at 150 %, not 10 and 11 by
    // turns) in a lens of the same size as at 1x.
    let k = c.scale();
    let cell = td(MAG_ZOOM, k);
    let side = MAG_SIDE;
    let (bx, by, bw, bh) = bounds;
    // Placed by the pointer's chrome pixel; the pixels shown are the
    // capture's around the pointer itself.
    let at = chrome_at(c, pointer);
    let pick = |p: i32, lo: i32, span: i32| {
        let after = p + MAG_OFFSET;
        if after + side > lo + span {
            p - MAG_OFFSET - side
        } else {
            after
        }
    };
    let (x, y) = (pick(at.0, bx, bw), pick(at.1, by, bh));
    if x < bx || y < by || x + side > bx + bw || y + side > by + bh {
        return;
    }
    if crate::ui::capture::pixels::on_device(c, |dev, s, o| {
        magnifier_px(
            dev,
            (o.0 + td(x, s), o.1 + td(y, s)),
            s,
            cell,
            shot,
            pointer,
            offset,
        )
    })
    .is_some()
    {
        return;
    }
    glass::solid_frame(c, (x, y, side, side), MAG_RADIUS);
    let (ix, iy) = (x + MAG_FRAME, y + MAG_FRAME);
    lens_pixels(
        c,
        (ix, iy, MAG_SIZE, MAG_SIZE),
        shot,
        pointer,
        offset,
        MAG_REACH,
        MAG_ZOOM,
    );
    let cell = (
        ix + MAG_REACH * MAG_ZOOM,
        iy + MAG_REACH * MAG_ZOOM,
        MAG_ZOOM,
        MAG_ZOOM,
    );
    // The cross: each arm a white 90 % line through the middle of the
    // pixels' row and column, dark either side, stopping at the frame.
    mag_cross_px(c, (ix, iy, MAG_SIZE, MAG_SIZE), cell, 1);
    frame_cell_px(c, cell, 1);
}

/// The eyedropper's loupe: a lens on the pixels around the pointer with
/// the one a click takes framed, and beside it a card with that color as a
/// big swatch in a well, its hex in large type, and its RGB and HSL, both
/// in glass. Down and right of the pointer (`up_left`: up and left first),
/// flipped to stay inside `bounds`. `hint` adds how to pick and how to back
/// out.
pub(super) fn draw_color_loupe(
    c: &mut dyn PixelWriter,
    bounds: Rect4,
    shot: &Image,
    pointer: (i32, i32),
    offset: (i32, i32),
    up_left: bool,
    hint: bool,
) {
    /// From the pointer to the loupe.
    const AWAY: i32 = 22;
    let Some(picked) = pixel_at(shot, pointer, offset) else {
        return;
    };
    let (bx, by, bw, bh) = bounds;
    let (w, h) = loupe_size(hint);
    let at = chrome_at(c, pointer);
    let place = |p: i32, lo: i32, span: i32, len: i32| {
        let (after, before) = (p + AWAY, p - AWAY - len);
        let fits = |v: i32| v >= lo && v + len <= lo + span;
        let first_choice = if up_left { before } else { after };
        if fits(first_choice) {
            Some(first_choice)
        } else {
            Some(if up_left { after } else { before }).filter(|&v| fits(v))
        }
    };
    let (Some(x), Some(y)) = (place(at.0, bx, bw, w), place(at.1, by, bh, h)) else {
        return;
    };

    glass::glass(c, (x, y, LOUPE_LENS, LOUPE_LENS), LENS_RADIUS, false);
    let (ix, iy) = (x + LENS_FRAME, y + LENS_FRAME);
    let reach = LOUPE_PIXELS / 2;
    lens_pixels(
        c,
        (ix, iy, LOUPE_PIXELS * LOUPE_ZOOM, LOUPE_PIXELS * LOUPE_ZOOM),
        shot,
        pointer,
        offset,
        reach,
        LOUPE_ZOOM,
    );
    // The pixel a click takes, framed to read on any color.
    frame_cell(
        c,
        (
            ix + reach * LOUPE_ZOOM,
            iy + reach * LOUPE_ZOOM,
            LOUPE_ZOOM,
            LOUPE_ZOOM,
        ),
    );

    let (kx, ky) = (x + LOUPE_LENS + LOUPE_GAP, y);
    let card_w = w - LOUPE_LENS - LOUPE_GAP;
    glass::glass(c, (kx, ky, card_w, h), LENS_RADIUS, false);
    let (sx, sy) = (kx + LOUPE_PAD, ky + LOUPE_PAD);
    glass::blit_key(
        c,
        Key::Well {
            w: LOUPE_WELL,
            h: LOUPE_WELL,
        },
        sx,
        sy,
        1.0,
    );
    glass::lens(
        c,
        (sx + 3, sy + 3, LOUPE_WELL - 6, LOUPE_WELL - 6),
        LENS_INNER_RADIUS,
        |_, _| word(picked),
    );
    let Color { r, g, b, .. } = picked;
    let (hue, sat, light) = to_hsl(picked);
    let hex = Style::new(20.0, Weight::SemiBold).tabular();
    glass::text_mid(
        c,
        (sx + LOUPE_WELL + 12) as f32,
        sy + LOUPE_WELL / 2,
        &format!("#{r:02X}{g:02X}{b:02X}"),
        hex,
        text::PRIMARY,
    );
    let ls = label_style();
    let rows = [
        ("RGB", format!("{r}, {g}, {b}")),
        ("HSL", format!("{hue}, {sat}%, {light}%")),
    ];
    for (i, (name, value)) in rows.iter().enumerate() {
        let mid = sy + LOUPE_WELL + 18 + 20 * i as i32;
        glass::text_mid(c, sx as f32, mid, name, ls, CAPTION_ON_GLASS);
        glass::text_mid(c, (sx + 36) as f32, mid, value, ls.tabular(), text::PRIMARY);
    }
    // Its keycap's middle 10 px up from the card's bottom padding.
    if hint {
        glass::draw_label(c, sx, ky + h - LOUPE_PAD - 10, LOUPE_HINT, CAPTION_ON_GLASS);
    }
}

/// The loupe card's padding and its swatch's well.
const LOUPE_PAD: i32 = 14;
const LOUPE_WELL: i32 = 48;

/// The loupe's size: its lens and its card, wide enough for the hint when
/// it shows one.
fn loupe_size(hint: bool) -> (i32, i32) {
    let card = if hint {
        LOUPE_CARD_W.max(glass::label_width(LOUPE_HINT) + 2 * LOUPE_PAD)
    } else {
        LOUPE_CARD_W
    };
    (LOUPE_LENS + LOUPE_GAP + card, LOUPE_LENS)
}

/// The selection: a metal line one pixel outside the corners `(x0, y0)` and
/// `(x1, y1)` (exclusive) in a dark rim, with the opal glow around it when
/// `glow` (over a capture, never in the editor window), and, where the box
/// can be pulled, 5 px metal handles centred on its corners and the middles
/// of its sides. What grabs an edge is `Edge::HIT_THRESHOLD` around it, not
/// the drawn square, so small marks are no harder to hit: every handle pixel
/// lies within that reach of the side or corner it pulls.
#[cfg(test)]
pub(super) fn draw_selection_frame(
    c: &mut dyn PixelWriter,
    corners: (i32, i32, i32, i32),
    handles: bool,
    glow: bool,
) {
    draw_selection_frame_at(c, corners, handles, glow, 1.0);
}

/// [`draw_selection_frame`] on the device frame `c` at the chrome's scale
/// `k`: the line and the handles sized for it, on the box's own device edge.
pub(super) fn draw_selection_frame_at(
    c: &mut dyn PixelWriter,
    corners: (i32, i32, i32, i32),
    handles: bool,
    glow: bool,
    k: f32,
) {
    glass::draw_selection_px(c, corners, handles, glow, k);
}

/// Between the selection's edge and the size chip (the board's 10 px).
const CHIP_GAP: i32 = 10;

/// Where the size chip goes for selection `sel` on monitor `bounds`:
/// outside the box, on its top edge and flush with its left side, so it
/// never covers what is being captured (the right side and the foot are
/// where the tool column and the action row go). A box against the top of
/// the monitor has no room there, so the chip sits just inside its top left
/// corner instead. Kept on the monitor sideways.
#[cfg(test)]
fn dimension_chip_spot(bounds: Rect4, sel: Rect4, chip: (i32, i32)) -> Option<(i32, i32)> {
    dimension_chip_spot_at(bounds, sel, chip, 1.0)
}

/// [`dimension_chip_spot`] in device pixels at the chrome's scale `k`: the
/// chip `chip` device pixels big, its gap scaled, its left edge on the frame
/// line as wide as it is drawn at `k`.
fn dimension_chip_spot_at(
    bounds: Rect4,
    sel: Rect4,
    chip: (i32, i32),
    k: f32,
) -> Option<(i32, i32)> {
    let (bx, by, bw, bh) = bounds;
    let gap = td(CHIP_GAP, k);
    let above = sel.1 - gap - chip.1;
    // Outside, its left edge on the frame line (just outside the box).
    let (x, y) = if above >= by {
        (sel.0 - glass::hair_px(k), above)
    } else {
        (sel.0 + gap, sel.1 + gap)
    };
    // Left out when its space can't hold it (a one-line picture in the
    // editor window): never spilling onto what is cut away.
    if chip.0 > bw || y + chip.1 > by + bh {
        return None;
    }
    Some((x.clamp(bx, (bx + bw - chip.0).max(bx)), y))
}

/// The selection's size, `w × h`, as floating white type outside the box
/// (`dimension_chip_spot`); none where its space can't hold it.
#[cfg(test)]
pub(super) fn draw_dimension_chip(
    c: &mut dyn PixelWriter,
    bounds: Rect4,
    sel: Rect4,
    w: u32,
    h: u32,
    shadow: bool,
) {
    draw_dimension_chip_at(c, bounds, sel, w, h, shadow, 1.0);
}

/// [`draw_dimension_chip`] on the device frame `c` (`bounds` and `sel` in its
/// pixels) at the chrome's scale `k`: crisp letters flush with the line.
pub(super) fn draw_dimension_chip_at(
    c: &mut dyn PixelWriter,
    bounds: Rect4,
    sel: Rect4,
    w: u32,
    h: u32,
    _shadow: bool,
    k: f32,
) {
    let (cw, ch) = glass::chip_size(w, h);
    let Some(spot) = dimension_chip_spot_at(bounds, sel, (td(cw, k), td(ch, k)), k) else {
        return;
    };
    glass::draw_chip_px(c, spot, w, h, k);
}

#[cfg(test)]
mod tests {
    use super::super::paint::Canvas;
    use super::*;

    #[test]
    fn the_size_chip_sits_outside_the_box_unless_the_screen_ends() {
        let screen = (0, 0, 1920, 1080);
        let chip = (90, 22);
        let inside = |p: (i32, i32), r: Rect4| {
            p.0 >= r.0 && p.0 < r.0 + r.2 && p.1 >= r.1 && p.1 < r.1 + r.3
        };
        let overlaps = |(x, y): (i32, i32), r: Rect4| {
            x < r.0 + r.2 && r.0 < x + chip.0 && y < r.1 + r.3 && r.1 < y + chip.1
        };
        // Room above: on the top edge, outside, flush with the left side.
        let sel = (400, 300, 500, 200);
        let spot = dimension_chip_spot(screen, sel, chip).unwrap();
        assert_eq!(
            spot,
            (399, 300 - CHIP_GAP - chip.1),
            "its left edge on the frame line"
        );
        assert!(!overlaps(spot, sel), "it must not cover the picture");
        // Against the top of the screen: just inside the top left corner.
        let top = (400, 10, 500, 200);
        assert_eq!(
            dimension_chip_spot(screen, top, chip),
            Some((400 + CHIP_GAP, 10 + CHIP_GAP))
        );
        assert!(inside(dimension_chip_spot(screen, top, chip).unwrap(), top));
        // A box at the right edge keeps the chip on the screen.
        let right = (1880, 300, 40, 40);
        assert_eq!(
            dimension_chip_spot(screen, right, chip).unwrap().0,
            1920 - chip.0
        );
        // On a second monitor its own top counts.
        let second = (1920, 0, 1920, 1080);
        assert_eq!(
            dimension_chip_spot(second, (2000, 20, 300, 300), chip),
            Some((2000 + CHIP_GAP, 20 + CHIP_GAP))
        );
        // In an editor window whose picture is one line of text (300 x 30),
        // or narrower than the readout, it is left out rather than spilling
        // onto what is cut away.
        let line = (14, 14, 300, 30);
        assert_eq!(dimension_chip_spot(line, (40, 20, 200, 20), chip), None);
        let narrow = (14, 14, 60, 200);
        assert_eq!(dimension_chip_spot(narrow, (20, 40, 40, 100), chip), None);
    }

    /// The size chip at 100, 150 and 200 %, for a selection on any edge or
    /// corner of Brandon's two screens (frame pixels: the 200 % portrait
    /// one at the left, the 150 % main one less its taskbar), is wholly on
    /// the selection's own screen whenever it shows.
    #[test]
    fn the_size_chip_lands_wholly_on_its_selections_own_screen() {
        let portrait = (0, 0, 1800, 2880);
        let main = (1800, 0, 3840, 2088);
        for k in [1.0f32, 1.5, 2.0] {
            for (screen, sels) in [
                (
                    main,
                    [
                        (1800, 0, 3840, 2088),
                        (1800, 0, 300, 200),
                        (5300, 0, 340, 300),
                        (5600, 1800, 40, 288),
                        (1800, 1900, 300, 188),
                        (3000, 30, 400, 300),
                    ],
                ),
                (
                    portrait,
                    [
                        (0, 0, 1800, 2880),
                        (0, 2600, 400, 280),
                        (1700, 2700, 100, 180),
                        (1500, 0, 300, 120),
                        (0, 1200, 60, 60),
                        (1650, 10, 150, 90),
                    ],
                ),
            ] {
                for sel in sels {
                    let (cw, ch) = glass::chip_size(sel.2 as u32, sel.3 as u32);
                    let chip = (td(cw, k), td(ch, k));
                    if let Some((x, y)) = dimension_chip_spot_at(screen, sel, chip, k) {
                        let on = x >= screen.0
                            && y >= screen.1
                            && x + chip.0 <= screen.0 + screen.2
                            && y + chip.1 <= screen.1 + screen.3;
                        assert!(
                            on,
                            "at {k}, selection {sel:?}: the chip at ({x}, {y}) leaves {screen:?}"
                        );
                    }
                }
            }
        }
    }

    fn column_look(active: Option<Tool>) -> ColumnLook {
        ColumnLook {
            active,
            moving: false,
            ink: InkSlot {
                color: 0xFF3B5C,
                live: true,
            },
            can_undo: true,
            can_redo: false,
            shadow: false,
        }
    }

    /// The brightest pixel inside `r`, by its green channel.
    fn brightest(px: &[u32], w: usize, r: Rect4) -> u32 {
        (r.1..r.1 + r.3)
            .flat_map(|y| {
                (r.0..r.0 + r.2).map(move |x| px[y as usize * w + x as usize] >> 8 & 0xFF)
            })
            .max()
            .unwrap()
    }

    #[test]
    fn the_tool_in_hand_is_white_and_a_hovered_one_lifts() {
        let (w, h) = (900usize, 900usize);
        let (screen, sel) = ((0, 0, 900, 900), (300, 150, 300, 300));
        let draw = |active: Option<Tool>, hover: f32| {
            let mut px = vec![0x10_10_10u32; w * h];
            draw_tool_panel(
                &mut Canvas::new(&mut px, w, h),
                &EDITOR_SLOTS,
                screen,
                sel,
                column_look(active),
                |i| if i == 3 { hover } else { 0.0 },
            );
            px
        };
        let origin = tool_panel_origin(&EDITOR_SLOTS, screen, sel);
        let pen = slot_rect(&EDITOR_SLOTS, origin, 1);
        let arrow = slot_rect(&EDITOR_SLOTS, origin, 3);
        // A corner of the button, clear of its icon.
        let corner = |r: Rect4| (r.0 + 3, r.1 + 3, 3, 3);
        let none = draw(None, 0.0);
        let held = draw(Some(Tool::Pen), 0.0);
        assert!(
            brightest(&none, w, corner(pen)) < 0x30,
            "nothing in hand: glass only"
        );
        assert!(
            brightest(&held, w, corner(pen)) > 0xE0,
            "the tool in hand is white"
        );
        // Moving marks: Move is white, and no tool is.
        let mut px = vec![0x10_10_10u32; w * h];
        let moving = ColumnLook {
            moving: true,
            ..column_look(None)
        };
        draw_tool_panel(
            &mut Canvas::new(&mut px, w, h),
            &EDITOR_SLOTS,
            screen,
            sel,
            moving,
            |_| 0.0,
        );
        let mover = slot_rect(&EDITOR_SLOTS, origin, 0);
        assert!(
            brightest(&px, w, corner(mover)) > 0xE0 && brightest(&px, w, corner(pen)) < 0x30,
            "Move is lit alone"
        );
        assert!(
            brightest(&held, w, corner(mover)) < 0x30,
            "and dark with a tool in hand"
        );
        let hot = draw(None, 1.0);
        let (rest_face, hot_face) = (
            brightest(&none, w, corner(arrow)),
            brightest(&hot, w, corner(arrow)),
        );
        // A quiet lift (Spectral: a hovered tool never outshines the one in hand).
        assert!(
            hot_face > rest_face + 4 && hot_face < 0x40,
            "the slab: {rest_face:#x} to {hot_face:#x}"
        );
        // Other buttons are untouched by the hover.
        let other = corner(slot_rect(&EDITOR_SLOTS, origin, 7));
        assert_eq!(brightest(&none, w, other), brightest(&hot, w, other));
    }

    #[test]
    fn the_ink_slot_shows_its_color_and_dims_for_a_colorless_tool() {
        let (w, h) = (900usize, 900usize);
        let (screen, sel) = ((0, 0, 900, 900), (300, 150, 300, 300));
        let middle = |live: bool| {
            let mut px = vec![0u32; w * h];
            let look = ColumnLook {
                ink: InkSlot {
                    color: 0x00_FF_00_00,
                    live,
                },
                ..column_look(None)
            };
            draw_tool_panel(
                &mut Canvas::new(&mut px, w, h),
                &EDITOR_SLOTS,
                screen,
                sel,
                look,
                |_| 0.0,
            );
            let ink = slot_rect(
                &EDITOR_SLOTS,
                tool_panel_origin(&EDITOR_SLOTS, screen, sel),
                1 + tool_count(&EDITOR_SLOTS),
            );
            px[(ink.1 + 15) as usize * w + (ink.0 + 15) as usize]
        };
        assert_eq!(middle(true) >> 16 & 0xFF, 0xFF, "the color itself");
        let dim = middle(false);
        assert!(
            (dim >> 16 & 0xFF) > 0x60 && (dim >> 16 & 0xFF) < 0x80,
            "40 % over the glass: {dim:#08x}"
        );
    }

    #[test]
    fn redo_is_quiet_with_nothing_to_redo() {
        let (w, h) = (900usize, 900usize);
        let (screen, sel) = ((0, 0, 900, 900), (300, 150, 300, 300));
        let mut px = vec![0u32; w * h];
        draw_tool_panel(
            &mut Canvas::new(&mut px, w, h),
            &EDITOR_SLOTS,
            screen,
            sel,
            column_look(None),
            |_| 0.0,
        );
        let origin = tool_panel_origin(&EDITOR_SLOTS, screen, sel);
        let n = EDITOR_SLOTS.len();
        let (undo, redo) = (
            slot_rect(&EDITOR_SLOTS, origin, n - 2),
            slot_rect(&EDITOR_SLOTS, origin, n - 1),
        );
        let (u, r) = (brightest(&px, w, undo), brightest(&px, w, redo));
        // Redo's disabled ink is the look's disabled-control grey (#68686E), dimmed
        // rather than gone on the lighter glass, still well under Undo's.
        assert!(
            u >= 0x80 && r <= 0x6E && u >= r + 0x18,
            "Undo {u:#x} (#8E8E98 ink), Redo {r:#x} (#6E at most)"
        );
    }

    #[test]
    fn copy_is_the_white_button_and_close_stands_apart() {
        let (w, h) = (900usize, 900usize);
        let (screen, sel) = ((0, 0, 900, 900), (300, 150, 300, 300));
        let mut px = vec![0u32; w * h];
        draw_action_panel(
            &mut Canvas::new(&mut px, w, h),
            screen,
            sel,
            &LOCKED_ACTIONS,
            false,
            |_| 0.0,
        );
        let rects = action_rects(
            action_panel_origin(screen, sel, &LOCKED_ACTIONS),
            &LOCKED_ACTIONS,
        );
        let corner = |r: Rect4| (r.0 + 3, r.1 + 3, 3, 3);
        assert!(brightest(&px, w, corner(rects[2])) > 0xE0, "Copy is white");
        assert!(
            brightest(&px, w, corner(rects[0])) < 0x30,
            "Pin rests on the glass"
        );
        // The separator before Close: a faint vertical line.
        let x = action_sep_x(
            action_panel_origin(screen, sel, &LOCKED_ACTIONS),
            &LOCKED_ACTIONS,
        )
        .unwrap();
        let mid = rects[3].1 + rects[3].3 / 2;
        let line = px[mid as usize * w + x as usize] >> 8 & 0xFF;
        let beside = px[mid as usize * w + x as usize + 2] >> 8 & 0xFF;
        assert!(line > beside, "{line:#x} over {beside:#x}");
        // Centred by ink: as much air from Copy's face to the line as from
        // the line to Close's X.
        let g = |x: i32, y: i32| px[y as usize * w + x as usize] >> 8 & 0xFF;
        let face_end = (rects[2].0..x).rev().find(|&cx| g(cx, mid) > 0xE0).unwrap();
        let close = rects[3];
        let ink = (x + 2..close.0 + close.2)
            .find(|&cx| (close.1..close.1 + close.3).any(|cy| g(cx, cy) > 0x60))
            .unwrap();
        let (left, right) = (x - face_end - 1, ink - x - 1);
        assert!(
            (left - right).abs() <= 1,
            "{left} px before the line, {right} after"
        );
    }

    #[test]
    fn nothing_the_editor_draws_lands_on_its_cut_out_color() {
        // Keys the chrome really writes unguarded: the chip's face and the
        // metal frame's lit corner. The background is something else, so any
        // key pixel after drawing was written by the chrome.
        let lit_corner = glass::selection_corner_color((300, 150, 600, 450));
        for key in [
            crate::ui::capture::backdrop::look::spectral::TEXT,
            lit_corner,
        ] {
            let (w, h) = (900usize, 900usize);
            let (screen, sel) = ((0, 0, 900, 900), (300, 150, 300, 300));
            let mut px = vec![0x00_30_40_50; w * h];
            let mut c = Canvas::keyed(&mut px, w, h, key);
            draw_tool_panel(
                &mut c,
                &EDITOR_SLOTS,
                screen,
                sel,
                column_look(Some(Tool::Arrow)),
                |i| if i == 3 { 1.0 } else { 0.0 },
            );
            draw_action_panel(&mut c, screen, sel, &LOCKED_ACTIONS, false, |i| {
                if i == 1 {
                    1.0
                } else {
                    0.0
                }
            });
            draw_tooltip(&mut c, screen, "Rectangle [R]", 640, 280, false);
            draw_selection_frame(&mut c, (300, 150, 600, 450), true, false);
            draw_dimension_chip(&mut c, screen, sel, 300, 300, false);
            let hits = px.iter().filter(|&&p| p == key).count();
            assert_eq!(hits, 0, "{hits} pixels of {key:#08x}");
            // The guard is what keeps them off: the same drawing unkeyed
            // writes that color.
            let mut plain = vec![0x00_30_40_50; w * h];
            let mut c = Canvas::new(&mut plain, w, h);
            draw_selection_frame(&mut c, (300, 150, 600, 450), true, false);
            draw_dimension_chip(&mut c, screen, sel, 300, 300, false);
            assert!(
                plain.iter().any(|&p| p == key),
                "{key:#08x} is a color the chrome writes"
            );
        }
    }

    #[test]
    fn the_eyedropper_reads_the_capture_through_its_offset() {
        let mut shot = ImageBuffer::from_pixel(4, 4, Rgba([0, 0, 0, 255]));
        shot.put_pixel(3, 2, Rgba([10, 20, 30, 7]));
        // Frame (1, 1) is capture (3, 2) when the frame starts at (2, 1).
        assert_eq!(
            pixel_at(&shot, (1, 1), (2, 1)),
            Some(Color::new_opaque(10, 20, 30))
        );
        assert_eq!(pixel_at(&shot, (5, 0), (0, 0)), None);
        assert_eq!(pixel_at(&shot, (-1, 0), (0, 0)), None);
    }

    #[test]
    fn a_notice_too_big_for_its_screen_is_left_out() {
        let mut px = vec![0u32; 40 * 20];
        draw_notice_bar(
            &mut Canvas::new(&mut px, 40, 20),
            &["Throw away 2 annotations?", "Esc"],
            None,
            None,
            (0, 0, 40, 20),
            0x00_FF_B0_20,
            false,
        );
        assert!(
            px.iter().all(|&p| p == 0),
            "nothing at all, not a clipped chip"
        );
    }

    #[test]
    fn a_notice_sits_at_the_top_of_a_roomy_screen() {
        let (w, h) = (600usize, 300usize);
        let mut px = vec![0u32; w * h];
        draw_notice_bar(
            &mut Canvas::new(&mut px, w, h),
            &["Select mode", "click ink to move it"],
            None,
            None,
            (0, 0, 600, 300),
            0x00_ED_ED_EF,
            false,
        );
        assert!(px.iter().any(|&p| p != 0));
        assert!(
            px[(h - 1) * w..].iter().all(|&p| p == 0),
            "nothing at the foot"
        );
    }

    /// The editor window opened on a 1 x 1 picture is the smallest there is;
    /// both notices still fit in it, wrapped where they must be.
    #[test]
    fn the_editor_notices_fit_even_a_one_pixel_picture() {
        let m = flashrail_core::display_map::MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let p = super::super::geometry::editor_placement((800, 500, 1, 1), m, 1.0).unwrap();
        let frame = (p.size.0 as i32, p.size.1 as i32);
        let pic = (p.picture_at.0, p.picture_at.1, 1, 1);
        let window = (0, 0, frame.0, frame.1);
        let origin = tool_panel_origin(&EDITOR_SLOTS, window, pic);
        let (cw, ch) = tool_panel_dims(&EDITOR_SLOTS);
        let column = (origin.0, origin.1, cw, ch);
        let overlap = |a: Rect4, b: Rect4| {
            a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
        };
        let confirm = [
            "Close without saving your marks?",
            "[Esc] again to discard  //  any other key keeps editing",
        ];
        let select = [
            "Select mode",
            "click ink to move it  //  [Del] removes  //  [S] or a tool key exits",
        ];
        for lines in [&confirm[..], &select[..]] {
            let (shown, r) =
                place_notice(lines, Some(pic), Some(column), window, frame).expect("it fits");
            assert!(
                r.0 >= 0 && r.1 >= 0 && r.0 + r.2 <= frame.0 && r.1 + r.3 <= frame.1,
                "{r:?} in {frame:?}"
            );
            assert!(
                !overlap(r, column),
                "{r:?} covers the column {column:?}, the tools the cue names"
            );
            assert!(shown.len() > lines.len(), "wrapped: {shown:?}");
            assert!(
                shown
                    .iter()
                    .all(|l| !l.contains("[Esc") || l.contains("[Esc]")),
                "a key never splits: {shown:?}"
            );
        }
        // A picture pushed against the top (no headroom) falls back inside its top.
        let (shown, r) = place_notice(
            &confirm,
            Some((14, 14, 900, 600)),
            None,
            (0, 0, 1300, 700),
            (1300, 700),
        )
        .unwrap();
        assert_eq!(shown, confirm.map(str::to_owned));
        assert_eq!(r.1, 14 + 12);
        // A normal editor window (with NOTICE_ROOM headroom above the picture)
        // floats Select mode and confirm notices cleanly above the screenshot.
        let placed =
            super::super::geometry::editor_placement((400, 200, 800, 500), m, 1.0).unwrap();
        let pf = (placed.size.0 as i32, placed.size.1 as i32);
        let ppic = (placed.picture_at.0, placed.picture_at.1, 800, 500);
        for lines in [&confirm[..], &select[..]] {
            let (shown, r) =
                place_notice(lines, Some(ppic), None, (0, 0, pf.0, pf.1), pf).expect("fits above");
            assert_eq!(
                shown,
                lines.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()
            );
            assert!(
                r.1 + r.3 <= ppic.1,
                "notice {r:?} must sit above screenshot {ppic:?}"
            );
        }
    }

    /// Rounded corners against the cut-away canvas are binary: a pixel is
    /// the shape's own color or still the canvas (cut), never a blend that
    /// would show as a dark fringe on the desktop behind.
    #[test]
    fn edges_against_the_cut_away_canvas_are_binary() {
        const KEY: u32 = 0x00_1C_1C_1F;
        for radius in [6.0, 10.0] {
            let (w, h) = (80usize, 60usize);
            let mut px = vec![KEY; w * h];
            let shape = crate::ui::capture::backdrop::look::paint::BoxSpec::new(
                50.0,
                30.0,
                radius,
                crate::ui::capture::backdrop::look::paint::Rgba::hex(0x808080),
                crate::ui::capture::backdrop::look::paint::Rgba::hex(0x808080),
            )
            .render();
            crate::ui::capture::backdrop::look::paint::blit(
                &mut Canvas::keyed(&mut px, w, h, KEY),
                &shape,
                10,
                10,
                1.0,
            );
            let odd: Vec<u32> = px
                .iter()
                .copied()
                .filter(|&p| p != KEY && p != 0x80_80_80)
                .collect();
            assert!(odd.is_empty(), "radius {radius}: blended pixels {odd:x?}");
            assert!(px.contains(&KEY) && px.contains(&0x80_80_80));
            // Drawn over anything else, the same corners stay smooth.
            let mut smooth = vec![0u32; w * h];
            crate::ui::capture::backdrop::look::paint::blit(
                &mut Canvas::keyed(&mut smooth, w, h, KEY),
                &shape,
                10,
                10,
                1.0,
            );
            assert!(
                smooth.iter().any(|&p| p != 0 && p != 0x80_80_80),
                "anti-aliased elsewhere"
            );
        }
    }

    /// In the editor window everything that follows the pointer is laid out
    /// inside the picture, so sweeping the eyedropper, the magnifier, the
    /// Highlight note or a crop's size chip across it never changes the cut.
    #[test]
    fn sweeping_the_pointer_across_the_picture_never_changes_the_cut() {
        const KEY: u32 = 0x00_1C_1C_1F;
        let (w, h) = (700usize, 520usize);
        let pic = (14, 14, 520, 400);
        let shot = ImageBuffer::from_pixel(w as u32, h as u32, Rgba([90, 120, 160, 255]));
        let fresh = || {
            let mut px = vec![KEY; w * h];
            for y in pic.1..pic.1 + pic.3 {
                for x in pic.0..pic.0 + pic.2 {
                    px[y as usize * w + x as usize] = 0x00_5A_78_A0;
                }
            }
            px
        };
        let keep = Some((pic.0, pic.1, pic.0 + pic.2, pic.1 + pic.3));
        let base = crate::ui::capture::pixels::drawn_rects(&fresh(), w, h, keep, KEY);
        let mut cuts = 0;
        for py in (pic.1..pic.1 + pic.3).step_by(37) {
            for px_ in (pic.0..pic.0 + pic.2).step_by(41) {
                let mut px = fresh();
                let mut c = Canvas::keyed(&mut px, w, h, KEY);
                let p = (px_, py);
                draw_color_loupe(&mut c, pic, &shot, p, (0, 0), true, false);
                draw_magnifier(&mut c, pic, &shot, p, (0, 0));
                draw_tooltip(&mut c, pic, "No text found here", p.0 + 16, p.1 + 18, false);
                draw_dimension_chip(
                    &mut c,
                    pic,
                    (pic.0 + 30, pic.1 + 30, p.0 - pic.0, p.1 - pic.1),
                    300,
                    200,
                    false,
                );
                if crate::ui::capture::pixels::drawn_rects(&px, w, h, keep, KEY) != base {
                    cuts += 1;
                }
            }
        }
        assert_eq!(cuts, 0, "the cut changed {cuts} times during the sweep");
    }

    /// The busiest editor frame (column with a pressed tool, the action row
    /// and its tip, Step's flyout fully out, a two-line notice, the frame
    /// line with its handles and the size readout) still cuts to a region
    /// of whole rectangles, never the box around everything.
    #[test]
    fn the_busiest_editor_frame_stays_under_the_rectangle_cap() {
        use super::super::flyout::flyout_layout;
        use super::super::panels::{
            slot_rect, tool_panel_dims, tool_panel_origin, CAPTURE_ACTIONS, EDITOR_SLOTS,
        };
        use flashrail_core::markup::{StepLook, StepPart, StepShape};
        const KEY: u32 = super::super::EDITOR_CLEAR;
        let (w, h) = (1280usize, 800usize);
        let screen = (0, 0, w as i32, h as i32);
        let pic = (60, 60, 700, 560);
        let keep = Some((pic.0, pic.1, pic.0 + pic.2, pic.1 + pic.3));
        let mut px = vec![KEY; w * h];
        for y in pic.1..pic.1 + pic.3 {
            for x in pic.0..pic.0 + pic.2 {
                px[y as usize * w + x as usize] = 0x00_5A_78_A0;
            }
        }
        let mut c = Canvas::keyed(&mut px, w, h, KEY);
        let look = ColumnLook {
            active: Some(Tool::Step),
            moving: false,
            ink: InkSlot {
                color: 0xFF3B5C,
                live: true,
            },
            can_undo: true,
            can_redo: true,
            shadow: false,
        };
        draw_tool_panel(&mut c, &EDITOR_SLOTS, screen, pic, look, |i| {
            if i == 3 {
                1.0
            } else {
                0.0
            }
        });
        draw_action_panel(&mut c, screen, pic, &CAPTURE_ACTIONS, false, |i| {
            if i == 3 {
                1.0
            } else {
                0.0
            }
        });
        draw_tooltip(
            &mut c,
            screen,
            "Copy [Ctrl] + [C]  //  hold [Shift] to copy its text",
            520,
            700,
            false,
        );
        let origin = tool_panel_origin(&EDITOR_SLOTS, screen, pic);
        let step_at = EDITOR_SLOTS
            .iter()
            .position(|s| *s == ToolSlot::Tool(Tool::Step))
            .unwrap();
        let button = slot_rect(&EDITOR_SLOTS, origin, step_at);
        let layout = flyout_layout(Tool::Step);
        let rect = (
            origin.0 + tool_panel_dims(&EDITOR_SLOTS).0 + super::super::flyout::FLYOUT_GAP,
            origin.1,
            layout.w,
            layout.h,
        );
        let step = StepLook::recipe(StepShape::ALL[2], Color::RED);
        let frame = FlyoutFrame {
            rect,
            on_right: true,
            pointer_y: button.1 + button.3 / 2 - rect.1,
            layout,
            values: vec![],
            color: step.accent(),
            palette: 0,
            open: 1.0,
            picking: false,
            spectrum_at: None,
            step: Some((step, StepPart::Body)),
            mark: None,
            shadow: false,
            grip: None,
            sample: None,
        };
        draw_flyout(&mut c, &frame);
        draw_notice_bar(
            &mut c,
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
        draw_selection_frame(
            &mut c,
            (pic.0, pic.1, pic.0 + pic.2, pic.1 + pic.3),
            true,
            false,
        );
        draw_dimension_chip(&mut c, screen, pic, 700, 560, false);
        let rects = crate::ui::capture::pixels::drawn_rects(&px, w, h, keep, KEY);
        assert!(
            rects.len() <= crate::ui::capture::pixels::MAX_RECTS,
            "{} rectangles",
            rects.len()
        );
    }

    #[test]
    fn a_tip_is_kept_on_its_space_or_left_out() {
        assert_eq!(
            tip_spot((0, 0, 400, 300), (100, 30), 380, 290),
            Some((296, 266))
        );
        assert_eq!(tip_spot((0, 0, 400, 300), (100, 30), -20, -5), Some((4, 4)));
        assert_eq!(
            tip_spot((0, 0, 100, 300), (100, 30), 0, 0),
            None,
            "too wide to fit with its margin"
        );
    }

    #[test]
    fn the_size_readout_is_floating_white_type_and_stays_on_screen() {
        let (w, h) = (200usize, 120usize);
        let mut px = vec![0x00_50_50_50u32; w * h];
        // A box near the screen's top: no room above, so the readout sits
        // just inside its top left corner.
        draw_dimension_chip(
            &mut Canvas::new(&mut px, w, h),
            (0, 0, 200, 120),
            (10, 10, 150, 90),
            640,
            480,
            false,
        );
        let (x0, y0) = (10 + CHIP_GAP, 10 + CHIP_GAP);
        let area: Vec<u32> = (y0..y0 + 24)
            .flat_map(|y| (x0..x0 + 70).map(move |x| (x, y)))
            .map(|(x, y)| px[y as usize * w + x as usize])
            .collect();
        assert!(
            area.contains(&crate::ui::capture::backdrop::look::spectral::TEXT),
            "white letters"
        );
        // No chip behind them: most of the box is still near the grey under it.
        let near_grey = area
            .iter()
            .filter(|&&p| (p >> 8 & 0xFF).abs_diff(0x50) < 0x30)
            .count();
        assert!(
            near_grey > area.len() / 2,
            "free-floating, {near_grey} of {} near the grey",
            area.len()
        );
        assert_eq!(
            px[3 * w + 3],
            0x00_50_50_50,
            "the glow fades out near the letters"
        );
    }

    #[test]
    fn the_flyout_slides_out_from_the_column_side() {
        let layout = super::super::flyout::flyout_layout(Tool::Pen);
        let (lw, lh) = (layout.w, layout.h);
        let frame = |open: f32, on_right: bool| FlyoutFrame {
            rect: (20, 0, lw, lh),
            on_right,
            pointer_y: 40,
            layout: super::super::flyout::flyout_layout(Tool::Pen),
            values: vec![4.0],
            color: Color::new_opaque(255, 0, 0),
            palette: 0,
            open,
            picking: false,
            spectrum_at: None,
            step: None,
            mark: None,
            shadow: false,
            grip: None,
            sample: None,
        };
        let (w, h) = ((lw + 40) as usize, lh as usize);
        let drawn = |f: &FlyoutFrame| {
            let mut px = vec![0u32; w * h];
            draw_flyout(&mut Canvas::new(&mut px, w, h), f);
            (0..w).filter(|&x| px[10 * w + x] != 0).collect::<Vec<_>>()
        };
        // Half out on the right of the column: emerges from behind the column across the gap.
        let cols = drawn(&frame(0.5, true));
        assert_eq!(
            (cols[0], cols.len()),
            (
                (20 - FLYOUT_GAP) as usize,
                (lw as f32 * 0.5).round() as usize + FLYOUT_GAP as usize
            )
        );
        let cols = drawn(&frame(0.5, false));
        assert_eq!(*cols.last().unwrap(), (20 + lw - 1 + FLYOUT_GAP) as usize);
        assert!(drawn(&frame(0.0, true)).is_empty());
    }

    /// A flyout fully out at `rect`, for `tool`, in `color`.
    fn flyout_frame(tool: Tool, rect: Rect4, color: Color) -> FlyoutFrame {
        let layout = super::super::flyout::flyout_layout(tool);
        let values = layout
            .sliders
            .iter()
            .map(|(s, _)| (s.range().0 + s.range().1) / 2.0)
            .collect();
        FlyoutFrame {
            rect,
            on_right: true,
            pointer_y: 40,
            layout,
            values,
            color,
            palette: 0,
            open: 1.0,
            picking: false,
            spectrum_at: None,
            step: (tool == Tool::Step)
                .then_some((StepLook::recipe(StepShape::Disc, color), StepPart::Body)),
            mark: (tool == Tool::Highlight).then_some(MarkLook {
                color,
                ..MarkLook::default()
            }),
            shadow: false,
            grip: None,
            sample: None,
        }
    }

    /// Every surface slice E6 moved to the look, drawn on a keyed frame that
    /// is all cut-out color, in the cut-out color where they take a color,
    /// the lenses showing a capture of nothing but it: none of the pixels
    /// they cover may come out as the cut-out color, or the editor window
    /// would show holes through them.
    #[test]
    fn the_flyout_lenses_dock_and_timeline_never_land_on_the_cut_out_color() {
        const KEY: u32 = super::super::EDITOR_CLEAR;
        let (w, h) = (1100usize, 900usize);
        let key = Color::new_opaque((KEY >> 16) as u8, (KEY >> 8) as u8, KEY as u8);
        let shot = ImageBuffer::from_pixel(w as u32, h as u32, Rgba([key.r, key.g, key.b, 255]));
        let mut px = vec![KEY; w * h];
        let mut c = Canvas::keyed(&mut px, w, h, KEY);
        let whole = (0, 0, w as i32, h as i32);
        // Glass panels, by box and corner radius.
        let mut panels: Vec<(Rect4, i32)> = Vec::new();
        let mut x = 10;
        for tool in [Tool::Pen, Tool::Step, Tool::Highlight] {
            let l = super::super::flyout::flyout_layout(tool);
            let rect = (x, 10, l.w, l.h);
            let mut f = flyout_frame(tool, rect, key);
            f.picking = tool == Tool::Pen;
            draw_flyout(&mut c, &f);
            panels.push((rect, 10));
            x += l.w + 20;
        }
        draw_magnifier(&mut c, whole, &shot, (800, 40), (0, 0));
        panels.push(((824, 64, MAG_SIDE, MAG_SIDE), 10));
        draw_color_loupe(&mut c, whole, &shot, (40, 470), (0, 0), false, true);
        let (lw, lh) = loupe_size(true);
        panels.push(((62, 492, LOUPE_LENS, lh), 10));
        panels.push((
            (
                62 + LOUPE_LENS + LOUPE_GAP,
                492,
                lw - LOUPE_LENS - LOUPE_GAP,
                lh,
            ),
            10,
        ));
        use super::super::dock::{draw_dock, draw_reading_frame, draw_target, DockAnim, ReadLook};
        let dock = super::super::pick::dock_layout(
            whole,
            &super::super::pick::PickMode::offered(2, true),
            false,
        );
        let anim = DockAnim {
            sweep: Some(0.5),
            decode: Some(std::time::Duration::from_millis(100)),
            pressed: true,
            cursor_on: true,
        };
        draw_dock(
            &mut c,
            &dock,
            super::super::pick::PickMode::Screen,
            Some(super::super::pick::PickMode::Auto),
            &anim,
        );
        panels.push((dock.rect, 10));
        draw_target(&mut c, (600, 450, 200, 150), "Window", (200, 150));
        let read = ReadLook {
            kind: super::super::pick::Look::Qr,
            reading: Some(std::time::Duration::from_millis(400)),
            sweep: Some(0.2),
            links_open: false,
        };
        draw_reading_frame(&mut c, (850, 450, 200, 150), &read, Some("Browser"));
        let bounds = (0, 600, w as i32, 220);
        super::super::video::draw_timeline_bar(
            &mut c,
            bounds,
            30.0,
            90.0,
            "End",
            &[10.0, 30.0],
            Grip::Rest,
        );
        panels.push((super::super::video::timeline_bar_rect(bounds), 10));
        glass::draw_pick(&mut c, (300, 690, 500, 740), 1.0);

        let at = |x: i32, y: i32| px[y as usize * w + x as usize];
        for ((x0, y0, pw, ph), r) in panels {
            for y in y0..y0 + ph {
                // Clear of the rounded corners, every pixel is covered.
                let inset = if y < y0 + r || y >= y0 + ph - r { r } else { 0 };
                for x in x0 + inset..x0 + pw - inset {
                    assert_ne!(at(x, y), KEY, "({x}, {y}) in the panel at ({x0}, {y0})");
                }
            }
        }
        // The tags over the target and the reading box, past their corners.
        for (tx, ty) in [(600, 450 - 10 - 26), (850, 450 - 26 - 10)] {
            for y in ty + 6..ty + 20 {
                for x in tx + 6..tx + 40 {
                    assert_ne!(at(x, y), KEY, "({x}, {y}) in a tag");
                }
            }
        }
        // The target's frame, one pixel outside it, all round.
        for y in 449..=600 {
            assert_ne!(at(599, y), KEY);
            assert_ne!(at(800, y), KEY);
        }
        // The dashed frames: every lit dash, and the pick's solid corners.
        for y in (450..600).filter(|y| (y / 3) % 2 == 0) {
            assert_ne!(at(849, y), KEY, "reading frame at {y}");
        }
        for y in (690..740).filter(|y| (y / 3) % 2 == 0) {
            assert_ne!(at(300, y), KEY, "the pick at {y}");
        }
        for (x, y) in [(300, 690), (303, 693), (496, 736), (499, 739)] {
            assert_eq!(at(x, y), 0x00_FF_FF_FF, "a corner at ({x}, {y})");
        }
    }

    /// The chrome these files draw is on the look only: none of the
    /// painter's annotation text or its pixel digits (the old pixel font,
    /// pixel keycaps and palette are gone from the app).
    #[test]
    fn the_converted_chrome_uses_none_of_the_painters_text() {
        let files = [
            ("chrome.rs", include_str!("chrome.rs")),
            ("dock.rs", include_str!("dock.rs")),
            ("video.rs", include_str!("video.rs")),
        ];
        for (name, src) in files {
            let code = src.split("#[cfg(test)]").next().unwrap();
            for banned in ["draw_unicode_text", "draw_number("] {
                assert!(!code.contains(banned), "{name} still uses {banned}");
            }
        }
    }

    #[test]
    fn the_flyout_slider_fills_in_the_tools_color_up_to_a_white_pill_thumb() {
        let red = Color::new_opaque(0xFF, 0x20, 0x20);
        let l = super::super::flyout::flyout_layout(Tool::Pen);
        let (w, h) = (l.w as usize + 20, l.h as usize + 20);
        let mut px = vec![0x00_40_40_40u32; w * h];
        let f = flyout_frame(Tool::Pen, (10, 10, l.w, l.h), red);
        draw_flyout(&mut Canvas::new(&mut px, w, h), &f);
        let at = |x: i32, y: i32| px[(y + 10) as usize * w + (x + 10) as usize];
        let (slider, row) = f.layout.sliders[0];
        let (lo, hi) = slider.range();
        let track = slider_track(row);
        let share = (f.values[0] - lo) / (hi - lo);
        let (cx, cy) = (glass::slider_x(track, share), track.1 + track.3 / 2);
        assert!(
            at(cx, cy) & 0xFF > 0xD8 && at(cx, cy) >> 8 & 0xFF > 0xD8,
            "the thumb is white: {:#08x}",
            at(cx, cy)
        );
        // The pill: wider than tall, white across 22 px at rest.
        assert!(
            at(cx - 9, cy) & 0xFF > 0xD8 && at(cx + 9, cy) & 0xFF > 0xD8,
            "a pill, not a dot"
        );
        let played = at(track.0 + (cx - track.0) / 2, cy);
        assert!(
            played >> 16 & 0xFF > 0xE0 && played >> 8 & 0xFF < 0x40,
            "the tool's color up to it: {played:#08x}"
        );
        let rest = at(cx + (track.0 + track.2 - cx) / 2, cy);
        let (r, g) = (rest >> 16 & 0xFF, rest >> 8 & 0xFF);
        assert!(
            r == g && (0x30..0x60).contains(&r),
            "the slim track past it, a faint white line: {rest:#08x}"
        );
        // The tool's color is on no swatch, so the current color is ringed.
        let ring = |r: Rect4| at(r.0 + r.2 / 2, r.1 - 3) >> 8 & 0xFF;
        let block = f.layout.colors.unwrap();
        assert!(ring(block.current) > 0xC0, "the current color is ringed");
        assert!(
            block.swatches.iter().all(|&r| ring(r) < 0x60),
            "no swatch is"
        );
        // On a swatch, that swatch is ringed instead.
        let mut px2 = vec![0x00_40_40_40u32; w * h];
        let first = flashrail_core::markup::Palettes::get(0).colors[0];
        draw_flyout(
            &mut Canvas::new(&mut px2, w, h),
            &flyout_frame(Tool::Pen, (10, 10, l.w, l.h), first),
        );
        let ring2 =
            |r: Rect4| px2[(r.1 - 3 + 10) as usize * w + (r.0 + r.2 / 2 + 10) as usize] >> 8 & 0xFF;
        assert!(ring2(block.swatches[0]) > 0xC0 && ring2(block.current) < 0x60);
    }

    /// The card's mark is the line at its true width in picture pixels at
    /// any display scale (a 9 px Rectangle's side is 9 device pixels wide
    /// at 100 % and at 150 %), in the tool's colour, on the glass.
    #[test]
    fn the_sample_card_draws_the_line_at_its_true_width() {
        use super::super::flyout::{card_size, mark_height, SampleCard, CARD_PAD};
        for k in [1.0f32, 1.5] {
            let stroke = flashrail_core::markup::Stroke {
                color: Color::new_opaque(0xFF, 0x20, 0x20),
                thickness: 9.0,
            };
            let size = card_size(mark_height(Tool::Rectangle, 9.0 / k));
            let card = SampleCard {
                rect: (20, 20, size.0, size.1),
                tool: Tool::Rectangle,
                stroke,
                opacity: 255,
            };
            let (w, h) = (td(size.0 + 40, k) as usize, td(size.1 + 40, k) as usize);
            let mut px = vec![0x00_40_40_40u32; w * h];
            {
                let mut c = Canvas::new(&mut px, w, h);
                let mut out = crate::ui::capture::pixels::Scaled::new(&mut c, k);
                draw_sample_card(&mut out, &card, None);
            }
            let (x0, mid) = (
                td(20 + CARD_PAD, k) as usize,
                td(20 + size.1 / 2, k) as usize,
            );
            let red = |p: u32| p >> 16 & 0xFF > 0xC0 && p >> 8 & 0xFF < 0x60;
            let run = (x0.saturating_sub(4)..x0 + 30)
                .filter(|&x| red(px[mid * w + x]))
                .count();
            assert!((8..=10).contains(&run), "at {k}: the side is {run} px wide");
            // On the glass: the card's corner inside is graphite, not the page.
            let glass = px[td(24, k) as usize * w + td(20 + size.0 / 2, k) as usize];
            assert_ne!(glass, 0x00_40_40_40);
        }
    }

    #[test]
    fn a_very_dark_ink_fills_the_slider_in_the_quiet_grey_instead() {
        assert!(relative_luminance(0x000000) < DARK_INK && relative_luminance(0x1A1A1A) < DARK_INK);
        assert!(relative_luminance(0xFF2020) > DARK_INK && relative_luminance(0xFFFFFF) > 0.99);
        let l = super::super::flyout::flyout_layout(Tool::Pen);
        let (w, h) = (l.w as usize + 20, l.h as usize + 20);
        let mut px = vec![0x00_40_40_40u32; w * h];
        let f = flyout_frame(
            Tool::Pen,
            (10, 10, l.w, l.h),
            Color::new_opaque(0x0C, 0x0C, 0x10),
        );
        draw_flyout(&mut Canvas::new(&mut px, w, h), &f);
        let (slider, row) = f.layout.sliders[0];
        let (lo, hi) = slider.range();
        let track = slider_track(row);
        let cx = glass::slider_x(track, (f.values[0] - lo) / (hi - lo));
        let played = px[(track.1 + track.3 / 2 + 10) as usize * w
            + (track.0 + (cx - track.0) / 2 + 10) as usize];
        assert_eq!(
            played & 0xFF_FFFF,
            text::SUBLINE,
            "the quiet grey, not an empty groove"
        );
    }

    #[test]
    fn the_flyouts_pointer_reaches_across_the_gap_once_it_is_out() {
        let l = super::super::flyout::flyout_layout(Tool::Pen);
        let (w, h) = (l.w as usize + 40, l.h as usize);
        let draw = |open: f32, y: usize| {
            let mut px = vec![0x00_80_80_80u32; w * h];
            let mut f = flyout_frame(Tool::Pen, (20, 0, l.w, l.h), Color::new_opaque(255, 0, 0));
            f.open = open;
            draw_flyout(&mut Canvas::new(&mut px, w, h), &f);
            px[y * w + 17]
        };
        assert!(
            draw(1.0, 40) >> 8 & 0xFF < 0x30,
            "glass across the gap, level with the button"
        );
        assert_eq!(
            draw(1.0, 10),
            0x00_80_80_80,
            "gap stays open away from the pointer once settled"
        );
        assert!(
            draw(0.5, 10) >> 8 & 0xFF < 0x30,
            "flyout body slides across the gap from behind the column"
        );
    }

    #[test]
    fn the_loupe_shows_the_color_a_click_takes() {
        let mut shot = ImageBuffer::from_pixel(600, 400, Rgba([40, 40, 40, 255]));
        shot.put_pixel(100, 100, Rgba([0x12, 0xC4, 0x5A, 255]));
        let (w, h) = (600usize, 400usize);
        let mut px = vec![0x00_80_80_80u32; w * h];
        draw_color_loupe(
            &mut Canvas::new(&mut px, w, h),
            (0, 0, 600, 400),
            &shot,
            (100, 100),
            (0, 0),
            false,
            true,
        );
        let at = |x: i32, y: i32| px[y as usize * w + x as usize];
        let (x, y) = (100 + 22, 100 + 22);
        // The lens's middle pixel, nine across, framed but showing.
        let cell = (
            x + LENS_FRAME + 8 * LOUPE_ZOOM,
            y + LENS_FRAME + 8 * LOUPE_ZOOM,
        );
        assert_eq!(at(cell.0 + 4, cell.1 + 4), 0x00_12_C4_5A);
        assert!(
            at(cell.0 - 1, cell.1 + 4) >> 8 & 0xFF < 0x10,
            "a dark ring right around it"
        );
        assert!(
            at(cell.0 - 2, cell.1 + 4) >> 8 & 0xFF > 0xE0,
            "and a white one outside that"
        );
        // The card's swatch, in its well.
        let (kx, ky) = (x + LOUPE_LENS + LOUPE_GAP, y);
        assert_eq!(
            at(
                kx + LOUPE_PAD + LOUPE_WELL / 2,
                ky + LOUPE_PAD + LOUPE_WELL / 2
            ),
            0x00_12_C4_5A
        );
        let well_edge = at(kx + LOUPE_PAD + 1, ky + LOUPE_PAD + LOUPE_WELL / 2);
        assert!(
            well_edge >> 8 & 0xFF < 0x20,
            "the well around it: {well_edge:#08x}"
        );
    }

    #[test]
    fn the_magnifier_frames_the_pointers_pixel_and_leaves_it_showing() {
        let mut shot = ImageBuffer::from_pixel(400, 300, Rgba([0x30, 0x60, 0x90, 255]));
        shot.put_pixel(50, 50, Rgba([0xEE, 0x22, 0x11, 255]));
        let (w, h) = (400usize, 300usize);
        let mut px = vec![0u32; w * h];
        draw_magnifier(
            &mut Canvas::new(&mut px, w, h),
            (0, 0, 400, 300),
            &shot,
            (50, 50),
            (0, 0),
        );
        let at = |x: i32, y: i32| px[y as usize * w + x as usize];
        let (ix, iy) = (50 + MAG_OFFSET + MAG_FRAME, 50 + MAG_OFFSET + MAG_FRAME);
        let cell = (ix + MAG_REACH * MAG_ZOOM, iy + MAG_REACH * MAG_ZOOM);
        assert_eq!(
            at(cell.0 + 3, cell.1 + 3),
            0x00_EE_22_11,
            "the pixel itself is not covered"
        );
        // The cross's arm runs through the middle of its row, white and
        // edged dark, and stops short of the framed pixel.
        let (arm_x, my) = (ix + 20, cell.1 + MAG_ZOOM / 2);
        assert!(
            at(arm_x, my) >> 8 & 0xFF > 0xE0,
            "white arm: {:#08x}",
            at(arm_x, my)
        );
        assert!(
            at(arm_x, my - 1) >> 8 & 0xFF < 0x50,
            "edged dark: {:#08x}",
            at(arm_x, my - 1)
        );
        assert!(at(cell.0 - 2, my) >> 8 & 0xFF > 0xE0, "the white ring");
        assert!(at(cell.0 - 1, my) >> 8 & 0xFF < 0x20, "the dark ring");
        // Off the arms the capture shows as it is.
        assert_eq!(at(ix + 20, iy + 20), 0x00_30_60_90);
    }

    #[test]
    fn the_magnifier_frame_is_solid_graphite_over_any_colour() {
        let shot = ImageBuffer::from_pixel(400, 300, Rgba([0x30, 0x60, 0x90, 255]));
        let (w, h) = (400usize, 300usize);
        let mut rings = Vec::new();
        for under in [0x00_EE_22_11u32, 0x00_FF_FF_FF, 0] {
            let mut px = vec![under; w * h];
            draw_magnifier(
                &mut Canvas::new(&mut px, w, h),
                (0, 0, 400, 300),
                &shot,
                (50, 50),
                (0, 0),
            );
            let at = |x: i32, y: i32| px[y as usize * w + x as usize];
            let (x0, y0) = (50 + MAG_OFFSET, 50 + MAG_OFFSET);
            let mid = y0 + MAG_SIDE / 2;
            // Inside the ring, on both sides and above, the face itself.
            for (x, y) in [
                (x0 + 2, mid),
                (x0 + MAG_SIDE - 3, mid),
                (x0 + MAG_SIDE / 2, y0 + 2),
            ] {
                assert_eq!(
                    at(x, y),
                    crate::ui::capture::backdrop::look::spectral::ELEVATED,
                    "{under:#08x} at ({x}, {y})"
                );
            }
            // The ring is the face lifted a little, the same over every colour.
            let ring = at(x0, mid);
            assert!(
                ring >> 16 > crate::ui::capture::backdrop::look::spectral::ELEVATED >> 16,
                "{ring:#08x}"
            );
            rings.push(ring);
        }
        assert!(rings.windows(2).all(|p| p[0] == p[1]), "{rings:x?}");
    }
}
