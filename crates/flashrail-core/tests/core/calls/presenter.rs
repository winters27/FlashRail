//! `presenter`: waiting for a picker from code that is not async.

use std::time::Duration;

use flashrail_core::presenter::{Call, DialogAnswer, DialogRequest};

use crate::support::core_in;

fn picker() -> DialogRequest {
    DialogRequest::pick_folder("Choose a folder")
}

fn chosen() -> DialogAnswer {
    DialogAnswer::Paths(vec![std::path::PathBuf::from(r"C:\Chosen")])
}

/// From a thread that may wait, the presenter's answer comes back; on the UI
/// thread, which is the one that answers, the picker is cancelled without
/// being shown; and from a runtime worker it neither panics nor hangs.
#[test]
fn ask_and_wait() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    built.shell.answer(chosen());
    assert_eq!(flashrail_core::presenter::ask_and_wait(core, picker()), chosen());
    assert_eq!(built.shell.calls(), vec![Call::Dialog(picker())]);

    built.shell.clear();
    built.shell.answer(chosen());
    let on_ui = std::thread::spawn(move || {
        flashrail_core::main_thread::mark();
        flashrail_core::presenter::ask_and_wait(core, picker())
    })
    .join()
    .expect("the UI thread's ask returned");
    assert_eq!(
        on_ui,
        DialogAnswer::Paths(Vec::new()),
        "the UI thread waited for its own answer"
    );
    assert!(built.shell.calls().is_empty(), "the picker was shown from the UI thread");

    let (sent, answer) = std::sync::mpsc::channel();
    core.threads.handle().spawn(async move {
        let _ = sent.send(flashrail_core::presenter::ask_and_wait(core, picker()));
    });
    assert_eq!(
        answer.recv_timeout(Duration::from_secs(10)),
        Ok(chosen()),
        "asked from a runtime worker"
    );
}
