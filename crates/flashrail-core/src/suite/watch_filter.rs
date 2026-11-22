//! Which filesystem changes are worth rebuilding the file index for.
//!
//! Watching is recursive and the walk is not, so most of what a watcher sees
//! comes from directories the index deliberately skips. Measured before any of
//! this existed: an idle machine rebuilt the index eight times in seven
//! minutes, because `AppData` never stops changing.
//!
//! Every test here calls the code the watcher calls. An earlier version of
//! this file re-implemented both judgements, which meant it could pass while
//! the watcher was wrong, and a deliberate break confirmed exactly that.
use crate::catalog::{changes_the_index, worth_indexing, NOISE, SYSTEM};
use std::path::Path;
use std::path::PathBuf;

// ------------------------------------------------------- what is watched

/// A home folder is watched as its own entries and each folder in it the walk enters, never as
/// one tree: `AppData` and the other skipped folders directly in it wake no watcher.
#[test]
fn a_home_folder_is_watched_without_the_folders_the_walk_skips() {
    let home = Path::new(r"C:\Users\me");
    let folders: Vec<PathBuf> = ["AppData", "Documents", "node_modules", ".cargo", "code"]
        .iter()
        .map(|name| home.join(name))
        .collect();
    assert_eq!(
        crate::catalog::watches(home, &folders),
        vec![
            (PathBuf::from(r"C:\Users\me"), false),
            (PathBuf::from(r"C:\Users\me\Documents"), true),
            (PathBuf::from(r"C:\Users\me\code"), true),
        ]
    );
}

/// The folders in a root are its own folders, not its files.
#[test]
fn the_folders_in_a_root_leave_out_its_files() {
    let root = tempfile::tempdir().expect("a folder");
    std::fs::create_dir(root.path().join("kept")).expect("a folder in it");
    std::fs::write(root.path().join("a file"), b"x").expect("a file in it");
    std::fs::create_dir(root.path().join("AppData")).expect("a skipped folder");
    let mut found = crate::catalog::folders_in(root.path());
    found.sort();
    assert_eq!(
        found,
        vec![root.path().join("AppData"), root.path().join("kept")]
    );
}

/// A folder in a root that is removed and made again under the same name is watched again
/// once it is reported, as the file index's watch reports it: a file written in it after is
/// seen, where the deleted folder's watch would see nothing.
#[test]
fn a_folder_removed_and_made_again_in_a_root_is_watched_again() {
    let root = tempfile::tempdir().expect("a folder");
    let child = root.path().join("repo");
    std::fs::create_dir(&child).expect("a folder in it");
    let (tx, rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event {
            let _ = tx.send(event.paths);
        }
    })
    .expect("a watcher");
    let roots = vec![root.path().to_path_buf()];
    let (mut folders, watching) =
        crate::catalog::RootWatches::start(&mut watcher, &roots, &[], |path, err| {
            panic!("cannot watch {}: {err}", path.display())
        });
    assert_eq!(watching, 1);
    assert!(folders.covers(&child), "the folder in the root is watched");

    std::fs::remove_dir_all(&child).expect("the folder is removed");
    std::fs::create_dir(&child).expect("and made again");
    // What the watch's thread does with each path reported directly in a root.
    folders.reported(&mut watcher, &child, |path, err| {
        panic!("cannot watch {}: {err}", path.display())
    });
    assert!(folders.covers(&child), "the folder made again is watched");
    while rx
        .recv_timeout(std::time::Duration::from_millis(300))
        .is_ok()
    {}

    let file = child.join("a.txt");
    std::fs::write(&file, b"x").expect("a file in the folder made again");
    let started = std::time::Instant::now();
    let seen = loop {
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(paths) if paths.contains(&file) => break true,
            _ if started.elapsed() > std::time::Duration::from_secs(5) => break false,
            _ => {}
        }
    };
    assert!(
        seen,
        "a file written in the folder made again was never reported"
    );
}

