//! An IME composing in the field: the key that commits or drops a composition is the IME's,
//! whether the commit reaches the field before that key reaches the launcher or after it, and
//! no later key is.
//!
//! The field's input handler is driven as GPUI's Windows platform drives it from the IME's
//! messages: marked text for the composition, then a replacement of it for the commit (an
//! empty one when the composition is dropped). The message clock is the case's own.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use gpui::{EntityInputHandler, TestAppContext};
use sill_native::shell::Command;
use sill_native::ui::brain::BrainCall;
use sill_native::ui::launcher::KeyClock;

use crate::{open, row, Launcher};

/// The case's message clock: the time the next key is pressed at, and the time now.
struct Clock {
    pressed: Arc<AtomicU32>,
    now: Arc<AtomicU32>,
}

impl Clock {
    fn on(launcher: &mut Launcher) -> Clock {
        let (pressed, now) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let (read_pressed, read_now) = (pressed.clone(), now.clone());
        launcher.view.update(launcher.cx, |view, _| {
            view.time_keys_with(KeyClock {
                pressed: Box::new(move || read_pressed.load(Ordering::SeqCst)),
                now: Box::new(move || read_now.load(Ordering::SeqCst)),
            })
        });
        Clock { pressed, now }
    }

    /// The clock reads `now`, and the next key was pressed at `pressed`.
    fn at(&self, pressed: u32, now: u32) {
        self.pressed.store(pressed, Ordering::SeqCst);
        self.now.store(now, Ordering::SeqCst);
    }
}

/// The IME marks `text` in the field as its composition.
fn composing(launcher: &mut Launcher, text: &str) {
    let field = launcher
        .view
        .read_with(launcher.cx, |view, _| view.field().clone());
    launcher.cx.update(|window, cx| {
        field.update(cx, |field, cx| {
            field.replace_and_mark_text_in_range(None, text, None, window, cx)
        })
    });
    launcher.cx.run_until_parked();
}

/// The IME commits `text` in place of its composition; an empty one drops it.
fn committed(launcher: &mut Launcher, text: &str) {
    let field = launcher
        .view
        .read_with(launcher.cx, |view, _| view.field().clone());
    launcher.cx.update(|window, cx| {
        field.update(cx, |field, cx| {
            field.replace_text_in_range(None, text, window, cx)
        })
    });
    launcher.cx.run_until_parked();
}

/// Whether the view asked the shell to put the launcher away since this was last read.
fn hid(launcher: &Launcher) -> bool {
    launcher
        .commands()
        .iter()
        .any(|command| matches!(command, Command::Hide))
}

fn opens(launcher: &Launcher) -> usize {
    launcher
        .calls()
        .iter()
        .filter(|call| matches!(call, BrainCall::Open(..)))
        .count()
}

/// The Enter that commits 日本 opens nothing, its message handled after the commit or before
/// it; an Enter pressed after either is the person's and opens the selected row.
#[gpui::test]
fn the_enter_that_commits_a_composition_opens_nothing_whichever_comes_first(
    cx: &mut TestAppContext,
) {
    let mut launcher = open(
        cx,
        vec![row("app", "7-Zip File Manager", "", "Application")],
    );
    let clock = Clock::on(&mut launcher);

    // The Enter reaches the launcher first, while the field still holds the marked text.
    clock.at(1_000, 1_000);
    composing(&mut launcher, "\u{306b}\u{307b}\u{3093}");
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        0,
        "the Enter over marked text opened a row"
    );
    clock.at(1_000, 1_016);
    committed(&mut launcher, "\u{65e5}\u{672c}");
    assert_eq!(launcher.query(), "\u{65e5}\u{672c}");
    clock.at(1_500, 1_500);
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        1,
        "the person's own Enter after the commit"
    );

    // The commit reaches the field first, the Enter that made it after.
    clock.at(2_000, 2_000);
    composing(&mut launcher, "\u{306b}\u{307b}\u{3093}");
    clock.at(2_000, 2_016);
    committed(&mut launcher, "\u{65e5}\u{672c}");
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        1,
        "the commit's own Enter, handled after it, opened a row"
    );
    clock.at(2_500, 2_500);
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        2,
        "the person's own Enter after the commit"
    );
}

/// A candidate chosen with the mouse commits the composition with no key; the next Enter,
/// pressed after it, is the person's.
#[gpui::test]
fn an_enter_after_a_candidate_chosen_with_the_mouse_opens_the_row(cx: &mut TestAppContext) {
    let mut launcher = open(
        cx,
        vec![row("app", "7-Zip File Manager", "", "Application")],
    );
    let clock = Clock::on(&mut launcher);
    clock.at(3_000, 3_000);
    composing(&mut launcher, "\u{306b}\u{307b}\u{3093}");
    committed(&mut launcher, "\u{65e5}\u{672c}");
    clock.at(3_200, 3_200);
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        1,
        "an ordinary Enter after a mouse commit was eaten"
    );
}

/// The Escape that drops a composition is the IME's and leaves the launcher up; the next
/// Escape puts it away.
#[gpui::test]
fn the_escape_that_drops_a_composition_leaves_the_launcher_up(cx: &mut TestAppContext) {
    let mut launcher = open(
        cx,
        vec![row("app", "7-Zip File Manager", "", "Application")],
    );
    let clock = Clock::on(&mut launcher);
    clock.at(4_000, 4_000);
    composing(&mut launcher, "\u{306b}\u{307b}");
    clock.at(4_000, 4_016);
    committed(&mut launcher, "");
    let _ = launcher.commands();
    launcher.pressed("escape");
    assert!(
        !hid(&launcher),
        "the Escape that dropped the composition put the launcher away"
    );
    clock.at(4_500, 4_500);
    launcher.pressed("escape");
    assert!(
        hid(&launcher),
        "the person's own Escape did not put it away"
    );
}
