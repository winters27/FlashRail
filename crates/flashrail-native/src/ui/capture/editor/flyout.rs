//! A tool's flyout: its settings, slid out beside its button in the tool
//! column. From the top: Step's looks or Highlight's looks when the tool
//! has them, a slider row per setting (a muted label, a track, the value),
//! then the colors: the palette's name between two arrows, its 16 swatches
//! and, under them, the eyedropper over the current color beside a
//! spectrum. One layout feeds both drawing and hit-testing, so they always
//! agree. Also here: the saved style each tool opens with, and the color
//! math the spectrum and the loupe use.

use flashrail_core::markup::{Palettes, Rgba as Color, StepLook, StepShape, Stroke, Tool};
use flashrail_core::preferences::Screenshot;

use super::geometry::Rect4;
use super::panels::ToolSet;

/// The flyout's width: eight 22 px swatches 8 px apart fill its inside
/// (232 = 8 x 22 + 7 x 8), so a picked swatch's ring leaves 4.5 px of glass
/// clear on every side.
pub(super) const FLYOUT_W: i32 = 256;
/// Its inner margin: a picked swatch's ring (3.5 px out) still clears the
/// glass's 10 px corners.
pub(super) const FLYOUT_PAD: i32 = 12;
/// Between the tool column and the flyout.
pub(super) const FLYOUT_GAP: i32 = 6;
/// How long the slide-out takes.
pub(super) const FLYOUT_OPEN: std::time::Duration = std::time::Duration::from_millis(170);
/// The little pointer across the gap to the tool's button.
pub(super) const FLYOUT_POINTER: i32 = 5;
/// The flyout's glass corners.
pub(super) const FLYOUT_RADIUS: f32 = 10.0;

const ROW_H: i32 = 30;
const ROW_GAP: i32 = 2;
/// A slider row: the label, then the track, then the readout. The knob
/// hangs 7 px past each end of the track, so both sides keep that clear.
const LABEL_W: i32 = 56;
const VALUE_W: i32 = 46;
const TRACK_H: i32 = 14;
/// Between the flyout's sections.
const SECTION_GAP: i32 = 12;
/// Between two topics (tiles and Shadow, Shadow and the parts, the slider
/// rows and the palette): a fading line sits on its middle row.
const TOPIC_GAP: i32 = 20;
/// From Step's parts straight into its color block.
const PARTS_TO_COLORS: i32 = 8;
const SWATCH: i32 = 22;
const SWATCH_GAP: i32 = 8;
const SWATCH_COLS: i32 = 8;
const PALETTE_ROW_H: i32 = 24;
/// Step's shape tiles and Highlight's look tiles: far enough apart for a
/// picked tile's ring (3.5 px out) never to touch the next one.
const TILE_GAP: i32 = 8;
const STEP_TILE_H: i32 = 52;
const LOOK_TILE_H: i32 = 48;
/// Step's parts: segments 3 px inside their well, as Settings' are.
const PARTS_H: i32 = 30;
const SEGMENT_INSET: i32 = 3;
const SHADOW_ROW_H: i32 = 26;
/// The spectrum sits this far inside its well.
const WELL_INSET: i32 = 2;
/// The words in the flyout: labels, values and the parts' names.
pub(super) fn label_style() -> crate::ui::capture::text_ui::Style {
    crate::ui::capture::text_ui::Style::new(12.0, crate::ui::capture::text_ui::Weight::Medium)
}
/// A part segment: its color's dot, the gap after it, and the room kept
/// either side of dot and word.
pub(super) const PART_DOT: i32 = 8;
pub(super) const PART_DOT_GAP: i32 = 5;
/// Share of the spectrum's width given to the hues; the strip after them
/// runs through the grays.
pub(super) const SPECTRUM_HUES: f32 = 0.88;

/// One setting a tool's flyout offers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Slider {
    Width,
    Opacity,
    TextSize,
    BlockSize,
    Zoom,
}

impl Slider {
    /// What `t` lets you set, in the order its flyout lists them.
    pub fn for_tool(t: Tool) -> &'static [Slider] {
        match t {
            Tool::Pen | Tool::Line | Tool::Arrow | Tool::Rectangle | Tool::Ellipse => {
                &[Slider::Width]
            }
            Tool::Marker => &[Slider::Width, Slider::Opacity],
            Tool::Text => &[Slider::TextSize],
            Tool::Pixelate => &[Slider::BlockSize],
            // The lens's ring, and how much it enlarges.
            Tool::Magnify => &[Slider::Width, Slider::Zoom],
            Tool::Step | Tool::Spotlight | Tool::Crop | Tool::Highlight => &[],
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Slider::Width => "Size",
            Slider::Opacity => "Opacity",
            Slider::TextSize => "Text",
            Slider::BlockSize => "Blocks",
            Slider::Zoom => "Zoom",
        }
    }

    /// The whole-number range the slider covers.
    pub fn range(self) -> (f32, f32) {
        match self {
            Slider::Width => (1.0, 24.0),
            // Below about a tenth a marker can't be seen at all.
            Slider::Opacity => (26.0, 255.0),
            Slider::TextSize => (12.0, 96.0),
            Slider::BlockSize => (4.0, 40.0),
            Slider::Zoom => (2.0, 4.0),
        }
    }

    /// What a session opens at when the saved value is missing or broken.
    pub fn fallback(self) -> f32 {
        match self {
            Slider::Width => 4.0,
            Slider::Opacity => 200.0,
            Slider::TextSize => 28.0,
            Slider::BlockSize => 10.0,
            Slider::Zoom => 2.0,
        }
    }

    /// A saved value made usable: rounded when it is in range, else the
    /// fallback (NaN included).
    pub fn usable(self, v: f32) -> f32 {
        let (lo, hi) = self.range();
        if (lo..=hi).contains(&v) {
            v.round()
        } else {
            self.fallback()
        }
    }

    /// The value as its row shows it.
    pub fn readout(self, v: f32) -> String {
        let whole = v.round() as i32;
        match self {
            Slider::Opacity => format!("{}%", (v * 100.0 / 255.0).round() as i32),
            Slider::Zoom => format!("{whole}x"),
            Slider::Width | Slider::TextSize | Slider::BlockSize => format!("{whole} px"),
        }
    }
}

