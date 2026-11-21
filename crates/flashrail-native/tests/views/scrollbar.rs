//! The list's scrollbar: its thumb drags the list, and a press on its track pages toward the
//! press, again while held, until the thumb reaches it.

use std::time::Duration;

use gpui::{point, px, Modifiers, MouseButton, TestAppContext};

use crate::{open, row, Launcher};

fn long_list(cx: &mut TestAppContext) -> Launcher<'_> {
    let rows = (0..100)
        .map(|n| row("app", &format!("Program {n:03}"), "", "Application"))
        .collect();
    let mut launcher = open(cx, rows);
    redrawn(&mut launcher);
    launcher
}

fn redrawn(launcher: &mut Launcher) {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher.cx.run_until_parked();
}

fn scroll(launcher: &mut Launcher) -> f32 {
    launcher
        .view
        .read_with(launcher.cx, |view, _| view.scroll().0)
}

fn bounds(launcher: &mut Launcher, name: &'static str) -> gpui::Bounds<gpui::Pixels> {
    launcher
        .cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is not drawn"))
}

/// Dragging the thumb moves the list as far as the thumb's travel says, the pointer leaving the
/// track on the way; letting go ends the drag; selection never moves.
#[gpui::test]
fn the_thumb_drags_the_list(cx: &mut TestAppContext) {
    let mut launcher = long_list(cx);
    let thumb = bounds(&mut launcher, "scroll-thumb");
    let (_, viewport) = launcher
        .view
        .read_with(launcher.cx, |view, _| view.scroll());
    let (_, content) = flashrail_core::launcher::list::tops(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.lines().to_vec())
            .as_slice(),
    );
    let start = thumb.center();
    launcher
        .cx
        .simulate_mouse_down(start, MouseButton::Left, Modifiers::none());
    redrawn(&mut launcher);
    // Down 40 px and off to the left, over the rows.
    launcher.cx.simulate_mouse_move(
        point(start.x - px(200.), start.y + px(40.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    redrawn(&mut launcher);
    let travel = viewport - f32::from(thumb.size.height);
    let wanted = 40.0 * (content - viewport) / travel;
    assert!(
        (scroll(&mut launcher) - wanted).abs() < 0.5,
        "the list is at {}, not {wanted}",
        scroll(&mut launcher)
    );
    launcher.cx.simulate_mouse_up(
        point(start.x - px(200.), start.y + px(40.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    redrawn(&mut launcher);
    assert!(!launcher
        .view
        .read_with(launcher.cx, |view, _| view.thumb_dragged()));
    let after = scroll(&mut launcher);
    launcher
        .cx
        .simulate_mouse_move(point(start.x, start.y + px(120.)), None, Modifiers::none());
    redrawn(&mut launcher);
    assert_eq!(
        scroll(&mut launcher),
        after,
        "a move after letting go dragged"
    );
    assert_eq!(launcher.selected(), 0, "the drag moved the selection");
}

/// A press on the track under the thumb pages down at once, then again while it is held,
/// stopping where the thumb reaches the press; the press selects no row.
#[gpui::test]
fn a_press_on_the_track_pages_toward_it(cx: &mut TestAppContext) {
    let mut launcher = long_list(cx);
    let track = bounds(&mut launcher, "scroll-track");
    let (_, viewport) = launcher
        .view
        .read_with(launcher.cx, |view, _| view.scroll());
    let at = point(
        track.center().x,
        track.origin.y + track.size.height - px(4.),
    );
    launcher
        .cx
        .simulate_mouse_down(at, MouseButton::Left, Modifiers::none());
    redrawn(&mut launcher);
    let once = scroll(&mut launcher);
    assert!(
        (once - viewport * 0.875).abs() < 0.5,
        "one press moved the list to {once}, not a page of {viewport}"
    );
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(249));
    redrawn(&mut launcher);
    assert_eq!(
        scroll(&mut launcher),
        once,
        "the track repeated before its first wait"
    );
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(1));
    redrawn(&mut launcher);
    assert!(
        scroll(&mut launcher) > once,
        "a held track did not page again"
    );
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(2000));
    redrawn(&mut launcher);
    let thumb = bounds(&mut launcher, "scroll-thumb");
    assert!(
        thumb.origin.y + thumb.size.height >= at.y - px(1.),
        "the thumb stopped short of the press: it ends at {:?}, the press at {:?}",
        thumb.origin.y + thumb.size.height,
        at.y
    );
    launcher
        .cx
        .simulate_mouse_up(at, MouseButton::Left, Modifiers::none());
    assert_eq!(
        launcher.selected(),
        0,
        "a press on the track selected a row"
    );
}
