//! The tooltip: shown once the pointer has rested on its element, gone as it leaves or presses,
//! placed above the element when there is room.

use std::time::Duration;

use gpui::{point, px, Modifiers, TestAppContext};
use sill_native::ui::brain::FakeBrain;
use sill_native::ui::launcher::HintOn;

use crate::{open_over, row, Launcher};

/// The tooltip on screen, drawn first so the elements it hangs from are where they are drawn.
pub fn tooltip(launcher: &mut Launcher) -> Option<(HintOn, String)> {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.hint_shown())
}

/// The clock moved on by `ms`, and everything waiting on it run.
pub fn later(launcher: &mut Launcher, ms: u64) {
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(ms));
    launcher.cx.run_until_parked();
}

/// The extension-updates row after a batch that failed, with its whole reason behind its line.
fn failed_batch(cx: &mut TestAppContext) -> Launcher<'_> {
    use sill_core::store::updates::{Failure, Standing};
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut behind = row("extensions-behind", "2 extensions", "", "Updates");
    behind.update = true;
    brain.set_rows(vec![behind, row("app", "Notepad", "", "Application")]);
    let launcher = open_over(cx, brain);
    let view = launcher.view.clone();
    launcher.cx.update(|_, cx| {
        view.update(cx, |view, cx| {
            view.extension_updates(
                &Standing {
                    failed: vec![Failure {
                        title: "Git".into(),
                        why: "npm was not found\nInstall Node".into(),
                    }],
                    ..Standing::default()
                },
                cx,
            )
        })
    });
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher
}

/// The updates row's second line shows the whole of what the batch left once the pointer has
/// rested on it for 220 ms, not a moment before, above the line; leaving it, or pressing it,
/// takes it down.
#[gpui::test]
fn the_updates_lines_tooltip_shows_after_a_rest_and_goes_on_leaving_or_pressing(
    cx: &mut TestAppContext,
) {
    let mut launcher = failed_batch(cx);
    assert_eq!(tooltip(&mut launcher), None);
    let line = launcher
        .cx
        .debug_bounds("update-line")
        .expect("the updates row's second line");
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 219);
    assert_eq!(tooltip(&mut launcher), None, "shown before its rest");
    later(&mut launcher, 1);
    let whole = "Git: npm was not found Git: npm was not found\nInstall Node".to_string();
    assert_eq!(
        tooltip(&mut launcher),
        Some((HintOn::UpdateOutcome, whole.clone()))
    );
    let drawn = launcher
        .cx
        .debug_bounds("tooltip")
        .expect("the tooltip drawn");
    assert!(
        f32::from(drawn.bottom()) <= f32::from(line.top()) - 6.0 + 0.5,
        "the tooltip ends at {:?}, not 6 above the line at {:?}",
        drawn.bottom(),
        line.top()
    );
    assert!(
        f32::from(drawn.size.width) <= 260.0,
        "wider than a tooltip may be"
    );
    // Off the line, onto the window's surface below the list's rows.
    launcher
        .cx
        .simulate_mouse_move(point(px(40.), px(400.)), None, Modifiers::none());
    assert_eq!(tooltip(&mut launcher), None, "leaving the line kept it");
    // Back again, and a press takes it down at once.
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 220);
    assert!(tooltip(&mut launcher).is_some());
    launcher
        .cx
        .simulate_mouse_down(line.center(), gpui::MouseButton::Left, Modifiers::none());
    assert_eq!(tooltip(&mut launcher), None, "a press kept it");
}

/// The tooltip goes with the line it describes: rows that change with no key and no pointer
/// move (the index read again) take the updates row away, and with it the tooltip, though no
/// leave ever came for the line.
#[gpui::test]
fn the_tooltip_goes_when_its_line_is_no_longer_drawn(cx: &mut TestAppContext) {
    let mut launcher = failed_batch(cx);
    let line = launcher
        .cx
        .debug_bounds("update-line")
        .expect("the updates row's second line");
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 220);
    assert!(tooltip(&mut launcher).is_some(), "the tooltip is not shown");
    launcher
        .brain
        .set_rows(vec![row("app", "Notepad", "", "Application")]);
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.index_changed(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(
        launcher.ids(),
        ["app:Notepad"],
        "the updates row is still drawn"
    );
    // One frame drawn without the line, then the next sees it gone.
    tooltip(&mut launcher);
    assert_eq!(
        tooltip(&mut launcher),
        None,
        "the tooltip stayed over rows it does not describe"
    );
    assert!(launcher.cx.debug_bounds("tooltip").is_none());
}

/// A rest the pointer leaves before its time shows nothing, even once its time has passed; a
/// rest begun again counts from its own start, not the first one's.
#[gpui::test]
fn a_rest_cut_short_shows_no_tooltip(cx: &mut TestAppContext) {
    let mut launcher = failed_batch(cx);
    let line = launcher
        .cx
        .debug_bounds("update-line")
        .expect("the updates row's second line");
    let away = point(px(40.), px(400.));
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 100);
    launcher
        .cx
        .simulate_mouse_move(away, None, Modifiers::none());
    later(&mut launcher, 300);
    assert_eq!(tooltip(&mut launcher), None);
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 100);
    launcher
        .cx
        .simulate_mouse_move(away, None, Modifiers::none());
    later(&mut launcher, 50);
    launcher
        .cx
        .simulate_mouse_move(line.center(), None, Modifiers::none());
    later(&mut launcher, 100);
    assert_eq!(
        tooltip(&mut launcher),
        None,
        "the first rest's time showed the second rest's tooltip early"
    );
    later(&mut launcher, 120);
    assert!(
        tooltip(&mut launcher).is_some(),
        "the second rest never showed it"
    );
}
