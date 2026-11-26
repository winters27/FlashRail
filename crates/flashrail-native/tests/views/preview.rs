//! The file preview strip: drawn over the list's right-hand columns once the selection rests on
//! a file, easing in and out, never moving a row; nothing read for a file passed through.

use std::time::Duration;

use gpui::TestAppContext;
use flashrail_core::launcher::preview::{lines, Seen};
use flashrail_native::ui::brain::{BrainCall, FakeBrain};

use crate::{open_over, row, Launcher};

const NOTES: &str = r"C:\Users\Sam\notes.txt";
const OTHER: &str = r"C:\Users\Sam\other.txt";

fn file(title: &str, path: &str) -> flashrail_core::launcher::rows::Row {
    let mut file = row("file", title, path, "File");
    file.target = path.to_string();
    file
}

fn with_files(cx: &mut TestAppContext) -> Launcher<'_> {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Notepad", "C:\\Windows\\notepad.exe", "Application"),
        file("notes.txt", NOTES),
        file("other.txt", OTHER),
    ]);
    brain.set_preview(
        NOTES,
        Ok(Some(Seen::Text(lines("first line\nsecond line")))),
    );
    open_over(cx, brain)
}

fn later(launcher: &mut Launcher, ms: u64) {
    launcher
        .cx
        .executor()
        .advance_clock(Duration::from_millis(ms));
    launcher.cx.run_until_parked();
}

