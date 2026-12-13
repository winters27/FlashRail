//! The widget row under the launcher's search field: its geometry on Raycast's twelve-unit grid,
//! and the tile every card shares. Flashrail's own cards are in `own`, the templates an
//! extension's widget draws in are in `templates`.
//!
//! A tile reads as part of the search field's glass: no line between them, no edge at rest, a
//! face one step lighter than the window. In it a picture in colour says at a glance what two
//! tight levels of text then say exactly.

mod own;
mod playing;
mod templates;

pub use own::{built_in, cities_across, hours_across, offset_words, Feeds, CARD_GLYPH};
pub(crate) use own::{days, hours, minute_there};
pub use own::clock_shows_face;
pub(crate) use playing::now_playing;
pub use playing::{buttons_across, cover_picture, sample_track, OnPress, Playing};
pub use templates::{
    arc_points, columns_across, extension, gauges_across, ring_arc, row_columns_across,
    spark_points, Shown, CARD_BAR, CARD_ITEM_ICON, CARD_SPARK,
};

use flashrail_core::preferences::RowCard;
use gpui_kit::{
    div, hsla, prelude::*, px, AnyElement, Div, FontWeight, Hsla, SharedString, Stateful,
};

use crate::ui::launcher::{RowColours, LIST_INSET};

/// A tile's height.
pub const CARD_ROW_HEIGHT: f32 = 60.0;
/// The space between two tiles.
pub const CARD_GAP: f32 = 8.0;
/// The space between the search row and the tiles: none, they share its glass.
pub const CARD_ROW_TOP: f32 = 0.0;
/// What the row takes from the list when it shows. The list's own top inset keeps the gap
/// below the tiles.
pub const ROW_BAND: f32 = CARD_ROW_TOP + CARD_ROW_HEIGHT;
/// A tile's corners (`--widget-card-radius`).
pub const WIDGET_CARD_RADIUS: f32 = 12.0;
/// A tile's content inset from its sides.
pub const CARD_PAD: f32 = 12.0;
/// A tile's main reading: the time, the temperature.
pub const CARD_READING_SIZE: f32 = 24.0;
/// A tile's label under the reading, and its lines on the right.
pub const CARD_LABEL_SIZE: f32 = 12.0;
/// A column's reading in a tile of columns (the world clock's cities).
pub const CARD_COLUMN_SIZE: f32 = 15.0;
/// A clock's face, and a ring: the picture a whole tile is read from.
pub const CARD_FACE: f32 = 40.0;
/// A widget's own picture, and a list item's.
pub const CARD_PICTURE: f32 = 28.0;
/// The space between a picture and its words.
const PICTURE_GAP: f32 = 10.0;
/// The hairline between two parts of a tile.
const RULE: f32 = 36.0;
/// The space between a tile's two lines, and between a glyph and its words.
pub const CARD_LINE_GAP: f32 = 2.0;

/// How far the grip in a gap between two tiles reaches into each, for the pointer.
pub const GRIP_REACH: f32 = 6.0;
/// The line the grip shows under the pointer and while it is dragged.
pub const GRIP_LENGTH: f32 = 24.0;
pub const GRIP_WIDTH: f32 = 2.0;
/// The grip's line under the pointer, and while it is held.
pub const GRIP_HOVER: f32 = 0.5;
pub const GRIP_HELD: f32 = 0.9;

/// One unit's width plus a gap, across a row `width` wide whose cards take `whole` units: how far
/// the pointer moves to give a card one more unit.
pub fn unit_across(width: f32, whole: f32) -> f32 {
    let whole = whole.max(1.0);
    (width - (whole - 1.0) * CARD_GAP) / whole + CARD_GAP
}

/// Where each card of `units` sits across a row `width` wide: its left edge and its width. A card
/// of `u` units spans `u` columns and the `u - 1` gaps between them, and the cards together fill
/// the row whatever they add up to, so cards of any widths line up with each other and with the
/// list's slab, and a card left out (its extension gone) leaves no hole.
pub fn spans(width: f32, units: &[f32]) -> Vec<(f32, f32)> {
    let whole: f32 = units.iter().sum::<f32>().max(1.0);
    let column = unit_across(width, whole) - CARD_GAP;
    let mut at = 0.0;
    units
        .iter()
        .map(|units| {
            let units = *units;
            let across = units * column + (units - 1.0) * CARD_GAP;
            let span = (at, across);
            at += across + CARD_GAP;
            span
        })
        .collect()
}