/// The draggable track of a slider row, between its label and its readout.
pub(super) fn slider_track((x, y, w, h): Rect4) -> Rect4 {
    (
        x + LABEL_W,
        y + (h - TRACK_H) / 2,
        w - LABEL_W - VALUE_W,
        TRACK_H,
    )
}

/// The color section: the palette row, its swatches, and the any-color
/// row under them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ColorBlock {
    pub prev: Rect4,
    pub next: Rect4,
    /// The palette's name, between the arrows.
    pub name: Rect4,
    pub swatches: [Rect4; 16],
    pub eyedropper: Rect4,
    /// The tool's color as it is, under the eyedropper.
    pub current: Rect4,
    /// The colors a press takes, inside `spectrum_well`.
    pub spectrum: Rect4,
    /// The well the spectrum is framed in, on the swatches' grid.
    pub spectrum_well: Rect4,
}

/// The top of Step's flyout: a tile per shape, a segment per part (Body,
/// Ring, Number: the colors below paint the picked one) in their well, and
/// the shadow switch's row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StepPanel {
    pub tiles: [Rect4; 9],
    pub parts: [Rect4; 3],
    /// The well the parts sit in.
    pub parts_well: Rect4,
    pub shadow: Rect4,
}

/// Where everything in a tool's flyout sits, relative to its top left.
pub(super) struct FlyoutLayout {
    pub w: i32,
    pub h: i32,
    pub sliders: Vec<(Slider, Rect4)>,
    pub colors: Option<ColorBlock>,
    pub step: Option<StepPanel>,
    /// Highlight only: a tile per look.
    pub looks: Option<[Rect4; 6]>,
    /// The rows (flyout coordinates) of the fading lines between topics.
    pub separators: Vec<i32>,
}

/// Whether a tool draws in a color at all: Pixelate shows the picture
/// itself, Spotlight only dims, and Crop draws nothing.
pub(super) fn has_colors(t: Tool) -> bool {
    !matches!(t, Tool::Pixelate | Tool::Spotlight | Tool::Crop)
}

/// Whether `t` has a flyout: one with nothing to set has none.
pub(super) fn has_flyout(t: Tool) -> bool {
    has_colors(t) || !Slider::for_tool(t).is_empty()
}

/// Three tiles across the flyout's inside, `N / 3` rows of them from `y`
/// down; `y` moves past them.
fn tile_grid<const N: usize>(y: &mut i32, tile_h: i32) -> [Rect4; N] {
    let tile_w = tile_w();
    let top = *y;
    let rows = N as i32 / 3;
    *y += rows * tile_h + (rows - 1) * TILE_GAP;
    std::array::from_fn(|i| {
        let (col, row) = (i as i32 % 3, i as i32 / 3);
        (
            FLYOUT_PAD + col * (tile_w + TILE_GAP),
            top + row * (tile_h + TILE_GAP),
            tile_w,
            tile_h,
        )
    })
}

fn tile_w() -> i32 {
    (FLYOUT_W - 2 * FLYOUT_PAD - 2 * TILE_GAP) / 3
}

/// Step's panel from `y` down: the tiles, the Shadow row, the parts well,
/// then `PARTS_TO_COLORS` to the color block. A topic gap and its line sit
/// between each of the three; the lines' rows go to `lines`.
fn step_panel(y: &mut i32, lines: &mut Vec<i32>) -> StepPanel {
    let tiles = tile_grid(y, STEP_TILE_H);
    let inner = FLYOUT_W - 2 * FLYOUT_PAD;
    lines.push(*y + TOPIC_GAP / 2);
    *y += TOPIC_GAP;
    let shadow = (FLYOUT_PAD, *y, inner, SHADOW_ROW_H);
    *y += SHADOW_ROW_H;
    lines.push(*y + TOPIC_GAP / 2);
    *y += TOPIC_GAP;
    let parts_well = (FLYOUT_PAD, *y, inner, PARTS_H);
    let seg_w = (inner - 2 * SEGMENT_INSET) / 3;
    let parts = std::array::from_fn(|i| {
        (
            FLYOUT_PAD + SEGMENT_INSET + i as i32 * seg_w,
            *y + SEGMENT_INSET,
            seg_w,
            PARTS_H - 2 * SEGMENT_INSET,
        )
    });
    *y += PARTS_H + PARTS_TO_COLORS;
    StepPanel {
        tiles,
        parts,
        parts_well,
        shadow,
    }
}

/// The look's switch (38 x 22) at the right of Step's shadow row.
pub(super) fn shadow_switch((x, y, w, h): Rect4) -> Rect4 {
    const SWITCH: (i32, i32) = (38, 22);
    (x + w - SWITCH.0, y + (h - SWITCH.1) / 2, SWITCH.0, SWITCH.1)
}

