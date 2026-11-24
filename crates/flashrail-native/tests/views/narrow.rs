//! A launcher the screen made narrower than its own width: everything it draws stays inside the
//! window, the long words giving way with an ellipsis rather than running off its edge.

use gpui::{size, TestAppContext};
use flashrail_core::launcher::enter::{Follow, Opened};
use flashrail_native::ui::brain::FakeBrain;

use crate::{open_over, row, Launcher};

/// The right edge of what `name` names, and the window's width.
fn right_edge(launcher: &mut Launcher, name: &'static str) -> (f32, f32) {
    let width = launcher
        .cx
        .update(|window, _| f32::from(window.viewport_size().width));
    let found = launcher
        .cx
        .debug_bounds(name)
        .unwrap_or_else(|| panic!("{name} is not drawn"));
    (f32::from(found.origin.x + found.size.width), width)
}

fn redrawn(launcher: &mut Launcher) {
    launcher.cx.update(|window, _| window.refresh());
    launcher.cx.run_until_parked();
}

/// A brain whose one row has a title, a source and a status line far longer than a narrow
/// launcher holds, and an action for the panel.
fn long_words() -> FakeBrain {
    let brain = FakeBrain::new();
    brain.set_rows(vec![row(
        "app",
        &"A program with a very long name ".repeat(4),
        &"C:\\Program Files\\Somewhere deep\\".repeat(3),
        "Application",
    )]);
    brain.set_opened(Ok(Opened {
        message: "a status line that runs on ".repeat(10),
        follow: Follow::Nothing,
    }));
    brain.set_actions(
        vec![flashrail_core::action::ActionInfo {
            id: "reveal".into(),
            title: "Show in the folder it lives in, with a very long title".into(),
            icon: "Folder",
            primary: false,
            shortcut: None,
            destructive: false,
        }],
        (String::new(), None),
    );
    brain
}

#[gpui::test]
fn a_launcher_narrower_than_its_own_width_keeps_its_footer_and_popovers_inside_it(
    cx: &mut TestAppContext,
) {
    let mut launcher = open_over(cx, std::sync::Arc::new(long_words()));
    // A 1080-pixel screen at 300 %.
    launcher
        .cx
        .simulate_resize(size(gpui::px(360.), gpui::px(475.)));
    redrawn(&mut launcher);
    launcher.pressed("enter");
    redrawn(&mut launcher);
    for name in ["footer-side", "footer-keys"] {
        let (right, width) = right_edge(&mut launcher, name);
        assert!(
            right <= width + 0.5,
            "{name} ends at {right}, past the window's {width}"
        );
    }
    let (side_ends, _) = right_edge(&mut launcher, "footer-side");
    let keys = launcher
        .cx
        .debug_bounds("footer-keys")
        .expect("the footer's keys are not drawn");
    assert!(
        side_ends <= f32::from(keys.origin.x) + 0.5,
        "the status side ends at {side_ends}, over the keys from {}",
        f32::from(keys.origin.x)
    );
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    redrawn(&mut launcher);
    let (right, width) = right_edge(&mut launcher, "flashrail-menu-surface");
    assert!(
        right <= width - 8.0 + 0.5,
        "the Flashrail menu ends at {right}, past the window's edge gap ({width} wide)"
    );
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_menu(cx)));
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.toggle_panel(cx)));
    redrawn(&mut launcher);
    let found = launcher
        .cx
        .debug_bounds("action-panel")
        .expect("the action panel is not drawn");
    assert!(
        f32::from(found.origin.x) >= 8.0 - 0.5,
        "the action panel starts at {}, off the window's left edge",
        f32::from(found.origin.x)
    );
}
