//! The eight templates an extension's widget draws in. A tile that brings no picture of its own
//! is led by its extension's, and a reading that names no colour takes one of ours.

use flashrail_core::exthost::view::{ExtColor, ExtIcon};
use flashrail_core::widgets::card::{
    gauge_label, media_position, timer_fill, timer_reading, Card, Chart, Gauge, ListItem, Media,
    Stat, Template, Timer,
};
use gpui_kit::{
    canvas, div, linear_color_stop, linear_gradient, point, prelude::*, px, AnyElement, Canvas,
    Div, FontWeight, Hsla, PathBuilder, Window,
};

use super::{
    beside, has_right_side, headline, label, line, reading, rule, stack, title, waiting, CardInks,
    CARD_FACE, CARD_LINE_GAP, CARD_PAD, CARD_PICTURE, PICTURE_GAP,
};
use crate::ui::faces::{self, Hue};
use crate::ui::launcher::RowColours;

/// What an extension card shows now: its card (`live` while its run is), its run starting with
/// nothing yet, or why it has none.
pub enum Shown<'a> {
    Card { card: &'a Card, live: bool },
    Starting { title: &'a str },
    Failed { title: &'a str, words: &'a str },
}

/// A statistic among several.
const STAT_SIZE: f32 = 18.0;
/// A list item's icon, as the picture before its title in a list of rows.
pub const CARD_ITEM_ICON: f32 = 16.0;
/// A sparkline's height under its chart's line.
pub const CARD_SPARK: f32 = 24.0;
/// A chart's last reading, and the glow around it.
const SPARK_DOT: f32 = 2.25;
const SPARK_GLOW: f32 = 4.5;
/// A song's bar.
pub const CARD_BAR: f32 = 3.0;
/// The room around a picture held in a ring.
const RING_ROOM: f32 = 6.0;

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

/// Draws an icon at a size, or nothing when it cannot be.
type Icon<'a> = dyn Fn(&ExtIcon, f32) -> Option<AnyElement> + 'a;
/// The colour an extension names, or the one a reading takes when it names none.
type Tint<'a> = dyn Fn(&Option<ExtColor>, Hue) -> Hsla + 'a;

/// The content of an extension card `units` wide at `now` (milliseconds since the Unix epoch);
/// `own` is the widget's own picture.
pub fn extension(
    shown: Shown,
    own: Option<&ExtIcon>,
    units: u8,
    (inks, colours): (&CardInks, &RowColours),
    now: f64,
    icon: &Icon,
) -> Vec<AnyElement> {
    let own = || own.and_then(|own| icon(own, CARD_PICTURE));
    let (card, live) = match shown {
        Shown::Starting { title } => return waiting(inks, own(), title, "Loading…"),
        Shown::Failed { title, words } => return waiting(inks, own(), title, words),
        Shown::Card { card, live } => (card, live),
    };
    let tint = |named: &Option<ExtColor>, hue: Hue| {
        named.as_ref().map_or_else(
            || hue.ink(inks.light),
            |named| crate::ui::extension::icon::ext_color_hsla(named, colours),
        )
    };
    match &card.template {
        Template::Nothing { title } => {
            let next = if card.loading {
                "Loading…"
            } else {
                "Nothing here yet"
            };
            waiting(inks, own(), title, next)
        }
        Template::Empty { title, subtitle } | Template::Status { title, subtitle } => {
            waiting(inks, own(), title, subtitle)
        }
        Template::Stats(stats) => statistics(inks, units, stats, own(), &tint),
        Template::Gauges { dial, items } => gauges(inks, units, *dial, items, (icon, &tint)),
        Template::List { rows: true, items } => list_rows(inks, units, items, icon),
        Template::List { rows: false, items } => list_items(inks, units, items, own(), icon),
        Template::Charts(charts) => line_charts(inks, units, charts, &tint),
        Template::Media(media) => vec![song(inks, media, live, now)],
        Template::Timer(timer) => vec![countdown(inks, units, timer, now, own(), &tint)],
    }
}

/// Cells sharing the tile's width.
fn columns(cells: Vec<Div>) -> Vec<AnyElement> {
    vec![div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(CARD_PAD))
        .children(cells.into_iter().map(|cell| cell.flex_1().min_w_0()))
        .into_any_element()]
}

