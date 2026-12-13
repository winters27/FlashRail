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

pub(crate) fn card(id: &str, units: u8) -> RowCard {
    RowCard {
        id: id.into(),
        units,
    }
}

/// A brain whose saved row is `cards`, its place Seattle, with a list of three applications.
pub(crate) fn brain_with(cards: Vec<RowCard>) -> Arc<FakeBrain> {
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
        hours: hours(),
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
        .contains(&BrainCall::OpenSettings(Some("widgets:flashrail:clock".into()))));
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
        ["Configure Widget", "Move Left", "Make Larger", "Make Smaller", "Remove Widget"]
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
    assert_eq!(widths, [8, 4], "the units the clock gave up go to its neighbour");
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

const POKEDEX: &str = "ext:pokedex/random";

fn pokedex() -> flashrail_core::widgets::installed::WidgetRecord {
    flashrail_core::widgets::installed::WidgetRecord {
        id: POKEDEX.into(),
        extension: "pokedex".into(),
        name: "random".into(),
        title: "Random Pokémon".into(),
        interval_secs: 600,
        ..Default::default()
    }
}

fn with_pokedex() -> Arc<FakeBrain> {
    let brain = brain_with(vec![card("flashrail:clock", 6), card(POKEDEX, 6)]);
    brain.set_installed_widgets(vec![pokedex()]);
    brain
}

fn runs_asked(brain: &FakeBrain) -> usize {
    brain
        .calls()
        .iter()
        .filter(|call| matches!(call, BrainCall::RunWidget(id) if id == POKEDEX))
        .count()
}

fn render(launcher: &mut Launcher, session: &str, ops: serde_json::Value) {
    let view = launcher.view.clone();
    let event = flashrail_core::exthost::api::UiEvent::Render {
        session: session.into(),
        ops,
    };
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.extension_ui_event(event, cx)));
    launcher.cx.run_until_parked();
}

fn stats_with_action() -> serde_json::Value {
    serde_json::json!([
        { "op": "create", "id": 1, "$t": "Widget.Stats", "props": { "isLoading": false } },
        { "op": "create", "id": 2, "$t": "Widget.Stats.Item", "props": { "title": "Pikachu", "value": "#25" } },
        { "op": "create", "id": 3, "$t": "$slot", "props": { "name": "actions" } },
        { "op": "create", "id": 4, "$t": "ActionPanel", "props": {} },
        { "op": "create", "id": 5, "$t": "Action.OpenInBrowser", "props": { "title": "Open in Pokédex", "url": "https://example.com/25" } },
        { "op": "append", "parent": 0, "child": 1 },
        { "op": "append", "parent": 1, "child": 2 },
        { "op": "append", "parent": 1, "child": 3 },
        { "op": "append", "parent": 3, "child": 4 },
        { "op": "append", "parent": 4, "child": 5 }
    ])
}

fn drawn(launcher: &mut Launcher) -> bool {
    launcher.view.read_with(launcher.cx, |view, _| {
        view.widget_runs()
            .by_card
            .get(POKEDEX)
            .is_some_and(|run| run.card.is_some())
    })
}

pub(crate) fn hide(launcher: &mut Launcher) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    launcher.cx.run_until_parked();
}

fn unloaded(brain: &FakeBrain, session: &str) -> bool {
    brain
        .calls()
        .iter()
        .any(|call| matches!(call, BrainCall::UnloadExtension(s) if s == session))
}

#[gpui::test]
fn an_extension_card_runs_while_the_row_shows_and_stops_after_the_grace(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    assert!(
        launcher.cx.debug_bounds("card-1").is_some(),
        "an installed extension's card is in the row"
    );
    assert_eq!(runs_asked(&brain), 1, "the shown card runs once");
    render(&mut launcher, "widget-1", stats_with_action());
    assert!(drawn(&mut launcher), "the run's render is the card");
    hide(&mut launcher);
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(4));
    launcher.cx.run_until_parked();
    assert!(!unloaded(&brain, "widget-1"), "the run outlives a short hide");
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(2));
    launcher.cx.run_until_parked();
    assert!(unloaded(&brain, "widget-1"), "the run stops after the grace");
    assert!(drawn(&mut launcher), "the card keeps what it last drew");
}

