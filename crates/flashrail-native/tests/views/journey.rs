//! The root journey: typing searches, the arrows move the selection, Enter opens the selected
//! row with what was typed, and Escape puts the launcher away.

use gpui::TestAppContext;
use flashrail_native::shell::Command;
use flashrail_native::ui::brain::BrainCall;

use crate::{open, row};

#[gpui::test]
fn typing_searches_the_arrows_move_and_enter_opens_with_what_was_typed(cx: &mut TestAppContext) {
    let mut launcher = open(
        cx,
        vec![
            row("app", "Firefox", "", "Application"),
            row("setting", "Firewall", "Windows Security", "Windows Settings"),
            row("builtin", "Find Files", "Search the folders", "Command"),
        ],
    );
    launcher.typed("fi");
    assert_eq!(launcher.query(), "fi");
    assert!(
        launcher
            .calls()
            .contains(&BrainCall::Search("fi".to_string())),
        "typing did not search: {:?}",
        launcher.calls()
    );
    assert_eq!(launcher.ids().len(), 3);
    assert_eq!(launcher.selected(), 0, "a new query starts at the top");
    launcher.pressed("down");
    assert_eq!(launcher.selected(), 1);
    launcher.pressed("down down");
    assert_eq!(launcher.selected(), 0, "Down wraps from the last row to the first");
    launcher.pressed("up");
    assert_eq!(launcher.selected(), 2, "Up wraps from the first row to the last");
    launcher.pressed("enter");
    assert!(
        launcher.calls().contains(&BrainCall::Open(
            "builtin:Find Files".to_string(),
            "fi".to_string()
        )),
        "Enter did not open the selected row with the query: {:?}",
        launcher.calls()
    );
    assert_eq!(launcher.query(), "fi", "Enter leaves the field as it was");
    let _ = launcher.commands();
    // Escape with text typed empties the field and keeps the launcher up (D217 a); a second
    // Escape, on the empty field, puts it away.
    launcher.pressed("escape");
    assert!(
        !launcher
            .commands()
            .iter()
            .any(|command| matches!(command, Command::Hide)),
        "Escape with text typed put the launcher away"
    );
    assert_eq!(launcher.query(), "", "Escape with text typed left the field as it was");
    assert_eq!(launcher.selected(), 0, "the emptied field's list did not start at the top");
    launcher.pressed("escape");
    assert!(
        launcher
            .commands()
            .iter()
            .any(|command| matches!(command, Command::Hide)),
        "Escape on an empty field did not put the launcher away"
    );
}