/// A burst that overflows a watched folder's buffer while the watch's thread is held (Windows
/// keeps one buffer of changes for a folder between two reads) is said as a rescan of that
/// folder, and the watch goes on reporting what comes after.
#[test]
fn an_overflowed_watch_says_to_rescan_and_keeps_watching() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};
    let root = tempfile::tempdir().expect("a folder");
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    let first = AtomicBool::new(true);
    let (tx, rx) = std::sync::mpsc::channel::<notify::Event>();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if first.swap(false, Ordering::SeqCst) {
            let _ = held
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .recv_timeout(Duration::from_secs(20));
        }
        if let Ok(event) = event {
            let _ = tx.send(event);
        }
    })
    .expect("a watcher");
    notify::Watcher::watch(&mut watcher, root.path(), notify::RecursiveMode::NonRecursive)
        .expect("the folder is watched");
    std::fs::write(root.path().join("first.txt"), b"").expect("a file");
    std::thread::sleep(Duration::from_millis(300));
    // About 88 bytes a change against the folder's 16 KB: a few hundred fit.
    for n in 0..3000 {
        std::fs::write(
            root.path().join(format!("a file with a long name {n:05}.txt")),
            b"",
        )
        .expect("a file");
    }
    let _ = release.send(());
    let wait = |what: &dyn Fn(&notify::Event) -> bool| {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(10) {
            if let Ok(event) = rx.recv_timeout(Duration::from_millis(200)) {
                if what(&event) {
                    return true;
                }
            }
        }
        false
    };
    let folder = root.path().to_path_buf();
    assert!(
        wait(&|event| event.need_rescan() && event.paths == [folder.clone()]),
        "no rescan of the folder after its buffer overflowed"
    );
    while rx.recv_timeout(Duration::from_millis(300)).is_ok() {}
    let after = root.path().join("after.txt");
    std::fs::write(&after, b"").expect("a file after");
    assert!(
        wait(&|event| event.paths.contains(&after)),
        "the watch reported nothing after the overflow"
    );
}

/// A folder made in a root while the watch lost changes is watched once the roots are read
/// again, and one gone is let go.
#[test]
fn reading_the_roots_again_watches_what_is_there_now() {
    let root = tempfile::tempdir().expect("a folder");
    let old = root.path().join("old");
    std::fs::create_dir(&old).expect("a folder in it");
    let mut watcher =
        notify::recommended_watcher(|_: notify::Result<notify::Event>| {}).expect("a watcher");
    let roots = vec![root.path().to_path_buf()];
    let fail = |path: &Path, err: &notify::Error| panic!("cannot watch {}: {err}", path.display());
    let (mut folders, _) = crate::catalog::RootWatches::start(&mut watcher, &roots, &[], fail);
    assert!(folders.covers(&old));
    let new = root.path().join("new");
    std::fs::create_dir(&new).expect("a folder made unreported");
    std::fs::remove_dir_all(&old).expect("a folder removed unreported");
    assert!(folders.rescan(&mut watcher, fail), "nothing changed");
    assert!(folders.covers(&new), "the folder made is not watched");
    assert!(!folders.covers(&old), "the folder gone is still held");
    assert!(!folders.rescan(&mut watcher, fail), "a second read changed something");
}

/// An excluded folder made directly in a root after the watch started is reported and still
/// not watched; a folder beside it is.
#[test]
fn an_excluded_folder_made_in_a_root_later_is_not_watched() {
    let root = tempfile::tempdir().expect("a folder");
    let mut watcher =
        notify::recommended_watcher(|_: notify::Result<notify::Event>| {}).expect("a watcher");
    let roots = vec![root.path().to_path_buf()];
    let left_out = root.path().join("Phone Backups");
    let fail = |path: &Path, err: &notify::Error| panic!("cannot watch {}: {err}", path.display());
    let (mut folders, _) = crate::catalog::RootWatches::start(
        &mut watcher,
        &roots,
        std::slice::from_ref(&left_out),
        fail,
    );
    let kept = root.path().join("kept");
    for folder in [&left_out, &kept] {
        std::fs::create_dir(folder).expect("a folder made after the start");
        folders.reported(&mut watcher, folder, fail);
    }
    assert!(!folders.covers(&left_out), "the excluded folder is watched");
    assert!(folders.covers(&kept), "the folder beside it is not watched");
}

