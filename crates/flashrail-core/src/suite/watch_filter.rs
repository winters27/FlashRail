//! Which filesystem changes are worth rebuilding the file index for.
//!
//! A root is watched whole and the walk is not, so most of what a watcher sees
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

/// Each root is watched once, whole: no watch is made on a folder inside it, however many
/// folders it holds and whichever the walk skips.
#[test]
fn a_root_is_watched_whole_and_nothing_inside_it() {
    let root = tempfile::tempdir().expect("a folder");
    for name in ["AppData", "Documents", "node_modules", ".cargo", "code"] {
        std::fs::create_dir(root.path().join(name)).expect("a folder in the root");
    }
    let mut watcher =
        notify::recommended_watcher(|_: notify::Result<notify::Event>| {}).expect("a watcher");
    let roots = vec![root.path().to_path_buf()];
    let (folders, watching) = crate::catalog::RootWatches::start(&mut watcher, &roots, fail);
    assert_eq!(watching, 1);
    assert_eq!(folders.watched(), roots);
}

/// **A named root, and the folders in it, can be renamed while they are watched** (round 7
/// platform C1: an open directory handle blocks renaming every folder above it). The root's
/// own rename, a folder in it and a folder deeper in it are renamed and renamed back with the
/// watch held, each succeeding; a change after them is still reported. The root's parent is
/// renamed too, and what that gives is printed: the root's own watch is a handle below it.
#[test]
fn a_watched_root_and_the_folders_in_it_can_be_renamed() {
    let base = tempfile::tempdir().expect("a folder");
    let parent = base.path().join("parent");
    let root = parent.join("Photos");
    let deeper = root.join(r"2026\trip");
    std::fs::create_dir_all(&deeper).expect("a tree");
    std::fs::write(deeper.join("a.jpg"), b"x").expect("a file in it");
    let (tx, rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event {
            let _ = tx.send(event.paths);
        }
    })
    .expect("a watcher");
    let roots = vec![root.clone()];
    let (_folders, watching) = crate::catalog::RootWatches::start(&mut watcher, &roots, fail);
    assert_eq!(watching, 1);

    // The folders' files were just written, so a scanner may still hold one (error 5).
    let renamed = |from: &Path, to: &Path| -> std::io::Result<()> {
        crate::files_ops::rename_just_written(from, to)?;
        crate::files_ops::rename_just_written(to, from)
    };
    for (from, to) in [
        (root.join("2026"), root.join("2026 renamed")),
        (deeper.clone(), root.join(r"2026\trip renamed")),
        (root.clone(), parent.join("Pictures")),
    ] {
        if let Err(err) = renamed(&from, &to) {
            panic!(
                "{} could not be renamed while its root is watched: {err}",
                from.display()
            );
        }
    }
    let parent_rename = renamed(&parent, &base.path().join("parent renamed"));
    println!("the root's parent renamed while the root is watched: {parent_rename:?}");

    while rx
        .recv_timeout(std::time::Duration::from_millis(300))
        .is_ok()
    {}
    let file = deeper.join("after.jpg");
    std::fs::write(&file, b"x").expect("a file after the renames");
    assert!(
        reported(&rx, &file),
        "a file written after the renames was never reported"
    );
}

/// A folder in a root that is removed and made again under the same name needs nothing done:
/// the root's watch covers it, so a file written in it after is reported.
#[test]
fn a_folder_removed_and_made_again_in_a_root_is_still_watched() {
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
    let (_folders, watching) = crate::catalog::RootWatches::start(&mut watcher, &roots, fail);
    assert_eq!(watching, 1);

    std::fs::remove_dir_all(&child).expect("the folder is removed");
    std::fs::create_dir(&child).expect("and made again");
    while rx
        .recv_timeout(std::time::Duration::from_millis(300))
        .is_ok()
    {}

    let file = child.join("a.txt");
    std::fs::write(&file, b"x").expect("a file in the folder made again");
    assert!(
        reported(&rx, &file),
        "a file written in the folder made again was never reported"
    );
}

/// Whether `file` is among the paths `rx` reports within 20 s, which only turns a report that
/// never comes into a failure.
fn reported(rx: &std::sync::mpsc::Receiver<Vec<PathBuf>>, file: &Path) -> bool {
    reported_within(rx, file, std::time::Duration::from_secs(20))
}