fn color_block(y: &mut i32) -> ColorBlock {
    let inner = FLYOUT_W - 2 * FLYOUT_PAD;
    let arrow = PALETTE_ROW_H;
    let prev = (FLYOUT_PAD, *y, arrow, PALETTE_ROW_H);
    let next = (FLYOUT_PAD + inner - arrow, *y, arrow, PALETTE_ROW_H);
    let name = (FLYOUT_PAD + arrow, *y, inner - 2 * arrow, PALETTE_ROW_H);
    *y += PALETTE_ROW_H + 8;
    // Two rows of eight swatches, centered.
    let pitch = SWATCH + SWATCH_GAP;
    let grid_w = SWATCH_COLS * pitch - SWATCH_GAP;
    let left = FLYOUT_PAD + (inner - grid_w) / 2;
    let top = *y;
    let swatches = std::array::from_fn(|i| {
        let (col, row) = (i as i32 % SWATCH_COLS, i as i32 / SWATCH_COLS);
        (left + col * pitch, top + row * pitch, SWATCH, SWATCH)
    });
    let two_rows = 2 * SWATCH + SWATCH_GAP;
    *y += two_rows + SECTION_GAP;
    // Any other color, on the same grid: the first column holds the
    // eyedropper over the current color, the spectrum fills the rest.
    let eyedropper = (left, *y, SWATCH, SWATCH);
    let current = (left, *y + pitch, SWATCH, SWATCH);
    let spectrum_well = (left + pitch, *y, grid_w - pitch, two_rows);
    let (wx, wy, ww, wh) = spectrum_well;
    let spectrum = (
        wx + WELL_INSET,
        wy + WELL_INSET,
        ww - 2 * WELL_INSET,
        wh - 2 * WELL_INSET,
    );
    *y += two_rows;
    ColorBlock {
        prev,
        next,
        name,
        swatches,
        eyedropper,
        current,
        spectrum,
        spectrum_well,
    }
}

pub(super) fn flyout_layout(t: Tool) -> FlyoutLayout {
    let mut y = FLYOUT_PAD;
    let mut separators = Vec::new();
    let step = (t == Tool::Step).then(|| step_panel(&mut y, &mut separators));
    let looks = (t == Tool::Highlight).then(|| tile_grid(&mut y, LOOK_TILE_H));
    let mut sliders = Vec::new();
    for (i, s) in Slider::for_tool(t).iter().enumerate() {
        if i > 0 {
            y += ROW_GAP;
        }
        sliders.push((*s, (FLYOUT_PAD, y, FLYOUT_W - 2 * FLYOUT_PAD, ROW_H)));
        y += ROW_H;
    }
    let colors = has_colors(t).then(|| {
        // A change of topic above the palette (slider rows or Highlight's
        // look tiles) gets the 20 px gap and its line, as in Step's panel.
        if !sliders.is_empty() || looks.is_some() {
            separators.push(y + TOPIC_GAP / 2);
            y += TOPIC_GAP;
        }
        color_block(&mut y)
    });
    FlyoutLayout {
        w: FLYOUT_W,
        h: y + FLYOUT_PAD,
        sliders,
        colors,
        step,
        looks,
        separators,
    }
}

/// `r` moved by `by`.
pub(super) fn shifted((x, y, w, h): Rect4, by: (i32, i32)) -> Rect4 {
    (x + by.0, y + by.1, w, h)
}

/// The sample stroke card (Brandon 2026-11-29, thickness preview "B"):
/// while a slider that shapes the line is hovered or dragged, a card of
/// glass beside the flyout shows the tool's own mark at its true width,
/// colour and opacity, drawn by the painter as the picture's ink is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct SampleCard {
    /// Where it sits, in chrome space.
    pub rect: Rect4,
    pub tool: Tool,
    pub stroke: Stroke,
    /// Marker's opacity.
    pub opacity: u8,
}

/// Whether `s` on `t`'s flyout shapes a line the card can show as it will
/// be drawn: the width (and Marker's opacity) of a freehand or shape tool.
pub(super) fn shows_sample(t: Tool, s: Slider) -> bool {
    matches!(
        t,
        Tool::Pen | Tool::Marker | Tool::Line | Tool::Arrow | Tool::Rectangle | Tool::Ellipse
    ) && matches!(s, Slider::Width | Slider::Opacity)
}

/// Between the card and what it stands beside.
const CARD_GAP: i32 = 10;
/// The card's room around its mark, and its least size.
pub(super) const CARD_PAD: i32 = 14;
const CARD_MIN: (i32, i32) = (150, 56);

/// The width `t` draws its line at with `stroke` (Marker at `opacity`), in
/// picture pixels: read from the mark the tool makes, so it is the
/// painter's own (Marker's is wider than its Size).
pub(super) fn mark_width(t: Tool, stroke: Stroke, opacity: u8) -> f32 {
    use flashrail_core::markup::{Annotation, AnnotationKind, Point2};
    if t != Tool::Marker {
        return stroke.thickness;
    }
    match Annotation::marker(stroke, Point2::new(0.0, 0.0), opacity).kind {
        AnnotationKind::Marker { stroke, .. } => stroke.thickness,
        _ => stroke.thickness,
    }
}

/// The mark `card` shows, in the device rectangle `(x, y, w, h)` inside
/// its room, `k` device pixels a chrome pixel: the tool's own mark at its
/// true width, colour and opacity (a gentle S for the freehand tools, a
/// slope for Line, an arrow, a rectangle, an ellipse).
pub(super) fn sample_mark(
    card: &SampleCard,
    (x, y, w, h): (f32, f32, f32, f32),
    k: f32,
) -> flashrail_core::markup::Annotation {
    use flashrail_core::markup::{Annotation, Point2};
    let line = mark_width(card.tool, card.stroke, card.opacity);
    let (s, op) = (card.stroke, card.opacity);
    let cy = y + h / 2.0;
    // The line's round ends reach half its width past its points.
    let (x0, x1) = (x + line / 2.0, x + w - line / 2.0);
    let amp = ((h - line) / 2.0).clamp(0.0, 8.0 * k);
    let mut mark = match card.tool {
        Tool::Pen | Tool::Marker => {
            let start = Point2::new(x0, cy);
            let mut m = if card.tool == Tool::Marker {
                Annotation::marker(s, start, op)
            } else {
                Annotation::pen(s, start)
            };
            for i in 1..=24 {
                let t = i as f32 / 24.0;
                m.extend(Point2::new(
                    x0 + (x1 - x0) * t,
                    cy - amp * (t * std::f32::consts::TAU).sin(),
                ));
            }
            return m;
        }
        Tool::Line => {
            let mut m = Annotation::line(s, Point2::new(x0, cy + amp));
            m.extend(Point2::new(x1, cy - amp));
            return m;
        }
        Tool::Arrow => Annotation::arrow(s, Point2::new(x0, cy)),
        Tool::Rectangle => Annotation::rectangle(s, Point2::new(x0, y + line / 2.0)),
        _ => Annotation::ellipse(s, Point2::new(x0, y + line / 2.0)),
    };
    mark.extend(match card.tool {
        Tool::Arrow => Point2::new(x1, cy),
        _ => Point2::new(x1, y + h - line / 2.0),
    });
    mark
}