#[gpui::test]
fn a_card_that_drew_recently_is_not_run_again_at_the_next_summon(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", stats_with_action());
    hide(&mut launcher);
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(6));
    launcher.cx.run_until_parked();
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
    launcher.cx.run_until_parked();
    assert_eq!(runs_asked(&brain), 1, "inside its interval the saved card shows");
}

#[gpui::test]
fn enter_on_an_extension_card_runs_its_first_action_in_its_run(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", stats_with_action());
    launcher.pressed("up");
    launcher.pressed("right");
    assert_eq!(focused(&mut launcher), Some(1));
    launcher.pressed("enter");
    assert!(
        brain.calls().iter().any(|call| matches!(
            call,
            BrainCall::PerformBuiltin(session, tag, _)
                if session == "widget-1" && tag == "Action.OpenInBrowser"
        )),
        "Enter runs the card's own first action"
    );
}

#[gpui::test]
fn enter_before_the_card_has_actions_runs_the_first_once_they_arrive(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(
        &mut launcher,
        "widget-1",
        serde_json::json!([
            { "op": "create", "id": 1, "$t": "Widget.Stats", "props": { "isLoading": true } },
            { "op": "append", "parent": 0, "child": 1 }
        ]),
    );
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("enter");
    let ran = |brain: &FakeBrain| {
        brain
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::PerformBuiltin(..)))
    };
    assert!(!ran(&brain), "nothing to run yet");
    render(
        &mut launcher,
        "widget-1",
        serde_json::json!([
            { "op": "remove", "parent": 0, "child": 1 },
            { "op": "create", "id": 11, "$t": "Widget.Stats", "props": { "isLoading": false } },
            { "op": "create", "id": 13, "$t": "$slot", "props": { "name": "actions" } },
            { "op": "create", "id": 14, "$t": "ActionPanel", "props": {} },
            { "op": "create", "id": 15, "$t": "Action.OpenInBrowser", "props": { "title": "Open", "url": "https://example.com" } },
            { "op": "append", "parent": 0, "child": 11 },
            { "op": "append", "parent": 11, "child": 13 },
            { "op": "append", "parent": 13, "child": 14 },
            { "op": "append", "parent": 14, "child": 15 }
        ]),
    );
    assert!(ran(&brain), "the waiting press runs when the actions come");
}

#[gpui::test]
fn an_extension_card_without_its_extension_installed_is_left_out(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card("flashrail:clock", 6), card(POKEDEX, 6)]);
    let mut launcher = open_over(cx, brain.clone());
    assert!(launcher.cx.debug_bounds("card-1").is_none());
    assert_eq!(runs_asked(&brain), 0);
}

#[gpui::test]
fn a_run_that_draws_nothing_complete_stops_and_says_it_timed_out(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(29));
    launcher.cx.run_until_parked();
    assert!(!unloaded(&brain, "widget-1"), "still inside its time");
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(2));
    launcher.cx.run_until_parked();
    assert!(unloaded(&brain, "widget-1"), "the run is stopped");
    let failure = launcher.view.read_with(launcher.cx, |view, _| {
        view.widget_runs()
            .by_card
            .get(POKEDEX)
            .and_then(|run| run.failure.clone())
    });
    assert_eq!(
        failure.as_deref(),
        Some(flashrail_native::ui::widget_runs::TIMED_OUT)
    );
}

#[gpui::test]
fn a_run_that_drew_its_card_is_not_timed_out(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", stats_with_action());
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(31));
    launcher.cx.run_until_parked();
    assert!(!unloaded(&brain, "widget-1"), "a live, complete run keeps running while shown");
}