/// `first`, then `cells` sharing the rest of the tile with a hairline between each two.
fn parted(inks: &CardInks, first: Option<AnyElement>, cells: Vec<Div>) -> Vec<AnyElement> {
    let mut parts: Vec<AnyElement> = Vec::new();
    for (at, cell) in cells.into_iter().enumerate() {
        if at > 0 {
            parts.push(rule(inks).into_any_element());
        }
        parts.push(cell.flex_1().min_w_0().into_any_element());
    }
    vec![div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(CARD_PAD))
        .children(first.map(|first| {
            div()
                .flex_none()
                .mr(px(PICTURE_GAP - CARD_PAD))
                .child(first)
        }))
        .children(parts)
        .into_any_element()]
}

fn statistics(
    inks: &CardInks,
    units: u8,
    stats: &[Stat],
    own: Option<AnyElement>,
    tint: &Tint,
) -> Vec<AnyElement> {
    let alone = stats.len() == 1;
    let cells = stats
        .iter()
        .take(columns_across(units))
        .enumerate()
        .map(|(at, stat)| {
            let value = if alone {
                reading(inks, stat.value.clone())
            } else {
                line(
                    STAT_SIZE,
                    FontWeight::SEMIBOLD,
                    inks.text,
                    stat.value.clone(),
                )
                .line_height(px(STAT_SIZE + 4.0))
            }
            .when(stat.stale, |this| this.text_color(inks.meta));
            let part = stat.fraction.map(|fraction| {
                let ink = if stat.stale {
                    inks.meta
                } else {
                    tint(&stat.color, Hue::at(at))
                };
                ring(fraction, false, ink)
                    .size(px(CARD_PICTURE))
                    .into_any_element()
            });
            let about = label(inks, stat.title.clone());
            beside(part, stack(false, vec![value, about]))
        })
        .collect();
    parted(inks, own, cells)
}

fn gauges(
    inks: &CardInks,
    units: u8,
    dial: bool,
    items: &[Gauge],
    (icon, tint): (&Icon, &Tint),
) -> Vec<AnyElement> {
    let cells = items
        .iter()
        .take(gauges_across(units))
        .enumerate()
        .map(|(at, gauge)| {
            let ink = if gauge.stale {
                inks.meta
            } else {
                tint(&gauge.color, Hue::at(at))
            };
            let inner = gauge
                .icon
                .as_ref()
                .filter(|_| !dial)
                .and_then(|shown| icon(shown, CARD_FACE - 2.0 * RING_ROOM));
            let round = ring_holding(gauge.fraction.unwrap_or(0.0), dial, ink, inner);
            let value = headline(inks, gauge.value.clone())
                .when(gauge.stale, |this| this.text_color(inks.meta));
            let about = label(inks, gauge_label(gauge, dial).to_string());
            beside(Some(round), stack(false, vec![value, about]))
        })
        .collect();
    columns(cells)
}

fn accessory_words(item: &ListItem) -> String {
    item.accessories
        .iter()
        .filter_map(|a| a.text.clone().or_else(|| a.tag.clone()))
        .collect::<Vec<_>>()
        .join("  ")
}

/// An item's title with its icon before it, when it has one.
fn titled(inks: &CardInks, words: String, icon: Option<AnyElement>) -> Div {
    div()
        .min_w_0()
        .flex_shrink(1.)
        .flex()
        .items_center()
        .gap(px(CARD_LINE_GAP * 3.0))
        .children(icon.map(|icon| div().flex_none().child(icon)))
        .child(title(inks, words).flex_shrink(1.))
}

