//! `everything_ipc`: asking Everything for files over its window.

use crate::support::core_in;

/// A keystroke's search is answered through the thread the first search
/// starts in the core's register, and a quit ends that thread within the
/// bound. With no Everything running, nothing is started and the answer is
/// that it could not be asked.
#[test]
fn search_newest_answered() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let asking = |expected: bool| {
        built
            .core
            .threads
            .live()
            .iter()
            .any(|(name, _)| name == "flashrail-everything")
            == expected
    };

    let answered = flashrail_core::everything_ipc::search_newest_answered(built.core, "*.rs", 5, 0);

    if !flashrail_core::everything_ipc::available() {
        assert!(answered.is_none(), "an Everything that is not running was not asked");
        assert!(asking(false), "nothing was started for it");
        return;
    }

    assert!(answered.is_some(), "a running Everything answers");
    assert!(asking(true), "the asking thread is in the core's register");

    let report = built.core.shutdown();
    assert!(
        !report.not_stopped.iter().any(|name| name == "flashrail-everything"),
        "a quit ends the asking thread: {report:?}"
    );
    assert!(asking(false));
}
