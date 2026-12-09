//! An IME composing in the field: the key that commits or drops a composition is the IME's,
//! whether the commit reaches the field before that key reaches the launcher or after it, and
//! no later key is: not one after a candidate chosen with the mouse, after the field lost the
//! keyboard, or after the launcher was put away and summoned.
//!
//! The field's input handler is driven as GPUI's Windows platform drives it from the IME's
//! messages: marked text for the composition, then a replacement of it for the commit (an
//! empty one when the composition is dropped). The message loop is the case's own, its `n`th
//! message queued at tick `1000 + 10n`: `waiting_for(n)` while the loop waits for that message
//! before it is queued (where a commit sent from another process lands), `taking(n)` while the
//! loop takes it (where an IME commits from inside the retrieval of the key that made the
//! commit), `handling(n)` while it handles it (where every key reaches the launcher, and where a
//! click on a candidate commits).

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;

use gpui::{EntityInputHandler, TestAppContext};
use flashrail_native::shell::Command;
use flashrail_native::ui::brain::BrainCall;
use flashrail_native::ui::launcher::MessageLoop;

use crate::capture_overlay::{open_editor, plain};
use crate::{open, row, Launcher};

/// The case's message loop: its step, the time of the message last handed out, and the tick.
struct Steps(Arc<(AtomicU64, AtomicU32, AtomicU32)>);

impl Steps {
    fn on(launcher: &mut Launcher) -> Steps {
        let state = Arc::new((AtomicU64::new(0), AtomicU32::new(0), AtomicU32::new(0)));
        let (step, time, tick) = (state.clone(), state.clone(), state.clone());
        launcher.view.update(launcher.cx, |view, _| {
            view.read_loop_with(MessageLoop {
                step: Box::new(move || step.0.load(Ordering::SeqCst)),
                message_time: Box::new(move || time.1.load(Ordering::SeqCst)),
                tick: Box::new(move || tick.2.load(Ordering::SeqCst)),
            })
        });
        Steps(state)
    }

    /// The tick the `message`th message is queued at.
    fn queued(message: u64) -> u32 {
        1000 + 10 * message as u32
    }

    /// The loop waits for its `message`th message, which is not queued yet.
    fn waiting_for(&self, message: u64) {
        self.0 .0.store(2 * message, Ordering::SeqCst);
        self.0 .2.store(Self::queued(message) - 5, Ordering::SeqCst);
    }

    /// The loop is taking its `message`th message.
    fn taking(&self, message: u64) {
        self.0 .0.store(2 * message, Ordering::SeqCst);
        self.0 .2.store(Self::queued(message) + 1, Ordering::SeqCst);
    }

    /// The loop is handling its `message`th message.
    fn handling(&self, message: u64) {
        self.0 .0.store(2 * message + 1, Ordering::SeqCst);
        self.0 .1.store(Self::queued(message), Ordering::SeqCst);
        self.0 .2.store(Self::queued(message) + 2, Ordering::SeqCst);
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

fn seven_zip(cx: &mut TestAppContext) -> Launcher<'_> {
    open(
        cx,
        vec![row("app", "7-Zip File Manager", "", "Application")],
    )
}

/// The Enter that commits 日本 opens nothing, its message handled after the commit or before
/// it; an Enter pressed after either is the person's and opens the selected row.
#[gpui::test]
fn the_enter_that_commits_a_composition_opens_nothing_whichever_comes_first(
    cx: &mut TestAppContext,
) {
    let mut launcher = seven_zip(cx);
    let steps = Steps::on(&mut launcher);

    // The Enter reaches the launcher first, while the field still holds the marked text, and
    // the IME commits as the Enter's message goes on to it.
    steps.handling(10);
    composing(&mut launcher, "\u{306b}\u{307b}\u{3093}");
    steps.handling(11);
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        0,
        "the Enter over marked text opened a row"
    );
    committed(&mut launcher, "\u{65e5}\u{672c}");
    assert_eq!(launcher.query(), "\u{65e5}\u{672c}");
    steps.handling(20);
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        1,
        "the person's own Enter after the commit"
    );

    // The IME commits while the Enter's own message is taken, and the Enter reaches the
    // launcher after the commit.
    steps.handling(30);
    composing(&mut launcher, "\u{306b}\u{307b}\u{3093}");
    steps.taking(31);
    committed(&mut launcher, "\u{65e5}\u{672c}");
    steps.handling(31);
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        1,
        "the commit's own Enter, handled after it, opened a row"
    );
    steps.handling(32);
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        2,
        "the person's own Enter, the very next message after the commit's"
    );
}

/// A candidate chosen with the mouse commits the composition while the click is handled, or
/// from another process while the loop waits; the next Enter is the person's, even as the very
/// next message and however late the loop runs.
#[gpui::test]
fn an_enter_after_a_candidate_chosen_with_the_mouse_opens_the_row(cx: &mut TestAppContext) {
    let mut launcher = seven_zip(cx);
    let steps = Steps::on(&mut launcher);
    steps.handling(50);
    composing(&mut launcher, "\u{306b}\u{307b}\u{3093}");
    steps.handling(51);
    committed(&mut launcher, "\u{65e5}\u{672c}");
    steps.handling(52);
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        1,
        "an ordinary Enter after a mouse commit was eaten"
    );

    // A candidate window drawn by another process commits through a message sent while the
    // loop waits for the next message, before the person's Enter is queued: the Enter is
    // handled one step after the commit, and is still the person's.
    steps.handling(60);
    composing(&mut launcher, "\u{306b}\u{307b}\u{3093}");
    steps.waiting_for(61);
    committed(&mut launcher, "\u{65e5}\u{672c}");
    steps.handling(61);
    launcher.pressed("enter");
    assert_eq!(
        opens(&launcher),
        2,
        "an Enter queued after a commit made while the loop waited was eaten"
    );
}

