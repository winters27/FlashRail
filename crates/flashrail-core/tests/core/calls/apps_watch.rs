//! `apps_watch`: noticing an application installed while Flashrail runs.

use std::time::Duration;

use flashrail_core::apps_watch::{AppWatcher, Pace};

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
            .any(|(name, _)| name == "flashrail-install-watch"),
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

    // A program group made after the start asks for a rebuild, and is watched from then on:
    // a shortcut an update writes in it seconds later asks for another.
    let group = root.join("Foo");
    std::fs::create_dir(&group).expect("a program group in the root");
    rebuilds
        .recv_timeout(Duration::from_secs(10))
        .expect("a program group made in the root asks for a rebuild");
    while rebuilds.recv_timeout(Duration::from_millis(500)).is_ok() {}
    std::thread::sleep(Duration::from_secs(3));
    std::fs::write(group.join("Foo.lnk"), "a shortcut").expect("a shortcut in the group");
    rebuilds
        .recv_timeout(Duration::from_secs(10))
        .expect("a shortcut written in a folder made after the start asks for a rebuild");

    let report = built.core.shutdown();
    assert!(
        !report.not_stopped.iter().any(|name| name == "flashrail-install-watch"),
        "a quit ends the waiting thread: {report:?}"
    );
    drop(watcher);
}