#[gpui::test]
fn a_cards_picture_is_read_once_when_its_run_names_it(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    let gauge = serde_json::json!([
        { "op": "create", "id": 1, "$t": "Widget.Gauges", "props": { "isLoading": false } },
        { "op": "create", "id": 2, "$t": "Widget.Gauges.Item", "props": {
            "title": "Infernape", "fraction": 1, "icon": "https://example.com/392.png" } },
        { "op": "append", "parent": 0, "child": 1 },
        { "op": "append", "parent": 1, "child": 2 }
    ]);
    render(&mut launcher, "widget-1", gauge);
    render(
        &mut launcher,
        "widget-1",
        serde_json::json!([{ "op": "updateProps", "id": 2, "props": {
            "title": "Infernape", "fraction": 0.5, "icon": "https://example.com/392.png" } }]),
    );
    let reads = brain
        .calls()
        .iter()
        .filter(|call| {
            matches!(call, BrainCall::ExtensionRemoteImage(url) if url == "https://example.com/392.png")
        })
        .count();
    assert_eq!(reads, 1, "read once, then kept");
}

pub(crate) fn later(launcher: &mut Launcher, seconds: u64) {
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(seconds));
    launcher.cx.run_until_parked();
}

pub(crate) fn summon(launcher: &mut Launcher) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
    launcher.cx.run_until_parked();
}

fn loading_stats() -> serde_json::Value {
    serde_json::json!([
        { "op": "create", "id": 1, "$t": "Widget.Stats", "props": { "isLoading": true } },
        { "op": "append", "parent": 0, "child": 1 }
    ])
}

fn builtins_in(brain: &FakeBrain, session: &str) -> usize {
    brain
        .calls()
        .iter()
        .filter(|call| matches!(call, BrainCall::PerformBuiltin(s, ..) if s == session))
        .count()
}

#[gpui::test]
fn a_cards_actions_from_an_ended_run_are_never_run_in_the_next(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", stats_with_action());
    hide(&mut launcher);
    later(&mut launcher, 6);
    assert!(unloaded(&brain, "widget-1"));
    summon(&mut launcher);
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("enter");
    assert_eq!(builtins_in(&brain, "widget-1"), 0, "the ended run's action is not sent");
    assert_eq!(builtins_in(&brain, "widget-2"), 0, "the new run has not drawn its actions");
    render(&mut launcher, "widget-2", stats_with_action());
    assert_eq!(builtins_in(&brain, "widget-2"), 1, "the press runs once the new run's actions come");
}

#[gpui::test]
fn a_loading_render_keeps_the_last_complete_card(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", stats_with_action());
    hide(&mut launcher);
    later(&mut launcher, 6);
    summon(&mut launcher);
    launcher.pressed("up");
    launcher.pressed("right");
    render(&mut launcher, "widget-2", loading_stats());
    let kept = launcher.view.read_with(launcher.cx, |view, _| {
        view.widget_runs().by_card.get(POKEDEX).and_then(|run| {
            run.card
                .as_ref()
                .map(|card| matches!(card.template, flashrail_core::widgets::card::Template::Stats(_)))
        })
    });
    assert_eq!(kept, Some(true), "the card does not flip to its empty state");
}

#[gpui::test]
fn a_waiting_press_is_dropped_when_the_person_moves_on(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", loading_stats());
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("enter");
    launcher.pressed("left");
    render(
        &mut launcher,
        "widget-1",
        serde_json::json!([
            { "op": "remove", "parent": 0, "child": 1 },
            { "op": "create", "id": 11, "$t": "Widget.Stats", "props": { "isLoading": false } },
            { "op": "create", "id": 13, "$t": "$slot", "props": { "name": "actions" } },
            { "op": "create", "id": 14, "$t": "ActionPanel", "props": {} },
            { "op": "create", "id": 15, "$t": "Action.OpenInBrowser", "props": { "title": "Open", "url": "https://example.com" } },
            { "op": "append", "parent": 0, "child": 11 },
            { "op": "append", "parent": 11, "child": 13 },
            { "op": "append", "parent": 13, "child": 14 },
            { "op": "append", "parent": 14, "child": 15 }
        ]),
    );
    assert_eq!(builtins_in(&brain, "widget-1"), 0, "the card it was meant for lost the focus");
}

#[gpui::test]
fn a_first_run_still_loading_outlives_the_grace_until_its_timeout(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", loading_stats());
    hide(&mut launcher);
    later(&mut launcher, 6);
    assert!(!unloaded(&brain, "widget-1"), "a slow first run is let finish");
    later(&mut launcher, 25);
    assert!(unloaded(&brain, "widget-1"), "until its timeout");
}