fn list_rows(inks: &CardInks, units: u8, items: &[ListItem], icon: &Icon) -> Vec<AnyElement> {
    let item_row = |item: &ListItem| {
        let picture = item
            .icon
            .as_ref()
            .and_then(|shown| icon(shown, CARD_ITEM_ICON));
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(CARD_LINE_GAP * 3.0))
            .child(titled(inks, item.title.clone(), picture))
            .child(label(inks, accessory_words(item)).flex_none())
    };
    let cells = items
        .chunks(3)
        .take(row_columns_across(units))
        .map(|chunk| stack(false, chunk.iter().map(item_row).collect()))
        .collect();
    columns(cells)
}

fn list_items(
    inks: &CardInks,
    units: u8,
    items: &[ListItem],
    own: Option<AnyElement>,
    icon: &Icon,
) -> Vec<AnyElement> {
    let pictured = items.iter().any(|item| item.icon.is_some());
    let cells = items
        .iter()
        .take(columns_across(units))
        .map(|item| {
            let under = [item.subtitle.clone(), accessory_words(item)]
                .into_iter()
                .filter(|words| !words.is_empty())
                .collect::<Vec<_>>()
                .join("  ");
            let picture = item
                .icon
                .as_ref()
                .and_then(|shown| icon(shown, CARD_PICTURE));
            let words = vec![headline(inks, item.title.clone()), label(inks, under)];
            beside(picture, stack(false, words))
        })
        .collect();
    parted(inks, own.filter(|_| !pictured), cells)
}

fn line_charts(inks: &CardInks, units: u8, charts: &[Chart], tint: &Tint) -> Vec<AnyElement> {
    let cells = charts
        .iter()
        .take(columns_across(units))
        .enumerate()
        .map(|(at, chart)| {
            let words = chart
                .accessories
                .iter()
                .filter_map(|a| a.text.clone())
                .collect::<Vec<_>>()
                .join("  ");
            let heading = div()
                .w_full()
                .min_w_0()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(CARD_LINE_GAP * 3.0))
                .child(headline(inks, chart.title.clone()).flex_shrink(1.))
                .child(title(inks, words).flex_none());
            let drawn = spark(
                chart.points.clone(),
                chart.min,
                chart.max,
                tint(&chart.color, Hue::at(at)),
            );
            stack(false, vec![heading, drawn])
        })
        .collect();
    columns(cells)
}

/// Seconds as minutes and seconds.
pub(super) fn minutes(seconds: f64) -> String {
    let whole = seconds.max(0.0) as u64;
    format!("{}:{:02}", whole / 60, whole % 60)
}

/// A song: its cover, its name, and how far it has played.
fn song(inks: &CardInks, media: &Media, live: bool, now: f64) -> AnyElement {
    let at = media_position(media, if live { now } else { media.observed_at });
    let time = match media.duration {
        Some(total) => format!("{} / {}", minutes(at), minutes(total)),
        None => minutes(at),
    };
    let ink = if media.playing && live {
        Hue::of(&media.title).ink(inks.light)
    } else {
        inks.meta
    };
    let played = media
        .duration
        .filter(|total| *total > 0.0)
        .map(|total| bar((at / total) as f32, ink));
    let under = div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .gap(px(PICTURE_GAP))
        .child(label(inks, media.artist.clone()).flex_shrink(1.))
        .children(played.map(|bar| div().flex_1().min_w(px(CARD_PAD * 2.0)).child(bar)))
        .child(label(inks, time).flex_none());
    let words = stack(false, vec![headline(inks, media.title.clone()), under]).w_full();
    let cover = faces::cover(&media.title, CARD_FACE, inks.light).into_any_element();
    beside(Some(cover), words.flex_1())
        .w_full()
        .into_any_element()
}

