//! The list as drawn: headings over its groups, the section keys, where the selection scrolls
//! it, and the file icons it asks the brain for.

use gpui::{size, TestAppContext};
use sill_core::launcher::list::Line;
use sill_core::launcher::marks::Icon;
use sill_native::ui::brain::BrainCall;

use crate::{open, row, Launcher};

/// The launcher at v0.4.8's default size: 750 by 509, ten rows of list.
fn at_default_size(launcher: &mut Launcher) {
    launcher
        .cx
        .simulate_resize(size(gpui::px(750.), gpui::px(509.)));
    launcher.cx.run_until_parked();
}

#[gpui::test]
fn the_list_is_drawn_under_headings_and_the_section_keys_step_through_them(
    cx: &mut TestAppContext,
) {
    let mut launcher = open(
        cx,
        vec![
            row("app", "Alpha", "", "Application"),
            row("app", "Beta", "", "Application"),
            row("setting", "Colour", "Personalisation", "Windows Settings"),
            row("app", "Delta", "", "Application"),
        ],
    );
    let lines = launcher
        .view
        .read_with(launcher.cx, |view, _| view.lines().to_vec());
    assert_eq!(
        lines,
        vec![
            Line::Heading("Applications".into()),
            Line::Row(0),
            Line::Row(1),
            Line::Row(3),
            Line::Heading("Windows Settings".into()),
            Line::Row(2),
        ]
    );
    launcher.pressed("alt-down");
    assert_eq!(
        launcher.selected(),
        2,
        "Alt+Down goes to the next section's first row"
    );
    launcher.pressed("alt-down");
    assert_eq!(launcher.selected(), 2, "the last section has none after it");
    launcher.pressed("alt-up");
    assert_eq!(launcher.selected(), 0);
}

#[gpui::test]
fn page_down_scrolls_the_selection_just_into_view(cx: &mut TestAppContext) {
    let rows = (0..30)
        .map(|at| row("app", &format!("App {at:02}"), "", "Application"))
        .collect();
    let mut launcher = open(cx, rows);
    at_default_size(&mut launcher);
    let (top, viewport) = launcher
        .view
        .read_with(launcher.cx, |view, _| view.scroll());
    assert_eq!(
        (top, viewport),
        (0.0, 408.0),
        "ten rows and the list's inset"
    );
    launcher.pressed("pagedown");
    assert_eq!(launcher.selected(), 10);
    // Row 10's top is 404; its foot and the gap clear the usable 404 by 48.
    let (top, _) = launcher
        .view
        .read_with(launcher.cx, |view, _| view.scroll());
    assert_eq!(top, 48.0);
    launcher.pressed("pagedown pagedown pagedown");
    assert_eq!(launcher.selected(), 29, "a screen stops at the last row");
    let (top, _) = launcher
        .view
        .read_with(launcher.cx, |view, _| view.scroll());
    assert_eq!(
        top,
        1208.0 - 408.0,
        "the last row takes the list to its end"
    );
    launcher.pressed("home");
    let (top, _) = launcher
        .view
        .read_with(launcher.cx, |view, _| view.scroll());
    assert_eq!((launcher.selected(), top), (0, 0.0));
}

#[gpui::test]
fn a_move_pressed_before_a_query_set_in_code_is_answered_moves_the_new_rows(
    cx: &mut TestAppContext,
) {
    let mut launcher = open(
        cx,
        vec![
            row("app", "Alpha", "", "Application"),
            row("app", "Beta", "", "Application"),
            row("app", "Gamma", "", "Application"),
        ],
    );
    let view = launcher.view.clone();
    // The query is put in the field and Down pressed in the same turn, before its search
    // answers.
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.set_query("a", window, cx));
    });
    launcher.pressed("down");
    assert_eq!(launcher.query(), "a");
    assert_eq!(
        launcher.selected(),
        1,
        "Down was lost when the answer to the query set in code arrived"
    );
    // Typing after the move starts over at the top of what it finds, as a new query does.
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.set_query("al", window, cx));
    });
    launcher.pressed("down down");
    launcher.typed("p");
    assert_eq!(
        launcher.selected(),
        0,
        "a new query's rows start at the top"
    );
}

#[gpui::test]
fn a_file_icon_is_asked_for_once_and_kept(cx: &mut TestAppContext) {
    let mut file = row("app", "Notepad", "", "Application");
    file.icon = Icon::File {
        path: "C:\\notepad.exe".into(),
        letter: "N".into(),
    };
    let brain = std::sync::Arc::new(sill_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![file, row("app", "Other", "", "Application")]);
    brain.set_icon("C:\\notepad.exe", Ok(Some(vec![0x89, b'P', b'N', b'G'])));
    let mut launcher = crate::open_over(cx, brain);
    launcher.typed("n");
    launcher.pressed("down up");
    let asked = launcher
        .calls()
        .iter()
        .filter(|call| matches!(call, BrainCall::Icon(path) if path == "C:\\notepad.exe"))
        .count();
    assert_eq!(
        asked,
        1,
        "redrawing the row asked again: {:?}",
        launcher.calls()
    );
    let kept = launcher
        .view
        .read_with(launcher.cx, |view, _| view.icons().len());
    assert_eq!(kept, 1);
}

/// The oldest of more than 400 file icons is let go by GPUI too: its decoded image is no longer
/// in GPUI's asset cache once a 401st distinct icon is answered.
#[gpui::test]
fn a_forgotten_file_icon_leaves_gpuis_image_cache(cx: &mut TestAppContext) {
    use sill_native::ui::icons::{Held, KEPT};
    let mut file = row("app", "Notepad", "", "Application");
    file.icon = Icon::File {
        path: "C:\\notepad.exe".into(),
        letter: "N".into(),
    };
    let brain = std::sync::Arc::new(sill_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![file]);
    brain.set_icon("C:\\notepad.exe", Ok(Some(b"the first icon".to_vec())));
    let mut launcher = crate::open_over(cx, brain);
    launcher.view.update(launcher.cx, |_, cx| cx.notify());
    launcher.cx.run_until_parked();
    let first = launcher
        .view
        .read_with(launcher.cx, |view, _| view.icons().held("C:\\notepad.exe"));
    let Held::Answered(Some(first)) = first else {
        panic!("the first icon was not answered");
    };
    assert!(
        launcher.cx.update(|_, cx| first.is_asset_cached(cx)),
        "the drawn icon is not in GPUI's cache"
    );
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            for n in 0..KEPT {
                let path = format!("C:\\icon{n}.exe");
                let bytes = format!("icon {n}").into_bytes();
                view.icon_answered(path, Ok(Some(bytes)), window, cx);
            }
        })
    });
    assert!(
        !launcher.cx.update(|_, cx| first.is_asset_cached(cx)),
        "the forgotten icon is still in GPUI's cache"
    );
}