/// How tall `t`'s sample mark is for a line `line` wide (any unit): the
/// freehand tools and Line a gentle S or slope of 8 either way; Arrow its
/// head (as the painter draws it: reaching six strokes, at least 12, its
/// barbs 0.45 of that either side); Rectangle and Ellipse a shape with
/// room inside.
pub(super) fn mark_height(t: Tool, line: f32) -> f32 {
    match t {
        Tool::Arrow => line.max(0.9 * (6.0 * line).max(12.0)),
        Tool::Rectangle | Tool::Ellipse => 2.0 * line + 18.0,
        _ => line + 16.0,
    }
}

/// The card's size for a mark `mark` logical pixels tall: its room around
/// it, a little wider than tall.
pub(super) fn card_size(mark: f32) -> (i32, i32) {
    let h = CARD_MIN.1.max(mark.ceil() as i32 + 2 * CARD_PAD);
    (CARD_MIN.0.max(h + 60), h)
}

/// Where the card of `size` goes: beside the `flyout` on its far side from
/// the tool `column` (the side it hangs toward, `on_right`), level with the
/// slider `row` (chrome space), kept in `bounds`. With no room there it
/// goes past the column on the other side; with no room there either (an
/// editor window round a small picture), just above or below the flyout,
/// flush with it; and with no room anywhere there is no card. It never
/// covers the flyout or the column, nor leaves the screen.
pub(super) fn sample_card_rect(
    flyout: Rect4,
    on_right: bool,
    column: Rect4,
    row: Rect4,
    size: (i32, i32),
    bounds: Rect4,
) -> Option<Rect4> {
    let (w, h) = size;
    let (left, right, top, bottom) = (bounds.0, bounds.0 + bounds.2, bounds.1, bounds.1 + bounds.3);
    let level = (row.1 + row.3 / 2 - h / 2).clamp(top, (bottom - h).max(top));
    let past_flyout = if on_right {
        flyout.0 + flyout.2 + CARD_GAP
    } else {
        flyout.0 - CARD_GAP - w
    };
    let past_column = if on_right {
        column.0 - CARD_GAP - w
    } else {
        column.0 + column.2 + CARD_GAP
    };
    let flush = if on_right {
        flyout.0
    } else {
        flyout.0 + flyout.2 - w
    };
    let overlaps = |a: Rect4, b: Rect4| {
        a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
    };
    let fits = |r: Rect4| {
        r.0 >= left
            && r.0 + r.2 <= right
            && r.1 >= top
            && r.1 + r.3 <= bottom
            && !overlaps(r, flyout)
            && !overlaps(r, column)
    };
    [
        (past_flyout, level),
        (past_column, level),
        (flush, flyout.1 - CARD_GAP - h),
        (flush, flyout.1 + flyout.3 + CARD_GAP),
    ]
    .into_iter()
    .map(|(x, y)| (x, y, w, h))
    .find(|&r| fits(r))
}

/// Ease-out cubic: quick out of the column, settling into place.
pub(super) fn ease_out(t: f32) -> f32 {
    let rest = 1.0 - t.clamp(0.0, 1.0);
    1.0 - rest.powi(3)
}

/// Step shape tile `i`'s number: its place, but the pill shows 12, since
/// with one digit it is a plain round.
pub(super) fn step_tile_number(i: usize) -> u32 {
    if StepShape::ALL[i] == StepShape::Pill {
        12
    } else {
        i as u32 + 1
    }
}

/// The tool a session opens on: the one the last session ended on, when
/// this session has it and it may open a session (Crop never does), else
/// the Pen.
pub(super) fn opening_tool(settings: &Screenshot, set: ToolSet) -> Tool {
    let last = settings.opening_tool();
    Tool::ALL
        .into_iter()
        .find(|&t| t.can_open_with() && set.has(t) && t == last)
        .unwrap_or(Tool::Pen)
}

/// `t`'s saved color and width as the stroke it draws with. The color may
/// be off every palette (the spectrum and the eyedropper pick anything);
/// the flyout then rings the current-color chip instead of a swatch.
pub(super) fn tool_stroke(settings: &Screenshot, t: Tool) -> Stroke {
    // Step paints one part of its marker at a time and opens on the part
    // that wears its main color.
    let color = if t == Tool::Step {
        step_look(settings).accent()
    } else {
        saved_color(settings, t)
    };
    Stroke {
        color,
        thickness: Slider::Width.usable(settings.tool_style(t).thickness),
    }
}

/// `t`'s saved color, opaque. Pure red was every tool's default before
/// there were palettes; saved that way, it opens as the first palette's
/// red, as it always has.
pub(super) fn saved_color(settings: &Screenshot, t: Tool) -> Color {
    let saved = Color::from_argb(settings.tool_style(t).color_argb).with_alpha(0xFF);
    if saved == Color::new_opaque(255, 0, 0) {
        Palettes::ALL[0].colors[0]
    } else {
        saved
    }
}

