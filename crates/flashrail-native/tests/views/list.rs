//! The list as drawn: headings over its groups, the section keys, where the selection scrolls
//! it, and the file icons it asks the brain for.

use flashrail_core::launcher::list::Line;
use flashrail_core::launcher::marks::Icon;
use flashrail_native::ui::brain::BrainCall;
use gpui::{size, TestAppContext};

use crate::{open, row, Launcher};

/// The launcher at its default size, Raycast's 750 by 475: nine rows of list and the top of
/// a tenth.
fn at_default_size(launcher: &mut Launcher) {
    launcher
        .cx
        .simulate_resize(size(gpui::px(750.), gpui::px(475.)));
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
    // The rows are held in the order drawn: Delta, ranked after Colour, is drawn with the
    // other applications.
    assert_eq!(
        lines,
        vec![
            Line::Heading("Applications".into()),
            Line::Row(0),
            Line::Row(1),
            Line::Row(2),
            Line::Heading("Windows Settings".into()),
            Line::Row(3),
        ]
    );
    launcher.pressed("alt-down");
    assert_eq!(
        launcher.selected(),
        3,
        "Alt+Down goes to the next section's first row"
    );
    launcher.pressed("alt-down");
    assert_eq!(launcher.selected(), 3, "the last section has none after it");
    launcher.pressed("alt-up");
    assert_eq!(launcher.selected(), 0);
}

/// A row's source matches `TITLE_LINE` (20 px) inside `.items_center()` so Taffy's
/// `overflow_hidden` boxes keep the source and title on the same optical baseline.
#[gpui::test]
fn a_rows_source_sits_on_a_14_px_line(cx: &mut TestAppContext) {
    let mut launcher = open(
        cx,
        vec![row(
            "app",
            "Notepad",
            "C:\\Windows\\notepad.exe",
            "Application",
        )],
    );
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let source = launcher
        .cx
        .debug_bounds("source-0")
        .expect("the row's source");
    assert_eq!(
        f32::from(source.size.height),
        20.0,
        "the source matches TITLE_LINE (20 px) for baseline alignment with the title"
    );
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
        (0.0, 368.0),
        "nine rows, the list's inset and 4 px of a tenth"
    );
    launcher.pressed("pagedown");
    assert_eq!(
        launcher.selected(),
        9,
        "a page is the nine rows a screen holds"
    );
    // Row 9's top is 364; its foot and the gap clear the usable 364 by 48.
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
        1208.0 - 368.0,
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
    use std::sync::atomic::{AtomicBool, Ordering};
    // A view that asks for its icon again on every frame never parks, so the steps below would
    // wait without end: unless the case has settled within 60 s, the process says so on stderr
    // and ends with 101.
    struct Settled(std::sync::Arc<AtomicBool>);
    impl Drop for Settled {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let settled = Settled(std::sync::Arc::new(AtomicBool::new(false)));
    let done = settled.0.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(60));
        if !done.load(Ordering::SeqCst) {
            // Written to the handle itself: the test harness captures `eprintln!` from a case's
            // threads too, and an exit drops what it captured.
            use std::io::Write;
            let _ = std::io::stderr().write_all(
                b"list::a_file_icon_is_asked_for_once_and_kept did not settle within 60 s: the view asks for its icon again on every frame\n",
            );
            std::process::exit(101);
        }
    });
    let mut file = row("app", "Notepad", "", "Application");
    file.icon = Icon::File {
        path: "C:\\notepad.exe".into(),
        letter: "N".into(),
    };
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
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
    drop(settled);
}

