//! The widget row under the launcher's search field: its geometry on Raycast's twelve-unit grid,
//! the tile every card shares, Flashrail's own cards (clock, world clock, weather), and the eight
//! templates an extension's widget draws in.
//!
//! A tile reads as part of the search field's glass: no line between them, no edge at rest, a
//! face one step lighter than the window, and two tight levels of text centred in it, the main
//! reading and its label on the left, what qualifies it right-aligned on the right.

use flashrail_core::preferences::RowCard;
use flashrail_core::weather::Weather;
use flashrail_core::widgets::card::Card;
use flashrail_core::widgets::row::{CLOCK, WEATHER, WORLD_CLOCK};
use flashrail_core::zones::Reading;
use flashrail_core::exthost::view::ExtIcon;
use gpui_kit::{
    div, hsla, prelude::*, px, AnyElement, Div, FontWeight, Hsla, SharedString, Stateful,
};

use crate::ui::launcher::{RowColours, LIST_INSET};
use crate::ui::sky::{self, Sky};
use crate::ui::widgets::local_now;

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
/// A picture of the sky, over its words or an hour's reading.
pub const CARD_GLYPH: f32 = 16.0;
/// The weather card's words and range, on a tight line so three lines fit the tile.
const WEATHER_LINE: f32 = 14.0;
/// The narrowest weather card with the sky in words beside its picture.
const WEATHER_WORDS_FROM: u8 = 4;
/// An hour's column: the least it takes, the room it has over that, its text and its line.
const HOUR_COLUMN: f32 = 34.0;
const HOUR_AIR: f32 = 1.1;
const HOUR_SIZE: f32 = 11.5;
const HOUR_LINE: f32 = 13.0;
/// The hairline before the hours.
const HOURS_RULE: f32 = 36.0;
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
        .items_end()
        .justify_between()
        .gap(px(CARD_PAD))
        .child(left.flex_none())
        .children(right.map(|right| right.flex_shrink(1.)))
        .into_any_element()
}