#[gpui::test]
fn a_complete_card_is_kept_and_shows_from_the_first_summon_after_a_restart(cx: &mut TestAppContext) {
    use flashrail_native::ui::brain::Brain;
    let first = with_pokedex();
    let kept = {
        let mut launcher = open_over(cx, first.clone());
        render(&mut launcher, "widget-1", stats_with_action());
        first.kept_card(POKEDEX).expect("the complete card is kept")
    };

    let restarted = with_pokedex();
    restarted.save_card(
        POKEDEX.into(),
        flashrail_core::widgets::saved::Saved {
            checked_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64
                - 10_000,
            ops: kept.ops,
        },
    );
    let mut launcher = open_over(cx, restarted.clone());
    assert!(drawn(&mut launcher), "the kept card shows before any run");
    assert_eq!(runs_asked(&restarted), 0, "inside its interval nothing runs");
}

#[gpui::test]
fn a_cards_raycast_glyph_draws_without_any_picture_to_read(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(
        &mut launcher,
        "widget-1",
        serde_json::json!([
            { "op": "create", "id": 1, "$t": "Widget.List", "props": { "isLoading": false } },
            { "op": "create", "id": 2, "$t": "Widget.List.Item", "props": { "title": "Starred", "icon": { "source": "Star" } } },
            { "op": "append", "parent": 0, "child": 1 },
            { "op": "append", "parent": 1, "child": 2 }
        ]),
    );
    assert!(
        launcher.cx.debug_bounds("card-icon").is_some(),
        "the glyph is drawn beside its item"
    );
}

fn toast(launcher: &mut Launcher, session: &str, title: &str) {
    let view = launcher.view.clone();
    let event = flashrail_core::exthost::api::UiEvent::ShowToast {
        session: session.into(),
        id: "t1".into(),
        title: title.into(),
        message: String::new(),
        style: "success".into(),
        actions: serde_json::Value::Array(Vec::new()),
    };
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.extension_ui_event(event, cx)));
    launcher.cx.run_until_parked();
}

pub(crate) fn status(launcher: &mut Launcher) -> String {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string())
}

#[gpui::test]
fn a_widgets_toast_answering_its_action_reaches_the_status_line(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", stats_with_action());
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("enter");
    toast(&mut launcher, "widget-1", "Copied Infernape");
    assert_eq!(status(&mut launcher), "Copied Infernape");
}

#[gpui::test]
fn a_widgets_toast_from_a_refresh_says_nothing(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", stats_with_action());
    toast(&mut launcher, "widget-1", "Refreshed");
    assert_eq!(status(&mut launcher), "");
}

#[gpui::test]
fn a_card_that_needs_permission_asks_once_somebody_presses_it(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    let view = launcher.view.clone();
    let notice = flashrail_core::exthost::api::UiEvent::ShowToast {
        session: "widget-1".into(),
        id: flashrail_core::exthost::NEEDS_PERMISSION.into(),
        title: "Needs your permission".into(),
        message: "read your clipboard, including its history".into(),
        style: "failure".into(),
        actions: serde_json::Value::Array(Vec::new()),
    };
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.extension_ui_event(notice, cx)));
    launcher.cx.run_until_parked();
    assert_eq!(
        needs(&mut launcher).as_deref(),
        Some("Needs permission to read your clipboard, including its history")
    );
    assert_eq!(status(&mut launcher), "", "the notice is the card's, not a toast");
    let asked = |brain: &FakeBrain| {
        brain
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::RunWidgetAsked(id) if id == POKEDEX))
    };
    assert!(!asked(&brain), "the row's own run is quiet");
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("enter");
    assert!(unloaded(&brain, "widget-1"), "the quiet run ends");
    assert!(asked(&brain), "and one that may ask starts");
}

fn needs(launcher: &mut Launcher) -> Option<String> {
    launcher.view.read_with(launcher.cx, |view, _| {
        view.widget_runs()
            .by_card
            .get(POKEDEX)
            .and_then(|run| run.needs.clone())
    })
}