/// The oldest of more than 400 file icons is let go from the window's atlas too: once a 401st
/// distinct icon is answered, its texture is no longer there. Every icon is a real PNG, so the
/// drawn one decodes and has a texture.
#[gpui::test]
fn a_forgotten_file_icon_leaves_the_texture_atlas(cx: &mut TestAppContext) {
    use flashrail_native::ui::icons::{Held, KEPT};
    let mut file = row("app", "Notepad", "", "Application");
    file.icon = Icon::File {
        path: "C:\\notepad.exe".into(),
        letter: "N".into(),
    };
    // Real PNGs, each its own bytes: a small square in a colour of its own.
    let png = |n: u32| {
        let mut square = tiny_skia::Pixmap::new(16, 16).expect("a pixmap");
        square.fill(tiny_skia::Color::from_rgba8(
            n as u8,
            (n >> 8) as u8,
            7,
            255,
        ));
        square.encode_png().expect("a PNG")
    };
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![file]);
    brain.set_icon("C:\\notepad.exe", Ok(Some(png(100_000))));
    let mut launcher = crate::open_over(cx, brain);
    for _ in 0..3 {
        launcher.view.update(launcher.cx, |_, cx| cx.notify());
        launcher.cx.run_until_parked();
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let first = launcher
        .view
        .read_with(launcher.cx, |view, _| view.icons().held("C:\\notepad.exe"));
    let Held::Answered(Some(drawn)) = first else {
        panic!("the first icon was not answered");
    };
    assert!(
        launcher
            .cx
            .update(|window, _| window.has_image_atlas_entry(&drawn)),
        "the drawn icon is not in the window's texture atlas"
    );
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            for n in 0..KEPT as u32 {
                let path = format!("C:\\icon{n}.exe");
                view.icon_answered(path, Ok(Some(png(n))), window, cx);
            }
        })
    });
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        !launcher
            .cx
            .update(|window, _| window.has_image_atlas_entry(&drawn)),
        "the forgotten icon's texture is still in the window's atlas"
    );
}

/// An ask for a row's icon that waits (the file is on a share that does not answer) is given up
/// when the list changes, and asked again as the row is drawn again: the wait for the old list's
/// row does not pile up beside the new one's.
#[gpui::test]
fn the_wait_for_an_icon_is_given_up_when_the_list_changes(cx: &mut TestAppContext) {
    let mut file = row("app", "Notepad", "", "Application");
    file.icon = Icon::File {
        path: "\\\\nas\\share\\notepad.exe".into(),
        letter: "N".into(),
    };
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![file]);
    brain.hold_icons();
    let mut launcher = crate::open_over(cx, brain.clone());
    let redraw = |launcher: &mut crate::Launcher<'_>| {
        for _ in 0..3 {
            launcher.view.update(launcher.cx, |_, cx| cx.notify());
            launcher.cx.run_until_parked();
            launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        }
    };
    redraw(&mut launcher);
    assert_eq!(brain.waiting_asks(), 1, "the row's icon was not asked for");
    launcher.typed("n");
    redraw(&mut launcher);
    assert_eq!(
        brain.waiting_asks(),
        1,
        "the old list's wait for the icon was kept beside the new one's"
    );
    let asked = launcher
        .calls()
        .iter()
        .filter(|call| matches!(call, flashrail_native::ui::brain::BrainCall::Icon(_)))
        .count();
    assert_eq!(asked, 2, "the row drawn again was not asked for again");
    brain.let_asks_go();
    launcher.cx.run_until_parked();
    assert_eq!(brain.waiting_asks(), 0);
}

/// D289: a row's file icon, answered at 64 pixels, is drawn from a picture of the tile's size in
/// the window's device pixels, so the GPU never samples it down from a larger one.
#[gpui::test]
fn a_rows_icon_is_drawn_at_the_tiles_size_in_device_pixels(cx: &mut TestAppContext) {
    use flashrail_native::ui::icons::Held;
    use flashrail_native::ui::launcher::TILE;
    let mut file = row("app", "Steam", "", "Application");
    file.icon = Icon::File {
        path: "C:\\steam.exe".into(),
        letter: "S".into(),
    };
    let mut large = tiny_skia::Pixmap::new(64, 64).expect("a pixmap");
    large.fill(tiny_skia::Color::from_rgba8(20, 40, 160, 255));
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![file]);
    brain.set_icon(
        "C:\\steam.exe",
        Ok(Some(large.encode_png().expect("a PNG"))),
    );
    let launcher = crate::open_over(cx, brain);
    for _ in 0..3 {
        launcher.view.update(launcher.cx, |_, cx| cx.notify());
        launcher.cx.run_until_parked();
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    }
    let scale = launcher.cx.update(|window, _| window.scale_factor());
    let held = launcher
        .view
        .read_with(launcher.cx, |view, _| view.icons().held("C:\\steam.exe"));
    let Held::Answered(Some(image)) = held else {
        panic!("the icon was not answered");
    };
    let side = image.size(0).width.0 as u32;
    assert_eq!(
        side,
        (TILE * scale).round() as u32,
        "the row draws a {side}-pixel picture into a {TILE}-point tile at scale {scale}: the GPU \
         samples it down"
    );
    assert!(
        launcher
            .cx
            .update(|window, _| window.has_image_atlas_entry(&image)),
        "the picture the row draws is not the one in the window's atlas"
    );
}

