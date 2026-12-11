//! The widget row under the search field: when it shows, where its cards sit, what it moves in
//! the list, and which feeds it reads.

use std::sync::Arc;

use flashrail_core::preferences::{RowCard, Widgets};
use flashrail_core::weather::Weather;
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use flashrail_native::ui::cards::ROW_BAND;
use flashrail_native::ui::launcher::{list_top, LIST_INSET};
use gpui::TestAppContext;

use crate::{open_over, row, Launcher};

fn card(id: &str, units: u8) -> RowCard {
    RowCard {
        id: id.into(),
        units,
    }
}

/// A brain whose saved row is `cards`, its place Seattle, with a list of three applications.
fn brain_with(cards: Vec<RowCard>) -> Arc<FakeBrain> {
    let brain = Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Alpha", "", "Application"),
        row("app", "Beta", "", "Application"),
        row("app", "Gamma", "", "Application"),
    ]);
    let mut prefs = Widgets::default();
    prefs.set_row(cards);
    prefs.place.name = "Seattle".into();
    brain.set_widgets_prefs(prefs);
    brain.set_weather(Ok(Weather {
        place: "Seattle".into(),
        temperature: 58.0,
        feels_like: 56.0,
        high: 62.0,
        low: 48.0,
        code: 3,
        is_day: true,
        unit: 'F',
    }));
    brain
}

fn shown(launcher: &mut Launcher) -> bool {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.widgets().shown)
}

#[gpui::test]
fn the_row_shows_on_an_empty_root_and_hides_while_typing(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card("flashrail:clock", 6), card("flashrail:weather", 6)]);
    let mut launcher = open_over(cx, brain);
    assert!(shown(&mut launcher));
    assert!(launcher.cx.debug_bounds("widget-row").is_some());
    let first = launcher.cx.debug_bounds("row-0").expect("the first row");
    assert!(
        f32::from(first.origin.y) >= list_top(true),
        "the list starts under the cards: row 0 at {}",
        f32::from(first.origin.y)
    );
    let viewport = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.scroll().1)
    };
    let with_row = viewport(&mut launcher);
    launcher.typed("a");
    assert!(!shown(&mut launcher), "typing hides the row");
    assert!(launcher.cx.debug_bounds("widget-row").is_none());
    assert!(
        (viewport(&mut launcher) - with_row - ROW_BAND).abs() < 0.5,
        "the list takes the row's room back"
    );
    launcher.pressed("backspace");
    assert!(shown(&mut launcher), "an empty field shows it again");
}

/// With the row showing, the pointer over a list row names that row, and over a card names none.
#[gpui::test]
fn the_pointer_finds_list_rows_under_the_cards(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card("flashrail:clock", 6), card("flashrail:weather", 6)]);
    let mut launcher = open_over(cx, brain);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let over = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.pointer_row())
    };
    let second = launcher.cx.debug_bounds("row-1").expect("the second row");
    launcher
        .cx
        .simulate_mouse_move(second.center(), None, gpui::Modifiers::none());
    assert_eq!(over(&mut launcher), Some(1));
    let clock = launcher.cx.debug_bounds("card-0").expect("the clock");
    launcher
        .cx
        .simulate_mouse_move(clock.center(), None, gpui::Modifiers::none());
    assert_eq!(over(&mut launcher), None, "a card is not a list row");
}

#[gpui::test]
fn the_cards_line_up_with_the_lists_slab(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card("flashrail:clock", 6), card("flashrail:weather", 6)]);
    let mut launcher = open_over(cx, brain);
    let width = launcher
        .cx
        .update(|window, _| f32::from(window.viewport_size().width));
    let left = launcher.cx.debug_bounds("card-0").expect("the clock");
    let right = launcher.cx.debug_bounds("card-1").expect("the weather");
    assert!((f32::from(left.origin.x) - LIST_INSET).abs() < 0.5);
    assert!(
        (f32::from(right.origin.x + right.size.width) - (width - LIST_INSET)).abs() < 0.5,
        "the last card ends at the slab's right edge"
    );
    assert!((f32::from(left.size.width) - f32::from(right.size.width)).abs() < 0.5);
}

#[gpui::test]
fn an_empty_row_shows_nothing(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain_with(Vec::new()));
    assert!(!shown(&mut launcher));
    assert!(launcher.cx.debug_bounds("widget-row").is_none());
    let first = launcher.cx.debug_bounds("row-0").expect("the first row");
    assert!(f32::from(first.origin.y) < list_top(true));
}

#[gpui::test]
fn widgets_off_in_root_shows_nothing_and_reads_nothing(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card("flashrail:clock", 6), card("flashrail:weather", 6)]);
    let mut prefs = Widgets::default();
    prefs.in_root = false;
    prefs.place.name = "Seattle".into();
    brain.set_widgets_prefs(prefs);
    let mut launcher = open_over(cx, brain.clone());
    assert!(!shown(&mut launcher));
    assert!(
        !brain
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::WeatherNow | BrainCall::WorldClockReadings)),
        "widgets off fetches nothing"
    );
}

#[gpui::test]
fn the_default_row_reads_the_weather_for_its_place(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card("flashrail:clock", 6), card("flashrail:weather", 6)]);
    let mut launcher = open_over(cx, brain.clone());
    assert!(shown(&mut launcher));
    assert!(brain.calls().contains(&BrainCall::WeatherNow));
    assert!(
        !brain.calls().contains(&BrainCall::WorldClockReadings),
        "no world clock card, no world clock reads"
    );
}

#[gpui::test]
fn a_weather_card_with_no_place_asks_for_one_and_reads_nothing(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card("flashrail:weather", 6)]);
    let mut prefs = Widgets::default();
    prefs.set_row(vec![card("flashrail:weather", 6)]);
    brain.set_widgets_prefs(prefs);
    let mut launcher = open_over(cx, brain.clone());
    assert!(shown(&mut launcher), "the weather card asks for a place instead");
    assert!(!brain.calls().contains(&BrainCall::WeatherNow));
}