/// A tile with nothing to read yet: what it is, and what to do.
fn waiting(inks: &CardInks, what: &str, next: &str) -> Vec<AnyElement> {
    vec![sides(
        stack(false, vec![headline(inks, what.to_string()), label(inks, next.to_string())]),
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

/// How many hours to come a weather card `units` wide shows beside what it is now.
pub fn hours_across(units: u8) -> usize {
    match units {
        0..=5 => 0,
        6 => 2,
        7..=8 => 4,
        9..=10 => 5,
        _ => 7,
    }
}

/// A column of the weather card's hours: when, the sky's picture, and how warm.
fn hour_column(inks: &CardInks, when: String, sky: Sky, warm: f64, now: bool) -> Div {
    let ink = if now { inks.text } else { inks.meta };
    div()
        .flex_1()
        .min_w(px(HOUR_COLUMN))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(CARD_LINE_GAP))
        .child(line(HOUR_SIZE, FontWeight::MEDIUM, ink, when).line_height(px(HOUR_LINE)))
        .child(sky::picture(sky, CARD_GLYPH, inks.light))
        .child(
            line(HOUR_SIZE, FontWeight::MEDIUM, inks.text, format!("{:.0}°", warm.round()))
                .line_height(px(HOUR_LINE)),
        )
}

/// The weather card: how warm and where, then the sky's picture over its words and the day's
/// range, then, with the room for it, the hours from now on past a hairline.
fn weather(inks: &CardInks, units: u8, w: &Weather) -> AnyElement {
    let (words, sky) = sky::of_code(w.code, w.is_day);
    let town = w.place.split(", ").next().unwrap_or_default().to_string();
    let range = label(
        inks,
        format!("H:{:.0}° L:{:.0}°", w.high.round(), w.low.round()),
    )
    .line_height(px(WEATHER_LINE));
    let mut about = vec![div().child(sky::picture(sky, CARD_GLYPH, inks.light))];
    if units >= WEATHER_WORDS_FROM {
        about.push(title(inks, words).line_height(px(WEATHER_LINE)));
    }
    about.push(range);
    let hours = hours_across(units).min(w.hours.len());
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(CARD_PAD))
        .child(
            stack(
                false,
                vec![
                    reading(inks, format!("{:.0}°", w.temperature.round())),
                    label(inks, town),
                ],
            )
            .flex_shrink(1.),
        )
        .child(stack(true, about).flex_none().when(hours > 0, |this| this.ml_auto()))
        .when(hours > 0, |this| {
            let now = hour_column(inks, "Now".into(), sky, w.temperature, true);
            let later = w.hours.iter().take(hours).map(|hour| {
                hour_column(
                    inks,
                    sky::hour_words(hour.hour),
                    sky::of_code(hour.code, hour.is_day).1,
                    hour.temperature,
                    false,
                )
            });
            this.child(
                div()
                    .flex_none()
                    .w(px(1.0))
                    .h(px(HOURS_RULE))
                    .bg(inks.meta.opacity(0.22)),
            )
            .child(
                div()
                    .debug_selector(|| "weather-hours".to_string())
                    .flex_none()
                    .w(px(HOUR_COLUMN * (hours as f32 + 1.0) * HOUR_AIR))
                    .flex()
                    .items_center()
                    .child(now)
                    .children(later),
            )
        })
        .into_any_element()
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
            (true, Some(Ok(w))) => vec![weather(inks, units, w)],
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

/// What an extension card shows now: its card (`live` while its run is), its run starting with
/// nothing yet, or why it has none.
pub enum Shown<'a> {
    Card { card: &'a Card, live: bool },
    Starting { title: &'a str },
    Failed { title: &'a str, words: &'a str },
}

/// A ring's or a dial's side in a tile.
pub const CARD_RING: f32 = 22.0;
/// A sparkline's height under its chart's line.
pub const CARD_SPARK: f32 = 18.0;
/// A countdown's or a song's bar.
pub const CARD_BAR: f32 = 3.0;

/// How many columns of items a tile `units` wide shows: one, two from half the row, three from
/// two-thirds, four across it.
pub fn columns_across(units: u8) -> usize {
    match units {
        0..=5 => 1,
        6..=7 => 2,
        8..=11 => 3,
        _ => 4,
    }
}

/// How many gauges a tile `units` wide shows: four from two-thirds of the row.
pub fn gauges_across(units: u8) -> usize {
    match units {
        0..=4 => 1,
        5..=7 => 2,
        _ => 4,
    }
}

/// How many columns of rows a `rows` list `units` wide shows: one up to a third, two from half,
/// three from three-quarters.
pub fn row_columns_across(units: u8) -> usize {
    match units {
        0..=5 => 1,
        6..=8 => 2,
        _ => 3,
    }
}

/// A tile's main line where it has no big reading: a title, a song, a list item.
fn headline(inks: &CardInks, words: impl Into<SharedString>) -> Div {
    line(CARD_COLUMN_SIZE, FontWeight::SEMIBOLD, inks.text, words)
}

/// Cells spread across the tile, the first on its left pad and the last on its right; `fill`
/// cells share the width instead (a chart's line needs it).
fn columns(cells: Vec<Div>, fill: bool) -> Vec<AnyElement> {
    vec![div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(CARD_PAD))
        .children(cells.into_iter().map(|cell| {
            let cell = cell.min_w_0().flex_shrink(1.);
            if fill {
                cell.flex_1()
            } else {
                cell
            }
        }))
        .into_any_element()]
}

/// An icon beside two lines, centred on them.
fn beside(icon: Option<AnyElement>, lines: Div) -> Div {
    match icon {
        None => lines,
        Some(icon) => div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(CARD_PAD * 0.75))
            .child(div().flex_none().child(icon))
            .child(lines),
    }
}

/// The content of an extension card `units` wide at `now` (milliseconds since the Unix epoch).
pub fn extension(
    shown: Shown,
    units: u8,
    inks: &CardInks,
    colours: &RowColours,
    now: f64,
    icon: &dyn Fn(&ExtIcon, f32) -> Option<AnyElement>,
) -> Vec<AnyElement> {
    use flashrail_core::widgets::card::{media_position, timer_fill, timer_reading, Template};
    let tint = |colour: &Option<flashrail_core::exthost::view::ExtColor>| {
        colour
            .as_ref()
            .map(|c| crate::ui::extension::icon::ext_color_hsla(c, colours))
    };
    let (card, live) = match shown {
        Shown::Starting { title } => return waiting(inks, title, "Loading…"),
        Shown::Failed { title, words } => return waiting(inks, title, words),
        Shown::Card { card, live } => (card, live),
    };
    let track = inks.meta.opacity(0.25);
    match &card.template {
        Template::Nothing { title: what } => waiting(
            inks,
            what,
            if card.loading {
                "Loading…"
            } else {
                "Nothing here yet"
            },
        ),
        Template::Empty { title: what, subtitle } | Template::Status { title: what, subtitle } => {
            waiting(inks, what, subtitle)
        }
        Template::Stats(stats) => {
            if let [one] = stats.as_slice() {
                let value_ink = if one.stale { inks.meta } else { inks.text };
                return vec![sides(
                    stack(
                        false,
                        vec![
                            reading(inks, one.value.clone()).text_color(value_ink),
                            label(inks, one.title.clone()),
                        ],
                    ),
                    one.fraction.map(|f| {
                        stack(
                            true,
                            vec![div().child(ring(
                                f,
                                false,
                                track,
                                tint(&one.color).unwrap_or(inks.text),
                            ))],
                        )
                    }),
                )];
            }
            columns(
                stats
                    .iter()
                    .take(columns_across(units))
                    .map(|stat| {
                        let value = headline(inks, stat.value.clone())
                            .when(stat.stale, |this| this.text_color(inks.meta));
                        let value = match (stat.fraction, tint(&stat.color)) {
                            (Some(_), Some(dot)) => div()
                                .flex()
                                .items_center()
                                .gap(px(CARD_LINE_GAP * 2.0))
                                .min_w_0()
                                .child(value)
                                .child(div().size(px(6.0)).rounded_full().bg(dot).flex_none()),
                            _ => value,
                        };
                        stack(false, vec![value, label(inks, stat.title.clone())])
                    })
                    .collect(),
                false,
            )
        }
        Template::Gauges { dial, items } => columns(
            items
                .iter()
                .take(gauges_across(units))
                .map(|gauge| {
                    let ink = if gauge.stale {
                        inks.meta
                    } else {
                        tint(&gauge.color).unwrap_or(inks.text)
                    };
                    div()
                        .flex()
                        .items_center()
                        .gap(px(CARD_PAD * 0.75))
                        .child(ring_holding(
                            gauge.fraction.unwrap_or(0.0),
                            *dial,
                            track,
                            ink,
                            gauge
                                .icon
                                .as_ref()
                                .filter(|_| !*dial)
                                .and_then(|shown| icon(shown, CARD_RING_HOLDING - 12.0)),
                        ))
                        .child(stack(
                            false,
                            vec![
                                headline(inks, gauge.value.clone())
                                    .when(gauge.stale, |this| this.text_color(inks.meta)),
                                label(
                                    inks,
                                    flashrail_core::widgets::card::gauge_label(gauge, *dial)
                                        .to_string(),
                                ),
                            ],
                        ))
                })
                .collect(),
            false,
        ),
        Template::List { rows, items } => {
            let accessory_words = |item: &flashrail_core::widgets::card::ListItem| {
                item.accessories
                    .iter()
                    .filter_map(|a| a.text.clone().or_else(|| a.tag.clone()))
                    .collect::<Vec<_>>()
                    .join("  ")
            };
            if *rows {
                let cells = items
                    .chunks(3)
                    .take(row_columns_across(units))
                    .map(|chunk| {
                        stack(
                            false,
                            chunk
                                .iter()
                                .map(|item| {
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap(px(CARD_LINE_GAP * 3.0))
                                        .child(titled(
                                            inks,
                                            item.title.clone(),
                                            item.icon
                                                .as_ref()
                                                .and_then(|shown| icon(shown, CARD_ITEM_ICON)),
                                        ))
                                        .child(label(inks, accessory_words(item)).flex_none())
                                })
                                .collect(),
                        )
                    })
                    .collect();
                columns(cells, true)
            } else {
                columns(
                    items
                        .iter()
                        .take(columns_across(units))
                        .map(|item| {
                            let under = [item.subtitle.clone(), accessory_words(item)]
                                .into_iter()
                                .filter(|words| !words.is_empty())
                                .collect::<Vec<_>>()
                                .join("  ");
                            beside(
                                item.icon.as_ref().and_then(|shown| icon(shown, CARD_RING)),
                                stack(
                                    false,
                                    vec![headline(inks, item.title.clone()), label(inks, under)],
                                ),
                            )
                        })
                        .collect(),
                    false,
                )
            }
        }
        Template::Charts(charts) => columns(
            charts
                .iter()
                .take(columns_across(units))
                .map(|chart| {
                    let words = chart
                        .accessories
                        .iter()
                        .filter_map(|a| a.text.clone())
                        .collect::<Vec<_>>()
                        .join("  ");
                    stack(
                        false,
                        vec![
                            div()
                                .w_full()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(CARD_LINE_GAP * 3.0))
                                .child(headline(inks, chart.title.clone()).flex_shrink(1.))
                                .child(label(inks, words).flex_none()),
                            spark(
                                chart.points.clone(),
                                chart.min,
                                chart.max,
                                tint(&chart.color).unwrap_or(inks.meta),
                            ),
                        ],
                    )
                    .w_full()
                })
                .collect(),
            true,
        ),
        Template::Media(media) => {
            let at = if live {
                media_position(media, now)
            } else {
                media_position(media, media.observed_at)
            };
            let clock = |seconds: f64| {
                let whole = seconds.max(0.0) as u64;
                format!("{}:{:02}", whole / 60, whole % 60)
            };
            let time = match media.duration {
                Some(total) => format!("{} / {}", clock(at), clock(total)),
                None => clock(at),
            };
            let fill = media
                .duration
                .filter(|d| *d > 0.0)
                .map(|d| (at / d) as f32);
            let ink = if media.playing && live { inks.text } else { inks.meta };
            vec![stack(
                false,
                vec![
                    headline(inks, media.title.clone()),
                    div()
                        .w_full()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(CARD_PAD * 0.75))
                        .child(label(inks, media.artist.clone()).flex_shrink(1.))
                        .children(fill.map(|f| div().flex_1().min_w(px(CARD_PAD * 2.0)).child(bar(f, track, ink))))
                        .child(label(inks, time).flex_none()),
                ],
            )
            .w_full()
            .into_any_element()]
        }
        Template::Timer(timer) => {
            let fill = timer_fill(timer, now);
            let ink = tint(&timer.color).unwrap_or(inks.text);
            let mut parts = vec![sides(
                stack(
                    false,
                    vec![reading(inks, timer_reading(timer, now))
                        .when(fill.is_none(), |this| this.text_color(ink))],
                ),
                Some(stack(
                    true,
                    vec![title(inks, timer.title.clone())]
                        .into_iter()
                        .chain(
                            (!timer.subtitle.is_empty() && has_right_side(units))
                                .then(|| label(inks, timer.subtitle.clone())),
                        )
                        .collect(),
                )),
            )];
            if let Some(f) = fill {
                parts.push(bar(f, track, ink));
            }
            parts.pipe_column()
        }
    }
}