/// A path no row on screen has now, whose icon an earlier list drew and the view holds all the
/// same.
const GONE: &str = "C:\\gone.exe";

/// Draws the launcher until its asks are answered and drawn.
fn settle(launcher: &mut crate::Launcher<'_>) {
    for _ in 0..3 {
        launcher.view.update(launcher.cx, |_, cx| cx.notify());
        launcher.cx.run_until_parked();
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    }
}

/// The picture the view draws for `path`, in the window's atlas.
fn drawn_picture(
    launcher: &mut crate::Launcher<'_>,
    path: &str,
) -> std::sync::Arc<gpui::RenderImage> {
    use flashrail_native::ui::icons::Held;
    let held = launcher
        .view
        .read_with(launcher.cx, |view, _| view.icons().held(path));
    let Held::Answered(Some(image)) = held else {
        panic!("the icon of {path} was not answered");
    };
    assert!(
        launcher
            .cx
            .update(|window, _| window.has_image_atlas_entry(&image)),
        "the icon of {path} is not in the window's atlas"
    );
    image
}

/// A launcher whose first list drew [`GONE`]'s icon (a real PNG), and whose list now is one row
/// with a file icon and one with a mark: the row's picture and [`GONE`]'s, both in the window's
/// atlas.
fn drawn_icon(
    cx: &mut TestAppContext,
) -> (
    crate::Launcher<'_>,
    std::sync::Arc<gpui::RenderImage>,
    std::sync::Arc<gpui::RenderImage>,
) {
    let mut file = row("app", "Notepad", "", "Application");
    file.icon = Icon::File {
        path: "C:\\notepad.exe".into(),
        letter: "N".into(),
    };
    let mut mark = row("files", "Search Files", "", "Command");
    mark.icon = Icon::Tile("files".into());
    let mut gone = row("gone", "Gone", "", "Application");
    gone.icon = Icon::File {
        path: GONE.into(),
        letter: "G".into(),
    };
    let mut square = tiny_skia::Pixmap::new(16, 16).expect("a pixmap");
    square.fill(tiny_skia::Color::from_rgba8(30, 60, 90, 255));
    let png = square.encode_png().expect("a PNG");
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![gone]);
    brain.set_icon(GONE, Ok(Some(png.clone())));
    brain.set_icon("C:\\notepad.exe", Ok(Some(png)));
    let mut launcher = crate::open_over(cx, brain.clone());
    settle(&mut launcher);
    let gone = drawn_picture(&mut launcher, GONE);
    brain.set_rows(vec![file, mark]);
    launcher.typed("n");
    settle(&mut launcher);
    let image = drawn_picture(&mut launcher, "C:\\notepad.exe");
    (launcher, image, gone)
}

fn trim(launcher: &mut crate::Launcher<'_>, level: flashrail_core::resources::Trim) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.trim(level, window, cx)));
    launcher.cx.run_until_parked();
}

fn put_away(launcher: &mut crate::Launcher<'_>) {
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    launcher.cx.run_until_parked();
}

/// Whether the row's icon and [`GONE`]'s are kept, how many marks are, and whether the row's
/// picture is still in the window's atlas.
fn kept(
    launcher: &mut crate::Launcher<'_>,
    image: &std::sync::Arc<gpui::RenderImage>,
) -> (bool, bool, usize, bool) {
    let (row, gone, marks) = launcher.view.read_with(launcher.cx, |view, _| {
        (
            view.icons().has_picture("C:\\notepad.exe"),
            view.icons().has_picture(GONE),
            view.icons().marks_kept(),
        )
    });
    (
        row,
        gone,
        marks,
        launcher
            .cx
            .update(|window, _| window.has_image_atlas_entry(image)),
    )
}

/// A trim for low memory on a hidden launcher lets go of every file icon but those of the rows
/// on screen, and keeps every mark, so the next summon draws its rows' icons in its first frame;
/// a rest's trim lets nothing go.
#[gpui::test]
fn a_hidden_launcher_keeps_the_icons_on_screen_under_pressure(cx: &mut TestAppContext) {
    use flashrail_core::resources::Trim;
    let (mut launcher, image, gone) = drawn_icon(cx);
    put_away(&mut launcher);
    trim(&mut launcher, Trim::Background);
    let marks = kept(&mut launcher, &image).2;
    assert!(
        marks > 0,
        "no mark was drawn, so the trim's keeping of marks is not read"
    );
    assert_eq!(
        kept(&mut launcher, &image),
        (true, true, marks, true),
        "a rest's trim let something go"
    );
    trim(&mut launcher, Trim::Pressure);
    assert_eq!(
        kept(&mut launcher, &image),
        (true, false, marks, true),
        "the row's icon, the other icon, the marks and the row's texture after the trim: the \
         icon of the row on screen was let go, or one off it was kept"
    );
    assert!(
        !launcher
            .cx
            .update(|window, _| window.has_image_atlas_entry(&gone)),
        "the icon let go by the trim kept its texture in the window's atlas"
    );
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let tally = launcher
        .view
        .read_with(launcher.cx, |view, _| view.icon_tally());
    assert_eq!(
        (tally.with, tally.late),
        (1, 0),
        "the summon after the trim did not draw its row's icon in its first frame: {tally:?}"
    );
}

