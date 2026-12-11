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

fn focused(launcher: &mut Launcher) -> Option<usize> {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.card_focused())
}

fn default_row() -> Vec<RowCard> {
    vec![card("flashrail:clock", 6), card("flashrail:weather", 6)]
}

#[gpui::test]
fn up_from_the_first_row_focuses_a_card_and_down_gives_the_list_back(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain_with(default_row()));
    assert_eq!(focused(&mut launcher), None);
    launcher.pressed("up");
    assert_eq!(focused(&mut launcher), Some(0));
    assert!(launcher.cx.debug_bounds("card-focused").is_some());
    launcher.pressed("right");
    assert_eq!(focused(&mut launcher), Some(1));
    launcher.pressed("right");
    assert_eq!(focused(&mut launcher), Some(1), "no wrap past the last card");
    launcher.pressed("down");
    assert_eq!(focused(&mut launcher), None);
    assert_eq!(launcher.selected(), 0, "the list's first row has it again");
}

#[gpui::test]
fn up_from_a_card_does_not_wrap_the_list_and_typing_goes_to_the_field(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain_with(default_row()));
    launcher.pressed("up");
    launcher.pressed("up");
    assert_eq!(focused(&mut launcher), None);
    assert_eq!(launcher.selected(), 0, "Up from a card never selects the list's last row");
    launcher.pressed("up");
    launcher.typed("c");
    assert_eq!(launcher.query(), "c");
    assert_eq!(focused(&mut launcher), None);
    assert!(!shown(&mut launcher));
}

#[gpui::test]
fn enter_on_a_built_in_card_opens_its_settings(cx: &mut TestAppContext) {
    let brain = brain_with(default_row());
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("up");
    launcher.pressed("enter");
    assert!(brain
        .calls()
        .contains(&BrainCall::OpenSettings(Some("widgets".into()))));
}

#[gpui::test]
fn a_cards_panel_offers_what_changes_it_and_removes_it(cx: &mut TestAppContext) {
    use flashrail_core::widgets::row::RowChange;
    let brain = brain_with(default_row());
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("ctrl-k");
    let titles = launcher.view.read_with(launcher.cx, |view, _| {
        let (entries, open) = view.panel();
        assert!(open.is_some(), "the panel is open");
        entries.iter().map(|one| one.title.clone()).collect::<Vec<_>>()
    });
    assert_eq!(
        titles,
        ["Configure Widget", "Move Left", "Make Smaller", "Remove Widget"]
    );
    launcher.typed("remove");
    launcher.pressed("enter");
    assert!(brain
        .calls()
        .contains(&BrainCall::ChangeCard(RowChange::Remove("flashrail:weather".into()))));
    assert_eq!(
        focused(&mut launcher),
        Some(0),
        "the focus stays on the row, on the card left"
    );
    assert!(launcher.cx.debug_bounds("card-1").is_none());
}

#[gpui::test]
fn chords_move_and_resize_the_focused_card_and_the_focus_follows(cx: &mut TestAppContext) {
    use flashrail_core::widgets::row::RowChange;
    let brain = brain_with(default_row());
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("up");
    launcher.pressed("ctrl-alt-right");
    assert!(brain.calls().contains(&BrainCall::ChangeCard(RowChange::Shift(
        "flashrail:clock".into(),
        false
    ))));
    assert_eq!(focused(&mut launcher), Some(1), "the focus moved with the clock");
    launcher.pressed("ctrl--");
    assert!(brain.calls().contains(&BrainCall::ChangeCard(RowChange::Resize(
        "flashrail:clock".into(),
        false
    ))));
    let widths = launcher.view.read_with(launcher.cx, |view, _| {
        view.row_cards().iter().map(|one| one.units).collect::<Vec<_>>()
    });
    assert_eq!(widths, [6, 4]);
}

/// The launcher made compact, its window the folded row's height, and a frame drawn.
fn compact_at(launcher: &mut Launcher, tall: f32) {
    let view = launcher.view.clone();
    let size = flashrail_core::presenter::LauncherSize {
        width: 750.0,
        height: 475.0,
        compact: Some(flashrail_core::presenter::Compact { favorites: false }),
    };
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.set_size(size, cx)));
    launcher
        .cx
        .simulate_resize(gpui::size(gpui::px(750.), gpui::px(tall)));
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn folds(launcher: &Launcher) -> Vec<String> {
    launcher
        .commands()
        .into_iter()
        .map(|command| format!("{command:?}"))
        .filter(|said| said.starts_with("Fold"))
        .collect()
}

#[gpui::test]
fn a_compact_launcher_with_cards_folds_to_its_row_and_opens_as_the_person_types(
    cx: &mut TestAppContext,
) {
    use flashrail_core::launcher::fold::{FoldTo, ROW};
    let mut launcher = open_over(cx, brain_with(default_row()));
    let _ = launcher.commands();
    compact_at(&mut launcher, ROW as f32);
    let view = launcher.view.clone();
    let placed = launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.placed_fold(cx)));
    assert_eq!(placed, FoldTo::Row, "a summon is placed at the row's height at once");
    assert!(launcher.cx.debug_bounds("widget-row").is_some(), "the cards are drawn");
    assert!(launcher.cx.debug_bounds("row-0").is_none(), "no list under them");
    assert!(launcher.cx.debug_bounds("foot").is_none(), "no foot under them");
    launcher.typed("fi");
    assert_eq!(folds(&launcher), ["Fold(Open)"]);
    launcher.pressed("backspace backspace");
    assert_eq!(folds(&launcher), ["Fold(Row)"], "emptied, it folds to the row, not the bar");
}

#[gpui::test]
fn the_glass_and_its_corners_follow_the_window_while_a_fold_opens(cx: &mut TestAppContext) {
    use flashrail_core::launcher::fold::ROW;
    let mut launcher = open_over(cx, brain_with(default_row()));
    compact_at(&mut launcher, ROW as f32);
    launcher.typed("fi");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let glass = launcher.cx.debug_bounds("window-glass").expect("the glass");
    assert!(
        (f32::from(glass.size.height) - ROW as f32).abs() < 0.5,
        "the glass ends at the window's foot, so its corners show while the page is laid out \
         at the open height: {:?}",
        glass.size
    );
}

#[gpui::test]
fn folded_to_the_row_down_focuses_a_card_and_up_gives_the_field_back(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain_with(default_row()));
    compact_at(&mut launcher, flashrail_core::launcher::fold::ROW as f32);
    launcher.pressed("down");
    assert_eq!(focused(&mut launcher), Some(0));
    launcher.pressed("right");
    assert_eq!(focused(&mut launcher), Some(1));
    launcher.pressed("up");
    assert_eq!(focused(&mut launcher), None);
    assert!(launcher.query().is_empty());
}

#[gpui::test]
fn a_compact_launcher_with_an_empty_row_folds_to_its_bar(cx: &mut TestAppContext) {
    use flashrail_core::launcher::fold::FoldTo;
    let mut launcher = open_over(cx, brain_with(Vec::new()));
    compact_at(&mut launcher, flashrail_core::launcher::fold::BAR as f32);
    let view = launcher.view.clone();
    let placed = launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.placed_fold(cx)));
    assert_eq!(placed, FoldTo::Bar);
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
