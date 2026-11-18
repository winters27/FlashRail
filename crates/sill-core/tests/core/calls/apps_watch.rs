//! `apps_watch`: noticing an application installed while Sill runs.

use std::time::Duration;

use sill_core::apps_watch::{AppWatcher, Pace};

use crate::support::core_in;

/// A shortcut appearing under a watched folder asks for one rebuild once the
/// writing settles; the waiting thread is in the core's register and a quit
/// ends it within the bound.
#[test]
fn start() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let root = temp.path().join("Start Menu");
    std::fs::create_dir_all(&root).expect("a folder to watch");

    let (asked, rebuilds) = std::sync::mpsc::channel();
    let pace = Pace {
        settle: Duration::from_millis(100),
        quiet: Duration::ZERO,
    };
    let watcher = AppWatcher::start(built.core, vec![root.clone()], pace, move || {
        let _ = asked.send(());
    })
    .expect("the folder is watched");
    assert!(
        built
            .core
            .threads
            .live()
            .iter()
            .any(|(name, _)| name == "sill-install-watch"),
        "the waiting thread is in the core's register"
    );

    std::fs::write(root.join("notes.txt"), "not launchable").expect("a file");
    std::fs::write(root.join("Figma.lnk"), "a shortcut").expect("a shortcut");
    rebuilds
        .recv_timeout(Duration::from_secs(10))
        .expect("a new shortcut asks for a rebuild");
    assert!(
        rebuilds.recv_timeout(Duration::from_millis(500)).is_err(),
        "one install, one rebuild"
    );

    let report = built.core.shutdown();
    assert!(
        !report.not_stopped.iter().any(|name| name == "sill-install-watch"),
        "a quit ends the waiting thread: {report:?}"
    );
    drop(watcher);
}