/// A trim for low memory that comes while the launcher is up keeps everything, and lets go of
/// all but the icons on screen as the launcher is put away.
#[gpui::test]
fn a_pressure_trim_while_shown_waits_for_the_hide(cx: &mut TestAppContext) {
    use flashrail_core::resources::Trim;
    let (mut launcher, image, _) = drawn_icon(cx);
    trim(&mut launcher, Trim::Pressure);
    assert!(
        kept(&mut launcher, &image).1,
        "a shown launcher let an icon go"
    );
    // Read in the same turn as the hide: GPUI's test window, unlike a hidden one, would draw
    // the rows again at the next park and ask for their icons.
    let view = launcher.view.clone();
    let after = launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.put_away(window, cx));
        let shown = view.read(cx);
        (
            shown.icons().has_picture("C:\\notepad.exe"),
            shown.icons().has_picture(GONE),
            window.has_image_atlas_entry(&image),
        )
    });
    assert_eq!(
        after,
        (true, false, true),
        "the row's icon, the other icon and the row's texture after the hide"
    );
}

/// A trim for low memory that came while the launcher was up is dropped when memory recovers:
/// the hide that follows keeps every icon, for a pressure long over.
#[gpui::test]
fn a_pressure_trim_kept_for_the_hide_is_dropped_when_memory_recovers(cx: &mut TestAppContext) {
    use flashrail_core::resources::Trim;
    let (mut launcher, image, _) = drawn_icon(cx);
    trim(&mut launcher, Trim::Pressure);
    let view = launcher.view.clone();
    let after = launcher.cx.update(|window, cx| {
        view.update(cx, |view, _| view.pressure_over());
        view.update(cx, |view, cx| view.put_away(window, cx));
        let shown = view.read(cx);
        (
            shown.icons().has_picture(GONE),
            window.has_image_atlas_entry(&image),
        )
    });
    assert_eq!(
        after,
        (true, true),
        "the hide let go what memory no longer asked for"
    );
}

/// A 64-pixel PNG of one color.
pub(crate) fn square_png() -> Vec<u8> {
    let mut square = tiny_skia::Pixmap::new(64, 64).expect("a pixmap");
    square.fill(tiny_skia::Color::from_rgba8(30, 60, 90, 255));
    square.encode_png().expect("a PNG")
}

/// A row whose icon the brain already holds draws it in the row's first frame, though the ask
/// for it (which checks the file) never answers here: the summon's count says so, the picture
/// is in the window's atlas, it does not fade, and the ask still went.
#[gpui::test]
fn a_row_draws_the_icon_the_brain_holds_in_its_first_frame(cx: &mut TestAppContext) {
    use flashrail_native::ui::icons::Held;
    let path = "C:\\notepad.exe";
    let mut file = row("app", "Notepad", "", "Application");
    file.icon = Icon::File {
        path: path.into(),
        letter: "N".into(),
    };
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![file]);
    brain.hold_icons();
    brain.set_held_icon(path, square_png());
    let launcher = crate::open_over(cx, brain.clone());
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let (tally, held, strength, arrived) = launcher.view.read_with(launcher.cx, |view, cx| {
        let now = cx.background_executor().now();
        (
            view.icon_tally(),
            view.icons().held(path),
            view.icon_strength(path, now),
            view.icon_arrived(path),
        )
    });
    assert_eq!(
        (tally.of, tally.with, tally.late),
        (1, 1, 0),
        "the row's icon was not drawn in the frame that drew the row: {tally:?}"
    );
    let Held::Answered(Some(image)) = held else {
        panic!("the icon the brain held was not kept");
    };
    assert!(
        launcher
            .cx
            .update(|window, _| window.has_image_atlas_entry(&image)),
        "the row's picture is not in the window's atlas"
    );
    assert_eq!(
        (strength, arrived),
        (1.0, None),
        "an icon drawn with its row faded in"
    );
    assert_eq!(
        brain.waiting_asks(),
        1,
        "the row's icon was not still asked for, to check its file"
    );
    brain.let_asks_go();
}

