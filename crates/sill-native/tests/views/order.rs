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

/// A row's fill drawn after the clock moved on by `ms`.
fn fill_after(launcher: &mut Launcher, index: usize, ms: u64) -> gpui::Rgba {
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(ms));
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.row_fill(index))
        .expect("the row is drawn")
        .to_rgb()
}

/// The row under the pointer eases into `--fill-1` from where the pointer is, and stays
/// `--fill-1` through a key, as v0.4.8's `:hover` did; leaving it for the next row eases it
/// out from `--fill-1`, not from a brighter `--fill-2`.
#[gpui::test]
fn the_row_under_the_pointer_eases_in_and_stays_lit_through_a_key(cx: &mut TestAppContext) {
    let mut launcher = ranked(cx);
    let colours = sill_native::ui::theme::row_colours(sill_core::preferences::Theme::Frost, 1.0);
    let (hover, kept) = (colours.hover.to_rgb(), colours.tile.to_rgb());
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let second = launcher.cx.debug_bounds("row-1").expect("the second row");
    let third = launcher.cx.debug_bounds("row-2").expect("the third row");
    launcher
        .cx
        .simulate_mouse_move(second.center(), None, Modifiers::none());
    assert_eq!(fill_after(&mut launcher, 1, 0).a, 0.0, "lit at once");
    // `--ease` passes its end by half way; 15 ms in, it is on its way.
    let midway = fill_after(&mut launcher, 1, 15).a;
    assert!(
        midway > 0.0 && midway < hover.a - 0.002,
        "the fill at 15 ms is {midway}, not on its way to {}",
        hover.a
    );
    let lit = fill_after(&mut launcher, 1, 115);
    assert!(
        (lit.a - hover.a).abs() < 1e-3,
        "settled at {lit:?}, not {hover:?}"
    );
    // A key the list does not act on: the row under the pointer stays `--fill-1`.
    launcher.pressed("right");
    let after = fill_after(&mut launcher, 1, 130);
    assert!(
        (after.a - hover.a).abs() < 1e-3,
        "after a key the row under the pointer is {after:?}, not {hover:?} (the kept fill is {kept:?})"
    );
    // On to the next row: the one left eases out from `--fill-1` and never brightens.
    launcher
        .cx
        .simulate_mouse_move(third.center(), None, Modifiers::none());
    let leaving = fill_after(&mut launcher, 1, 30).a;
    assert!(
        leaving <= hover.a + 1e-3,
        "the row left brightened to {leaving}"
    );
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.under_pointer()),
        Some(2)
    );
}
