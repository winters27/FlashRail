//! The rows in the order they are drawn: the arrows and the section keys step down the screen,
//! not through the search's ranking; and the row the pointer last moved over, kept until the
//! pointer leaves the list.

use gpui::{point, px, Modifiers, TestAppContext};
use flashrail_native::ui::brain::FakeBrain;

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

/// At 125 % and 175 % the rows' hitboxes are snapped to device pixels and their logical edges
/// are not, so a pointer on a row's last device row is on the next row by one reckoning and the
/// row before by the other. The row lit under the pointer and the row it last moved over are one
/// row wherever the pointer is on either side of a boundary.
#[gpui::test]
fn the_row_lit_and_the_row_moved_over_are_one_row_at_125_percent(cx: &mut TestAppContext) {
    one_row_lit_at(cx, 1.25);
}

/// As above, at 175 %.
#[gpui::test]
fn the_row_lit_and_the_row_moved_over_are_one_row_at_175_percent(cx: &mut TestAppContext) {
    one_row_lit_at(cx, 1.75);
}

fn one_row_lit_at(cx: &mut TestAppContext, scale: f32) {
    {
        let mut launcher = ranked(cx);
        launcher.cx.simulate_scale_factor_change(scale);
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        let rows: Vec<_> = (0..3)
            .map(|n| {
                launcher
                    .cx
                    .debug_bounds(match n {
                        0 => "row-0",
                        1 => "row-1",
                        _ => "row-2",
                    })
                    .expect("a row")
            })
            .collect();
        let x = rows[0].center().x;
        let mut crossed = 0;
        for pair in rows.windows(2) {
            // The boundary between two rows, and a device pixel's width each side of it.
            let boundary = f32::from(pair[0].bottom());
            let mut y = boundary - 2.0;
            while y < boundary + 2.0 {
                launcher.cx.simulate_mouse_move(
                    point(x, px(y)),
                    None,
                    Modifiers::none(),
                );
                launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
                let (lit, moved) = launcher.view.read_with(launcher.cx, |view, _| {
                    (view.under_pointer(), view.pointer_row())
                });
                // Between two rows nothing is lit and the row last moved over is kept.
                if lit.is_some() {
                    assert_eq!(
                        lit, moved,
                        "at {scale}x, a pointer at y {y} (the boundary is {boundary}) lights row \
                         {lit:?} and last moved over row {moved:?}"
                    );
                }
                crossed += usize::from(lit.is_some());
                y += 0.05;
            }
        }
        assert!(crossed > 0, "the sweep never touched a row at {scale}x");
    }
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
    let colours = flashrail_native::ui::theme::row_colours(flashrail_core::preferences::Theme::Frost, 1.0);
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

/// The pointer gone off the window, with no move out of the row or the footer control (GPUI on
/// Windows sends none and keeps the last point inside as where it is): the row eases out and
/// the control lets go. Summoned again with the pointer where it pressed before the hide,
/// nothing is lit until it moves.
#[gpui::test]
fn a_pointer_off_the_window_lights_nothing(cx: &mut TestAppContext) {
    let mut launcher = ranked(cx);
    let colours = flashrail_native::ui::theme::row_colours(flashrail_core::preferences::Theme::Frost, 1.0);
    let hover = colours.hover.to_rgb();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let second = launcher.cx.debug_bounds("row-1").expect("the second row");
    launcher
        .cx
        .simulate_mouse_move(second.center(), None, Modifiers::none());
    let lit = fill_after(&mut launcher, 1, 200);
    assert!((lit.a - hover.a).abs() < 1e-3, "not lit under the pointer");
    launcher.cx.simulate_window_hover(false);
    let gone = fill_after(&mut launcher, 1, 200);
    assert_eq!(
        gone.a, 0.0,
        "the row stayed {gone:?} with the pointer off the window"
    );
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.under_pointer()),
        None
    );
    // A footer control left by the window's bottom edge.
    launcher.cx.simulate_window_hover(true);
    // The Flashrail button, first on the footer's side.
    let side = launcher
        .cx
        .debug_bounds("footer-side")
        .expect("the footer's side");
    launcher.cx.simulate_mouse_move(
        side.origin + point(px(8.), side.size.height / 2.),
        None,
        Modifiers::none(),
    );
    let footer = |launcher: &mut Launcher| {
        fill_after(launcher, 0, 200);
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.footer_fill("flashrail-menu"))
            .expect("the Flashrail button is drawn")
            .to_rgb()
            .a
    };
    assert!(footer(&mut launcher) > 0.0, "the Flashrail button is not lit");
    launcher.cx.simulate_window_hover(false);
    assert_eq!(
        footer(&mut launcher),
        0.0,
        "the Flashrail button stayed lit with the pointer off the window"
    );
    // Over the second row again, then put away and summoned with no move since.
    launcher.cx.simulate_window_hover(true);
    launcher
        .cx
        .simulate_mouse_move(second.center(), None, Modifiers::none());
    assert!((fill_after(&mut launcher, 1, 200).a - hover.a).abs() < 1e-3);
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.put_away(window, cx);
            view.summoned(window, cx);
        })
    });
    launcher.cx.run_until_parked();
    assert_eq!(
        fill_after(&mut launcher, 1, 200).a,
        0.0,
        "a summon lit the row under where the pointer last was"
    );
    launcher.cx.simulate_mouse_move(
        second.center() + point(px(1.), px(0.)),
        None,
        Modifiers::none(),
    );
    assert!(
        (fill_after(&mut launcher, 1, 200).a - hover.a).abs() < 1e-3,
        "a move after the summon did not light the row"
    );
}