/// An icon that lands after its row was drawn comes in over about 100 ms from the frame that
/// first draws it, asking for frames only while it does, and whole at once with less motion.
#[gpui::test]
fn an_icon_that_comes_late_fades_in(cx: &mut TestAppContext) {
    let path = "C:\\notepad.exe";
    let mut file = row("app", "Notepad", "", "Application");
    file.icon = Icon::File {
        path: path.into(),
        letter: "N".into(),
    };
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![file]);
    brain.set_icon(path, Ok(Some(square_png())));
    // The ask waits until the row's first counted frame is drawn, so the icon lands after it:
    // opening the window draws and asks before the summon counts anything.
    brain.hold_icons();
    let mut launcher = crate::open_over(cx, brain.clone());
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    brain.let_asks_go();
    launcher.cx.run_until_parked();
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let (tally, arrived) = launcher.view.read_with(launcher.cx, |view, _| {
        (view.icon_tally(), view.icon_arrived(path))
    });
    assert_eq!((tally.of, tally.with, tally.late), (1, 0, 1), "{tally:?}");
    let arrived = arrived.expect("the late icon's first frame");
    let strength = |launcher: &mut Launcher, ms: u64| {
        launcher.view.read_with(launcher.cx, |view, _| {
            view.icon_strength(path, arrived + std::time::Duration::from_millis(ms))
        })
    };
    assert!(
        strength(&mut launcher, 0) < 0.1,
        "a late icon came in at full strength"
    );
    let half = strength(&mut launcher, 50);
    assert!(
        half > 0.3 && half < 1.0,
        "half way in, the icon is drawn at {half}"
    );
    assert!(
        strength(&mut launcher, 100) >= 0.999,
        "the fade did not end at 100 ms"
    );
    // The landing draw found the icon fading, so it asked for the frame after it.
    assert!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.state_moving()),
        "a fading icon asked for no next frame"
    );
    launcher
        .cx
        .executor()
        .advance_clock(std::time::Duration::from_millis(150));
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(
        !launcher
            .view
            .read_with(launcher.cx, |view, _| view.state_moving()),
        "something still moving after the fade"
    );
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, _| view.set_reduce_motion(true)));
    assert_eq!(
        strength(&mut launcher, 0),
        1.0,
        "a late icon faded with less motion asked for"
    );
}

/// The rows a viewport below those on screen have their icons asked for with the list's first
/// frame, so a key or a wheel that brings them up finds them answered; nothing further down is.
#[gpui::test]
fn the_rows_a_viewport_below_are_asked_for_with_the_first_frame(cx: &mut TestAppContext) {
    let rows: Vec<_> = (0..40)
        .map(|at| {
            let mut one = row("app", &format!("Item {at:02}"), "", "Application");
            one.icon = Icon::File {
                path: format!("C:\\app{at:02}.exe"),
                letter: "I".into(),
            };
            one
        })
        .collect();
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.hold_icons();
    let mut launcher = crate::open_over(cx, brain.clone());
    at_default_size(&mut launcher);
    // The rows arrive at the default size, so its first frame is the one that asks.
    brain.set_rows(rows);
    launcher.typed("i");
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
    let asked: Vec<String> = launcher
        .calls()
        .iter()
        .filter_map(|call| match call {
            BrainCall::Icon(path) => Some(path.clone()),
            _ => None,
        })
        .collect();
    assert!(
        asked.iter().any(|path| path == "C:\\app14.exe"),
        "a row a viewport below was not asked for: {asked:?}"
    );
    assert!(
        !asked.iter().any(|path| path == "C:\\app30.exe"),
        "a row two viewports below was asked for: {asked:?}"
    );
    brain.let_asks_go();
}

