//! Compact mode: the bar alone while the field is empty, the results laid out at the open
//! window's height as the person types (the drain eases the window's foot), and the bar's
//! favorites.

use flashrail_core::presenter::{Compact, LauncherSize};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};
use gpui::{Modifiers, TestAppContext};

use crate::{open_over, row, Launcher};

/// The default launcher's size, compact, with or without its favorites.
fn compact(favorites: bool) -> LauncherSize {
    LauncherSize {
        width: 750.0,
        height: 475.0,
        compact: Some(Compact { favorites }),
    }
}

/// The view told its size, its window `tall`, and a frame drawn.
fn sized(launcher: &mut Launcher, size: LauncherSize, tall: f32) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.set_size(size, cx)));
    launcher
        .cx
        .simulate_resize(gpui::size(gpui::px(750.), gpui::px(tall)));
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The folds the view asked the drain for, in order.
fn folds(launcher: &Launcher) -> Vec<String> {
    launcher
        .commands()
        .into_iter()
        .map(|command| format!("{command:?}"))
        .filter(|said| said.starts_with("Fold"))
        .collect()
}

fn brain() -> std::sync::Arc<FakeBrain> {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Firefox", "", "Application"),
        row("app", "Files", "", "Application"),
    ]);
    brain
}

/// With nothing typed a compact launcher draws its bar alone and searches nothing; the first
/// character asks the drain to open the results and lays the frame out at the open height
/// while the window is still the bar's; emptying the field asks it to close them, and the rows
/// go with the text.
#[gpui::test]
fn a_compact_launcher_opens_its_results_as_the_person_types(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    let _ = launcher.commands();
    sized(&mut launcher, compact(false), 61.0);
    assert!(launcher
        .view
        .read_with(launcher.cx, |view, cx| view.bar_only(cx)));
    let searches = |launcher: &Launcher| {
        launcher
            .calls()
            .iter()
            .filter(|call| matches!(call, BrainCall::Search(_)))
            .count()
    };
    let before = searches(&launcher);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.search(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(searches(&launcher), before, "the bar alone searched");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("row-0").is_none(),
        "the bar alone drew a row"
    );
    assert!(
        folds(&launcher).is_empty(),
        "a fold was asked with nothing typed"
    );

    launcher.typed("fi");
    assert_eq!(
        folds(&launcher),
        ["Fold(true)"],
        "one open for the first character"
    );
    let frame = launcher
        .cx
        .update(|window, cx| view.read(cx).frame_height(window, cx));
    assert_eq!(frame, 475.0, "the frame is laid out at the open height");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("row-0").is_some(),
        "no row is drawn"
    );

    launcher.pressed("backspace backspace");
    assert_eq!(
        folds(&launcher),
        ["Fold(false)"],
        "one close as the field empties"
    );
    assert!(
        launcher.ids().is_empty(),
        "the rows stayed under an empty bar"
    );
    let frame = launcher
        .cx
        .update(|window, cx| view.read(cx).frame_height(window, cx));
    assert_eq!(
        frame, 61.0,
        "the bar is laid out at the window's own height"
    );
}

/// Expanded, the default, never asks for a fold and searches the empty field.
#[gpui::test]
fn an_expanded_launcher_never_folds(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    let _ = launcher.commands();
    let expanded = LauncherSize {
        compact: None,
        ..compact(false)
    };
    sized(&mut launcher, expanded, 475.0);
    launcher.typed("fi");
    launcher.pressed("backspace backspace");
    assert!(folds(&launcher).is_empty());
    assert!(!launcher
        .view
        .read_with(launcher.cx, |view, cx| view.bar_only(cx)));
}

/// With the favorites asked for, the bar draws each favorite as an icon while the field is
/// empty, none once something is typed, and a press opens the favorite with nothing typed.
#[gpui::test]
fn the_compact_bar_draws_the_favorites_and_a_press_opens_one(cx: &mut TestAppContext) {
    let brain = brain();
    brain.set_favorites(vec![
        row("app", "Notepad", "", "Application"),
        row("app", "Paint", "", "Application"),
    ]);
    let mut launcher = open_over(cx, brain.clone());
    sized(&mut launcher, compact(false), 61.0);
    assert!(
        launcher.cx.debug_bounds("favorite-0").is_none(),
        "favorites drawn without being asked for"
    );
    sized(&mut launcher, compact(true), 61.0);
    assert!(brain.calls().contains(&BrainCall::Favorites));
    let first = launcher
        .cx
        .debug_bounds("favorite-0")
        .expect("the first favorite in the bar");
    let second = launcher
        .cx
        .debug_bounds("favorite-1")
        .expect("the second favorite in the bar");
    assert!(second.origin.x > first.origin.x, "in the order pinned");
    assert!(
        f32::from(first.origin.y) >= 0.0 && f32::from(first.bottom()) <= 61.0,
        "the favorite is outside the bar: {first:?}"
    );
    launcher
        .cx
        .simulate_click(second.center(), Modifiers::none());
    launcher.cx.run_until_parked();
    assert!(
        brain
            .calls()
            .contains(&BrainCall::Open("app:Paint".to_string(), String::new())),
        "the press did not open the favorite: {:?}",
        brain.calls()
    );

    launcher.typed("n");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        launcher.cx.debug_bounds("favorite-0").is_none(),
        "the favorites stayed with something typed"
    );
}