fn deliver(launcher: &mut Launcher, event: flashrail_core::exthost::api::UiEvent) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.extension_ui_event(event, cx)));
    launcher.cx.run_until_parked();
}

fn needs_notice(session: &str) -> flashrail_core::exthost::api::UiEvent {
    flashrail_core::exthost::api::UiEvent::ShowToast {
        session: session.into(),
        id: flashrail_core::exthost::NEEDS_PERMISSION.into(),
        title: "Needs your permission".into(),
        message: "read your clipboard, including its history".into(),
        style: "failure".into(),
        actions: serde_json::Value::Array(Vec::new()),
    }
}

fn refused_stats() -> serde_json::Value {
    serde_json::json!([
        { "op": "remove", "parent": 0, "child": 1 },
        { "op": "create", "id": 21, "$t": "Widget.Stats", "props": { "isLoading": false } },
        { "op": "create", "id": 22, "$t": "Widget.Stats.Item", "props": { "title": "Clipboard", "value": "refused" } },
        { "op": "append", "parent": 0, "child": 21 },
        { "op": "append", "parent": 21, "child": 22 }
    ])
}

#[gpui::test]
fn a_card_that_needs_permission_says_so_over_whatever_it_drew_and_is_not_kept(
    cx: &mut TestAppContext,
) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", loading_stats());
    deliver(&mut launcher, needs_notice("widget-1"));
    render(&mut launcher, "widget-1", refused_stats());
    assert!(needs(&mut launcher).is_some(), "the extension's own error state does not clear it");
    assert!(
        brain.kept_card(POKEDEX).is_none(),
        "a card drawn without what it needed is not kept"
    );
    let shown_needs = launcher.view.read_with(launcher.cx, |view, _| {
        matches!(
            view.card_shown(POKEDEX),
            flashrail_native::ui::cards::Shown::Failed { words, .. } if words.contains("clipboard")
        )
    });
    assert!(shown_needs, "the card says what it needs");
}

#[gpui::test]
fn enter_on_a_card_whose_quiet_run_is_live_lets_that_run_ask(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("enter");
    assert!(
        brain
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::WidgetAnswering(s) if s == "widget-1")),
        "the press opens the live run's window to ask"
    );
}

#[gpui::test]
fn a_press_the_run_never_answers_says_so(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", loading_stats());
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("enter");
    assert!(status(&mut launcher).starts_with("Opening"), "the press is acknowledged at once");
    later(&mut launcher, 31);
    assert!(
        status(&mut launcher).ends_with("didn't respond. Try again."),
        "got {:?}",
        status(&mut launcher)
    );
}

#[gpui::test]
fn a_run_somebody_pressed_for_can_say_why_it_failed(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("enter");
    toast(&mut launcher, "widget-1", "Invalid token");
    assert_eq!(status(&mut launcher), "Invalid token");
}

#[gpui::test]
fn a_toast_shown_for_an_action_still_updates_after_the_window(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    render(&mut launcher, "widget-1", stats_with_action());
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("enter");
    toast(&mut launcher, "widget-1", "Marking as read");
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_secs(12));
    deliver(
        &mut launcher,
        flashrail_core::exthost::api::UiEvent::HideToast {
            session: "widget-1".into(),
            id: "t1".into(),
        },
    );
    assert_eq!(status(&mut launcher), "", "the toast it showed is taken down");
    deliver(
        &mut launcher,
        flashrail_core::exthost::api::UiEvent::ShowToast {
            session: "widget-1".into(),
            id: "t2".into(),
            title: "Refreshed".into(),
            message: String::new(),
            style: "success".into(),
            actions: serde_json::Value::Array(Vec::new()),
        },
    );
    assert_eq!(status(&mut launcher), "", "a new toast after the window is a refresh's");
}