/// A row keeps its width whether or not the list runs past the window: the scrollbar is drawn
/// over the rows' right padding, so the kind labels never move as it comes and goes.
#[gpui::test]
fn a_rows_right_edge_stays_put_when_the_list_starts_to_scroll(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    let few: Vec<_> = (0..2)
        .map(|at| row("app", &format!("Item {at:02}"), "", "Application"))
        .collect();
    let many: Vec<_> = (0..30)
        .map(|at| row("app", &format!("Item {at:02}"), "", "Application"))
        .collect();
    brain.set_rows(few);
    let mut launcher = crate::open_over(cx, brain.clone());
    at_default_size(&mut launcher);
    let right = |launcher: &mut Launcher| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        let bounds = launcher.cx.debug_bounds("row-0").expect("the first row");
        f32::from(bounds.right())
    };
    let fits = right(&mut launcher);
    brain.set_rows(many);
    launcher.typed("i");
    assert_eq!(launcher.ids().len(), 30);
    let scrolls = right(&mut launcher);
    assert_eq!(
        fits, scrolls,
        "the rows end at {fits} while the list fits and at {scrolls} once it scrolls"
    );
}

/// The list starts right under the search row and its 1 px line, over an empty field as with a
/// letter typed: its first line is the list's own inset below it, and nothing is drawn between.
/// Over the empty field that line is the first row; with a letter typed it is the results'
/// heading, with the first row under it.
#[gpui::test]
fn the_first_row_starts_right_under_the_search_rows_line(cx: &mut TestAppContext) {
    use flashrail_core::launcher::list::{HEADING_FIRST, INSET};
    use flashrail_native::ui::launcher::SEARCH_HEIGHT;
    let under = SEARCH_HEIGHT + 1.0 + INSET;
    let mut launcher = open(
        cx,
        vec![
            row("app", "Firefox", "", "Application"),
            row("app", "Files", "", "Application"),
        ],
    );
    at_default_size(&mut launcher);
    let top = |launcher: &mut Launcher| {
        launcher.cx.run_until_parked();
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        let first = launcher.cx.debug_bounds("row-0").expect("the first row");
        f32::from(first.origin.y)
    };
    let first_line = |launcher: &mut Launcher| {
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.lines().first().cloned())
    };
    assert_eq!(first_line(&mut launcher), Some(Line::Row(0)));
    assert_eq!(top(&mut launcher), under, "over the empty field");
    launcher.typed("f");
    assert!(
        matches!(first_line(&mut launcher), Some(Line::Heading(_))),
        "the results start with no heading"
    );
    assert_eq!(
        top(&mut launcher),
        under + HEADING_FIRST,
        "with a letter typed"
    );
}

/// The footer offers Open only with something for Enter to do: not with no row, and not on the
/// notice that the files are being read, where Enter asks nothing of the brain.
#[gpui::test]
fn open_is_offered_only_with_something_to_open(cx: &mut TestAppContext) {
    use flashrail_core::launcher::elsewhere::gap_row;
    let drawn = |launcher: &mut Launcher, named: &'static str| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher.cx.debug_bounds(named).is_some()
    };
    let mut launcher = crate::open(cx, Vec::new());
    assert!(
        !drawn(&mut launcher, "footer-open"),
        "Open is offered with no row"
    );
    let brain = launcher.brain.clone();
    brain.set_rows(vec![gap_row(flashrail_core::files::Missing::Indexing)]);
    launcher.typed("f");
    assert_eq!(launcher.ids(), ["flashrail:file-search"]);
    assert!(
        !drawn(&mut launcher, "footer-open"),
        "Open is offered while the files are being read"
    );
    launcher.pressed("enter");
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::Open(..))),
        "Enter on the reading notice asked the brain to open it"
    );
    brain.set_rows(vec![gap_row(flashrail_core::files::Missing::Absent)]);
    launcher.typed("i");
    assert!(
        drawn(&mut launcher, "footer-open"),
        "Turn on is not offered"
    );
}

/// A search that fails shows why in place of the list: no row of the query before it stays on
/// screen or takes Enter or a move, and the footer offers nothing to open. The next search that
/// answers draws its rows again.
#[gpui::test]
fn a_failed_search_says_why_in_place_of_the_rows_and_opens_nothing(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![row("builtin", "Clipboard History", "", "Command")]);
    let mut launcher = crate::open_over(cx, brain.clone());
    launcher.typed("clip");
    assert_eq!(launcher.ids(), ["builtin:Clipboard History"]);
    brain.set_search_failing(Some("the index of installed programs is being read again"));
    launcher.typed("x");
    let drawn = |launcher: &mut Launcher, named: &'static str| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher.cx.debug_bounds(named).is_some()
    };
    assert!(
        launcher.ids().is_empty(),
        "the rows of the query before the failure are still on screen"
    );
    assert!(
        drawn(&mut launcher, "search-failed"),
        "the failure is not drawn in place of the list"
    );
    assert!(
        !drawn(&mut launcher, "footer-open"),
        "the footer offers Open with nothing to open"
    );
    launcher.pressed("down");
    launcher.pressed("enter");
    assert!(
        !launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::Open(..))),
        "Enter under a failed search opened a row"
    );
    brain.set_search_failing(None);
    launcher.typed("y");
    assert_eq!(launcher.ids(), ["builtin:Clipboard History"]);
    assert!(drawn(&mut launcher, "footer-open"), "Open is offered again");
    assert!(
        !drawn(&mut launcher, "search-failed"),
        "the failure outlived an answer"
    );
}