/// Put away and summoned again, the person opens the action panel by key and moves over it:
/// that is a move in the window, though the panel's scrim takes the pointer from the root, so
/// once the panel closes the row under the pointer is lit.
#[gpui::test]
fn a_move_over_an_open_panel_counts_as_a_move(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Firefox", "", "Application"),
        row("app", "Files", "", "Application"),
        row("app", "Notepad", "", "Application"),
    ]);
    brain.set_actions(
        vec![flashrail_core::action::ActionInfo {
            id: "flashrail.open".into(),
            title: "Open".into(),
            icon: "Gear",
            primary: true,
            shortcut: None,
            destructive: false,
        }],
        (String::new(), None),
    );
    let mut launcher = open_over(cx, brain);
    let colours =
        flashrail_native::ui::theme::row_colours(flashrail_core::preferences::Theme::Frost, 1.0);
    let hover = colours.hover.to_rgb();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let second = launcher.cx.debug_bounds("row-1").expect("the second row");
    launcher
        .cx
        .simulate_mouse_move(second.center(), None, Modifiers::none());
    fill_after(&mut launcher, 1, 200);
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.put_away(window, cx);
            view.summoned(window, cx);
        })
    });
    launcher.cx.run_until_parked();
    launcher.pressed("ctrl-k");
    assert!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.panel().1.is_some()),
        "the action panel did not open"
    );
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    launcher.cx.simulate_mouse_move(
        second.center() + point(px(1.), px(0.)),
        None,
        Modifiers::none(),
    );
    launcher.pressed("escape");
    assert!(
        (fill_after(&mut launcher, 1, 200).a - hover.a).abs() < 1e-3,
        "the row under the pointer is not lit after a move over the panel"
    );
}

/// A footer control the pointer was over at the hide lights at the next summon once the pointer
/// moves within it: no hover change comes for a pointer GPUI already counts as over it.
#[gpui::test]
fn a_footer_control_under_the_pointer_at_a_hide_lights_after_a_move(cx: &mut TestAppContext) {
    let mut launcher = ranked(cx);
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let open = launcher
        .cx
        .debug_bounds("footer-open")
        .expect("the footer's Open");
    launcher
        .cx
        .simulate_mouse_move(open.center(), None, Modifiers::none());
    let lit = |launcher: &mut Launcher| {
        fill_after(launcher, 0, 200);
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.footer_fill("footer-open"))
            .expect("Open is drawn")
            .to_rgb()
            .a
    };
    assert!(
        lit(&mut launcher) > 0.0,
        "Open is not lit under the pointer"
    );
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.put_away(window, cx);
            view.summoned(window, cx);
        })
    });
    launcher.cx.run_until_parked();
    assert_eq!(
        lit(&mut launcher),
        0.0,
        "Open lit at the summon before any move"
    );
    launcher.cx.simulate_mouse_move(
        open.center() + point(px(1.), px(0.)),
        None,
        Modifiers::none(),
    );
    assert!(
        lit(&mut launcher) > 0.0,
        "Open is not lit after a move within it"
    );
}
