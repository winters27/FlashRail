//! The pointer: a press acts on its release over the same thing, and a row the pointer chose is
//! left where it is once, then brought into view as any selection is.

use gpui::{point, px, size, Modifiers, MouseButton, MouseDownEvent, MouseUpEvent, TestAppContext};
use flashrail_native::ui::brain::BrainCall;

use crate::{open, row};

/// A press on "Quit Flashrail" dragged off before its release quits nothing; a press and release on
/// it quits, as v0.4.8's `onclick` did.
#[gpui::test]
fn a_press_dragged_off_the_flashrail_menu_runs_nothing(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Firefox", "", "Application")]);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    launcher.cx.run_until_parked();
    let quit = launcher
        .cx
        .debug_bounds("flashrail-menu-entry-5")
        .expect("Quit Flashrail is not drawn");
    launcher.cx.simulate_event(MouseDownEvent {
        button: MouseButton::Left,
        position: quit.center(),
        modifiers: Modifiers::none(),
        click_count: 1,
        first_mouse: false,
    });
    launcher.cx.simulate_event(MouseUpEvent {
        button: MouseButton::Left,
        position: point(quit.center().x, px(4.)),
        modifiers: Modifiers::none(),
        click_count: 1,
    });
    launcher.cx.run_until_parked();
    assert!(
        !launcher.calls().contains(&BrainCall::Quit),
        "a press dragged off Quit Flashrail quit"
    );
    launcher.cx.simulate_click(quit.center(), Modifiers::none());
    launcher.cx.run_until_parked();
    assert!(
        launcher.calls().contains(&BrainCall::Quit),
        "a click on Quit Flashrail did not quit"
    );
}

/// A row the pointer chose, then wheeled out of view, comes back into view at the second list
/// change: the first is the one scroll v0.4.8 skipped after a pointer's selection.
#[gpui::test]
fn a_clicked_row_wheeled_away_is_brought_back_at_the_next_list_change(cx: &mut TestAppContext) {
    let rows = (0..30)
        .map(|n| row("app", &format!("Program {n:02}"), "", "Application"))
        .collect();
    let mut launcher = open(cx, rows);
    launcher.cx.simulate_resize(size(px(750.), px(509.)));
    launcher.cx.update(|window, _| window.refresh());
    launcher.cx.run_until_parked();
    let second = launcher
        .cx
        .debug_bounds("row-1")
        .expect("the second row is not drawn");
    launcher
        .cx
        .simulate_click(second.center(), Modifiers::none());
    launcher.cx.run_until_parked();
    assert_eq!(launcher.selected(), 1, "the click did not select the row");
    launcher.cx.simulate_event(gpui::ScrollEvent {
        position: second.center(),
        delta: gpui::ScrollDelta::Pixels(point(px(0.), px(-600.))),
        ..Default::default()
    });
    launcher.cx.run_until_parked();
    let scrolled = |launcher: &mut crate::Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.scroll().0)
    };
    let away = scrolled(&mut launcher);
    assert!(away > 100.0, "the wheel did not scroll the list: {away}");
    let view = launcher.view.clone();
    let changed = |launcher: &mut crate::Launcher| {
        launcher
            .cx
            .update(|_, cx| view.update(cx, |view, cx| view.index_changed(cx)));
        launcher.cx.run_until_parked();
    };
    changed(&mut launcher);
    assert_eq!(
        scrolled(&mut launcher),
        away,
        "the first list change after the click scrolled"
    );
    changed(&mut launcher);
    assert!(
        scrolled(&mut launcher) < away,
        "the clicked row was never brought back into view"
    );
}