/// The next step marker's look: the saved one, or a plain disc in the Step
/// tool's color until a look is picked.
pub(super) fn step_look(settings: &Screenshot) -> StepLook {
    settings
        .capture
        .step_look
        .unwrap_or_else(|| StepLook::recipe(StepShape::Disc, saved_color(settings, Tool::Step)))
}

/// The spectrum's color at `(u, v)`, each 0 to 1 and clamped: the hues run
/// across, light at the top through full color to dark at the foot; the
/// last strip goes from white down to black.
pub(super) fn spectrum_color(u: f32, v: f32) -> Color {
    let (u, v) = (u.clamp(0.0, 1.0), v.clamp(0.0, 1.0));
    if u < SPECTRUM_HUES {
        return hsl(u / SPECTRUM_HUES * 360.0, 1.0, 0.92 - v * 0.80);
    }
    let gray = ((1.0 - v) * 255.0).round() as u8;
    Color::new_opaque(gray, gray, gray)
}

/// Hue in degrees, saturation and lightness 0 to 1, as an opaque color.
fn hsl(hue: f32, sat: f32, light: f32) -> Color {
    let chroma = (1.0 - (2.0 * light - 1.0).abs()) * sat;
    let sector = hue.rem_euclid(360.0) / 60.0;
    let second = chroma * (1.0 - (sector % 2.0 - 1.0).abs());
    let order = [
        (chroma, second, 0.0),
        (second, chroma, 0.0),
        (0.0, chroma, second),
        (0.0, second, chroma),
        (second, 0.0, chroma),
        (chroma, 0.0, second),
    ];
    let (r, g, b) = order[(sector as usize).min(5)];
    let lift = light - chroma / 2.0;
    let byte = |c: f32| ((c + lift).clamp(0.0, 1.0) * 255.0).round() as u8;
    Color::new_opaque(byte(r), byte(g), byte(b))
}