/// A move pressed while a search runs waits for its rows; when that search fails the move has no
/// rows to land on and is dropped, so the answer that follows draws its rows with the first one
/// selected, not moved by a key pressed under the failure.
#[gpui::test]
fn a_move_pressed_under_a_failing_search_is_dropped_not_kept_for_the_next_answer(
    cx: &mut TestAppContext,
) {
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Alpha", "", "Application"),
        row("app", "Beta", "", "Application"),
        row("app", "Gamma", "", "Application"),
    ]);
    let mut launcher = crate::open_over(cx, brain.clone());
    launcher.typed("a");
    assert_eq!(launcher.ids().len(), 3);
    brain.hold_searches();
    brain.set_search_failing(Some("the index is being read again"));
    launcher.typed("b");
    assert_eq!(brain.waiting_asks(), 1, "the search is not waiting");
    launcher.pressed("down");
    brain.let_asks_go();
    launcher.cx.run_until_parked();
    assert!(launcher.ids().is_empty(), "the failure left rows on screen");
    brain.set_search_failing(None);
    launcher.typed("c");
    assert_eq!(launcher.ids().len(), 3);
    assert_eq!(
        launcher.selected(),
        0,
        "a key pressed under the failing search moved the next answer's selection"
    );
}

/// **Ctrl let go in another window leaves no digits** (CB2 m3): Ctrl down shows them; the window
/// losing the keyboard takes them away, though no Ctrl up reaches it; and back in front with no
/// Ctrl down on the keyboard, none come back.
#[gpui::test]
fn the_digits_go_with_the_keyboard(cx: &mut gpui::TestAppContext) {
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![row("app", "Firefox", "", "Application")]);
    brain.set_numeric(true);
    let mut launcher = crate::open_over(cx, brain);
    let drawn = |launcher: &mut Launcher| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher.cx.debug_bounds("badge-0").is_some()
    };
    // In front, as a summoned launcher is: GPUI's test window is not until told.
    launcher.cx.update(|window, _| window.activate_window());
    launcher.cx.run_until_parked();
    launcher
        .cx
        .simulate_modifiers_change(gpui::Modifiers::control());
    launcher.cx.run_until_parked();
    assert!(drawn(&mut launcher), "Ctrl down showed no digit");
    launcher.cx.deactivate_window();
    launcher.cx.run_until_parked();
    assert!(
        !drawn(&mut launcher),
        "the digits stayed with the keyboard elsewhere"
    );
    // Back in front, the keyboard's Ctrl read as it is then (CB2B m4): up, no digits; held, the
    // digits, though no Ctrl down reached the window.
    launcher
        .view
        .update(launcher.cx, |view, _| view.read_ctrl_with(|| false));
    launcher.cx.update(|window, _| window.activate_window());
    launcher.cx.run_until_parked();
    assert!(!drawn(&mut launcher), "the digits came back with Ctrl up");
    launcher.cx.deactivate_window();
    launcher.cx.run_until_parked();
    launcher
        .view
        .update(launcher.cx, |view, _| view.read_ctrl_with(|| true));
    launcher.cx.update(|window, _| window.activate_window());
    launcher.cx.run_until_parked();
    assert!(
        drawn(&mut launcher),
        "the digits did not come back with Ctrl held as the launcher took the keyboard"
    );
}