// ------------------------------------------------------- where it happened

#[test]
fn a_file_somebody_wrote_is_worth_rebuilding_for() {
    for path in [
        r"C:\Users\me\Documents\notes.md",
        r"C:\Users\me\code\thing\src\main.rs",
        r"C:\Users\me\Desktop\photo.png",
    ] {
        assert!(worth_indexing(Path::new(path), &[]), "{path}");
    }
}

#[test]
fn churn_in_a_directory_the_walk_skips_is_not() {
    // Every one of these changes constantly on a machine nobody is touching,
    // and none of them can change what a search finds, because the walk never
    // went in there.
    for path in [
        r"C:\Users\me\AppData\Local\Google\Chrome\User Data\Default\Cache\f_00a1",
        r"C:\Users\me\code\thing\node_modules\left-pad\index.js",
        r"C:\Users\me\code\thing\target\debug\build.log",
        r"C:\Users\me\code\thing\.git\index.lock",
    ] {
        assert!(!worth_indexing(Path::new(path), &[]), "{path}");
    }
}

#[test]
fn a_skipped_directory_anywhere_in_the_path_is_enough() {
    // Judged by every component, not just the last one. A file deep inside a
    // package cache is not interesting however interesting its parent is.
    assert!(!worth_indexing(
        Path::new(r"C:\Users\me\work\important\node_modules\pkg\deep\deeper\file.js"),
        &[]
    ));
    assert!(worth_indexing(
        Path::new(r"C:\Users\me\work\important\deep\file.js"),
        &[]
    ));
}

// --------------------------------------- a folder somebody deliberately added

#[test]
fn a_folder_somebody_added_is_watched_even_inside_one_normally_skipped() {
    // The walk's filter only ever sees entries *below* a root, so adding
    // `%TEMP%\work` indexes everything in it however the path to it is
    // spelled. Checking the whole path made the watcher disagree: every file
    // under that root contains `AppData`, so nothing in a folder somebody had
    // deliberately chosen was ever noticed changing.
    //
    // Found by a device test whose own scratch folder lived in `%TEMP%`, where
    // writes correctly caused no rebuild and creates caused none either.
    let root = PathBuf::from(r"C:\Users\me\AppData\Local\Temp\work");
    let inside = Path::new(r"C:\Users\me\AppData\Local\Temp\work\notes.md");

    assert!(
        !worth_indexing(inside, &[]),
        "the whole path really does look skippable"
    );
    assert!(
        worth_indexing(inside, std::slice::from_ref(&root)),
        "a folder that was deliberately added is not being watched"
    );
}

#[test]
fn what_is_skipped_below_an_added_folder_is_still_skipped() {
    // Judging from the root down must not turn the skip list off. A build
    // directory inside a chosen folder is still a build directory.
    let root = PathBuf::from(r"C:\Users\me\AppData\Local\Temp\work");
    let roots = std::slice::from_ref(&root);

    assert!(!worth_indexing(
        Path::new(r"C:\Users\me\AppData\Local\Temp\work\node_modules\x\a.js"),
        roots
    ));
    assert!(!worth_indexing(
        Path::new(r"C:\Users\me\AppData\Local\Temp\work\target\debug\a.log"),
        roots
    ));
}

#[test]
fn a_path_under_no_root_at_all_is_judged_whole() {
    // Events can arrive for paths outside every root, and the old rule is the
    // right one for those.
    let root = PathBuf::from(r"C:\work");

    assert!(!worth_indexing(
        Path::new(r"C:\Users\me\AppData\Local\thing.tmp"),
        std::slice::from_ref(&root)
    ));
}

#[test]
fn the_watcher_and_the_walk_agree_on_what_to_skip() {
    // Two lists would drift, and the drift would either rebuild for changes
    // that cannot matter or miss changes that do.
    assert!(NOISE.contains(&"node_modules"));
    assert!(NOISE.contains(&"AppData"));
    assert!(NOISE.contains(&".git"));
    assert!(SYSTEM.contains(&"Windows"));
}

// ------------------------------------------------------------- what it was

