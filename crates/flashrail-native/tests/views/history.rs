//! Up at the top of the list recalls what was searched before.

use gpui::TestAppContext;
use flashrail_native::ui::brain::FakeBrain;

use crate::{open_over, row};

#[gpui::test]
fn up_at_the_top_walks_back_through_what_was_searched_and_down_walks_forward(
    cx: &mut TestAppContext,
) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Firefox", "", "Application"),
        row("app", "Notes", "", "Application"),
    ]);
    brain.set_history(vec!["firefox".to_string(), "notes".to_string()]);
    let mut launcher = open_over(cx, brain);
    launcher.pressed("up");
    assert_eq!(launcher.query(), "firefox");
    assert!(
        launcher
            .calls()
            .contains(&flashrail_native::ui::brain::BrainCall::Search("firefox".to_string())),
        "the recalled query was not searched: {:?}",
        launcher.calls()
    );
    let selection = launcher
        .view
        .read_with(launcher.cx, |view, cx| view.selection(cx));
    assert_eq!(selection, 0..7, "a recalled query is selected whole");
    assert_eq!(launcher.selected(), 0, "recalling does not move the list");
    launcher.pressed("up up");
    assert_eq!(launcher.query(), "notes", "the walk stops at the oldest");
    launcher.pressed("down");
    assert_eq!(launcher.query(), "firefox");
    launcher.pressed("down");
    assert_eq!(launcher.query(), "", "past the newest the field is empty");
    launcher.pressed("down");
    assert_eq!(launcher.selected(), 1, "with no walk, Down is the list's");
    launcher.pressed("up");
    assert_eq!(
        (launcher.selected(), launcher.query().as_str()),
        (0, ""),
        "below the top, Up is the list's"
    );
}

/// The field's undo history goes with a hide: its text and selection stay for the next summon,
/// and Ctrl+Z there takes back nothing typed before the hide.
#[gpui::test]
fn a_hide_lets_the_fields_undo_history_go_and_keeps_its_text(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    launcher.typed("fi");
    launcher.pressed("ctrl-z");
    assert_ne!(
        launcher.query(),
        "fi",
        "Ctrl+Z took back nothing before the hide"
    );
    launcher.typed("fi");
    let typed = launcher.query();
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    launcher.cx.run_until_parked();
    let selection = launcher
        .view
        .read_with(launcher.cx, |view, cx| view.selection(cx));
    assert_eq!(launcher.query(), typed, "the hide changed the text");
    assert_eq!(
        selection,
        typed.len()..typed.len(),
        "the hide moved the caret"
    );
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
    launcher.cx.run_until_parked();
    launcher.pressed("ctrl-z");
    assert_eq!(
        launcher.query(),
        typed,
        "Ctrl+Z reached back into the typing before the hide"
    );
}
