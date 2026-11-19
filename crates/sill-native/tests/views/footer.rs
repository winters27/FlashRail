//! The footer: the status line's words and when they go, and the Sill menu's keys.

use gpui::TestAppContext;
use sill_core::launcher::enter::{Follow, Opened};
use sill_native::shell::Command;
use sill_native::ui::brain::{BrainCall, FakeBrain};

use crate::{open_over, row, Launcher};

fn summoned_again(launcher: &mut Launcher) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
    launcher.cx.run_until_parked();
}

fn status(launcher: &mut Launcher) -> String {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.status().to_string())
}

#[gpui::test]
fn what_enter_came_to_stays_on_the_status_line_until_the_next_summon(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("answer", "4", "2+2", "Copy")]);
    brain.set_opened(Ok(Opened {
        message: "Copied 4".to_string(),
        follow: Follow::Nothing,
    }));
    let mut launcher = open_over(cx, brain.clone());
    launcher.pressed("enter");
    assert_eq!(status(&mut launcher), "Copied 4");
    summoned_again(&mut launcher);
    assert_eq!(
        status(&mut launcher),
        "",
        "a summon clears what the last launch said"
    );
    brain.set_opened(Err("could not open: no such command: app:x".to_string()));
    launcher.pressed("enter");
    assert_eq!(
        status(&mut launcher),
        "could not open: no such command: app:x"
    );
}

#[gpui::test]
fn a_restarts_notice_is_on_the_status_line_at_the_next_summon_once(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut launcher = open_over(cx, brain.clone());
    assert_eq!(status(&mut launcher), "");
    brain.set_notice("Sill stopped unexpectedly and was started again (code=0x4c).");
    summoned_again(&mut launcher);
    assert_eq!(
        status(&mut launcher),
        "Sill stopped unexpectedly and was started again (code=0x4c)."
    );
    summoned_again(&mut launcher);
    assert_eq!(status(&mut launcher), "", "the notice is shown once");
    assert!(brain.calls().contains(&BrainCall::Notice));
}

#[gpui::test]
fn a_launch_that_says_nothing_leaves_opening_on_the_line(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    launcher.pressed("enter");
    assert_eq!(status(&mut launcher), "opening Firefox");
}

#[gpui::test]
fn the_sill_menu_takes_its_keys_and_runs_its_entry(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    let mut launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    let menu = |launcher: &mut Launcher| launcher.view.read_with(launcher.cx, |v, _| v.menu());
    assert_eq!(menu(&mut launcher), Some(0));
    launcher.pressed("up");
    assert_eq!(menu(&mut launcher), Some(5), "Up wraps to Quit Sill");
    launcher.pressed("down down down");
    assert_eq!(menu(&mut launcher), Some(2));
    assert_eq!(
        launcher.selected(),
        0,
        "the menu's arrows do not move the list"
    );
    launcher.pressed("enter");
    assert_eq!(menu(&mut launcher), None);
    assert!(
        launcher
            .calls()
            .contains(&BrainCall::OpenSettings(Some("extensions".to_string()))),
        "{:?}",
        launcher.calls()
    );
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::Open(..))),
        "the menu's Enter opened the selected row"
    );
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    let _ = launcher.commands();
    launcher.pressed("escape");
    assert_eq!(menu(&mut launcher), None);
    assert!(
        !launcher
            .commands()
            .iter()
            .any(|command| matches!(command, Command::Hide)),
        "Escape with the menu open closed the launcher"
    );
}