trait PipeColumn {
    fn pipe_column(self) -> Vec<AnyElement>;
}

impl PipeColumn for Vec<AnyElement> {
    /// One element: these stacked, tight, filling the tile across.
    fn pipe_column(self) -> Vec<AnyElement> {
        if self.len() < 2 {
            return self;
        }
        vec![div()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(CARD_LINE_GAP * 2.0))
            .children(self)
            .into_any_element()]
    }
}

/// A thin bar `fill` of the way across.
fn bar(fill: f32, track: Hsla, ink: Hsla) -> AnyElement {
    div()
        .w_full()
        .h(px(CARD_BAR))
        .rounded_full()
        .bg(track)
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(ink)
                .w(gpui_kit::relative(fill.clamp(0.0, 1.0))),
        )
        .into_any_element()
}

/// The points of an arc around `centre` of `radius`, from `start` through `sweep` degrees
/// clockwise on screen.
pub fn arc_points(centre: (f32, f32), radius: f32, start: f32, sweep: f32) -> Vec<(f32, f32)> {
    let steps = ((sweep.abs() / 6.0).ceil() as usize).max(1);
    (0..=steps)
        .map(|step| {
            let angle = (start + sweep * step as f32 / steps as f32).to_radians();
            (
                centre.0 + radius * angle.cos(),
                centre.1 + radius * angle.sin(),
            )
        })
        .collect()
}

