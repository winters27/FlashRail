//! An extension widget's card, read from the tree its run rendered: one of the eight `Widget.*`
//! templates of `@raycast/api` 2.16 with its items, clamped to what a card can show, or the
//! empty state the widget gave for when it has nothing to show.

use crate::exthost::view::{
    accessories_of, collect_actions, color_of, icon_of, prop_bool, prop_str, Accessory, ActionEntry,
    ElementNode, ExtColor, ExtIcon, ViewTree,
};
use serde_json::Value;

/// The most items a template keeps: Raycast's twelve.
pub const MOST_ITEMS: usize = 12;

/// The most points a chart draws: the last 120.
pub const MOST_POINTS: usize = 120;

/// What the card shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Template {
    /// The widget's `Widget.EmptyState`.
    Empty { title: String, subtitle: String },
    /// A template with no content and no empty state of its own: the widget's name, and
    /// "Nothing here yet" once it is done loading.
    Nothing { title: String },
    Status { title: String, subtitle: String },
    Stats(Vec<Stat>),
    Gauges { dial: bool, items: Vec<Gauge> },
    List { rows: bool, items: Vec<ListItem> },
    Charts(Vec<Chart>),
    Media(Media),
    Timer(Timer),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stat {
    pub title: String,
    pub value: String,
    pub fraction: Option<f32>,
    pub color: Option<ExtColor>,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gauge {
    pub title: String,
    pub subtitle: String,
    /// The reading as shown: the widget's, or the fraction as a rounded percentage.
    pub value: String,
    pub fraction: Option<f32>,
    pub color: Option<ExtColor>,
    pub icon: Option<ExtIcon>,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    pub title: String,
    pub subtitle: String,
    pub accessories: Vec<Accessory>,
    pub icon: Option<ExtIcon>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Chart {
    pub title: String,
    pub accessories: Vec<Accessory>,
    /// The values left to right, `None` a gap, already cut to the last [`MOST_POINTS`].
    pub points: Vec<Option<f64>>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub color: Option<ExtColor>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Media {
    pub title: String,
    pub artist: String,
    pub position: f64,
    pub duration: Option<f64>,
    /// Milliseconds since the Unix epoch the position was read at.
    pub observed_at: f64,
    pub playing: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Timer {
    pub title: String,
    pub subtitle: String,
    /// Milliseconds since the Unix epoch.
    pub ends_at: Option<f64>,
    pub started_at: Option<f64>,
    pub duration: Option<f64>,
    pub paused_at: Option<f64>,
    pub color: Option<ExtColor>,
}

/// A card: what it shows, whether the widget is still loading it, and its actions.
#[derive(Debug, Clone)]
pub struct Card {
    pub template: Template,
    pub loading: bool,
    /// The whole card's actions, the first its primary one.
    pub actions: Vec<ActionEntry>,
}

impl Card {
    /// Whether the run that rendered this is done: its widget said it is no longer loading.
    pub fn complete(&self) -> bool {
        !self.loading
    }
}

/// Why a tree is not a card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotACard {
    /// Nothing rendered yet.
    Nothing,
    /// The widget rendered something other than a `Widget.*` template.
    Unsupported(String),
}

impl NotACard {
    /// What the card says instead.
    pub fn words(&self) -> String {
        match self {
            Self::Nothing => String::new(),
            Self::Unsupported(tag) => format!("Flashrail can't show a {tag} in a widget."),
        }
    }
}

/// The card the widget titled `name` rendered into `tree`, its colours for a `light` theme.
pub fn of_tree(tree: &ViewTree, name: &str, light: bool) -> Result<Card, NotACard> {
    let top = tree.top().ok_or(NotACard::Nothing)?;
    let template = template_of(tree, top, name, light)?;
    Ok(Card {
        template,
        loading: prop_bool(top, "isLoading"),
        actions: collect_actions(tree, top),
    })
}

fn template_of(
    tree: &ViewTree,
    top: &ElementNode,
    name: &str,
    light: bool,
) -> Result<Template, NotACard> {
    let items = |tag: &str| -> Vec<&ElementNode> {
        tree.element_children(top)
            .into_iter()
            .filter(|child| child.tag == tag)
            .take(MOST_ITEMS)
            .collect()
    };
    let or_empty = |template: Template, has_content: bool| {
        if has_content {
            template
        } else {
            empty_of(tree, top, name)
        }
    };
    Ok(match top.tag.as_str() {
        "Widget.EmptyState" => Template::Empty {
            title: prop_str(top, "title"),
            subtitle: prop_str(top, "subtitle"),
        },
        "Widget.Status" => Template::Status {
            title: prop_str(top, "title"),
            subtitle: prop_str(top, "subtitle"),
        },
        "Widget.Stats" => {
            let stats: Vec<Stat> = items("Widget.Stats.Item")
                .into_iter()
                .map(|item| Stat {
                    title: prop_str(item, "title"),
                    value: prop_str(item, "value"),
                    fraction: fraction_of(item),
                    color: color_of(item.props.get("color"), light),
                    stale: prop_bool(item, "isStale"),
                })
                .collect();
            let any = !stats.is_empty();
            or_empty(Template::Stats(stats), any)
        }
        "Widget.Gauges" => {
            let gauges: Vec<Gauge> = items("Widget.Gauges.Item")
                .into_iter()
                .map(|item| {
                    let fraction = fraction_of(item);
                    let given = prop_str(item, "value");
                    Gauge {
                        title: prop_str(item, "title"),
                        subtitle: prop_str(item, "subtitle"),
                        value: if given.is_empty() {
                            fraction
                                .map(|f| format!("{}%", (f * 100.0).round() as i64))
                                .unwrap_or_default()
                        } else {
                            given
                        },
                        fraction,
                        color: color_of(item.props.get("color"), light),
                        icon: icon_of(item.props.get("icon"), light),
                        stale: prop_bool(item, "isStale"),
                    }
                })
                .collect();
            let any = !gauges.is_empty();
            or_empty(
                Template::Gauges {
                    dial: prop_str(top, "variant") == "dial",
                    items: gauges,
                },
                any,
            )
        }
        "Widget.List" => {
            let list: Vec<ListItem> = items("Widget.List.Item")
                .into_iter()
                .map(|item| ListItem {
                    title: prop_str(item, "title"),
                    subtitle: prop_str(item, "subtitle"),
                    accessories: accessories_of(item, light),
                    icon: icon_value(item.props.get("icon"), light),
                })
                .collect();
            let any = !list.is_empty();
            or_empty(
                Template::List {
                    rows: prop_str(top, "layout") == "rows",
                    items: list,
                },
                any,
            )
        }
        "Widget.Charts" => {
            let charts: Vec<Chart> = items("Widget.Charts.Item")
                .into_iter()
                .map(|item| Chart {
                    title: prop_str(item, "title"),
                    accessories: accessories_of(item, light),
                    points: points_of(item.props.get("points")),
                    min: item.props.get("min").and_then(Value::as_f64),
                    max: item.props.get("max").and_then(Value::as_f64),
                    color: color_of(item.props.get("color"), light),
                })
                .collect();
            let any = !charts.is_empty();
            or_empty(Template::Charts(charts), any)
        }
        "Widget.Media" => match top.props.get("media").and_then(Value::as_object) {
            Some(media) => Template::Media(Media {
                title: media
                    .get("title")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                artist: media
                    .get("artist")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                position: media.get("position").and_then(Value::as_f64).unwrap_or(0.0),
                duration: media.get("duration").and_then(Value::as_f64),
                observed_at: media
                    .get("observedAt")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.0),
                playing: media
                    .get("isPlaying")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            }),
            None => empty_of(tree, top, name),
        },
        "Widget.Timer" => {
            let ends_at = time_of(top.props.get("endsAt"));
            let started_at = time_of(top.props.get("startedAt"));
            or_empty(
                Template::Timer(Timer {
                    title: prop_str(top, "title"),
                    subtitle: prop_str(top, "subtitle"),
                    ends_at,
                    started_at,
                    duration: top.props.get("duration").and_then(Value::as_f64),
                    paused_at: time_of(top.props.get("pausedAt")),
                    color: color_of(top.props.get("color"), light),
                }),
                ends_at.is_some() || started_at.is_some(),
            )
        }
        other => return Err(NotACard::Unsupported(other.to_string())),
    })
}

/// The template's `Widget.EmptyState` child, or [`Template::Nothing`].
fn empty_of(tree: &ViewTree, top: &ElementNode, name: &str) -> Template {
    match tree
        .element_children(top)
        .into_iter()
        .find(|child| child.tag == "Widget.EmptyState")
    {
        Some(empty) => Template::Empty {
            title: prop_str(empty, "title"),
            subtitle: prop_str(empty, "subtitle"),
        },
        None => Template::Nothing {
            title: name.to_string(),
        },
    }
}

/// A fraction drawn at its nearer end when it lies past 0 or 1.
fn fraction_of(item: &ElementNode) -> Option<f32> {
    item.props
        .get("fraction")
        .and_then(Value::as_f64)
        .filter(|f| f.is_finite())
        .map(|f| f.clamp(0.0, 1.0) as f32)
}

/// A list item's icon, plain or as `{ value, tooltip }`.
fn icon_value(value: Option<&Value>, light: bool) -> Option<ExtIcon> {
    match value {
        Some(Value::Object(map)) if map.contains_key("tooltip") => icon_of(map.get("value"), light),
        other => icon_of(other, light),
    }
}

/// A chart's readings: numbers evenly spaced, or `{ time, value }` points in time order; NaN
/// and the infinities left out, `null` a gap; the last [`MOST_POINTS`].
pub fn points_of(value: Option<&Value>) -> Vec<Option<f64>> {
    let Some(entries) = value.and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut timed: Vec<(f64, Option<f64>)> = Vec::new();
    let mut plain: Vec<Option<f64>> = Vec::new();
    for entry in entries {
        match entry {
            Value::Object(point) => {
                let Some(at) = time_of(point.get("time")) else {
                    continue;
                };
                match point.get("value") {
                    Some(Value::Null) | None => timed.push((at, None)),
                    Some(v) => {
                        if let Some(n) = v.as_f64().filter(|n| n.is_finite()) {
                            timed.push((at, Some(n)));
                        }
                    }
                }
            }
            Value::Null => plain.push(None),
            other => {
                if let Some(n) = other.as_f64().filter(|n| n.is_finite()) {
                    plain.push(Some(n));
                }
            }
        }
    }
    let mut points = if timed.is_empty() {
        plain
    } else {
        timed.sort_by(|a, b| a.0.total_cmp(&b.0));
        timed.into_iter().map(|(_, v)| v).collect()
    };
    if points.len() > MOST_POINTS {
        points.drain(..points.len() - MOST_POINTS);
    }
    points
}

/// A time a widget gave: milliseconds since the Unix epoch, or a `Date` as JSON writes it.
pub fn time_of(value: Option<&Value>) -> Option<f64> {
    match value? {
        Value::Number(n) => n.as_f64().filter(|n| n.is_finite()),
        Value::String(text) => chrono::DateTime::parse_from_rfc3339(text)
            .ok()
            .map(|at| at.timestamp_millis() as f64),
        _ => None,
    }
}

/// The line under a gauge's reading. A ring with an icon shows its subtitle there (its title is
/// the icon's tooltip), unless it has neither a reading nor a subtitle; every other gauge shows
/// its title.
pub fn gauge_label(gauge: &Gauge, dial: bool) -> &str {
    let iconed_ring = !dial && gauge.icon.is_some();
    if iconed_ring && !gauge.subtitle.is_empty() {
        &gauge.subtitle
    } else {
        &gauge.title
    }
}

/// A countdown or stopwatch reading at `now` (milliseconds since the Unix epoch), as a clock
/// shows it: `m:ss` under an hour, `h:mm:ss` from one. A countdown stays at zero once it ends.
pub fn timer_reading(timer: &Timer, now: f64) -> String {
    let at = timer.paused_at.unwrap_or(now);
    let millis = match (timer.ends_at, timer.started_at) {
        (Some(ends), _) => (ends - at).max(0.0),
        (None, Some(started)) => (at - started).max(0.0),
        (None, None) => 0.0,
    };
    let seconds = (millis / 1000.0).ceil() as u64;
    let (h, m, s) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

/// How far a countdown with a `duration` has filled, 0 to 1, at `now`.
pub fn timer_fill(timer: &Timer, now: f64) -> Option<f32> {
    let (ends, duration) = (timer.ends_at?, timer.duration?);
    if duration <= 0.0 {
        return None;
    }
    let at = timer.paused_at.unwrap_or(now);
    let left = (ends - at).clamp(0.0, duration);
    Some((1.0 - left / duration) as f32)
}

/// Media's position at `now`, advanced from its reading while it plays, held at its duration.
pub fn media_position(media: &Media, now: f64) -> f64 {
    let moved = if media.playing {
        ((now - media.observed_at) / 1000.0).max(0.0)
    } else {
        0.0
    };
    let at = media.position + moved;
    media.duration.map_or(at, |d| at.min(d))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tree_of(ops: Value) -> ViewTree {
        let mut tree = ViewTree::new();
        tree.apply_value(&ops).expect("ops apply");
        tree
    }

    #[test]
    fn a_stats_widget_reads_its_items_clamped() {
        let tree = tree_of(json!([
            { "op": "create", "id": 1, "$t": "Widget.Stats", "props": { "isLoading": false } },
            { "op": "create", "id": 2, "$t": "Widget.Stats.Item", "props": { "title": "Stars", "value": "1,204", "fraction": 1.4 } },
            { "op": "create", "id": 3, "$t": "Widget.Stats.Item", "props": { "title": "Forks", "value": "88", "isStale": true } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 },
            { "op": "append", "parent": 1, "child": 3 }
        ]));
        let card = of_tree(&tree, "Repo", false).expect("a card");
        assert!(card.complete());
        let Template::Stats(stats) = card.template else {
            panic!("not stats: {:?}", card.template);
        };
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].value, "1,204");
        assert_eq!(stats[0].fraction, Some(1.0), "a fraction past 1 is drawn at 1");
        assert!(stats[1].stale);
    }

    #[test]
    fn a_template_with_no_items_shows_its_empty_state_or_the_widgets_name() {
        let given = tree_of(json!([
            { "op": "create", "id": 1, "$t": "Widget.List", "props": { "isLoading": false } },
            { "op": "create", "id": 2, "$t": "Widget.EmptyState", "props": { "title": "No issues assigned", "subtitle": "Enjoy" } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 }
        ]));
        assert_eq!(
            of_tree(&given, "Issues", false).unwrap().template,
            Template::Empty {
                title: "No issues assigned".into(),
                subtitle: "Enjoy".into()
            }
        );
        let bare = tree_of(json!([
            { "op": "create", "id": 1, "$t": "Widget.Gauges", "props": { "isLoading": true } },
            { "op": "append", "parent": 0, "child": 1 }
        ]));
        let card = of_tree(&bare, "Disk", false).unwrap();
        assert!(!card.complete());
        assert_eq!(
            card.template,
            Template::Nothing {
                title: "Disk".into()
            }
        );
    }

    #[test]
    fn a_gauge_without_a_reading_shows_its_fraction_as_a_percentage() {
        let tree = tree_of(json!([
            { "op": "create", "id": 1, "$t": "Widget.Gauges", "props": { "isLoading": false, "variant": "dial" } },
            { "op": "create", "id": 2, "$t": "Widget.Gauges.Item", "props": { "title": "CPU", "fraction": 0.426 } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 }
        ]));
        let Template::Gauges { dial, items } = of_tree(&tree, "Load", false).unwrap().template
        else {
            panic!("not gauges");
        };
        assert!(dial);
        assert_eq!(items[0].value, "43%");
    }

    #[test]
    fn a_ring_with_an_icon_shows_its_subtitle_under_the_reading() {
        let gauge = Gauge {
            title: "Infernape".into(),
            subtitle: "#0392 · Fire / Fighting".into(),
            value: "Infernape".into(),
            fraction: Some(1.0),
            color: None,
            icon: icon_of(Some(&json!("https://example.com/392.png")), false),
            stale: false,
        };
        assert_eq!(gauge_label(&gauge, false), "#0392 · Fire / Fighting");
        assert_eq!(gauge_label(&gauge, true), "Infernape", "a dial shows no icon");
        let plain = Gauge { icon: None, ..gauge.clone() };
        assert_eq!(gauge_label(&plain, false), "Infernape");
        let bare = Gauge { subtitle: String::new(), ..gauge };
        assert_eq!(gauge_label(&bare, false), "Infernape");
    }

    #[test]
    fn something_other_than_a_widget_template_is_not_a_card() {
        let tree = tree_of(json!([
            { "op": "create", "id": 1, "$t": "List", "props": {} },
            { "op": "append", "parent": 0, "child": 1 }
        ]));
        assert_eq!(
            of_tree(&tree, "x", false).unwrap_err(),
            NotACard::Unsupported("List".into())
        );
        assert_eq!(
            of_tree(&ViewTree::new(), "x", false).unwrap_err(),
            NotACard::Nothing
        );
    }

    #[test]
    fn chart_points_take_numbers_or_timed_readings_and_keep_the_last_120() {
        let plain: Vec<Value> = (0..130).map(|n| json!(n)).collect();
        let points = points_of(Some(&Value::Array(plain)));
        assert_eq!(points.len(), MOST_POINTS);
        assert_eq!(points[0], Some(10.0));
        let timed = json!([
            { "time": "2026-12-11T10:00:02Z", "value": 3 },
            { "time": 1_765_447_200_000_i64, "value": null },
            { "time": "2026-12-11T10:00:01Z", "value": 2 }
        ]);
        assert_eq!(points_of(Some(&timed)), vec![None, Some(2.0), Some(3.0)]);
        assert_eq!(points_of(Some(&json!([1, "x", null, 2]))), vec![Some(1.0), None, Some(2.0)]);
    }

    #[test]
    fn a_timer_counts_down_to_zero_or_up_from_its_start_and_holds_when_paused() {
        let mut timer = Timer {
            title: "Tea".into(),
            subtitle: String::new(),
            ends_at: Some(100_000.0),
            started_at: None,
            duration: Some(200_000.0),
            paused_at: None,
            color: None,
        };
        assert_eq!(timer_reading(&timer, 10_000.0), "1:30");
        assert_eq!(timer_reading(&timer, 500_000.0), "0:00");
        assert_eq!(timer_fill(&timer, 0.0), Some(0.5));
        timer.paused_at = Some(40_000.0);
        assert_eq!(timer_reading(&timer, 90_000.0), "1:00");
        timer.ends_at = None;
        timer.paused_at = None;
        timer.started_at = Some(0.0);
        assert_eq!(timer_reading(&timer, 3_725_000.0), "1:02:05");
    }

    #[test]
    fn media_moves_on_while_playing_and_stops_at_its_end() {
        let media = Media {
            title: "Song".into(),
            artist: String::new(),
            position: 10.0,
            duration: Some(30.0),
            observed_at: 1_000.0,
            playing: true,
        };
        assert_eq!(media_position(&media, 6_000.0), 15.0);
        assert_eq!(media_position(&media, 99_000.0), 30.0);
        let paused = Media {
            playing: false,
            ..media
        };
        assert_eq!(media_position(&paused, 99_000.0), 10.0);
    }

    #[test]
    fn the_cards_actions_come_from_its_action_panel() {
        let tree = tree_of(json!([
            { "op": "create", "id": 1, "$t": "Widget.Status", "props": { "isLoading": false, "title": "All good" } },
            { "op": "create", "id": 2, "$t": "$slot", "props": { "name": "actions" } },
            { "op": "create", "id": 3, "$t": "ActionPanel", "props": {} },
            { "op": "create", "id": 4, "$t": "Action.OpenInBrowser", "props": { "title": "Open Status Page", "url": "https://example.com" } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 },
            { "op": "append", "parent": 2, "child": 3 },
            { "op": "append", "parent": 3, "child": 4 }
        ]));
        let card = of_tree(&tree, "Status", false).unwrap();
        assert_eq!(card.actions.len(), 1);
        assert_eq!(card.actions[0].title, "Open Status Page");
    }
}