/// A timer: a ring that empties as it runs down, what is left, and what it is for.
fn countdown(
    inks: &CardInks,
    units: u8,
    timer: &Timer,
    now: f64,
    own: Option<AnyElement>,
    tint: &Tint,
) -> AnyElement {
    let ink = if timer.paused_at.is_some() {
        inks.meta
    } else {
        tint(&timer.color, Hue::Amber)
    };
    let picture = match timer_fill(timer, now) {
        Some(run) => Some(ring_holding(1.0 - run, false, ink, None)),
        None => own,
    };
    let left = reading(inks, timer_reading(timer, now));
    if !has_right_side(units) {
        let words = stack(false, vec![left, label(inks, timer.title.clone())]);
        return beside(picture, words).into_any_element();
    }
    let about = [title(inks, timer.title.clone())]
        .into_iter()
        .chain((!timer.subtitle.is_empty()).then(|| label(inks, timer.subtitle.clone())))
        .collect();
    div()
        .w_full()
        .min_w_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(CARD_PAD))
        .child(beside(picture, stack(false, vec![left])).flex_none())
        .child(stack(true, about).flex_shrink(1.))
        .into_any_element()
}

/// The part of a track not yet reached.
fn track(ink: Hsla) -> Hsla {
    ink.opacity(0.22)
}

/// A thin bar `fill` of the way across.
pub(super) fn bar(fill: f32, ink: Hsla) -> Div {
    div()
        .w_full()
        .h(px(CARD_BAR))
        .rounded_full()
        .bg(track(ink))
        .child(
            div()
                .h_full()
                .rounded_full()
                .bg(ink)
                .w(gpui_kit::relative(fill.clamp(0.0, 1.0))),
        )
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

/// A gauge's ring, holding its icon inside when it has one.
fn ring_holding(fraction: f32, dial: bool, ink: Hsla, inner: Option<AnyElement>) -> AnyElement {
    div()
        .size(px(CARD_FACE))
        .flex_none()
        .relative()
        .child(ring(fraction, dial, ink).size(px(CARD_FACE)))
        .children(inner.map(|inner| {
            div()
                .absolute()
                .inset(px(RING_ROOM))
                .flex()
                .items_center()
                .justify_center()
                .child(inner)
        }))
        .into_any_element()
}

fn laid((x, y): (f32, f32)) -> gpui_kit::Point<gpui_kit::Pixels> {
    point(px(x), px(y))
}

/// A disc of `radius` around `centre`, in the window's own points.
fn dot(window: &mut Window, (x, y): (f32, f32), radius: f32, ink: Hsla) {
    let round = laid((radius, radius));
    let mut path = PathBuilder::fill();
    path.move_to(laid((x - radius, y)));
    path.arc_to(round, px(0.0), false, true, laid((x + radius, y)));
    path.arc_to(round, px(0.0), false, true, laid((x - radius, y)));
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, ink);
    }
}

/// A line through `points`.
fn stroke(window: &mut Window, points: &[(f32, f32)], width: f32, ink: Hsla) {
    let Some((first, rest)) = points.split_first() else {
        return;
    };
    let mut path = PathBuilder::stroke(px(width));
    path.move_to(laid(*first));
    for at in rest {
        path.line_to(laid(*at));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, ink);
    }
}

/// A gauge `fraction` full: its track, then the fraction over it with round ends.
fn ring(fraction: f32, dial: bool, ink: Hsla) -> Canvas<()> {
    canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            let side = f32::from(bounds.size.width);
            let width = (side * 0.11).clamp(2.5, 4.5);
            let centre = (
                f32::from(bounds.origin.x) + side / 2.0,
                f32::from(bounds.origin.y) + side / 2.0,
            );
            let radius = (side - width) / 2.0;
            let (start, whole) = ring_arc(dial);
            stroke(
                window,
                &arc_points(centre, radius, start, whole),
                width,
                track(ink),
            );
            let sweep = whole * fraction.clamp(0.0, 1.0);
            if sweep <= 0.0 {
                return;
            }
            let reached = arc_points(centre, radius, start, sweep);
            stroke(window, &reached, width, ink);
            for end in [reached.first(), reached.last()].into_iter().flatten() {
                dot(window, *end, width / 2.0, ink);
            }
        },
    )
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