#[gpui::test]
fn a_kept_cards_pictures_show_before_any_run_draws(cx: &mut TestAppContext) {
    use flashrail_native::ui::brain::Brain;
    let picture = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><circle cx='4' cy='4' r='4' fill='red'/></svg>";
    let ops = serde_json::json!([
        { "op": "create", "id": 1, "$t": "Widget.List", "props": { "isLoading": false } },
        { "op": "create", "id": 2, "$t": "Widget.List.Item", "props": { "title": "Infernape", "icon": picture } },
        { "op": "append", "parent": 0, "child": 1 },
        { "op": "append", "parent": 1, "child": 2 }
    ]);
    let brain = with_pokedex();
    brain.save_card(
        POKEDEX.into(),
        flashrail_core::widgets::saved::Saved {
            checked_at_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64,
            ops,
        },
    );
    let mut launcher = open_over(cx, brain.clone());
    assert!(launcher.cx.debug_bounds("card-icon").is_some(), "the picture is drawn from the kept card");
}

#[gpui::test]
fn an_old_card_whose_refresh_fails_is_drawn_as_old(cx: &mut TestAppContext) {
    use flashrail_native::ui::brain::Brain;
    let brain = with_pokedex();
    let interval = pokedex().interval_secs;
    brain.save_card(
        POKEDEX.into(),
        flashrail_core::widgets::saved::Saved {
            checked_at_ms: (std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_millis() as u64)
                .saturating_sub(interval * 3 * 1000),
            ops: stats_with_action(),
        },
    );
    let mut launcher = open_over(cx, brain.clone());
    let stale = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.card_stale(POKEDEX))
    };
    assert!(!stale(&mut launcher), "old, but its refresh has not failed");
    deliver(
        &mut launcher,
        flashrail_core::exthost::api::UiEvent::Crashed {
            session: "widget-1".into(),
            reason: "offline".into(),
        },
    );
    assert!(stale(&mut launcher));
}

#[gpui::test]
fn the_card_panel_gains_the_widgets_actions_when_they_arrive(cx: &mut TestAppContext) {
    let brain = with_pokedex();
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("up");
    launcher.pressed("right");
    launcher.pressed("ctrl-k");
    render(&mut launcher, "widget-1", stats_with_action());
    let first = launcher.view.read_with(launcher.cx, |view, _| {
        view.panel().0.first().map(|one| one.title.clone())
    });
    assert_eq!(first.as_deref(), Some("Open in Pokédex"));
}

#[gpui::test]
fn dragging_the_gap_between_two_cards_resizes_them_and_keeps_whole_units(cx: &mut TestAppContext) {
    use flashrail_core::widgets::row::RowChange;
    use flashrail_native::ui::cards::CARD_GAP;
    let brain = brain_with(vec![card("flashrail:clock", 6), card("flashrail:weather", 6)]);
    let mut launcher = open_over(cx, brain.clone());
    let draw = |launcher: &mut Launcher| {
        launcher.cx.run_until_parked();
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    };
    draw(&mut launcher);
    let clock = launcher.cx.debug_bounds("card-0").expect("the clock");
    let weather = launcher.cx.debug_bounds("card-1").expect("the weather");
    let grip = launcher.cx.debug_bounds("row-grip-0").expect("a grip in the gap");
    let middle = f32::from(grip.center().x);
    assert!(middle > f32::from(clock.right()) && middle < f32::from(weather.left()));
    let unit = (f32::from(weather.right()) - f32::from(clock.left()) + CARD_GAP) / 12.0;

    let from = grip.center();
    let to = gpui::point(from.x + gpui::px(unit * 2.2), from.y);
    let none = gpui::Modifiers::none();
    launcher.cx.simulate_mouse_move(from, None, none);
    launcher.cx.simulate_mouse_down(from, gpui::MouseButton::Left, none);
    launcher.cx.simulate_mouse_move(to, gpui::MouseButton::Left, none);
    draw(&mut launcher);
    let held = launcher.cx.debug_bounds("card-0").expect("the clock");
    let grew = f32::from(held.size.width) - f32::from(clock.size.width);
    assert!((grew - unit * 2.2).abs() < 1.0, "the card follows the pointer: {grew} for {unit}");

    launcher.cx.simulate_mouse_up(to, gpui::MouseButton::Left, none);
    draw(&mut launcher);
    assert!(brain.calls().contains(&BrainCall::ChangeCard(RowChange::Split(
        "flashrail:clock".into(),
        8
    ))));
    let units = launcher.view.read_with(launcher.cx, |view, _| {
        view.row_cards().iter().map(|one| one.units).collect::<Vec<_>>()
    });
    assert_eq!(units, [8, 4], "the nearest whole units are kept");
    let settled = launcher.cx.debug_bounds("card-0").expect("the clock");
    assert!(
        (f32::from(settled.size.width) - f32::from(clock.size.width) - unit * 2.0).abs() < 1.0,
        "and drawn"
    );
}