/// The inks of a tile: its face, its face under the pointer, the ring of the focused tile, and
/// its two text levels.
#[derive(Clone, Copy, Debug)]
pub struct CardInks {
    pub face: Hsla,
    pub hover: Hsla,
    pub ring: Hsla,
    pub text: Hsla,
    pub meta: Hsla,
    /// The tile is light, so a picture on it is drawn in its deeper colours.
    pub light: bool,
}

/// A theme's tile inks: Spectral's lifted graphite face and a crisp ring in its text ink; the
/// other themes' frosted face with their accent ring.
pub fn inks(colours: &RowColours) -> CardInks {
    let lifted = |face: Hsla, by: f32| Hsla {
        l: (face.l + by).min(1.0),
        ..face
    };
    match colours.spectral {
        Some(s) => CardInks {
            face: s.elevated,
            hover: lifted(s.elevated, 0.03),
            ring: colours.text.opacity(0.85),
            text: colours.text,
            meta: colours.meta,
            light: colours.light,
        },
        None if colours.light => CardInks {
            face: hsla(0.0, 0.0, 1.0, 0.74),
            hover: hsla(0.0, 0.0, 1.0, 0.86),
            ring: colours.accent_bright.opacity(0.85),
            text: colours.text,
            meta: colours.meta,
            light: colours.light,
        },
        None => CardInks {
            face: hsla(0.0, 0.0, 1.0, 0.065),
            hover: hsla(0.0, 0.0, 1.0, 0.1),
            ring: colours.accent.opacity(0.85),
            text: colours.text,
            meta: colours.meta,
            light: colours.light,
        },
    }
}

/// A tile's corner inside a window whose corner is `window`: concentric with it across the
/// row's inset, so the gap around a tile's corner is as wide as along its sides.
pub fn tile_radius(window: f32) -> f32 {
    (window - LIST_INSET).max(4.0)
}

/// The tile: its face and corners, an edge that is clear until it is focused, and its content
/// centred between its sides.
pub fn surface(inks: &CardInks, lit: bool) -> Div {
    div()
        .h(px(CARD_ROW_HEIGHT))
        .flex_none()
        .rounded(px(WIDGET_CARD_RADIUS))
        .bg(if lit { inks.hover } else { inks.face })
        .border_1()
        .border_color(gpui_kit::transparent_black())
        .px(px(CARD_PAD))
        .overflow_hidden()
        .flex()
        .items_center()
}

fn line(size: f32, weight: FontWeight, ink: Hsla, words: impl Into<SharedString>) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(size))
        .font_weight(weight)
        .text_color(ink)
        .child(words.into())
}

fn reading(inks: &CardInks, words: impl Into<SharedString>) -> Div {
    line(CARD_READING_SIZE, FontWeight::SEMIBOLD, inks.text, words)
        .flex_none()
        .line_height(px(CARD_READING_SIZE + 4.0))
}

fn title(inks: &CardInks, words: impl Into<SharedString>) -> Div {
    line(CARD_LABEL_SIZE, FontWeight::MEDIUM, inks.text, words)
}

fn label(inks: &CardInks, words: impl Into<SharedString>) -> Div {
    line(CARD_LABEL_SIZE, FontWeight::NORMAL, inks.meta, words)
}

/// A stack of lines, left or right aligned, tight.
fn stack(right: bool, lines: Vec<Div>) -> Div {
    div()
        .min_w_0()
        .flex()
        .flex_col()
        .gap(px(CARD_LINE_GAP))
        .when(right, |this| this.items_end())
        .children(lines)
}

/// The two sides of a tile: `left` takes what it needs, `right` gives way and truncates.
fn sides(left: Div, right: Option<Div>) -> AnyElement {
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_end()
        .justify_between()
        .gap(px(CARD_PAD))
        .child(left.flex_none())
        .children(right.map(|right| right.flex_shrink(1.)))
        .into_any_element()
}

/// A tile with nothing to read yet: its picture, what it is, and what to do.
fn waiting(
    inks: &CardInks,
    picture: Option<AnyElement>,
    what: &str,
    next: &str,
) -> Vec<AnyElement> {
    let words = vec![
        headline(inks, what.to_string()),
        label(inks, next.to_string()),
    ];
    vec![beside(picture, stack(false, words)).into_any_element()]
}

