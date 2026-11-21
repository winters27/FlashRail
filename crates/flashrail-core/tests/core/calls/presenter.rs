//! `presenter`: waiting for a dialog from code that is not async.

use std::time::Duration;

use flashrail_core::presenter::{Call, DialogAnswer, DialogRequest, MessageButtons, MessageKind};

use crate::support::core_in;

fn question() -> DialogRequest {
    DialogRequest::Message {
        title: "Allow".into(),
        text: "Let the extension do this?".into(),
        kind: MessageKind::Info,
        buttons: MessageButtons::OkCancel,
    }
}

/// From a thread that may wait, the presenter's answer comes back; on the UI
/// thread, which is the one that answers, the dialog is cancelled without
/// being asked; and from a runtime worker it neither panics nor hangs.
#[test]
fn ask_and_wait() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    built.shell.answer(DialogAnswer::Pressed(true));
    assert_eq!(
        flashrail_core::presenter::ask_and_wait(core, question()),
        DialogAnswer::Pressed(true)
    );
    assert_eq!(built.shell.calls(), vec![Call::Dialog(question())]);

    built.shell.clear();
    built.shell.answer(DialogAnswer::Pressed(true));
    let on_ui = std::thread::spawn(move || {
        flashrail_core::main_thread::mark();
        flashrail_core::presenter::ask_and_wait(core, question())
    })
    .join()
    .expect("the UI thread's ask returned");
    assert_eq!(on_ui, DialogAnswer::Pressed(false), "the UI thread waited for its own answer");
    assert!(built.shell.calls().is_empty(), "the dialog was asked from the UI thread");

    let (sent, answer) = std::sync::mpsc::channel();
    core.threads.handle().spawn(async move {
        let _ = sent.send(flashrail_core::presenter::ask_and_wait(core, question()));
    });
    assert_eq!(
        answer.recv_timeout(Duration::from_secs(10)),
        Ok(DialogAnswer::Pressed(true)),
        "asked from a runtime worker"
    );
}