/// `c` as hue in whole degrees, saturation and lightness in whole percent.
pub(super) fn to_hsl(c: Color) -> (u32, u32, u32) {
    let [r, g, b] = [c.r, c.g, c.b].map(|v| f32::from(v) / 255.0);
    let (hi, lo) = (r.max(g).max(b), r.min(g).min(b));
    let light = (hi + lo) / 2.0;
    let spread = hi - lo;
    let percent = |v: f32| (v * 100.0).round() as u32;
    if spread < 1e-6 {
        return (0, 0, percent(light));
    }
    let sat = spread / (1.0 - (2.0 * light - 1.0).abs());
    let sector = if hi == r {
        ((g - b) / spread).rem_euclid(6.0)
    } else if hi == g {
        (b - r) / spread + 2.0
    } else {
        (r - g) / spread + 4.0
    };
    (
        (sector * 60.0).round() as u32 % 360,
        percent(sat).min(100),
        percent(light),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sample_card_sits_past_the_flyout_and_flips_past_the_column_at_an_edge() {
        let bounds = (0, 0, 1920, 1080);
        let column = (100, 200, 52, 500);
        let flyout = (158, 260, FLYOUT_W, 300);
        let row = (170, 280, 232, 30);
        let size = card_size(mark_height(Tool::Pen, 6.0));
        let overlaps = |a: Rect4, b: Rect4| {
            a.0 < b.0 + b.2 && b.0 < a.0 + a.2 && a.1 < b.1 + b.3 && b.1 < a.1 + a.3
        };
        let inside = |a: Rect4| {
            a.0 >= bounds.0
                && a.1 >= bounds.1
                && a.0 + a.2 <= bounds.0 + bounds.2
                && a.1 + a.3 <= bounds.1 + bounds.3
        };
        // Room on the far side: just past the flyout, level with the row.
        let r = sample_card_rect(flyout, true, column, row, size, bounds).unwrap();
        assert_eq!(r.0, flyout.0 + flyout.2 + CARD_GAP);
        assert_eq!(r.1 + r.3 / 2, row.1 + row.3 / 2);
        // The flyout at the screen's right edge: past the column instead.
        let at_edge = (1920 - FLYOUT_W - 4, 260, FLYOUT_W, 300);
        let column_r = (at_edge.0 - FLYOUT_GAP - 52, 200, 52, 500);
        let r = sample_card_rect(at_edge, true, column_r, row, size, bounds).unwrap();
        assert_eq!(r.0 + r.2 + CARD_GAP, column_r.0);
        // Hanging left, near the left edge: past the column to its right.
        let left = (4, 260, FLYOUT_W, 300);
        let column_l = (left.0 + FLYOUT_W + FLYOUT_GAP, 200, 52, 500);
        let r = sample_card_rect(left, false, column_l, row, size, bounds).unwrap();
        assert_eq!(r.0, column_l.0 + column_l.2 + CARD_GAP);
        // Never over the flyout or the column, always on the screen, even
        // for a row at the screen's foot and a big card.
        for (f, on_right, c) in [
            (flyout, true, column),
            (at_edge, true, column_r),
            (left, false, column_l),
        ] {
            for row in [(f.0 + 12, 1060, 232, 30), (f.0 + 12, 2, 232, 30)] {
                let r = sample_card_rect(
                    f,
                    on_right,
                    c,
                    row,
                    card_size(mark_height(Tool::Arrow, 24.0)),
                    bounds,
                );
                assert!(
                    r.is_none_or(|r| !overlaps(r, f) && !overlaps(r, c) && inside(r)),
                    "{r:?} beside {f:?} and {c:?}"
                );
            }
        }
        // The editor window round a 100 px picture: the window is the picture
        // and the tools' room (14 + 42 + 6 + 256 + 14 past it), so neither
        // side has room. The card goes above or below the flyout, or there is
        // none; it never lands on the flyout or the column.
        let pic_w = 100;
        for tools_right in [true, false] {
            for (tool, size) in [(Tool::Pen, 4.0f32), (Tool::Marker, 24.0)] {
                for flyout_h in [300, 600] {
                    let win = (
                        0,
                        0,
                        14 + pic_w + 14 + 42 + 6 + FLYOUT_W + 14,
                        flyout_h.max(260) + 40,
                    );
                    let (column, f) = if tools_right {
                        (
                            (14 + pic_w + 14, 20, 42, 400),
                            (14 + pic_w + 14 + 42 + 6, 20, FLYOUT_W, flyout_h),
                        )
                    } else {
                        (
                            (14 + FLYOUT_W + 6, 20, 42, 400),
                            (14, 20, FLYOUT_W, flyout_h),
                        )
                    };
                    let line = mark_width(
                        tool,
                        Stroke {
                            color: Color::new_opaque(255, 0, 0),
                            thickness: size,
                        },
                        128,
                    );
                    let card = card_size(mark_height(tool, line));
                    let row = (f.0 + 12, f.1 + 12, 232, 30);
                    let inside_win = |a: Rect4| {
                        a.0 >= win.0
                            && a.1 >= win.1
                            && a.0 + a.2 <= win.0 + win.2
                            && a.1 + a.3 <= win.1 + win.3
                    };
                    if let Some(r) = sample_card_rect(f, tools_right, column, row, card, win) {
                        assert!(
                            !overlaps(r, f) && !overlaps(r, column) && inside_win(r),
                            "{r:?} beside {f:?} and {column:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn the_card_shows_only_for_sliders_that_shape_a_line_and_grows_with_it() {
        assert!(
            shows_sample(Tool::Pen, Slider::Width) && shows_sample(Tool::Marker, Slider::Opacity)
        );
        assert!(
            shows_sample(Tool::Arrow, Slider::Width) && shows_sample(Tool::Ellipse, Slider::Width)
        );
        assert!(
            !shows_sample(Tool::Text, Slider::TextSize)
                && !shows_sample(Tool::Pixelate, Slider::BlockSize)
        );
        assert!(
            !shows_sample(Tool::Magnify, Slider::Width)
                && !shows_sample(Tool::Magnify, Slider::Zoom)
        );
        let (small, big) = (
            card_size(mark_height(Tool::Pen, 2.0)),
            card_size(mark_height(Tool::Pen, 60.0)),
        );
        assert!(big.1 > small.1 && big.1 >= 60 + 2 * CARD_PAD);
        // Marker draws wider than its Size: the card is sized for what is drawn.
        let s = Stroke {
            color: Color::new_opaque(255, 0, 0),
            thickness: 4.0,
        };
        assert!(
            mark_width(Tool::Marker, s, 128) > s.thickness
                && mark_width(Tool::Pen, s, 255) == s.thickness
        );
    }
    use flashrail_core::preferences::ToolStyle;

    fn inside(r: Rect4, l: &FlyoutLayout) -> bool {
        r.0 >= 0 && r.1 >= 0 && r.0 + r.2 <= l.w && r.1 + r.3 <= l.h
    }

    #[test]
    fn saved_values_are_rounded_or_replaced() {
        let w = Slider::Width;
        assert_eq!(w.usable(9.0), 9.0);
        assert_eq!(w.usable(6.4), 6.0);
        assert_eq!(w.usable(24.0), 24.0);
        for broken in [0.0, 99.0, f32::NAN, f32::INFINITY] {
            assert_eq!(w.usable(broken), 4.0, "{broken}");
        }
        assert_eq!(Slider::TextSize.usable(500.0), 28.0);
        assert_eq!(Slider::BlockSize.usable(0.0), 10.0);
        assert_eq!(Slider::Zoom.usable(9.0), 2.0);
        for s in [
            Slider::Width,
            Slider::Opacity,
            Slider::TextSize,
            Slider::BlockSize,
            Slider::Zoom,
        ] {
            let (lo, hi) = s.range();
            assert!(
                (lo..=hi).contains(&s.fallback()),
                "{s:?} falls back inside its own range"
            );
        }
    }

    #[test]
    fn readouts_say_what_the_value_means() {
        assert_eq!(Slider::Zoom.readout(3.0), "3x");
        assert_eq!(Slider::Width.readout(6.4), "6 px");
        assert_eq!(Slider::Opacity.readout(255.0), "100%");
        assert_eq!(Slider::Opacity.readout(128.0), "50%");
    }

    #[test]
    fn every_flyout_holds_what_its_tool_uses_and_all_of_it_fits() {
        for t in Tool::ALL.into_iter().filter(|t| has_flyout(*t)) {
            let l = flyout_layout(t);
            assert!(
                !l.sliders.is_empty() || l.colors.is_some(),
                "{t:?} has an empty flyout"
            );
            assert_eq!(l.colors.is_some(), has_colors(t), "{t:?}");
            for (_, r) in &l.sliders {
                assert!(inside(*r, &l), "{t:?} {r:?}");
            }
            // The knob (7 px either side of the track's ends) clears both
            // the label and the widest readout.
            for (s, r) in &l.sliders {
                let track = slider_track(*r);
                let w = |words: &str| {
                    crate::ui::capture::text_ui::width(words, label_style().tabular()).ceil() as i32
                };
                let (lo, hi) = s.range();
                let widest = w(&s.readout(lo)).max(w(&s.readout(hi)));
                assert!(
                    r.0 + w(s.label()) + 7 < track.0,
                    "{t:?} {s:?}: the label meets the knob"
                );
                assert!(
                    track.0 + track.2 + 7 < r.0 + r.2 - widest,
                    "{t:?} {s:?}: the readout meets the knob"
                );
            }
            let Some(c) = l.colors else { continue };
            for r in [c.prev, c.next, c.name, c.eyedropper, c.current, c.spectrum]
                .iter()
                .chain(&c.swatches)
            {
                assert!(inside(*r, &l), "{t:?} {r:?}");
            }
            let lowest_swatch = c.swatches.iter().map(|r| r.1 + r.3).max().unwrap();
            assert!(
                c.eyedropper.1 > lowest_swatch,
                "{t:?}: the any-color row is under the swatches"
            );
            assert!(
                c.current.1 >= c.eyedropper.1 + c.eyedropper.3,
                "{t:?}: current under the eyedropper"
            );
            assert!(
                c.spectrum_well.0 >= c.eyedropper.0 + c.eyedropper.2,
                "{t:?}: spectrum beside them"
            );
            assert_eq!(
                c.spectrum_well.0 + c.spectrum_well.2,
                c.swatches[7].0 + c.swatches[7].2,
                "{t:?}: its well ends with the grid"
            );
            assert_eq!(
                (c.spectrum_well.1, c.spectrum_well.1 + c.spectrum_well.3),
                (c.eyedropper.1, c.current.1 + c.current.3),
                "{t:?}: as tall as the column beside it"
            );
            let w = c.spectrum_well;
            assert_eq!(
                c.spectrum,
                (
                    w.0 + WELL_INSET,
                    w.1 + WELL_INSET,
                    w.2 - 2 * WELL_INSET,
                    w.3 - 2 * WELL_INSET
                ),
                "{t:?}: the colors inside the well"
            );
        }
        assert!(
            flyout_layout(Tool::Step).sliders.is_empty()
                && flyout_layout(Tool::Step).colors.is_some()
        );
        assert!(flyout_layout(Tool::Pixelate).colors.is_none());
        assert_eq!(
            Slider::for_tool(Tool::Marker),
            &[Slider::Width, Slider::Opacity]
        );
    }

    #[test]
    fn only_tools_with_something_to_set_have_a_flyout() {
        assert!(!has_flyout(Tool::Spotlight) && !has_flyout(Tool::Crop));
        assert!(has_flyout(Tool::Magnify) && has_flyout(Tool::Pen) && has_flyout(Tool::Pixelate));
    }

    #[test]
    fn step_shows_its_looks_parts_and_shadow_before_its_colors() {
        let l = flyout_layout(Tool::Step);
        let p = l.step.expect("Step has its own panel");
        let within = |(x, y, w, h): Rect4| {
            x >= FLYOUT_PAD
                && x + w <= l.w - FLYOUT_PAD
                && y >= FLYOUT_PAD
                && y + h <= l.h - FLYOUT_PAD
        };
        for r in p.tiles.iter().chain(&p.parts).chain([&p.shadow]) {
            assert!(within(*r), "{r:?}");
        }
        for (i, a) in p.tiles.iter().enumerate() {
            for b in &p.tiles[i + 1..] {
                assert!(
                    a.0 + a.2 <= b.0 || b.0 + b.2 <= a.0 || a.1 + a.3 <= b.1 || b.1 + b.3 <= a.1,
                    "tiles touch"
                );
            }
            // The biggest marker fits its tile.
            let look = StepLook::recipe(StepShape::ALL[i], Color::RED);
            let (x0, y0, x1, y1) = flashrail_core::markup::step::extent(step_tile_number(i), &look);
            assert!(
                (x1 - x0) as i32 + 4 <= a.2 && (y1 - y0) as i32 + 4 <= a.3,
                "{:?} fits",
                look.shape
            );
        }
        let colors = l.colors.expect("and its colors");
        assert!(
            p.shadow.1 + p.shadow.3 < colors.prev.1,
            "the colors come after"
        );
        // Tiles, then Shadow, then the parts, then 8 px into the colors; a
        // 20 px gap with its line on the middle row between the first three.
        let tiles_end = p.tiles.iter().map(|r| r.1 + r.3).max().unwrap();
        assert_eq!(p.shadow.1 - tiles_end, TOPIC_GAP);
        assert_eq!(p.parts_well.1 - (p.shadow.1 + p.shadow.3), TOPIC_GAP);
        assert_eq!(colors.prev.1 - (p.parts_well.1 + p.parts_well.3), 8);
        assert_eq!(l.separators, [tiles_end + 10, p.shadow.1 + p.shadow.3 + 10]);
        // The other flyouts: the slider rows, 20 px and a line, then the palette.
        let pen = flyout_layout(Tool::Marker);
        let last = pen.sliders.last().unwrap().1;
        assert_eq!(pen.colors.unwrap().prev.1 - (last.1 + last.3), TOPIC_GAP);
        assert_eq!(pen.separators, [last.1 + last.3 + 10]);
        // Highlight: its look tiles, 20 px and a line, then the palette.
        let hl = flyout_layout(Tool::Highlight);
        let tiles_end = hl.looks.unwrap().iter().map(|r| r.1 + r.3).max().unwrap();
        assert_eq!(hl.colors.unwrap().prev.1 - tiles_end, TOPIC_GAP);
        assert_eq!(hl.separators, [tiles_end + 10]);
        assert!(l.h <= 520, "short enough for a small screen: {}", l.h);
        // The swatches fill the inside, 8 px apart: a picked ring (3.5 px
        // out) leaves 4.5 px of glass clear against each neighbour's ring.
        assert_eq!(
            colors.swatches[1].0 - (colors.swatches[0].0 + colors.swatches[0].2),
            8
        );
        assert_eq!(colors.swatches[0].0, FLYOUT_PAD);
        assert_eq!(
            colors.swatches[7].0 + colors.swatches[7].2,
            FLYOUT_W - FLYOUT_PAD
        );
        // Each part segment holds its dot and its word with 4 px to spare
        // each side, and the segments fill their well 3 px in, side by side.
        for (i, r) in p.parts.iter().enumerate() {
            let label = flashrail_core::markup::StepPart::ALL[i].label();
            let words = crate::ui::capture::text_ui::width(label, label_style()).ceil() as i32;
            assert!(
                PART_DOT + PART_DOT_GAP + words + 8 <= r.2,
                "{label} spills: {words} in {}",
                r.2
            );
            assert_eq!(r.1, p.parts_well.1 + 3, "{label}");
            assert_eq!(r.3, p.parts_well.3 - 6, "{label}");
        }
        assert_eq!(p.parts[0].0, p.parts_well.0 + 3);
        assert_eq!(
            p.parts[1].0,
            p.parts[0].0 + p.parts[0].2,
            "no gap between segments"
        );
        assert!(p.parts[2].0 + p.parts[2].2 <= p.parts_well.0 + p.parts_well.2 - 3);
        // The switch sits in its row, against its right end.
        let sw = shadow_switch(p.shadow);
        assert_eq!((sw.2, sw.3), (38, 22));
        assert_eq!(sw.0 + sw.2, p.shadow.0 + p.shadow.2);
        assert!(sw.1 >= p.shadow.1 && sw.1 + sw.3 <= p.shadow.1 + p.shadow.3);
        assert!(flyout_layout(Tool::Pen).step.is_none());
        let highlight = flyout_layout(Tool::Highlight);
        assert!(highlight
            .looks
            .is_some_and(|t| t.iter().all(|r| inside(*r, &highlight))));
    }

    #[test]
    fn a_tool_opens_in_its_own_color_and_width() {
        let mut s = Screenshot::default();
        let blue = Color::new_opaque(0, 100, 255);
        s.set_tool_style(
            Tool::Arrow,
            ToolStyle {
                color_argb: blue.to_argb(),
                thickness: 7.0,
            },
        );
        let arrow = tool_stroke(&s, Tool::Arrow);
        assert_eq!((arrow.color, arrow.thickness), (blue, 7.0));
        assert_eq!(
            tool_stroke(&s, Tool::Marker).thickness,
            16.0,
            "the marker keeps its own default"
        );
        // Pure red from before the palettes opens as the first palette's red.
        let red = Color::new_opaque(255, 0, 0);
        s.set_tool_style(
            Tool::Pen,
            ToolStyle {
                color_argb: red.to_argb(),
                thickness: 3.0,
            },
        );
        assert_eq!(tool_stroke(&s, Tool::Pen).color, Palettes::ALL[0].colors[0]);
        // Any other color is kept, off every palette or not.
        let teal = Color::new_opaque(18, 140, 126);
        s.set_tool_style(
            Tool::Pen,
            ToolStyle {
                color_argb: teal.to_argb(),
                thickness: 3.0,
            },
        );
        assert_eq!(tool_stroke(&s, Tool::Pen).color, teal);
    }

    #[test]
    fn a_session_never_opens_on_a_tool_it_does_not_show() {
        let mut s = Screenshot::default();
        s.capture.last_tool = "Marker".into();
        assert_eq!(opening_tool(&s, ToolSet::Editor), Tool::Marker);
        s.capture.last_tool = String::new();
        assert_eq!(
            opening_tool(&s, ToolSet::Editor),
            Tool::Pen,
            "the factory tool reads as the Pen"
        );
        s.capture.last_tool = "Magnify".into();
        assert_eq!(
            opening_tool(&s, ToolSet::Video),
            Tool::Pen,
            "a video frame has no lens"
        );
        assert_eq!(opening_tool(&s, ToolSet::Editor), Tool::Magnify);
        s.capture.last_tool = "Crop".into();
        assert_eq!(
            opening_tool(&s, ToolSet::Editor),
            Tool::Pen,
            "Crop never opens a session"
        );
    }

    #[test]
    fn the_spectrum_runs_through_the_hues_and_ends_in_grays() {
        let mid = (0.92 - 0.5) / 0.80;
        assert_eq!(
            spectrum_color(0.0, mid),
            Color::new_opaque(255, 0, 0),
            "full red halfway down the left"
        );
        let green = spectrum_color(SPECTRUM_HUES / 3.0, mid);
        assert!(green.g > 250 && green.r < 5 && green.b < 5, "{green:?}");
        let blue = spectrum_color(SPECTRUM_HUES * 2.0 / 3.0, mid);
        assert!(blue.b > 250 && blue.r < 5 && blue.g < 5, "{blue:?}");
        let (top, foot) = (spectrum_color(0.0, 0.0), spectrum_color(0.0, 1.0));
        assert!(top.g > 200 && foot.r < 70, "{top:?} {foot:?}");
        assert_eq!(spectrum_color(1.0, 0.0), Color::new_opaque(255, 255, 255));
        assert_eq!(spectrum_color(1.0, 1.0), Color::new_opaque(0, 0, 0));
        assert_eq!(
            spectrum_color(-1.0, 5.0),
            spectrum_color(0.0, 1.0),
            "clamped, never wrapped"
        );
    }

    #[test]
    fn colors_read_out_in_hsl() {
        assert_eq!(to_hsl(Color::new_opaque(255, 0, 0)), (0, 100, 50));
        assert_eq!(to_hsl(Color::new_opaque(0, 255, 0)), (120, 100, 50));
        assert_eq!(to_hsl(Color::new_opaque(0, 0, 255)), (240, 100, 50));
        assert_eq!(to_hsl(Color::new_opaque(128, 128, 128)), (0, 0, 50));
        assert_eq!(to_hsl(Color::new_opaque(255, 255, 255)), (0, 0, 100));
        let (h, s, l) = to_hsl(Color::new_opaque(0x3A, 0x7B, 0xD5));
        assert!(
            (214..=215).contains(&h) && (64..=66).contains(&s) && (52..=54).contains(&l),
            "{h} {s} {l}"
        );
    }

    #[test]
    fn the_slide_out_finishes_and_starts_quickly() {
        assert_eq!(ease_out(0.0), 0.0);
        assert_eq!(ease_out(1.0), 1.0);
        assert_eq!(ease_out(2.0), 1.0);
        assert!(
            ease_out(0.25) > 0.5,
            "most of the way out in the first quarter"
        );
    }
}