fn redrawn(launcher: &mut Launcher) {
    launcher.cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// `keys` pressed and the frame they asked for drawn, as the screen would at once.
fn moved(launcher: &mut Launcher, keys: &str) {
    launcher.pressed(keys);
    redrawn(launcher);
}

/// Every row's box and its source text's box, in order.
fn row_bounds(launcher: &mut Launcher) -> Vec<String> {
    let mut found = Vec::new();
    for index in 0..3 {
        for name in [format!("row-{index}"), format!("source-{index}")] {
            let name: &'static str = Box::leak(name.into_boxed_str());
            let bounds = launcher
                .cx
                .debug_bounds(name)
                .unwrap_or_else(|| panic!("{name} is not drawn"));
            found.push(format!("{name} {bounds:?}"));
        }
    }
    found
}

fn reads(launcher: &Launcher) -> Vec<String> {
    launcher
        .calls()
        .into_iter()
        .filter_map(|call| match call {
            BrainCall::FilePreview(path) => Some(path),
            _ => None,
        })
        .collect()
}

/// The wait for a file's look is given up when the selection moves on, and when it leaves the
/// files: a file passed on a share that does not answer is not waited for beside the next one.
#[gpui::test]
fn the_wait_for_a_look_is_given_up_when_the_selection_moves_on(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    brain.set_rows(vec![
        row("app", "Notepad", "C:\\Windows\\notepad.exe", "Application"),
        file("notes.txt", NOTES),
        file("other.txt", OTHER),
    ]);
    brain.hold_previews();
    let mut launcher = open_over(cx, brain.clone());
    redrawn(&mut launcher);
    moved(&mut launcher, "down");
    later(&mut launcher, 100);
    redrawn(&mut launcher);
    assert_eq!(reads(&launcher), vec![NOTES.to_string()]);
    assert_eq!(brain.waiting_asks(), 1);
    moved(&mut launcher, "down");
    later(&mut launcher, 100);
    redrawn(&mut launcher);
    assert_eq!(reads(&launcher), vec![NOTES.to_string(), OTHER.to_string()]);
    assert_eq!(
        brain.waiting_asks(),
        1,
        "the wait for the file the selection left was kept beside the next one's"
    );
    moved(&mut launcher, "up");
    moved(&mut launcher, "up");
    later(&mut launcher, 100);
    assert_eq!(brain.waiting_asks(), 0, "the selection left the files and a wait stayed");
}

/// The strip shows once the selection has rested on a file, over the list's right-hand columns,
/// easing in on the 120 ms curve; every row and its text keep their bounds with and without it;
/// it eases out as the selection leaves the files, which lets go of every look.
#[gpui::test]
fn the_strip_lays_over_the_list_and_moves_no_row(cx: &mut TestAppContext) {
    let mut launcher = with_files(cx);
    redrawn(&mut launcher);
    let without = row_bounds(&mut launcher);
    assert!(launcher.cx.debug_bounds("preview-strip").is_none());
    moved(&mut launcher, "down");
    later(&mut launcher, 89);
    redrawn(&mut launcher);
    assert!(
        reads(&launcher).is_empty(),
        "the file was read before the selection settled"
    );
    later(&mut launcher, 1);
    redrawn(&mut launcher);
    assert_eq!(reads(&launcher), vec![NOTES.to_string()]);
    // Its first frame, then a frame part way in.
    redrawn(&mut launcher);
    later(&mut launcher, 15);
    redrawn(&mut launcher);
    let part = launcher
        .view
        .read_with(launcher.cx, |view, _| view.preview_drawn())
        .expect("the strip is not drawn once its file answered");
    assert!(
        part > 0.0 && part < 1.0,
        "the strip appeared at once: {part}"
    );
    later(&mut launcher, 200);
    redrawn(&mut launcher);
    let strip = launcher
        .cx
        .debug_bounds("preview-strip")
        .expect("the strip is not drawn");
    let width = launcher
        .cx
        .update(|window, _| f32::from(window.viewport_size().width));
    assert_eq!(
        (
            f32::from(strip.size.width),
            f32::from(strip.origin.x + strip.size.width)
        ),
        (280.0, width - 4.0),
        "the strip is not over the list's right-hand columns"
    );
    assert_eq!(
        row_bounds(&mut launcher),
        without,
        "a row moved for the strip"
    );
    // Leaving the files: the strip goes over its curve, and the looks are let go.
    moved(&mut launcher, "up");
    assert!(launcher.calls().contains(&BrainCall::ForgetFilePreviews));
    later(&mut launcher, 15);
    redrawn(&mut launcher);
    let going = launcher
        .view
        .read_with(launcher.cx, |view, _| view.preview_drawn());
    assert!(
        going.is_some_and(|going| going > 0.0 && going < 1.0),
        "the strip went at once: {going:?}"
    );
    later(&mut launcher, 200);
    redrawn(&mut launcher);
    redrawn(&mut launcher);
    assert!(launcher.cx.debug_bounds("preview-strip").is_none());
    assert_eq!(row_bounds(&mut launcher), without);
}

/// Arrowing through files reads none of those passed through; a file with nothing to show
/// leaves the strip in place once it has shown something; a hide lets go of every look.
#[gpui::test]
fn only_the_file_the_selection_rests_on_is_read(cx: &mut TestAppContext) {
    let mut launcher = with_files(cx);
    redrawn(&mut launcher);
    moved(&mut launcher, "down");
    later(&mut launcher, 40);
    moved(&mut launcher, "down");
    later(&mut launcher, 40);
    moved(&mut launcher, "up");
    later(&mut launcher, 100);
    redrawn(&mut launcher);
    assert_eq!(
        reads(&launcher),
        vec![NOTES.to_string()],
        "a file passed through was read"
    );
    later(&mut launcher, 200);
    redrawn(&mut launcher);
    moved(&mut launcher, "down");
    later(&mut launcher, 100);
    redrawn(&mut launcher);
    assert_eq!(reads(&launcher), vec![NOTES.to_string(), OTHER.to_string()]);
    assert!(
        launcher.cx.debug_bounds("preview-strip").is_some(),
        "a file with nothing to show took the strip away"
    );
    let view = launcher.view.clone();
    launcher
        .cx
        .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
    assert!(launcher.calls().contains(&BrainCall::ForgetFilePreviews));
    assert_eq!(
        launcher
            .view
            .read_with(launcher.cx, |view, _| view.preview_drawn()),
        None
    );
}

/// While the list overflows and the scrollbar's thumb is drawn, the strip ends where the track
/// begins, so the thumb is never drawn over it; the list's own rows still keep their bounds.
#[gpui::test]
fn the_strip_stops_short_of_the_scrollbar_while_its_thumb_is_drawn(cx: &mut TestAppContext) {
    let brain = std::sync::Arc::new(FakeBrain::new());
    let mut rows = vec![file("notes.txt", NOTES)];
    rows.extend((0..60).map(|n| row("app", &format!("Program {n:02}"), "", "Application")));
    brain.set_rows(rows);
    brain.set_preview(
        NOTES,
        Ok(Some(Seen::Text(lines("first line\nsecond line")))),
    );
    let mut launcher = open_over(cx, brain);
    redrawn(&mut launcher);
    later(&mut launcher, 100);
    redrawn(&mut launcher);
    later(&mut launcher, 300);
    redrawn(&mut launcher);
    let strip = launcher
        .cx
        .debug_bounds("preview-strip")
        .expect("the strip is not drawn");
    let track = launcher
        .cx
        .debug_bounds("scroll-track")
        .expect("the long list drew no scrollbar");
    assert!(
        f32::from(strip.right()) <= f32::from(track.left()),
        "the strip ends at {:?}, over the scrollbar that begins at {:?}",
        strip.right(),
        track.left()
    );
    let width = launcher
        .cx
        .update(|window, _| f32::from(window.viewport_size().width));
    assert_eq!(
        f32::from(strip.right()),
        width - flashrail_native::ui::launcher::SCROLLBAR,
        "the strip is not at the track's edge"
    );
}

/// A preview's text falls back through the stylesheet's own next faces when `--font-mono`'s first
/// is missing: what is set in is what `theme.css` lists, in its order.
#[test]
fn a_previews_text_falls_back_through_the_stylesheets_mono_faces() {
    let sheet = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../src/lib/theme/theme.css"
    ))
    .expect("the stylesheet");
    let line = sheet
        .lines()
        .find(|line| line.trim_start().starts_with("--font-mono:"))
        .expect("--font-mono");
    let named: Vec<&str> = line
        .split('"')
        .enumerate()
        .filter(|(at, _)| at % 2 == 1)
        .map(|(_, name)| name)
        .collect();
    let font = flashrail_native::ui::launcher::mono_font();
    let mut set_in = vec![font.family.to_string()];
    set_in.extend(font.fallbacks.expect("fallbacks").fallback_list().iter().cloned());
    assert_eq!(set_in, named, "the preview's faces are not the stylesheet's");
}