/// **The rows' digits show only while Ctrl is held** (D217 g): none at rest; Ctrl down, the
/// first nine rows show theirs; Ctrl up, they go; and Ctrl and a digit opens that row.
#[gpui::test]
fn the_digits_show_only_while_ctrl_is_held(cx: &mut gpui::TestAppContext) {
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Firefox", "", "Application"),
        row("app", "Files", "", "Application"),
    ]);
    brain.set_numeric(true);
    let mut launcher = crate::open_over(cx, brain);
    let drawn = |launcher: &mut Launcher, selector: &'static str| {
        launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
        launcher.cx.debug_bounds(selector).is_some()
    };
    assert!(
        !drawn(&mut launcher, "badge-0"),
        "a digit shows with Ctrl up"
    );
    launcher
        .cx
        .simulate_modifiers_change(gpui::Modifiers::control());
    launcher.cx.run_until_parked();
    assert!(drawn(&mut launcher, "badge-0") && drawn(&mut launcher, "badge-1"));
    launcher
        .cx
        .simulate_modifiers_change(gpui::Modifiers::default());
    launcher.cx.run_until_parked();
    assert!(
        !drawn(&mut launcher, "badge-0"),
        "a digit stayed with Ctrl let go"
    );
    launcher.pressed("ctrl-2");
    assert!(
        launcher
            .calls()
            .iter()
            .any(|call| matches!(call, BrainCall::Open(id, _) if id == "app:Files")),
        "Ctrl and 2 did not open the second row: {:?}",
        launcher.calls()
    );
}

/// On a cold launch with an empty query and untouched selection, background scanners finishing
/// must keep the launcher pinned at row 0 (`scroll_top = 0.0`) rather than chasing the bootstrap
/// row down past newly loaded Windows Settings. Once the user moves selection, an index update
/// still follows the chosen row.
#[gpui::test]
fn cold_root_list_stays_at_top_when_index_populates(cx: &mut gpui::TestAppContext) {
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    let bootstrap = row("flashrail-setting", "Action keys", "", "FlashRail Settings");
    brain.set_rows(vec![bootstrap.clone()]);
    let mut launcher = crate::open_over(cx, brain.clone());
    launcher
        .cx
        .simulate_resize(gpui::size(gpui::px(750.), gpui::px(475.)));
    launcher.cx.update(|window, _| window.refresh());
    launcher.cx.run_until_parked();
    assert_eq!(launcher.selected(), 0);

    let mut populated: Vec<_> = (0..25)
        .map(|i| {
            row(
                "setting",
                &format!("Setting {i:02}"),
                "",
                "Windows Settings",
            )
        })
        .collect();
    populated.push(bootstrap);
    brain.set_rows(populated.clone());
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.index_changed(cx)));
    launcher.cx.run_until_parked();

    let (scroll_top, _) = launcher
        .view
        .read_with(launcher.cx, |view, _| view.scroll());
    assert_eq!(
        launcher.selected(),
        0,
        "cold index population chased the bootstrap row instead of staying at row 0"
    );
    assert_eq!(
        launcher.ids()[0],
        "setting:Setting 00",
        "top row should be the first newly populated root result"
    );
    assert_eq!(
        scroll_top, 0.0,
        "cold index population scrolled the untouched root list"
    );

    // Once the user moves selection, subsequent index updates follow their chosen row.
    launcher.pressed("down");
    assert_eq!(launcher.ids()[launcher.selected()], "setting:Setting 01");
    let mut prepended = vec![row("app", "Alpha App", "", "Applications")];
    prepended.extend(populated);
    brain.set_rows(prepended);
    launcher
        .cx
        .update(|_, cx| view.update(cx, |view, cx| view.index_changed(cx)));
    launcher.cx.run_until_parked();
    assert_eq!(
        launcher.ids()[launcher.selected()],
        "setting:Setting 01",
        "user-chosen row should still be followed when the index updates"
    );
}

/// When `hotkey.resetOnSummon` is enabled, summoning after typing a query and moving selection
/// clears the field and returns selection + scroll cleanly to the top of the root list.
#[gpui::test]
fn reset_on_summon_clears_query_and_returns_to_root(cx: &mut gpui::TestAppContext) {
    let brain = std::sync::Arc::new(flashrail_native::ui::brain::FakeBrain::new());
    brain.set_reset_on_summon(true);
    brain.set_rows(vec![
        row("app", "Alpha", "", "Application"),
        row("app", "Beta", "", "Application"),
        row("app", "Gamma", "", "Application"),
    ]);
    let mut launcher = crate::open_over(cx, brain);
    launcher.typed("be");
    launcher.pressed("down");
    assert_eq!(launcher.query(), "be");
    assert_eq!(launcher.selected(), 1);

    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.put_away(window, cx)));
    launcher.cx.run_until_parked();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |v, cx| v.summoned(window, cx)));
    launcher.cx.run_until_parked();

    assert_eq!(
        launcher.query(),
        "",
        "reset_on_summon must clear the previous query on summon"
    );
    assert_eq!(
        launcher.selected(),
        0,
        "reset_on_summon must return selection to row 0"
    );
}
