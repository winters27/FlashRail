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

/// CS1 m3: "Environment" broadcasts go through the install watcher, so five of them inside a
/// second are one rebuild once they settle, and nothing is scanned beside the watcher.
#[test]
fn five_environment_broadcasts_in_a_second_are_one_reload() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let root = temp.path().join("Start Menu");
    std::fs::create_dir_all(&root).expect("a folder to watch");

    let (asked, rebuilds) = std::sync::mpsc::channel();
    let pace = Pace {
        settle: Duration::from_millis(400),
        quiet: Duration::ZERO,
    };
    let watcher = AppWatcher::start(built.core, vec![root], pace, move || {
        let _ = asked.send(());
    })
    .expect("the folder is watched");

    let direct = std::sync::atomic::AtomicUsize::new(0);
    for _ in 0..5 {
        flashrail_core::apps_watch::environment_changed(Some(&watcher), || {
            direct.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        });
        std::thread::sleep(Duration::from_millis(200));
    }
    assert_eq!(
        direct.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "a broadcast scanned beside the watcher"
    );
    rebuilds
        .recv_timeout(Duration::from_secs(10))
        .expect("the broadcasts ask for a rebuild");
    assert!(
        rebuilds.recv_timeout(Duration::from_secs(1)).is_err(),
        "five broadcasts in a second, one reload"
    );

    // With no watcher, the reload is asked for at once.
    let mut alone = 0;
    flashrail_core::apps_watch::environment_changed(None, || alone += 1);
    assert_eq!(alone, 1);

    drop(watcher);
    let _ = built.core.shutdown();
}

/// A tool folder that does not exist yet is waited for from the nearest folder above it, by that
/// folder's own entries: nothing written beside the way to it, or below a sibling, asks for a
/// rebuild; each step toward it moves the watch down, and the folder appearing asks for one;
/// then an executable in it does, and a file that is not one does not.
#[test]
fn start_tools() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let home = temp.path().join("Home");
    let wanted = home.join("WinGet").join("Links");
    std::fs::create_dir_all(home.join("Other")).expect("a folder above, with a sibling");

    let (asked, rebuilds) = std::sync::mpsc::channel();
    let pace = Pace {
        settle: Duration::from_millis(100),
        quiet: Duration::ZERO,
    };
    let watcher = AppWatcher::start_tools(
        built.core,
        Vec::new(),
        vec![wanted.clone()],
        pace,
        move || {
            let _ = asked.send(());
        },
        || {},
    )
    .expect("the nearest folder above is watched");
    let nothing = |why: &str| {
        assert!(rebuilds.recv_timeout(Duration::from_millis(1500)).is_err(), "{why}");
    };

    // Beside the way to it, and below something that is not on it.
    std::fs::write(home.join("Other").join("tool.exe"), "x").expect("a file under a sibling");
    std::fs::create_dir(home.join("Other").join("deeper")).expect("a folder under a sibling");
    std::fs::write(home.join("Other").join("deeper").join("more.exe"), "x").expect("a file");
    std::fs::write(home.join("beside.exe"), "x").expect("an executable beside the way");
    std::fs::create_dir(home.join("Elsewhere")).expect("a sibling folder");
    nothing("what is written beside the way to the folder asked for a rebuild");

    // The first step toward it: the watch moves down, and nothing is in it yet.
    std::fs::create_dir(home.join("WinGet")).expect("the first folder on the way");
    nothing("a folder on the way, with the wanted one not there yet, asked for a rebuild");
    std::fs::write(home.join("Other").join("late.exe"), "x").expect("a file under a sibling");
    nothing("the watch above was kept");

    // The folder itself.
    std::fs::create_dir(&wanted).expect("the wanted folder");
    rebuilds
        .recv_timeout(Duration::from_secs(10))
        .expect("the wanted folder appearing asks for a rebuild");
    while rebuilds.recv_timeout(Duration::from_millis(500)).is_ok() {}

    // In it: an executable counts, and a file that is not one does not.
    std::fs::write(wanted.join("readme.txt"), "x").expect("a file");
    nothing("a file that is not a program asked for a rebuild");
    std::fs::write(wanted.join("rg.exe"), "x").expect("an executable");
    rebuilds
        .recv_timeout(Duration::from_secs(10))
        .expect("an executable in the folder asks for a rebuild");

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