/// Whether `file` is among the paths `rx` reports within `limit`.
fn reported_within(
    rx: &std::sync::mpsc::Receiver<Vec<PathBuf>>,
    file: &Path,
    limit: std::time::Duration,
) -> bool {
    let started = std::time::Instant::now();
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(200)) {
            Ok(paths) if paths.iter().any(|path| path == file) => return true,
            _ if started.elapsed() > limit => return false,
            _ => {}
        }
    }
}

fn fail(path: &Path, err: &notify::Error) {
    panic!("cannot watch {}: {err}", path.display())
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
    let (holding, is_held) = std::sync::mpsc::channel::<()>();
    let (tx, rx) = std::sync::mpsc::channel::<notify::Event>();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if first.swap(false, Ordering::SeqCst) {
            let _ = holding.send(());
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
    // The burst is written once the watch's thread holds the first event; the 20 s only turns an
    // event that never comes into a failure.
    is_held
        .recv_timeout(Duration::from_secs(20))
        .expect("the watch's thread took the first event");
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

/// A root removed and made again loses its watch with it; watching the roots again (what a
/// lost change does) watches it, and a file written in it after is reported.
#[test]
fn watching_the_roots_again_watches_a_root_made_again() {
    let base = tempfile::tempdir().expect("a folder");
    let root = base.path().join("root");
    std::fs::create_dir(&root).expect("a root");
    let (tx, rx) = std::sync::mpsc::channel::<Vec<PathBuf>>();
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
        if let Ok(event) = event {
            let _ = tx.send(event.paths);
        }
    })
    .expect("a watcher");
    let roots = vec![root.clone()];
    let (mut folders, _) = crate::catalog::RootWatches::start(&mut watcher, &roots, fail);
    std::fs::remove_dir_all(&root).expect("the root removed");
    std::fs::create_dir(&root).expect("and made again");
    // Watching again until a file written in the root is reported, 20 s at most. The dead
    // watch is dropped by the watcher's own thread whenever it gets to it, and a drop that
    // lands after the new watch takes that away too; watching again, as the next lost change
    // does, watches it. What a rescan that never watches the root made again cannot do is
    // report: that stays red.
    let file = root.join("after.txt");
    let until = std::time::Instant::now() + std::time::Duration::from_secs(20);
    for attempt in 0.. {
        folders.rescan(&mut watcher, fail);
        assert_eq!(folders.watched(), roots);
        while rx
            .recv_timeout(std::time::Duration::from_millis(300))
            .is_ok()
        {}
        std::fs::write(&file, format!("x{attempt}")).expect("a file in the root made again");
        if reported_within(&rx, &file, std::time::Duration::from_secs(2)) {
            break;
        }
        assert!(
            std::time::Instant::now() < until,
            "a file written in the root made again was never reported"
        );
    }
}

/// What a root's watch hears is judged by its path below the deepest root holding it: a
/// folder the walk skips by name, a dot folder, a system folder directly in a drive root and an
/// excluded folder are dropped, at any depth; the same names in a root's own path above it, a
/// system name below a plain folder, and a plain file are kept.
#[test]
fn what_a_root_watch_hears_is_judged_by_the_path_below_the_root() {
    use crate::catalog::worth_watching;
    let home = PathBuf::from(r"C:\Users\me");
    let work = PathBuf::from(r"C:\Users\me\AppData\Local\Temp\.work");
    let drive = PathBuf::from(r"D:\");
    let roots = vec![home.clone(), work.clone(), drive.clone()];
    let excluded = vec![home.join("Phone Backups")];
    for dropped in [
        r"C:\Users\me\AppData\Local\Zen\cache2\entries\0A1B",
        r"C:\Users\me\.cargo\registry\index",
        r"C:\Users\me\code\app\.git\index.lock",
        r"C:\Users\me\code\app\target\debug\app.exe",
        r"C:\Users\me\Phone Backups\2026\IMG_0001.jpg",
        r"C:\Users\me\AppData\Local\Temp\.work\.vscode\settings.json",
        r"D:\Windows\Temp\x.log",
        r"D:\$Recycle.Bin\S-1-5\$R1.txt",
    ] {
        assert!(
            !worth_watching(Path::new(dropped), &roots, &excluded),
            "{dropped} was kept"
        );
    }
    for kept in [
        r"C:\Users\me\Documents\notes.md",
        r"C:\Users\me\code\app\src\main.rs",
        r"C:\Users\me\AppData\Local\Temp\.work\notes.md",
        r"C:\Users\me\code\Windows\readme.md",
        r"D:\Photos\Windows.jpg",
    ] {
        assert!(
            worth_watching(Path::new(kept), &roots, &excluded),
            "{kept} was dropped"
        );
    }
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