/// Where a ring starts and how far round it goes: from the top all the way round, or a dial's
/// arc over the top from lower left to lower right.
pub fn ring_arc(dial: bool) -> (f32, f32) {
    if dial {
        (150.0, 240.0)
    } else {
        (-90.0, 360.0)
    }
}

/// A list item's icon, as the picture before its title.
pub const CARD_ITEM_ICON: f32 = 16.0;
/// A ring holding its gauge's picture.
pub const CARD_RING_HOLDING: f32 = 40.0;

/// An item's title with its icon before it, when it has one.
fn titled(inks: &CardInks, words: String, icon: Option<AnyElement>) -> Div {
    match icon {
        None => title(inks, words).flex_shrink(1.),
        Some(icon) => div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(CARD_LINE_GAP * 3.0))
            .child(div().flex_none().child(icon))
            .child(title(inks, words).flex_shrink(1.)),
    }
}

/// A gauge's ring, holding its icon inside when it has one: the ring grows to frame it.
fn ring_holding(
    fraction: f32,
    dial: bool,
    track: Hsla,
    ink: Hsla,
    inner: Option<AnyElement>,
) -> AnyElement {
    let Some(inner) = inner else {
        return ring(fraction, dial, track, ink).into_any_element();
    };
    let side = CARD_RING_HOLDING - 12.0;
    div()
        .size(px(CARD_RING_HOLDING))
        .flex_none()
        .relative()
        .child(ring(fraction, dial, track, ink).size(px(CARD_RING_HOLDING)))
        .child(
            div()
                .absolute()
                .top(px(6.0))
                .left(px(6.0))
                .size(px(side))
                .flex()
                .items_center()
                .justify_center()
                .child(inner),
        )
        .into_any_element()
}

