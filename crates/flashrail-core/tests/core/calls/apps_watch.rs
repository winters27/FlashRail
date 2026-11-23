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
    // Later is never too late for a write: this only lets a straggling rebuild of the group's
    // making come in first, so the one awaited below is the shortcut's.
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

/// A burst that overflows a root's buffer while the watch's thread is held (3,000 files
/// written, a program group made among them) loses its events: the watch reads the roots again
/// and asks for a rebuild, and the group made in the burst is watched from then on.
#[test]
fn start_holding() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let root = temp.path().join("Start Menu");
    std::fs::create_dir_all(&root).expect("a folder to watch");

    let (asked, rebuilds) = std::sync::mpsc::channel();
    let pace = Pace {
        settle: Duration::from_millis(100),
        quiet: Duration::ZERO,
    };
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let (holding, is_held) = std::sync::mpsc::channel::<()>();
    let first = AtomicBool::new(true);
    let watcher = AppWatcher::start_holding(
        built.core,
        vec![root.clone()],
        pace,
        move || {
            let _ = asked.send(());
        },
        move || {
            if first.swap(false, Ordering::SeqCst) {
                let _ = holding.send(());
                let _ = held
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .recv_timeout(Duration::from_secs(20));
            }
        },
    )
    .expect("the folder is watched");

    std::fs::write(root.join("first.txt"), "").expect("a file");
    // The burst is written once the watch's thread holds the first event; the 20 s only turns
    // an event that never comes into a failure.
    is_held
        .recv_timeout(Duration::from_secs(20))
        .expect("the watch's thread took the first event");
    for n in 0..1500 {
        std::fs::write(root.join(format!("an installer's file {n:05}.tmp")), "")
            .expect("a file");
    }
    let group = root.join("Made In A Burst");
    std::fs::create_dir(&group).expect("a program group in the burst");
    for n in 1500..3000 {
        std::fs::write(root.join(format!("an installer's file {n:05}.tmp")), "")
            .expect("a file");
    }
    let _ = release.send(());
    rebuilds
        .recv_timeout(Duration::from_secs(10))
        .expect("the lost burst asks for a rebuild");
    while rebuilds.recv_timeout(Duration::from_millis(500)).is_ok() {}
    // As above: only so the rebuild awaited below is the shortcut's.
    std::thread::sleep(Duration::from_secs(1));
    std::fs::write(group.join("Made.lnk"), "a shortcut").expect("a shortcut in the group");
    rebuilds
        .recv_timeout(Duration::from_secs(10))
        .expect("a shortcut in the group made during the burst asks for a rebuild");

    let report = built.core.shutdown();
    assert!(
        !report.not_stopped.iter().any(|name| name == "flashrail-install-watch"),
        "a quit ends the waiting thread: {report:?}"
    );
    drop(watcher);
}