fn hours() -> Vec<flashrail_core::weather::Hour> {
    (13..20)
        .map(|hour| flashrail_core::weather::Hour {
            hour,
            temperature: 60.0,
            code: 1,
            is_day: hour < 17,
        })
        .collect()
}

/// The weather card gives its hours room once it is half the row, and none when it is narrow or
/// the service sent none.
#[gpui::test]
fn a_wide_weather_card_shows_the_hours_to_come(cx: &mut TestAppContext) {
    let wide = brain_with(vec![card("flashrail:clock", 6), card("flashrail:weather", 6)]);
    let mut launcher = open_over(cx, wide);
    let strip = launcher.cx.debug_bounds("weather-hours").expect("the hours");
    let tile = launcher.cx.debug_bounds("card-1").expect("the weather card");
    assert!(
        strip.origin.x + strip.size.width <= tile.origin.x + tile.size.width,
        "the hours stay inside the tile: {strip:?} in {tile:?}"
    );
}

#[gpui::test]
fn a_narrow_weather_card_shows_no_hours(cx: &mut TestAppContext) {
    let narrow = brain_with(vec![card("flashrail:clock", 8), card("flashrail:weather", 4)]);
    let mut launcher = open_over(cx, narrow);
    assert!(launcher.cx.debug_bounds("card-1").is_some());
    assert!(launcher.cx.debug_bounds("weather-hours").is_none());
}

#[gpui::test]
fn a_clock_half_the_row_wide_shows_the_days_around_today(cx: &mut TestAppContext) {
    let half = brain_with(vec![card("flashrail:clock", 6), card("flashrail:weather", 6)]);
    let mut launcher = open_over(cx, half);
    let days = launcher.cx.debug_bounds("clock-days").expect("the days");
    let tile = launcher.cx.debug_bounds("card-0").expect("the clock");
    assert!(days.left() > tile.left() && days.right() < tile.right());
}

#[gpui::test]
fn a_quarter_clock_keeps_to_its_time_and_face(cx: &mut TestAppContext) {
    let quarter = brain_with(vec![card("flashrail:clock", 3), card("flashrail:weather", 9)]);
    let mut launcher = open_over(cx, quarter);
    assert!(launcher.cx.debug_bounds("card-0").is_some());
    assert!(launcher.cx.debug_bounds("clock-days").is_none());
}

#[gpui::test]
fn a_widget_without_a_picture_of_its_own_is_led_by_its_extensions(cx: &mut TestAppContext) {
    let brain = brain_with(vec![card(POKEDEX, 12)]);
    let record = flashrail_core::widgets::installed::WidgetRecord {
        entrypoint: "C:/ext/pokedex/widgets/pokemon-of-the-day.js".into(),
        icon: Some("icon.png".into()),
        ..pokedex()
    };
    brain.set_installed_widgets(vec![record]);
    brain.set_icon("C:/ext/pokedex/assets/icon.png", Ok(Some(crate::list::square_png())));
    let mut launcher = open_over(cx, brain.clone());
    later(&mut launcher, 1);
    let asked = |brain: &FakeBrain| {
        brain
            .calls()
            .iter()
            .filter(|call| {
                matches!(call, BrainCall::Icon(path) if path == "C:/ext/pokedex/assets/icon.png")
            })
            .count()
    };
    assert_eq!(asked(&brain), 1);
    assert!(launcher.cx.debug_bounds("card-icon").is_some(), "drawn");
    hide(&mut launcher);
    summon(&mut launcher);
    assert_eq!(asked(&brain), 1, "read once, then kept");
}
