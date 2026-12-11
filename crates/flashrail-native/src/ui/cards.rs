//! The widget row under the launcher's search field: its geometry on Raycast's twelve-unit grid,
//! the tile every card shares, and Flashrail's own cards (clock, world clock, weather).
//!
//! A tile reads as part of the search field's glass: no line between them, no edge at rest, a
//! face one step lighter than the window, and two tight levels of text centred in it, the main
//! reading and its label on the left, what qualifies it right-aligned on the right.

use flashrail_core::preferences::RowCard;
use flashrail_core::weather::Weather;
use flashrail_core::widgets::row::{CLOCK, WEATHER, WORLD_CLOCK};
use flashrail_core::zones::Reading;
use gpui_kit::{div, hsla, prelude::*, px, AnyElement, Div, FontWeight, Hsla, SharedString};

use crate::ui::launcher::{RowColours, LIST_INSET};
use crate::ui::widgets::{local_now, weather_glyph, weather_words};

/// A tile's height.
pub const CARD_ROW_HEIGHT: f32 = 60.0;
/// The space between two tiles.
pub const CARD_GAP: f32 = 6.0;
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
/// The weather glyph beside its words.
pub const CARD_GLYPH: f32 = 14.0;
/// The space between a tile's two lines, and between a glyph and its words.
pub const CARD_LINE_GAP: f32 = 2.0;

/// The row's units across.
const UNITS: f32 = flashrail_core::widgets::row::UNITS as f32;

/// Where each card of `units` sits across a row `width` wide: its left edge and its width. A card
/// of `u` units spans `u` columns and the `u - 1` gaps between them, so cards of any widths line
/// up with each other and with the list's slab.
pub fn spans(width: f32, units: &[u8]) -> Vec<(f32, f32)> {
    let column = (width - (UNITS - 1.0) * CARD_GAP) / UNITS;
    let mut at = 0.0;
    units
        .iter()
        .map(|units| {
            let units = f32::from(*units);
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
        },
        None if colours.light => CardInks {
            face: hsla(0.0, 0.0, 1.0, 0.74),
            hover: hsla(0.0, 0.0, 1.0, 0.86),
            ring: colours.accent_bright.opacity(0.85),
            text: colours.text,
            meta: colours.meta,
        },
        None => CardInks {
            face: hsla(0.0, 0.0, 1.0, 0.065),
            hover: hsla(0.0, 0.0, 1.0, 0.1),
            ring: colours.accent.opacity(0.85),
            text: colours.text,
            meta: colours.meta,
        },
    }
}

/// What Flashrail's own cards draw from.
pub struct Feeds<'a> {
    pub world: &'a [(String, Option<Reading>)],
    pub weather: Option<&'a Result<Weather, String>>,
    pub weather_loading: bool,
    pub place_named: bool,
    pub seconds: bool,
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
        .items_center()
        .justify_between()
        .gap(px(CARD_PAD))
        .child(left.flex_none())
        .children(right.map(|right| right.flex_shrink(1.)))
        .into_any_element()
}

/// A tile with nothing to read yet: what it is, and what to do.
fn waiting(inks: &CardInks, what: &str, next: &str) -> Vec<AnyElement> {
    vec![sides(
        stack(false, vec![title(inks, what.to_string()), label(inks, next.to_string())]),
        None,
    )]
}

/// Whether a tile `units` wide has room for a right side beside its reading.
pub fn has_right_side(units: u8) -> bool {
    units >= 6
}

/// How many cities a world clock `units` wide shows side by side.
pub fn cities_across(units: u8) -> usize {
    match units {
        0..=4 => 2,
        5..=8 => 3,
        _ => 4,
    }
}

/// "Friday, December 11" as its weekday and its date, or the whole as the weekday.
fn day_and_date(label: &str) -> (String, String) {
    label
        .split_once(", ")
        .map(|(day, date)| (day.to_string(), date.to_string()))
        .unwrap_or_else(|| (label.to_string(), String::new()))
}

/// "Friday", "December 11" as "Fri, Dec 11".
fn short_date(day: &str, date: &str) -> String {
    let short = |word: &str| word.chars().take(3).collect::<String>();
    let mut date_words = date.split_whitespace();
    match (date_words.next(), date_words.next()) {
        (Some(month), Some(number)) => format!("{}, {} {number}", short(day), short(month)),
        _ => day.to_string(),
    }
}

