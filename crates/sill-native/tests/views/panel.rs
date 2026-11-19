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

/// A frame drawn `after_ms` from now: how far shown the Sill menu and the action panel are.
fn drawn_after(launcher: &mut Launcher, after_ms: u64) -> (Option<f32>, Option<f32>) {
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(after_ms));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.popovers_drawn())
}

/// The action panel and the Sill menu appear over 150 ms and go over 100 ms, still drawn
/// while they go, as v0.4.8's popovers did.
#[gpui::test]
fn the_popovers_appear_over_150_ms_and_go_over_100(cx: &mut TestAppContext) {
    let mut launcher = open_over(cx, brain());
    launcher.pressed("ctrl-k");
    let (_, opened) = drawn_after(&mut launcher, 0);
    assert_eq!(opened, Some(0.0), "the panel starts hidden");
    let (_, half) = drawn_after(&mut launcher, 75);
    assert!(
        half.is_some_and(|t| (t - 0.875).abs() < 0.01),
        "half way in: {half:?}"
    );
    assert_eq!(drawn_after(&mut launcher, 75).1, Some(1.0));
    launcher.pressed("escape");
    assert_eq!(panel(&mut launcher), None);
    assert_eq!(
        drawn_after(&mut launcher, 0).1,
        Some(1.0),
        "it starts going at the next frame"
    );
    let (_, going) = drawn_after(&mut launcher, 50);
    assert!(
        going.is_some_and(|t| t > 0.0 && t < 0.2),
        "half way out the panel is still drawn, nearly gone: {going:?}"
    );
    assert_eq!(drawn_after(&mut launcher, 50).1, None, "gone at 100 ms");

    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    assert_eq!(drawn_after(&mut launcher, 0).0, Some(0.0));
    assert_eq!(drawn_after(&mut launcher, 150).0, Some(1.0));
}

/// With less motion asked for, a popover is there at once and gone at once.
#[gpui::test]
fn with_less_motion_a_popover_comes_and_goes_at_once(cx: &mut TestAppContext) {
    let brain = brain();
    brain.set_system_settings(sill_core::session::SystemSettings {
        reduce_motion: true,
        ..Default::default()
    });
    let mut launcher = open_over(cx, brain);
    launcher.pressed("ctrl-k");
    assert_eq!(drawn_after(&mut launcher, 0).1, Some(1.0));
    launcher.pressed("escape");
    assert_eq!(drawn_after(&mut launcher, 0).1, None);
}
