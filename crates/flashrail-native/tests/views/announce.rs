//! What the launcher says to a screen reader: each new thing the window says, once.

use std::sync::{Arc, Mutex};

use gpui::TestAppContext;

use crate::{open, row};

#[gpui::test]
fn each_new_thing_the_window_says_is_announced_once(cx: &mut TestAppContext) {
    let mut launcher = open(cx, vec![row("app", "Alpha", "", "Application")]);
    let said = Arc::new(Mutex::new(Vec::<String>::new()));
    let sink = said.clone();
    launcher.view.update(launcher.cx, |view, _| {
        view.announce_with(Box::new(move |text| {
            sink.lock().unwrap().push(text.to_string())
        }));
    });
    let heard = || std::mem::take(&mut *said.lock().unwrap());
    let redrawn = |launcher: &mut crate::Launcher| {
        launcher.view.update(launcher.cx, |_, cx| cx.notify());
        launcher.cx.run_until_parked();
    };
    // A list with rows says nothing.
    redrawn(&mut launcher);
    assert_eq!(heard(), Vec::<String>::new());
    // Nothing found, said once however often the window is drawn.
    launcher.brain.set_rows(Vec::new());
    launcher.typed("zqx");
    redrawn(&mut launcher);
    assert_eq!(heard(), ["No results for zqx"]);
    // The status line, which comes before the words in place of the list.
    launcher.pressed("ctrl-k");
    redrawn(&mut launcher);
    assert_eq!(heard(), [flashrail_core::launcher::footer::NO_ACTIONS]);
    // Away, nothing is said; summoned again, what the window says is said again.
    let view = launcher.view.clone();
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.put_away(window, cx));
    });
    redrawn(&mut launcher);
    assert_eq!(heard(), Vec::<String>::new());
    launcher.cx.update(|window, cx| {
        view.update(cx, |view, cx| view.summoned(window, cx));
    });
    redrawn(&mut launcher);
    assert_eq!(heard(), ["No results for zqx"]);
}