#[test]
fn saving_a_file_does_not_change_a_list_of_file_names() {
    // This is nearly everything a watcher reports: every save in an editor,
    // every log line, every application touching its own state. The index
    // holds names and where they are, and a write changes neither.
    use notify::event::{AccessKind, DataChange, EventKind, MetadataKind, ModifyKind};

    for kind in [
        EventKind::Modify(ModifyKind::Data(DataChange::Content)),
        EventKind::Modify(ModifyKind::Data(DataChange::Size)),
        EventKind::Modify(ModifyKind::Metadata(MetadataKind::WriteTime)),
        EventKind::Access(AccessKind::Read),
    ] {
        assert!(!changes_the_index(&kind), "{kind:?} would rebuild");
    }
}

#[test]
fn appearing_going_away_and_being_renamed_all_change_it() {
    use notify::event::{CreateKind, EventKind, ModifyKind, RemoveKind, RenameMode};

    for kind in [
        EventKind::Create(CreateKind::File),
        EventKind::Create(CreateKind::Folder),
        EventKind::Remove(RemoveKind::File),
        EventKind::Modify(ModifyKind::Name(RenameMode::Both)),
        EventKind::Modify(ModifyKind::Name(RenameMode::From)),
    ] {
        assert!(changes_the_index(&kind), "{kind:?} would be missed");
    }
}

#[test]
fn a_platform_that_will_not_say_is_taken_at_its_word() {
    // `Any` and `Other` are what a backend reports when it cannot tell. Read
    // as a change, because missing one leaves the index wrong until something
    // else happens, and the rate floor bounds what guessing wrong costs.
    assert!(changes_the_index(&notify::EventKind::Any));
    assert!(changes_the_index(&notify::EventKind::Other));
}

// ------------------------------------------------------------------ drives

#[test]
fn a_drive_root_is_recognised_however_it_is_written() {
    use crate::catalog::same_folder;

    // Somebody may type any of these, and all mean the same disk. Reading them
    // as different folders is how a root ends up in the list twice and the
    // same files get indexed twice.
    for written in [r"C:\", "C:/", "C:", r"c:\", "  C:\\  "] {
        assert!(same_folder(written, r"C:\"), "{written:?}");
    }

    assert!(!same_folder(r"D:\", r"C:\"));
    assert!(!same_folder(r"C:\Users", r"C:\"));
}

#[test]
fn a_folder_is_recognised_however_its_separators_lean() {
    use crate::catalog::same_folder;

    assert!(same_folder(r"C:\work\thing", "C:/work/thing"));
    assert!(same_folder(r"C:\work\thing\", r"C:\work\thing"));
    assert!(!same_folder(r"C:\work\thing", r"C:\work\other"));
}

// ------------------------------------------------- how often it may rebuild

#[test]
fn a_costlier_walk_earns_a_longer_rest() {
    use crate::state::quiet_after;
    use std::time::Duration;

    // The wait is the last walk's cost multiplied out, so indexing takes about
    // a twentieth of one processor while files are changing constantly,
    // whether the folder is small or a whole drive. Measured costs: a home
    // folder walks in 1.3 seconds and a whole C: drive in about six.
    assert_eq!(
        quiet_after(Duration::from_millis(1300)),
        Duration::from_secs(26)
    );
    assert_eq!(
        quiet_after(Duration::from_millis(6000)),
        Duration::from_secs(120)
    );

    // Longer walk, longer rest, always.
    let mut previous = Duration::ZERO;
    for ms in [0, 500, 1300, 3000, 6000, 12_000] {
        let rest = quiet_after(Duration::from_millis(ms));
        assert!(rest >= previous, "{ms} ms went backwards");
        previous = rest;
    }
}

#[test]
fn a_very_fast_walk_still_gets_a_rest() {
    use crate::state::quiet_after;
    use std::time::Duration;

    // A tiny folder walks in milliseconds, and multiplying that out would let
    // it rebuild on every keystroke of somebody's editor. The first rebuild
    // has no previous cost to go on at all.
    assert_eq!(quiet_after(Duration::ZERO), Duration::from_secs(20));
    assert_eq!(
        quiet_after(Duration::from_millis(10)),
        Duration::from_secs(20)
    );
}