/// The Escape that drops a composition is the IME's and leaves the launcher up; the next
/// Escape puts it away.
#[gpui::test]
fn the_escape_that_drops_a_composition_leaves_the_launcher_up(cx: &mut TestAppContext) {
    let mut launcher = seven_zip(cx);
    let steps = Steps::on(&mut launcher);
    steps.handling(70);
    composing(&mut launcher, "\u{306b}\u{307b}");
    steps.taking(71);
    committed(&mut launcher, "");
    let _ = launcher.commands();
    steps.handling(71);
    launcher.pressed("escape");
    assert!(
        !hid(&launcher),
        "the Escape that dropped the composition put the launcher away"
    );
    steps.handling(72);
    launcher.pressed("escape");
    assert!(
        hid(&launcher),
        "the person's own Escape did not put it away"
    );
}

/// A composition still marked when the launcher is put away, or one that ended on the last
/// message before it, answers for no key of the next summon: its first Escape is the
/// launcher's, which empties the field.
#[gpui::test]
fn nothing_composed_before_a_dismissal_takes_a_key_of_the_next_summon(cx: &mut TestAppContext) {
    let mut launcher = seven_zip(cx);
    let steps = Steps::on(&mut launcher);
    let view = launcher.view.clone();
    let away_and_back = |launcher: &mut Launcher| {
        launcher
            .cx
            .update(|window, cx| view.update(cx, |view, cx| view.put_away(window, cx)));
        launcher
            .cx
            .update(|window, cx| view.update(cx, |view, cx| view.summoned(window, cx)));
        launcher.cx.run_until_parked();
        let _ = launcher.commands();
    };

    steps.handling(80);
    composing(&mut launcher, "\u{306b}\u{307b}");
    away_and_back(&mut launcher);
    assert_eq!(
        launcher.query(),
        "\u{306b}\u{307b}",
        "the composition is kept as typed text"
    );
    steps.handling(81);
    // The launcher's Escape: with text typed it empties the field (D217 a).
    launcher.pressed("escape");
    assert_eq!(
        launcher.query(),
        "",
        "marked text left at the dismissal made the next summon's Escape the IME's"
    );

    steps.handling(90);
    composing(&mut launcher, "\u{306b}");
    steps.taking(91);
    committed(&mut launcher, "\u{306b}");
    away_and_back(&mut launcher);
    steps.handling(91);
    launcher.pressed("escape");
    assert_eq!(
        launcher.query(),
        "",
        "a commit just before the dismissal made the next summon's Escape the IME's"
    );
}

/// Marked text in a field that no longer has the keyboard is no composition the person is
/// typing: a key handled then is the launcher's.
#[gpui::test]
fn marked_text_in_a_field_without_the_keyboard_takes_no_key(cx: &mut TestAppContext) {
    let mut launcher = seven_zip(cx);
    let steps = Steps::on(&mut launcher);
    steps.handling(100);
    composing(&mut launcher, "\u{306b}\u{307b}");
    launcher.cx.update(|window, cx| window.blur(cx));
    launcher.cx.run_until_parked();
    let _ = launcher.commands();
    steps.handling(101);
    // The launcher's Escape: with text in the field it empties it (D217 a).
    launcher.pressed("escape");
    assert_eq!(
        launcher.query(),
        "",
        "marked text in a field without the keyboard made Escape the IME's"
    );
}

/// The Enter that commits a composition in the capture's text tool finishes nothing: the
/// composition is the input method's until its commit, and only the Enter after it keeps the
/// text. Neither Enter answers the capture.
#[gpui::test]
fn the_enter_during_a_composition_in_the_editor_commits_and_does_not_accept_the_capture(
    cx: &mut TestAppContext,
) {
    let mut seat = open_editor(cx, plain());
    seat.start_typing();

    let view = seat.view.clone();
    seat.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_and_mark_text_in_range(None, "ni", None, window, cx)
        })
    });
    seat.settle();
    seat.cx.simulate_keystrokes("enter");
    assert!(
        seat.read(|view| view.typing()),
        "an Enter in the middle of a composition is the input method's, not the editor's"
    );

    seat.cx.update(|window, cx| {
        view.update(cx, |view, cx| {
            view.replace_text_in_range(None, "\u{4f60}\u{597d}", window, cx)
        })
    });
    seat.settle();
    assert!(
        seat.read(|view| view.typing()),
        "the commit is text, not a finish"
    );

    seat.cx.simulate_keystrokes("enter");
    assert!(!seat.read(|view| view.typing()), "the Enter after the commit keeps the text");
    let kept = seat
        .view
        .update(&mut seat.cx, |view, _| view.overlay_mut().ask_to_close());
    assert!(!kept, "the committed text became ink");
    assert!(
        seat.outcomes().is_empty(),
        "no Enter accepted the capture"
    );
}