/// A gauge `fraction` full: its track, then the fraction over it.
fn ring(fraction: f32, dial: bool, track: Hsla, ink: Hsla) -> gpui_kit::Canvas<()> {
    gpui_kit::canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let side = f32::from(bounds.size.width);
            let stroke = (side * 0.1).clamp(2.0, 3.0);
            let radius = side / 2.0 - stroke / 2.0;
            let centre = (
                f32::from(bounds.origin.x) + side / 2.0,
                f32::from(bounds.origin.y) + side / 2.0,
            );
            let (start, whole) = ring_arc(dial);
            for (sweep, colour) in [(whole, track), (whole * fraction.clamp(0.0, 1.0), ink)] {
                if sweep <= 0.0 {
                    continue;
                }
                let mut path = gpui_kit::PathBuilder::stroke(px(stroke));
                for (at, (x, y)) in arc_points(centre, radius, start, sweep).into_iter().enumerate()
                {
                    if at == 0 {
                        path.move_to(gpui_kit::point(px(x), px(y)));
                    } else {
                        path.line_to(gpui_kit::point(px(x), px(y)));
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, colour);
                }
            }
        },
    )
    .size(px(CARD_RING))
    .flex_none()
}

/// Where each of `points` falls on a line `width` by `height`, `None` a gap: left to right
/// evenly, from `min` (the lowest point) at the bottom to `max` (the highest) at the top.
pub fn spark_points(
    points: &[Option<f64>],
    min: Option<f64>,
    max: Option<f64>,
    width: f32,
    height: f32,
) -> Vec<Option<(f32, f32)>> {
    let values = points.iter().flatten().copied();
    let (min, max) = match (min, max) {
        (Some(low), Some(high)) if low >= high => (None, None),
        given => given,
    };
    let lowest = values.clone().fold(f64::INFINITY, f64::min);
    let highest = values.fold(f64::NEG_INFINITY, f64::max);
    if !lowest.is_finite() {
        return points.iter().map(|_| None).collect();
    }
    let low = min.unwrap_or(lowest);
    let high = max.unwrap_or(highest).max(low);
    let span = if high > low { high - low } else { 1.0 };
    let last = points.len().saturating_sub(1).max(1) as f32;
    points
        .iter()
        .enumerate()
        .map(|(at, value)| {
            value.map(|v| {
                let up = ((v.clamp(low, high) - low) / span) as f32;
                (width * at as f32 / last, height * (1.0 - up))
            })
        })
        .collect()
}

