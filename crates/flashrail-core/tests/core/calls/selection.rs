//! `selection`: a borrow of the core's clipboard stops the history, and its end gives both back.

use flashrail_core::selection::Held;

use crate::support::core_in;

fn recording(core: &flashrail_core::core::Core) -> bool {
    !core
        .clipboard_history
        .as_ref()
        .expect("the history opens in the data folder")
        .suspended()
}

/// Taking the clipboard reads what was there and stops the history; giving it back restores both.
#[test]
fn take() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.platform.copy_elsewhere(Some("what they copied"));

    let held = Held::take(built.core);
    assert_eq!(held.previous(), Some("what they copied"), "the text from before the borrow");
    assert!(!recording(built.core), "the history records nothing while the clipboard is borrowed");

    assert!(held.write("the result", "a case"), "a write during the borrow lands");
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("the result"));

    held.give_back();
    assert_eq!(
        built.platform.clipboard().text.as_deref(),
        Some("what they copied"),
        "their text is back"
    );
    assert!(recording(built.core), "the history records again");
}

/// Ending a borrow starts the history again however it ends, and never writes over a copy made during it.
#[test]
fn finish() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.platform.copy_elsewhere(Some("before"));

    // Kept: the result stays on the clipboard.
    let held = Held::take(built.core);
    held.write("kept result", "a case");
    held.keep_result();
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("kept result"));
    assert!(recording(built.core), "keeping the result ends the hold on the history");

    // Given back after somebody else copied: theirs stays.
    let held = Held::take(built.core);
    held.write("flashrail's result", "a case");
    built.platform.copy_elsewhere(Some("copied meanwhile"));
    held.give_back();
    assert_eq!(
        built.platform.clipboard().text.as_deref(),
        Some("copied meanwhile"),
        "a copy made during the borrow is not written over"
    );
    assert!(recording(built.core), "giving back ends the hold on the history");
}