/// A chart's line over its own fading light, broken at its gaps, its last reading marked.
fn spark(points: Vec<Option<f64>>, min: Option<f64>, max: Option<f64>, ink: Hsla) -> Div {
    let line = canvas(
        |_, _, _| (),
        move |bounds, _, window, _| {
            if points.iter().flatten().count() < 2 {
                return;
            }
            let (left, top) = (
                f32::from(bounds.origin.x),
                f32::from(bounds.origin.y) + SPARK_GLOW,
            );
            let width = f32::from(bounds.size.width) - SPARK_GLOW;
            let height = f32::from(bounds.size.height) - SPARK_GLOW * 2.0;
            let foot = top + height + SPARK_GLOW;
            let across: Vec<Option<(f32, f32)>> = spark_points(&points, min, max, width, height)
                .into_iter()
                .map(|at| at.map(|(x, y)| (left + x, top + y)))
                .collect();
            let light = linear_gradient(
                180.0,
                linear_color_stop(ink.opacity(0.34), 0.0),
                linear_color_stop(ink.opacity(0.0), 1.0),
            );
            for run in across.split(|at| at.is_none()) {
                let run: Vec<(f32, f32)> = run.iter().flatten().copied().collect();
                let (Some(first), Some(last)) = (run.first(), run.last()) else {
                    continue;
                };
                let mut under = PathBuilder::fill();
                under.move_to(laid((first.0, foot)));
                for at in &run {
                    under.line_to(laid(*at));
                }
                under.line_to(laid((last.0, foot)));
                under.close();
                if let Ok(under) = under.build() {
                    window.paint_path(under, light);
                }
                stroke(window, &run, 1.75, ink);
            }
            if let Some(last) = across.iter().rev().flatten().next() {
                dot(window, *last, SPARK_GLOW, ink.opacity(0.28));
                dot(window, *last, SPARK_DOT, ink);
            }
        },
    );
    div()
        .w_full()
        .h(px(CARD_SPARK))
        .child(line.size_full())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ring_goes_all_the_way_round_from_the_top_and_a_dial_over_the_top() {
        let close =
            |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < 1e-3 && (a.1 - b.1).abs() < 1e-3;
        let (start, sweep) = ring_arc(false);
        let ring = arc_points((10.0, 10.0), 5.0, start, sweep);
        assert!(close(ring[0], (10.0, 5.0)), "a ring starts at the top");
        assert!(
            close(*ring.last().unwrap(), (10.0, 5.0)),
            "and closes there"
        );
        let (start, sweep) = ring_arc(true);
        let dial = arc_points((10.0, 10.0), 5.0, start, sweep);
        assert!(
            dial[0].0 < 10.0 && dial[0].1 > 10.0,
            "a dial starts lower left"
        );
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
        assert_eq!(
            below,
            vec![Some((0.0, 20.0)), Some((10.0, 20.0))],
            "all at the bottom"
        );
        let above = spark_points(&[Some(150.0), Some(120.0)], None, Some(100.0), 10.0, 20.0);
        assert_eq!(above.len(), 2);
        let crossed = spark_points(&[Some(1.0), Some(3.0)], Some(9.0), Some(2.0), 10.0, 20.0);
        assert_eq!(
            crossed,
            vec![Some((0.0, 20.0)), Some((10.0, 0.0))],
            "both bounds dropped"
        );
        assert_eq!(
            spark_points(&[None, None], None, None, 10.0, 20.0),
            vec![None, None]
        );
    }

    #[test]
    fn wider_tiles_show_more_columns() {
        assert_eq!(columns_across(3), 1);
        assert_eq!(columns_across(6), 2);
        assert_eq!(columns_across(8), 3);
        assert_eq!(columns_across(12), 4);
    }
}