/// A chart's line, broken at its gaps.
fn spark(points: Vec<Option<f64>>, min: Option<f64>, max: Option<f64>, ink: Hsla) -> Div {
    div().w_full().h(px(CARD_SPARK)).child(
        gpui_kit::canvas(
            |_, _, _| (),
            move |bounds, _, window, _| {
                if points.iter().flatten().count() < 2 {
                    return;
                }
                let (x0, y0) = (f32::from(bounds.origin.x), f32::from(bounds.origin.y));
                let laid = spark_points(
                    &points,
                    min,
                    max,
                    f32::from(bounds.size.width),
                    f32::from(bounds.size.height) - 2.0,
                );
                let mut path = gpui_kit::PathBuilder::stroke(px(1.5));
                let mut open = false;
                for at in laid {
                    match at {
                        Some((x, y)) => {
                            let to = gpui_kit::point(px(x0 + x), px(y0 + 1.0 + y));
                            if open {
                                path.line_to(to);
                            } else {
                                path.move_to(to);
                                open = true;
                            }
                        }
                        None => open = false,
                    }
                }
                if let Ok(path) = path.build() {
                    window.paint_path(path, ink);
                }
            },
        )
        .size_full(),
    )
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
    fn a_ring_goes_all_the_way_round_from_the_top_and_a_dial_over_the_top() {
        let close = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
        let (start, sweep) = ring_arc(false);
        let ring = arc_points((10.0, 10.0), 5.0, start, sweep);
        assert!(close(ring[0], (10.0, 5.0)), "a ring starts at the top");
        assert!(close(*ring.last().unwrap(), (10.0, 5.0)), "and closes there");
        let (start, sweep) = ring_arc(true);
        let dial = arc_points((10.0, 10.0), 5.0, start, sweep);
        assert!(dial[0].0 < 10.0 && dial[0].1 > 10.0, "a dial starts lower left");
        let top = dial.iter().map(|p| p.1).fold(f32::INFINITY, f32::min);
        assert!((top - 5.0).abs() < 0.1, "and passes over the top");
        let end = *dial.last().unwrap();
        assert!(end.0 > 10.0 && end.1 > 10.0, "and ends lower right");
    }

    #[test]
    fn a_sparkline_runs_low_to_high_across_its_box_and_keeps_its_gaps() {
        let laid = spark_points(&[Some(0.0), None, Some(10.0)], None, None, 100.0, 20.0);
        assert_eq!(laid, vec![Some((0.0, 20.0)), None, Some((100.0, 0.0))]);
        let held = spark_points(&[Some(5.0), Some(5.0)], Some(0.0), Some(10.0), 10.0, 20.0);
        assert_eq!(held, vec![Some((0.0, 10.0)), Some((10.0, 10.0))]);
    }

    #[test]
    fn a_sparkline_with_bounds_that_disagree_with_its_points_still_draws() {
        let below = spark_points(&[Some(-5.0), Some(-1.0)], Some(0.0), None, 10.0, 20.0);
        assert_eq!(below, vec![Some((0.0, 20.0)), Some((10.0, 20.0))], "all at the bottom");
        let above = spark_points(&[Some(150.0), Some(120.0)], None, Some(100.0), 10.0, 20.0);
        assert_eq!(above.len(), 2);
        let crossed = spark_points(&[Some(1.0), Some(3.0)], Some(9.0), Some(2.0), 10.0, 20.0);
        assert_eq!(crossed, vec![Some((0.0, 20.0)), Some((10.0, 0.0))], "both bounds dropped");
        assert_eq!(spark_points(&[None, None], None, None, 10.0, 20.0), vec![None, None]);
    }

    #[test]
    fn wider_tiles_show_more_columns() {
        assert_eq!(columns_across(3), 1);
        assert_eq!(columns_across(6), 2);
        assert_eq!(columns_across(8), 3);
        assert_eq!(columns_across(12), 4);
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
