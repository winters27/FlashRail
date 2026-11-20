//! The rows in the order they are drawn: the arrows and the section keys step down the screen,
//! not through the search's ranking; and the row the pointer last moved over, kept until the
//! pointer leaves the list.

use gpui::{point, px, Modifiers, TestAppContext};
use sill_native::ui::brain::FakeBrain;

use crate::{open_over, row, Launcher};

fn ranked(cx: &mut TestAppContext) -> Launcher<'_> {
    let brain = std::sync::Arc::new(FakeBrain::new());
    // Ranked: an application, a setting, then another application; drawn: both
    // applications under their heading, then the setting under its own.
    brain.set_rows(vec![
        row("app", "Firefox", "", "Application"),
        row(
            "setting",
            "Firewall",
            "Windows Security",
            "Windows Settings",
        ),
        row("app", "Files", "", "Application"),
    ]);
    open_over(cx, brain)
}

/// Down from the first row selects the row drawn under it, the second application, not the
/// setting the search ranked second; the next section's key lands on the setting.
#[gpui::test]
fn the_selection_steps_down_the_screen(cx: &mut TestAppContext) {
    let mut launcher = ranked(cx);
    assert_eq!(
        launcher.ids(),
        ["app:Firefox", "app:Files", "setting:Firewall"],
        "the rows are not in the order drawn"
    );
    launcher.pressed("down");
    assert_eq!(launcher.ids()[launcher.selected()], "app:Files");
    launcher.pressed("up");
    launcher.pressed("alt-down");
    assert_eq!(launcher.ids()[launcher.selected()], "setting:Firewall");
}

/// The row the pointer moved over is kept as it moves on, and forgotten as it leaves the list.
#[gpui::test]
fn the_row_the_pointer_moved_over_is_kept_until_it_leaves_the_list(cx: &mut TestAppContext) {
    let mut launcher = ranked(cx);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let second = launcher.cx.debug_bounds("row-1").expect("the second row");
    launcher
        .cx
        .simulate_mouse_move(second.center(), None, Modifiers::none());
    let over = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.pointer_row())
    };
    assert_eq!(over(&mut launcher), Some(1));
    // Up into the search row, out of the list.
    launcher
        .cx
        .simulate_mouse_move(point(px(300.), px(20.)), None, Modifiers::none());
    assert_eq!(over(&mut launcher), None);
}
