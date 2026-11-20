//! The 120 ms state changes: a row's fill as the selection moves, and nothing moving with less
//! motion asked for.

use std::time::Duration;

use gpui::TestAppContext;
use sill_native::ui::brain::FakeBrain;

use crate::{open_over, row, Launcher};

fn drawn(launcher: &mut Launcher) -> bool {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.state_moving())
}

fn later(launcher: &mut Launcher, ms: u64) {
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(ms));
    launcher.cx.run_until_parked();
}

/// The selection moving eases the two rows' fills over 120 ms, then nothing moves; with less
/// motion asked for, the fills change at once.
#[gpui::test]
fn a_rows_fill_eases_as_the_selection_moves(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Firefox", "", "Application"),
        row("app", "Files", "", "Application"),
    ]);
    let mut launcher = open_over(cx, brain);
    assert!(!drawn(&mut launcher), "something moves at rest");
    launcher.pressed("down");
    assert!(drawn(&mut launcher), "the selection moved at once");
    later(&mut launcher, 60);
    assert!(drawn(&mut launcher), "the fill settled before 120 ms");
    later(&mut launcher, 70);
    assert!(!drawn(&mut launcher), "the fill still moves after 120 ms");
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
