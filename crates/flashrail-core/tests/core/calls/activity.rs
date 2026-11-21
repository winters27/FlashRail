//! `activity`: a finished action lands in the run's log, newest first, and an undo names its entry.

use flashrail_core::action::{Outcome, Undo};

use crate::support::core_in;

#[test]
fn record() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let first = flashrail_core::activity::record(
        built.core,
        "Copy to Clipboard",
        "notes.txt",
        &Outcome::undoable(
            "Copied notes.txt",
            Undo::RestoreClipboard {
                text: "before".into(),
            },
        ),
    );
    let second = flashrail_core::activity::record(
        built.core,
        "Open",
        "Calculator",
        &Outcome::done("Opened Calculator"),
    );

    assert_eq!((first, second), (1, 2), "ids rise from one within a run");

    let recent = built.core.activity.recent();
    let seen: Vec<(u64, &str, &str, &str, bool)> = recent
        .iter()
        .map(|d| (d.id, d.action.as_str(), d.target.as_str(), d.message.as_str(), d.undoable))
        .collect();
    assert_eq!(
        seen,
        vec![
            (2, "Open", "Calculator", "Opened Calculator", false),
            (1, "Copy to Clipboard", "notes.txt", "Copied notes.txt", true),
        ],
        "newest first, and only the entry with an undo offers one"
    );
    assert!(matches!(
        built.core.activity.take(first),
        Some(Undo::RestoreClipboard { text }) if text == "before"
    ));
}
