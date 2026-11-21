//! The 120 ms state changes: a row's fill as the selection moves, each frame of it asked for by
//! the view, also in a window left on screen behind another; and nothing moving with less motion
//! asked for.

use std::time::Duration;

use gpui::TestAppContext;
use flashrail_native::ui::brain::FakeBrain;

use crate::{open_over, row, Launcher};

fn drawn(launcher: &mut Launcher) -> bool {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.state_moving())
}

/// The clock moved on by `ms`, with no frame drawn.
fn later(launcher: &mut Launcher, ms: u64) {
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(ms));
    launcher.cx.run_until_parked();
}

/// Whether the last frame drawn asked for another: the view's own request, delivered as the
/// platform's frame loop would.
fn asked_for_a_frame(launcher: &mut Launcher) -> bool {
    launcher
        .cx
        .update(|window, cx| window.simulate_next_frame(cx))
        > 0
}

/// The second row's fill as last drawn, straight alpha.
fn fill(launcher: &mut Launcher) -> f32 {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.row_fill(1))
        .expect("the second row is drawn")
        .to_rgb()
        .a
}

fn two_rows(cx: &mut TestAppContext) -> Launcher<'_> {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Firefox", "", "Application"),
        row("app", "Files", "", "Application"),
    ]);
    open_over(cx, brain)
}

/// The selection moving eases the two rows' fills over 120 ms, the view asking for each frame,
/// the fill drawn midway strictly between where it was and where it goes; then nothing moves and
/// no frame is asked for; with less motion asked for, the fills change at once.
#[gpui::test]
fn a_rows_fill_eases_as_the_selection_moves(cx: &mut TestAppContext) {
    let mut launcher = two_rows(cx);
    let selected = flashrail_native::ui::theme::row_colours(flashrail_core::preferences::Theme::Frost, 1.0)
        .selected
        .to_rgb()
        .a;
    // What the summon's first frames asked for is delivered, then the launcher rests.
    drawn(&mut launcher);
    let first = asked_for_a_frame(&mut launcher);
    later(&mut launcher, 500);
    assert!(!drawn(&mut launcher), "something moves at rest");
    assert!(
        !asked_for_a_frame(&mut launcher),
        "a frame asked for at rest (the summon's first frame asked: {first})"
    );
    launcher.pressed("down");
    assert!(drawn(&mut launcher), "the selection moved at once");
    assert!(
        asked_for_a_frame(&mut launcher),
        "a fill on its way asked for no next frame"
    );
    // `--ease` passes its end by half way; 15 ms in, it is on its way.
    later(&mut launcher, 15);
    assert!(drawn(&mut launcher), "the fill settled before 120 ms");
    let midway = fill(&mut launcher);
    assert!(
        midway > 0.0 && midway < selected - 0.002,
        "the fill at 15 ms is {midway}, not between nothing and {selected}"
    );
    later(&mut launcher, 45);
    assert!(drawn(&mut launcher), "the fill settled before 120 ms");
    later(&mut launcher, 70);
    assert!(!drawn(&mut launcher), "the fill still moves after 120 ms");
    assert!((fill(&mut launcher) - selected).abs() < 1e-3);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, _| view.set_reduce_motion(true)));
    launcher.pressed("up");
    assert!(
        !drawn(&mut launcher),
        "a fill moved with less motion asked for"
    );
}

/// The Flashrail menu's chosen entry moving down eases the new entry's fill in over 120 ms, the view
/// asking for each frame, and the old one's out.
#[gpui::test]
fn a_menu_entrys_fill_eases_as_the_choice_moves(cx: &mut TestAppContext) {
    let mut launcher = two_rows(cx);
    let selected = flashrail_native::ui::theme::row_colours(flashrail_core::preferences::Theme::Frost, 1.0)
        .selected
        .to_rgb()
        .a;
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    drawn(&mut launcher);
    later(&mut launcher, 400);
    drawn(&mut launcher);
    asked_for_a_frame(&mut launcher);
    let entry = |launcher: &mut Launcher, at: usize| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.menu_fill(at))
            .expect("the menu is drawn")
            .to_rgb()
            .a
    };
    assert!(
        (entry(&mut launcher, 0) - selected).abs() < 1e-3,
        "the first entry is not chosen"
    );
    assert_eq!(entry(&mut launcher, 1), 0.0);
    launcher.pressed("down");
    drawn(&mut launcher);
    assert_eq!(entry(&mut launcher, 1), 0.0, "the entry was lit at once");
    assert!(
        asked_for_a_frame(&mut launcher),
        "a menu entry on its way asked for no next frame"
    );
    later(&mut launcher, 15);
    drawn(&mut launcher);
    let (coming, going) = (entry(&mut launcher, 1), entry(&mut launcher, 0));
    assert!(
        coming > 0.0 && coming < selected - 0.002,
        "the new entry at 15 ms is {coming}, not on its way to {selected}"
    );
    assert!(
        going > 0.002 && going < selected - 0.002,
        "the old entry at 15 ms is {going}, not on its way out"
    );
    later(&mut launcher, 115);
    drawn(&mut launcher);
    assert!((entry(&mut launcher, 1) - selected).abs() < 1e-3);
    assert_eq!(entry(&mut launcher, 0), 0.0);
}

/// A launcher left on screen with another window in front (the dismissal on blur turned off, or
/// a summon that did not get the foreground): a change still asks for its frames and ends at its
/// target, rather than staying on its first frame.
#[gpui::test]
fn a_change_in_a_launcher_behind_another_window_runs_to_its_end(cx: &mut TestAppContext) {
    let mut launcher = two_rows(cx);
    drawn(&mut launcher);
    asked_for_a_frame(&mut launcher);
    later(&mut launcher, 500);
    drawn(&mut launcher);
    assert!(
        !asked_for_a_frame(&mut launcher),
        "a frame asked for at rest"
    );
    launcher.cx.deactivate_window();
    let active = launcher.cx.update(|window, _| window.is_window_active());
    assert!(!active, "the window is still in front");
    launcher.pressed("down");
    assert_eq!(launcher.selected(), 1, "the key did not reach the launcher");
    assert!(drawn(&mut launcher), "the selection moved at once");
    assert!(
        asked_for_a_frame(&mut launcher),
        "a change behind another window asked for no next frame"
    );
    later(&mut launcher, 130);
    assert!(!drawn(&mut launcher), "the fill still moves after 120 ms");
    assert!(
        fill(&mut launcher) > 0.1,
        "the fill did not reach the selection"
    );
}
