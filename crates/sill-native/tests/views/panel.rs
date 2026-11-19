//! The action panel: its keys, its filter, an action's own chord, the undo it offers, and a
//! switch read again in place after an action.

use gpui::TestAppContext;
use sill_core::action::ActionInfo;
use sill_core::action_keys::{Modifier, Shortcut};
use sill_native::shell::Command;
use sill_native::ui::brain::{BrainCall, FakeBrain};

use crate::{open_over, row, Launcher};

fn actions() -> Vec<ActionInfo> {
    let action = |id: &str, title: &str, primary, shortcut| ActionInfo {
        id: id.to_string(),
        title: title.to_string(),
        icon: "Gear",
        primary,
        shortcut,
    };
    vec![
        action("sill.open", "Open", true, None),
        action(
            "sill.copyPath",
            "Copy Path",
            false,
            Some(Shortcut {
                modifiers: vec![Modifier::Ctrl, Modifier::Shift],
                key: "c".to_string(),
            }),
        ),
        action("sill.file.trash", "Move to Recycle Bin", false, None),
    ]
}

fn panel(launcher: &mut Launcher) -> Option<(usize, String)> {
    launcher.view.read_with(launcher.cx, |view, _| {
        view.panel()
            .1
            .map(|(selected, filter)| (selected, filter.to_string()))
    })
}

fn status(launcher: &mut Launcher) -> String {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string())
}

fn brain() -> std::sync::Arc<FakeBrain> {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("file", "report.pdf", "C:\\report.pdf", "File")]);
    brain.set_actions(
        actions(),
        ("Moved report.pdf to the bin".to_string(), Some(7)),
    );
    brain
}

#[gpui::test]
fn the_panel_opens_moves_runs_and_offers_the_undo(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-k");
    assert_eq!(panel(&mut launcher), Some((0, String::new())));
    launcher.pressed("up");
    assert_eq!(panel(&mut launcher), Some((2, String::new())), "Up wraps");
    launcher.pressed("enter");
    assert_eq!(
        panel(&mut launcher),
        None,
        "running an entry closes the panel"
    );
    assert!(launcher.calls().contains(&BrainCall::RunAction(
        "sill.file.trash".into(),
        "file:report.pdf".into()
    )));
    assert_eq!(
        status(&mut launcher),
        "Moved report.pdf to the bin \u{b7} Ctrl+Z to undo"
    );
    launcher.pressed("ctrl-z");
    assert!(launcher.calls().contains(&BrainCall::Undo(7)));
    assert_eq!(status(&mut launcher), "Put back");
}

#[gpui::test]
fn the_filter_takes_the_keys_and_escape_clears_it_then_closes(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-k");
    launcher.typed("pa");
    assert_eq!(panel(&mut launcher), Some((0, "pa".to_string())));
    assert_eq!(
        launcher.query(),
        "",
        "the field did not take the panel's keys"
    );
    let _ = launcher.commands();
    launcher.pressed("escape");
    assert_eq!(panel(&mut launcher), Some((0, String::new())));
    launcher.pressed("escape");
    assert_eq!(panel(&mut launcher), None);
    assert!(
        !launcher
            .commands()
            .iter()
            .any(|command| matches!(command, Command::Hide)),
        "Escape in the panel put the launcher away"
    );
    launcher.pressed("ctrl-k");
    launcher.pressed("ctrl-k");
    assert_eq!(
        panel(&mut launcher),
        None,
        "the chord that opens it closes it"
    );
}

#[gpui::test]
fn an_actions_own_chord_runs_it(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-shift-c");
    assert!(launcher.calls().contains(&BrainCall::RunAction(
        "sill.copyPath".into(),
        "file:report.pdf".into()
    )));
}

#[gpui::test]
fn the_action_key_says_when_there_is_nothing_to_act_on(cx: &mut TestAppContext) {
    let bare = std::sync::Arc::new(FakeBrain::new());
    bare.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, bare);
    launcher.pressed("ctrl-k");
    assert_eq!(panel(&mut launcher), None);
    assert_eq!(status(&mut launcher), "no actions here");
}

#[gpui::test]
fn a_switch_reads_where_it_is_after_an_action_without_a_search(cx: &mut TestAppContext) {
    let brain = brain();
    let mut switch = row("system", "Bluetooth", "", "System Control");
    switch.toggle = Some(false);
    brain.set_rows(vec![switch]);
    brain.set_switched(true);
    let mut launcher = open_over(cx, brain);
    let searches = |launcher: &Launcher| {
        launcher
            .calls()
            .iter()
            .filter(|call| matches!(call, BrainCall::Search(_)))
            .count()
    };
    let before = searches(&launcher);
    launcher.pressed("ctrl-k down enter");
    assert!(launcher
        .calls()
        .contains(&BrainCall::Switches(vec!["system:Bluetooth".into()])));
    let toggle = launcher
        .view
        .read_with(launcher.cx, |view, _| view.rows().0[0].toggle);
    assert_eq!(toggle, Some(true));
    assert_eq!(searches(&launcher), before, "the list was searched again");
}
