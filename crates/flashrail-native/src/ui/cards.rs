//! The widget row under the launcher's search field: its geometry on Raycast's twelve-unit grid,
//! the card surface every card shares, and Flashrail's own cards (clock, world clock, weather).

use flashrail_core::preferences::RowCard;
use flashrail_core::weather::Weather;
use flashrail_core::widgets::row::{CLOCK, WEATHER, WORLD_CLOCK};
use flashrail_core::zones::Reading;
use gpui_kit::{div, hsla, prelude::*, px, AnyElement, Div, FontWeight, Hsla};

use crate::ui::launcher::{RowColours, LIST_INSET};
use crate::ui::widgets::{local_now, weather_glyph, weather_words};

/// A card's height.
pub const CARD_ROW_HEIGHT: f32 = 76.0;
/// The space between two cards, and between the row and the list below it.
pub const CARD_GAP: f32 = 8.0;
/// The space between the search row's hairline and the cards.
pub const CARD_ROW_TOP: f32 = 8.0;
/// What the row takes from the list when it shows: the cards and the space above them. The
/// list's own top inset keeps the gap below them.
pub const ROW_BAND: f32 = CARD_ROW_TOP + CARD_ROW_HEIGHT;
/// A card's corners (`--widget-card-radius`).
pub const WIDGET_CARD_RADIUS: f32 = 12.0;
/// A card's content inset from its edge.
pub const CARD_PAD: f32 = 12.0;
/// A card's small line: its place, its date, a city.
pub const CARD_META_SIZE: f32 = 12.0;
/// A card's main reading: the time, the temperature.
pub const CARD_READING_SIZE: f32 = 22.0;
/// A card's ordinary line.
pub const CARD_BODY_SIZE: f32 = 13.0;
/// The weather glyph on its card.
pub const CARD_GLYPH: f32 = 18.0;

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

/// The inks of a card: its face, its face under the pointer, its edge, the ring of the focused
/// card, and its two text levels.
#[derive(Clone, Copy, Debug)]
pub struct CardInks {
    pub face: Hsla,
    pub hover: Hsla,
    pub edge: Hsla,
    pub ring: Hsla,
    pub text: Hsla,
    pub meta: Hsla,
}

/// A theme's card inks: Spectral's lifted graphite face with its own edge and a white ring; the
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
            edge: s.border,
            ring: s.edge_lit,
            text: colours.text,
            meta: colours.meta,
        },
        None if colours.light => CardInks {
            face: hsla(0.0, 0.0, 1.0, 0.74),
            hover: hsla(0.0, 0.0, 1.0, 0.86),
            edge: colours.hairline,
            ring: colours.accent_bright.opacity(0.65),
            text: colours.text,
            meta: colours.meta,
        },
        None => CardInks {
            face: hsla(0.0, 0.0, 1.0, 0.065),
            hover: hsla(0.0, 0.0, 1.0, 0.1),
            edge: colours.hairline,
            ring: colours.accent.opacity(0.65),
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

/// The card's face: its surface, edge and corners, and its content inset.
pub fn surface(inks: &CardInks, lit: bool) -> Div {
    div()
        .h(px(CARD_ROW_HEIGHT))
        .flex_none()
        .rounded(px(WIDGET_CARD_RADIUS))
        .bg(if lit { inks.hover } else { inks.face })
        .border_1()
        .border_color(inks.edge)
        .p(px(CARD_PAD))
        .overflow_hidden()
        .flex()
        .flex_col()
        .justify_between()
}

fn meta(inks: &CardInks, words: impl Into<gpui_kit::SharedString>) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(CARD_META_SIZE))
        .text_color(inks.meta)
        .child(words.into())
}

fn reading(inks: &CardInks, words: impl Into<gpui_kit::SharedString>) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(CARD_READING_SIZE))
        .font_weight(FontWeight::MEDIUM)
        .text_color(inks.text)
        .child(words.into())
}

fn body(inks: &CardInks, words: impl Into<gpui_kit::SharedString>) -> Div {
    div()
        .min_w_0()
        .truncate()
        .text_size(px(CARD_BODY_SIZE))
        .text_color(inks.text)
        .child(words.into())
}

/// The content of a built-in card, or `None` for a card this module does not draw.
pub fn built_in(id: &str, inks: &CardInks, feeds: &Feeds) -> Option<Vec<AnyElement>> {
    match id {
        CLOCK => {
            let now = local_now();
            let time = if feeds.seconds {
                now.time_with_seconds
            } else {
                now.time_short
            };
            Some(vec![
                meta(inks, now.date_label).into_any_element(),
                reading(inks, time).into_any_element(),
            ])
        }
        WORLD_CLOCK => Some(match feeds.world {
            [] => vec![
                meta(inks, "World Clock").into_any_element(),
                body(inks, "Add a city in Settings").into_any_element(),
            ],
            cities => cities
                .iter()
                .take(2)
                .map(|(city, there)| {
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(CARD_GAP))
                        .child(meta(inks, city.clone()))
                        .child(
                            body(
                                inks,
                                there
                                    .as_ref()
                                    .map_or_else(|| "-".to_string(), |r| r.clock.clone()),
                            )
                            .flex_none(),
                        )
                        .into_any_element()
                })
                .collect(),
        }),
        WEATHER => Some(match (feeds.place_named, feeds.weather) {
            (false, _) => vec![
                meta(inks, "Weather").into_any_element(),
                body(inks, "Set your place").into_any_element(),
            ],
            (true, Some(Ok(w))) => {
                let (words, kind) = weather_words(w.code, w.is_day);
                vec![
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(CARD_GAP))
                        .child(meta(inks, w.place.clone()))
                        .child(weather_glyph(kind, CARD_GLYPH, inks.meta))
                        .into_any_element(),
                    div()
                        .flex()
                        .items_baseline()
                        .gap(px(CARD_GAP))
                        .min_w_0()
                        .child(
                            reading(inks, format!("{:.0}°{}", w.temperature.round(), w.unit))
                                .flex_none(),
                        )
                        .child(meta(inks, words))
                        .into_any_element(),
                ]
            }
            (true, Some(Err(_))) => vec![
                meta(inks, "Weather").into_any_element(),
                body(inks, "Couldn't refresh").into_any_element(),
            ],
            (true, None) => vec![
                meta(inks, "Weather").into_any_element(),
                body(
                    inks,
                    if feeds.weather_loading {
                        "Loading…"
                    } else {
                        "No reading yet"
                    },
                )
                .into_any_element(),
            ],
        }),
        _ => None,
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
    fn the_band_is_the_cards_and_the_space_above_them() {
        assert_eq!(ROW_BAND, 84.0);
    }
}