/// The hairline between two parts of a tile.
fn rule(inks: &CardInks) -> Div {
    div()
        .flex_none()
        .w(px(1.0))
        .h(px(RULE))
        .bg(inks.meta.opacity(0.22))
}

/// A tile's main line where it has no big reading: a title, a song, a list item.
fn headline(inks: &CardInks, words: impl Into<SharedString>) -> Div {
    line(CARD_COLUMN_SIZE, FontWeight::SEMIBOLD, inks.text, words)
}

/// A picture beside two lines, centred on them.
fn beside(picture: Option<AnyElement>, lines: Div) -> Div {
    div()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(PICTURE_GAP))
        .children(picture.map(|picture| div().flex_none().child(picture)))
        .child(lines)
}

/// Whether a tile `units` wide has room for a right side beside its reading.
pub fn has_right_side(units: u8) -> bool {
    units >= 6
}

/// The row: `cards` laid `units` wide on the unit grid across `width` (the list's slab), starting
/// at the slab's left edge, with `grip(at)` over the gap after card `at`.
pub fn row<Tile: Styled + IntoElement>(
    cards: Vec<(RowCard, Tile)>,
    units: &[f32],
    width: f32,
    mut grip: impl FnMut(usize) -> Stateful<Div>,
) -> Div {
    let spans = spans(width, units);
    let grips: Vec<Stateful<Div>> = spans
        .iter()
        .take(spans.len().saturating_sub(1))
        .enumerate()
        .map(|(at, (left, across))| {
            let middle = LIST_INSET + left + across + CARD_GAP / 2.0;
            grip(at)
                .absolute()
                .top(px(CARD_ROW_TOP))
                .h(px(CARD_ROW_HEIGHT))
                .left(px(middle - GRIP_REACH))
                .w(px(GRIP_REACH * 2.0))
        })
        .collect();
    div()
        .debug_selector(|| "widget-row".to_string())
        .relative()
        .h(px(ROW_BAND))
        .w_full()
        .flex_none()
        .pt(px(CARD_ROW_TOP))
        .px(px(LIST_INSET))
        .flex()
        .gap(px(CARD_GAP))
        .children(
            cards
                .into_iter()
                .zip(spans)
                .map(|((_, card), (_, across))| card.w(px(across))),
        )
        .children(grips)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_line_up_on_twelve_columns_and_fill_the_row() {
        let width = 734.0;
        let halves = spans(width, &[6.0, 6.0]);
        assert!((halves[1].0 + halves[1].1 - width).abs() < 0.01, "{halves:?}");
        let quarters = spans(width, &[3.0, 3.0, 3.0, 3.0]);
        assert!((quarters[3].0 + quarters[3].1 - width).abs() < 0.01, "{quarters:?}");
        assert!(
            (quarters[2].0 - halves[1].0).abs() < 0.01,
            "a card that starts at unit six starts at the same place whatever is beside it"
        );
        let third = spans(width, &[4.0, 8.0]);
        assert!(third[0].1 > quarters[0].1 && third[0].1 < halves[0].1);
        let alone = spans(width, &[6.0]);
        assert!((alone[0].1 - width).abs() < 0.01, "a card left alone fills the row: {alone:?}");
        let dragged = spans(width, &[4.5, 7.5]);
        assert!((dragged[1].0 + dragged[1].1 - width).abs() < 0.01, "{dragged:?}");
        assert!(
            (unit_across(width, 12.0) - (halves[1].0 - halves[0].0) / 6.0).abs() < 0.01,
            "a unit across is one column and one gap"
        );
    }

    #[test]
    fn the_band_is_the_tiles_alone_sharing_the_fields_glass() {
        assert_eq!(ROW_BAND, CARD_ROW_HEIGHT);
        assert_eq!(
            f64::from(ROW_BAND),
            flashrail_core::launcher::fold::ROW_BAND,
            "the fold and the view agree on the band"
        );
    }

    #[test]
    fn tiles_nest_in_the_window_corner_across_the_rows_inset() {
        assert_eq!(
            WIDGET_CARD_RADIUS,
            tile_radius(crate::ui::launcher::WINDOW_RADIUS),
            "a tile's corner is the window's less the gap between them"
        );
        assert_eq!(tile_radius(20.0), 12.0);
    }

    #[test]
    fn a_narrow_tile_has_no_right_side() {
        assert!(!has_right_side(3) && !has_right_side(4));
        assert!(has_right_side(6) && has_right_side(12));
    }
}