/// The content of a built-in card `units` wide, or `None` for a card this module does not draw.
pub fn built_in(id: &str, units: u8, inks: &CardInks, feeds: &Feeds) -> Option<Vec<AnyElement>> {
    let wide = has_right_side(units);
    match id {
        CLOCK => {
            let now = local_now();
            let time = if feeds.seconds {
                now.time_with_seconds
            } else {
                now.time_short
            };
            let (day, date) = day_and_date(&now.date_label);
            Some(vec![if wide {
                sides(
                    stack(false, vec![reading(inks, time)]),
                    Some(stack(true, vec![title(inks, day), label(inks, date)])),
                )
            } else {
                sides(
                    stack(false, vec![reading(inks, time), label(inks, short_date(&day, &date))]),
                    None,
                )
            }])
        }
        WORLD_CLOCK => Some(match feeds.world {
            [] => waiting(inks, "World Clock", "Add a city in Settings"),
            [(city, there)] => vec![sides(
                stack(
                    false,
                    vec![
                        reading(inks, clock_of(there)),
                        label(inks, city.clone()),
                    ],
                ),
                there.as_ref().filter(|_| wide).map(|there| {
                    stack(
                        true,
                        vec![
                            title(inks, there.weekday.clone()),
                            label(inks, offset_words(there.offset_minutes)),
                        ],
                    )
                }),
            )],
            cities => vec![div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(CARD_PAD))
                .children(cities.iter().take(cities_across(units)).map(|(city, there)| {
                    stack(
                        false,
                        vec![
                            line(
                                CARD_COLUMN_SIZE,
                                FontWeight::SEMIBOLD,
                                inks.text,
                                clock_of(there),
                            ),
                            label(inks, city.clone()),
                        ],
                    )
                    .flex_1()
                }))
                .into_any_element()],
        }),
        WEATHER => Some(match (feeds.place_named, feeds.weather) {
            (false, _) => waiting(inks, "Weather", "Set your place in Settings"),
            (true, Some(Ok(w))) => {
                let (words, kind) = weather_words(w.code, w.is_day);
                vec![sides(
                    stack(
                        false,
                        vec![
                            reading(inks, format!("{:.0}°", w.temperature.round())),
                            label(inks, w.place.clone()),
                        ],
                    ),
                    Some(if wide {
                        stack(
                            true,
                            vec![
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(CARD_LINE_GAP * 2.0))
                                    .min_w_0()
                                    .child(weather_glyph(kind, CARD_GLYPH, inks.text))
                                    .child(title(inks, words)),
                                label(
                                    inks,
                                    format!("H:{:.0}° L:{:.0}°", w.high.round(), w.low.round()),
                                ),
                            ],
                        )
                    } else {
                        stack(
                            true,
                            vec![div().child(weather_glyph(kind, CARD_GLYPH + 4.0, inks.text))],
                        )
                    }),
                )]
            }
            (true, Some(Err(_))) => waiting(inks, "Weather", "Couldn't refresh"),
            (true, None) => waiting(
                inks,
                "Weather",
                if feeds.weather_loading {
                    "Loading…"
                } else {
                    "No reading yet"
                },
            ),
        }),
        _ => None,
    }
}

fn clock_of(there: &Option<Reading>) -> String {
    there
        .as_ref()
        .map_or_else(|| "-".to_string(), |r| r.clock.clone())
}

/// How far ahead of this machine a place is, as a short label: "+8h", "-5h 30m", "Same time".
pub fn offset_words(minutes: i32) -> String {
    if minutes == 0 {
        return "Same time".to_string();
    }
    let sign = if minutes > 0 { '+' } else { '-' };
    let (hours, rest) = (minutes.abs() / 60, minutes.abs() % 60);
    match rest {
        0 => format!("{sign}{hours}h"),
        _ => format!("{sign}{hours}h {rest}m"),
    }
}

/// The row: `cards` laid on the twelve-unit grid across `width` (the list's slab), starting at
/// the slab's left edge.
pub fn row(cards: Vec<(RowCard, Div)>, width: f32) -> Div {
    let units: Vec<u8> = cards.iter().map(|(card, _)| card.units).collect();
    let spans = spans(width, &units);
    div()
        .debug_selector(|| "widget-row".to_string())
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spans_line_up_on_twelve_columns_and_fill_the_row() {
        let width = 734.0;
        let halves = spans(width, &[6, 6]);
        assert!((halves[1].0 + halves[1].1 - width).abs() < 0.01, "{halves:?}");
        let quarters = spans(width, &[3, 3, 3, 3]);
        assert!((quarters[3].0 + quarters[3].1 - width).abs() < 0.01, "{quarters:?}");
        assert!(
            (quarters[2].0 - halves[1].0).abs() < 0.01,
            "a card that starts at unit six starts at the same place whatever is beside it"
        );
        let third = spans(width, &[4]);
        assert!(third[0].1 > quarters[0].1 && third[0].1 < halves[0].1);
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
    fn a_narrow_tile_folds_its_right_side_into_its_label() {
        assert!(!has_right_side(3) && !has_right_side(4));
        assert!(has_right_side(6) && has_right_side(12));
        assert_eq!(short_date("Friday", "December 11"), "Fri, Dec 11");
        assert_eq!(cities_across(3), 2);
        assert_eq!(cities_across(6), 3);
        assert_eq!(cities_across(12), 4);
    }

    #[test]
    fn an_offset_reads_as_hours_ahead_or_behind() {
        assert_eq!(offset_words(480), "+8h");
        assert_eq!(offset_words(-330), "-5h 30m");
        assert_eq!(offset_words(0), "Same time");
    }
}
