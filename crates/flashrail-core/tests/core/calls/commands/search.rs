//! `commands::search`: what the launcher and the settings window ask the core outside a search.

use std::time::Duration;

use flashrail_core::commands::search;
use flashrail_core::platform::PlatformCall;

use crate::support::{core_in, Built};

fn quiet(built: &Built, change: impl FnOnce(&mut flashrail_core::preferences::Preferences)) {
    let core = built.core;
    let runtime = core.threads.handle();
    // Everything the hook serves off, so the save installs no keyboard hook in this binary.
    let mut prefs = crate::support::quiet_prefs(core);
    change(&mut prefs);
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(
            core, prefs,
        ))
        .expect("saved");
}

/// The favorites a compact bar draws: the pinned ids the index holds, in the order pinned, an
/// id the index no longer holds left out.
#[test]
fn favorites() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let app = |title: &str| -> flashrail_core::registry::CommandRecord {
        serde_json::from_value(serde_json::json!({
            "id": format!("apps:{title}"),
            "extension": "apps",
            "extensionTitle": "Applications",
            "command": title,
            "title": title,
            "mode": "app",
            "entrypoint": format!(r"C:\Programs\{title}.exe"),
        }))
        .expect("a command record")
    };
    quiet(&built, |prefs| {
        prefs.sources.pinned = vec![
            "apps:Notepad".into(),
            "apps:Gone".into(),
            "apps:Paint".into(),
        ];
    });
    core.registry.update_index(|index| {
        index.commands.push(app("Paint"));
        index.commands.push(app("Notepad"));
        index.commands.push(app("Calculator"));
    });
    let found = core.threads.handle().block_on(search::favorites(core));
    let ids: Vec<&str> = found.iter().map(|one| one.id.as_str()).collect();
    assert_eq!(ids, ["apps:Notepad", "apps:Paint"]);
}

/// A pin hidden since, or one an excluded word matches, is left out of the bar as the root list
/// leaves it out.
#[test]
fn favorites_leave_out_what_was_switched_off() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let app = |title: &str| -> flashrail_core::registry::CommandRecord {
        serde_json::from_value(serde_json::json!({
            "id": format!("apps:{title}"),
            "extension": "apps",
            "extensionTitle": "Applications",
            "command": title,
            "title": title,
            "mode": "app",
            "entrypoint": format!(r"C:\Programs\{title}.exe"),
        }))
        .expect("a command record")
    };
    core.registry.update_index(|index| {
        for title in ["Notepad", "Paint", "Calculator", "Clock"] {
            index.commands.push(app(title));
        }
    });
    quiet(&built, |prefs| {
        prefs.sources.pinned = ["Notepad", "Paint", "Calculator", "Clock"]
            .map(|title| format!("apps:{title}"))
            .to_vec();
    });
    let ids = |core: &'static flashrail_core::core::Core| -> Vec<String> {
        core.threads
            .handle()
            .block_on(search::favorites(core))
            .into_iter()
            .map(|one| one.id)
            .collect()
    };
    assert_eq!(ids(core).len(), 4);
    quiet(&built, |prefs| {
        prefs.sources.hidden = vec!["apps:Calculator".into()];
        prefs.sources.excluded = vec!["paint".into()];
    });
    assert_eq!(ids(core), ["apps:Notepad", "apps:Clock"]);
}

/// No picture for an id that is no window, and none at all in private mode.
#[test]
fn window_preview() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    assert_eq!(
        runtime.block_on(search::window_preview(core, "not a window".into())),
        Ok(None)
    );
    core.privacy.set(true);
    assert_eq!(
        runtime.block_on(search::window_preview(core, "65552".into())),
        Ok(None),
        "private mode photographs nothing"
    );
    search::forget_previews(core);
}

/// A text file is looked inside, through the core's previews, and forgetting drops what was kept.
#[test]
fn file_preview() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let file = temp.path().join("list.txt");
    std::fs::write(&file, "milk\neggs\n").expect("a file");
    let path = file.to_string_lossy().into_owned();
    let runtime = core.threads.handle();

    let asked_at = core.previews.generation();
    let look = runtime
        .block_on(search::file_preview(core, path.clone(), asked_at))
        .expect("the look ran");
    let look = look.as_ref().as_ref().expect("a text file has a look");
    assert_eq!((look.kind, look.body.as_str()), ("text", "milk\neggs\n"));

    std::fs::write(&file, "bread\n").expect("the file changes");
    let kept = runtime
        .block_on(search::file_preview(core, path.clone(), asked_at))
        .expect("ran");
    assert_eq!(
        kept.as_ref().as_ref().map(|look| look.body.as_str()),
        Some("milk\neggs\n"),
        "kept until forgotten"
    );
    search::forget_file_previews(core);
    let fresh = runtime
        .block_on(search::file_preview(core, path, core.previews.generation()))
        .expect("ran");
    assert_eq!(
        fresh.as_ref().as_ref().map(|look| look.body.as_str()),
        Some("bread\n")
    );
}

/// A file read that waits (a share gone quiet) is asked through the core's table at the entry
/// point: six stuck files on six volumes start six reads and leave the runtime's four workers
/// free, a return to one of them starts none, and every ask answers once the reads end. A
/// preview that goes back to reading inline blocks the workers and the case ends red.
#[test]
fn file_preview_leaves_the_workers_free_while_a_read_waits() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let gate = flashrail_core::platform::ReadGate::shares();
    built.platform.hold_reads(gate.clone());
    let runtime = core.threads.handle();
    let paths: Vec<String> = (0..6)
        .map(|n| format!(r"\\nas{n}\share\notes.txt"))
        .collect();
    let asks: Vec<_> = paths
        .iter()
        .map(|path| {
            let path = path.clone();
            runtime.spawn(search::file_preview(core, path, 0))
        })
        .collect();
    wait_for("every read begins", || gate.begun().len() == 6);
    assert_free(core);
    // A return to a file whose read is stuck waits on it: nothing more is read.
    let again = runtime.spawn(search::file_preview(core, paths[0].clone(), 0));
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(gate.begun().len(), 6, "a return to a file read it again");
    gate.release();
    for ask in asks.into_iter().chain([again]) {
        let answered = runtime.block_on(ask).expect("joined").expect("answered");
        // A share that is not there has nothing to show.
        assert!(answered.is_none());
    }
}

/// A look asked for before a forget (the launcher hid while the read waited) reaches the asker
/// but is not kept, however late the read ends.
#[test]
fn a_look_asked_for_before_a_forget_is_not_kept() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let file = temp.path().join("late.txt");
    std::fs::write(&file, "a line\n").expect("a file");
    let path = file.to_string_lossy().into_owned();
    let gate = flashrail_core::platform::ReadGate::new();
    built.platform.hold_reads(gate.clone());
    let runtime = core.threads.handle();
    let asked_at = core.previews.generation();
    let ask = runtime.spawn(search::file_preview(core, path.clone(), asked_at));
    wait_for("the read begins", || gate.begun().len() == 1);
    search::forget_file_previews(core);
    gate.release();
    let look = runtime.block_on(ask).expect("joined").expect("answered");
    assert_eq!(
        look.as_ref().as_ref().map(|look| look.body.as_str()),
        Some("a line\n")
    );
    assert_eq!(
        core.previews.kept(&path),
        None,
        "the look was kept while hidden"
    );
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    // Only turns an event that never comes into a failure.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(std::time::Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A task started now is answered at once: no read holds a runtime worker.
fn assert_free(core: &'static flashrail_core::core::Core) {
    // Waited for on this thread, not on the runtime, whose own timers a blocked worker stops.
    let (done, answered) = std::sync::mpsc::channel();
    core.threads.handle().spawn(async move {
        let _ = done.send(7);
    });
    // The reads are let go only after this answers, so a task that waits on a worker a read
    // holds never answers; the 20 s only turns that hang into a failure.
    assert_eq!(
        answered.recv_timeout(Duration::from_secs(20)),
        Ok(7),
        "a task never got a worker: a read holds one"
    );
}

/// What the page measured lands in the core's timings; an unknown name is refused.
#[test]
fn painted() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(
        search::painted(core, "keystrokeAnswered".into(), vec![1_000, 3_000]),
        Ok(())
    );
    assert_eq!(
        search::painted(core, "somethingElse".into(), vec![1]),
        Err("nothing called \"somethingElse\" is measured here".to_string())
    );
    search::summon_painted(core);
    let report = search::timings(core);
    let answered = report
        .paints
        .iter()
        .find(|cost| cost.name == "keystrokeAnswered")
        .expect("the batch is in the report");
    assert_eq!((answered.count, answered.slowest_us), (2, 3_000));
    assert!(
        report.summons.is_empty(),
        "no summon was in flight to finish"
    );
}

#[test]
fn forget_previews() {
    window_preview();
}

#[test]
fn forget_file_previews() {
    file_preview();
}

/// A painted summon with none in flight records nothing.
#[test]
fn summon_painted() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    search::summon_painted(built.core);
    assert!(search::timings(built.core).summons.is_empty());
}

#[test]
fn timings() {
    painted();
}

/// The answers that need nothing of the core read the machine and Flashrail's own tables.
#[test]
fn list_monitors() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    assert!(!runtime
        .block_on(search::list_monitors())
        .expect("read")
        .is_empty());
    let engines = runtime.block_on(search::search_engines()).expect("read");
    assert_eq!(engines.len(), flashrail_core::websearch::ENGINES.len());
    if let Some(path) = runtime.block_on(search::default_browser()).expect("read") {
        assert!(std::path::Path::new(&path).is_absolute(), "{path}");
    }
    let browsers = runtime.block_on(search::browser_profiles()).expect("read");
    let mut names: Vec<&str> = browsers.iter().map(|one| one.name.as_str()).collect();
    names.dedup();
    assert_eq!(names.len(), browsers.len(), "one row per browser");
}

#[test]
fn default_browser() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let found = runtime.block_on(search::default_browser()).expect("read");
    assert!(found.is_none_or(|path| path.to_lowercase().ends_with(".exe")));
}

#[test]
fn search_engines() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    assert!(runtime
        .block_on(search::search_engines())
        .expect("read")
        .iter()
        .any(|engine| engine.url.contains("{query}")));
}

#[test]
fn browser_profiles() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("a runtime");
    let found = runtime.block_on(search::browser_profiles()).expect("read");
    assert!(found.iter().all(|one| !one.name.is_empty()));
}

/// A folder's only child completes what was typed of it.
#[test]
fn complete_path() {
    let temp = crate::support::data_dir();
    std::fs::create_dir_all(temp.path().join("Projects")).expect("a folder");
    let typed = format!("{}\\Proj", temp.path().display());
    assert_eq!(
        search::complete_path(typed),
        Some(format!("{}\\Projects\\", temp.path().display()))
    );
}

/// Tab's folder read that waits (a share gone quiet) is asked through the core's table at the
/// entry point: Tabs into six stuck shares start six reads and leave the runtime's four workers
/// free, two Tabs into one share's folder start one read, and every ask answers once the reads
/// end. A completion that goes back to reading inline blocks the workers and the case ends red.
#[test]
fn complete_path_off_the_workers() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let gate = flashrail_core::platform::ReadGate::shares();
    built.platform.hold_reads(gate.clone());
    let runtime = core.threads.handle();
    let asks: Vec<_> = (0..6)
        .map(|n| {
            let typed = format!(r"\\nas{n}\share\Do");
            runtime.spawn(search::complete_path_off_the_workers(core, typed))
        })
        .collect();
    wait_for("every read begins", || gate.begun().len() == 6);
    assert_free(core);
    // A second Tab into a folder whose read is stuck waits on it: nothing more is read.
    let again = runtime.spawn(search::complete_path_off_the_workers(
        core,
        r"\\nas0\share\Doc".into(),
    ));
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        gate.begun().len(),
        6,
        "a second Tab into the folder read it again"
    );
    gate.release();
    for ask in asks.into_iter().chain([again]) {
        assert_eq!(
            runtime.block_on(ask).expect("joined"),
            None,
            "a share that is not there"
        );
    }
}

/// Two folders whose names differ only in case are two reads: one stuck does not hold the
/// other's completion.
#[test]
fn folders_that_differ_only_in_case_are_read_apart() {
    // WSL's folders, and an NTFS folder made case sensitive, can hold `Src` beside `src`.
    let temp = crate::support::data_dir();
    std::fs::create_dir_all(temp.path().join("Src").join("Alpha")).expect("a folder");
    let built = core_in(temp.path());
    let core = built.core;
    let root = temp.path().display().to_string();
    let gate = flashrail_core::platform::ReadGate::only(&format!(r"{root}\src\"));
    built.platform.hold_reads(gate.clone());
    let runtime = core.threads.handle();
    let stuck = runtime.spawn(search::complete_path_off_the_workers(
        core,
        format!(r"{root}\src\Al"),
    ));
    wait_for("the stuck read begins", || gate.begun().len() == 1);
    let (done, answered) = std::sync::mpsc::channel();
    runtime.spawn(async move {
        let _ =
            done.send(search::complete_path_off_the_workers(core, format!(r"{root}\Src\Al")).await);
    });
    // The stuck read is let go only after this answers, so a completion that waits on it never
    // answers; the 20 s only turns that hang into a failure.
    let completed = answered
        .recv_timeout(Duration::from_secs(20))
        .expect("a folder spelled in another case waited on this one's read");
    assert!(
        completed
            .as_deref()
            .is_some_and(|text| text.ends_with(r"Alpha\")),
        "{completed:?}"
    );
    gate.release();
    let _ = runtime.block_on(stuck);
}

/// A folder read that answers after a long wait (a share waking its disks) completes the path:
/// nothing gives up on it.
#[test]
fn a_slow_completion_is_applied() {
    let temp = crate::support::data_dir();
    std::fs::create_dir_all(temp.path().join("Documents")).expect("a folder");
    let built = core_in(temp.path());
    let core = built.core;
    let gate = flashrail_core::platform::ReadGate::new();
    built.platform.hold_reads(gate.clone());
    let runtime = core.threads.handle();
    let typed = format!(r"{}\Do", temp.path().display());
    let ask = runtime.spawn(search::complete_path_off_the_workers(core, typed));
    wait_for("the read begins", || gate.begun().len() == 1);
    std::thread::sleep(Duration::from_millis(300));
    gate.release();
    assert_eq!(
        runtime.block_on(ask).expect("joined"),
        Some(format!(r"{}\Documents\", temp.path().display()))
    );
}

/// A quit while a read of a share is stuck returns at once and leaves no worker, whichever
/// entry point asked.
#[test]
fn a_quit_does_not_wait_on_a_stuck_read() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let gate = flashrail_core::platform::ReadGate::shares();
    built.platform.hold_reads(gate.clone());
    let runtime = core.threads.handle();
    let tab = runtime.spawn(search::complete_path_off_the_workers(
        core,
        r"\\nas\share\Do".into(),
    ));
    let look = runtime.spawn(search::file_preview(
        core,
        r"\\nas\share\notes.txt".into(),
        0,
    ));
    wait_for("both reads begin", || gate.begun().len() == 2);
    // A quit that waited on a stuck read would hold until its own deadline (`SHUTDOWN_BOUND`)
    // and then leave the thread that waits on the read: a worker left behind is how it shows.
    let report = core.shutdown();
    assert_eq!(report.workers_left, 0, "a worker was left behind");
    gate.release();
    drop((tab, look));
}

/// File search switched off has nothing missing and nothing to start; the first scan is building.
#[test]
fn file_search_missing() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    quiet(&built, |prefs| prefs.files.enabled = false);
    let runtime = core.threads.handle();

    assert_eq!(
        runtime.block_on(search::file_search_missing(core)),
        Ok(None)
    );
    assert_eq!(
        runtime.block_on(search::start_file_search(core)),
        Ok("File search is already working.".to_string())
    );
    assert!(
        !built
            .platform
            .calls()
            .iter()
            .any(|call| matches!(call, PlatformCall::Open { .. })),
        "nothing was started"
    );
}

#[test]
fn start_file_search() {
    file_search_missing();
}

#[test]
fn index_building() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    assert!(
        search::index_building(built.core),
        "a core that has read nothing is still reading"
    );
}

/// Turning Flashrail's own index on, as the row offered when it indexes no folders does, saves
/// it on and watches the folders it walks; switched off again, nothing is watched.
#[test]
fn turning_the_index_on_watches_its_folders() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let root = temp.path().join("indexed");
    std::fs::create_dir_all(&root).expect("a folder");
    quiet(&built, |prefs| {
        prefs.files.enabled = true;
        prefs.files.index = false;
        prefs.files.roots = vec![root.to_string_lossy().into_owned()];
    });
    let runtime = core.threads.handle();

    assert_eq!(
        runtime.block_on(search::turn_the_index_on(core)),
        Ok("Reading your files. This happens once.".to_string())
    );
    let on_disk = flashrail_core::preferences::Preferences::load(
        &flashrail_core::preferences::path(temp.path()),
    )
    .files;
    assert!(
        on_disk.enabled && on_disk.index,
        "the index was not saved on"
    );
    assert!(
        core.file_index.is_indexing_enabled(),
        "turning the index on did not enable file_index"
    );

    quiet(&built, |prefs| prefs.files.index = false);
    assert!(
        !core.file_index.is_indexing_enabled(),
        "the index switched off still reports indexing enabled"
    );
}

/// The drives are this machine's, and fixed drives read as indexed when `files.index` is on.
#[test]
fn list_drives() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let root = temp.path().to_string_lossy().into_owned();
    quiet(&built, |prefs| {
        prefs.files.roots = vec![root.clone()];
        prefs.files.index = true;
    });

    let drives = core
        .threads
        .handle()
        .block_on(search::list_drives(core))
        .expect("read");
    let letter = root[..2].to_uppercase();
    assert!(
        drives
            .iter()
            .any(|drive| drive.root.to_uppercase().starts_with(&letter)),
        "the drive the data folder is on: {drives:?}"
    );
}

/// A folder named is saved, walked and watched; named again off, it goes and indexing stops.
#[test]
fn index_folder() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    quiet(&built, |prefs| prefs.files.roots.clear());
    let folder = temp.path().join("papers");
    std::fs::create_dir_all(&folder).expect("a folder");
    std::fs::write(folder.join("tax-2026.pdf"), b"x").expect("a file in it");
    let path = folder.to_string_lossy().into_owned();
    let runtime = core.threads.handle();
    let on_disk = || {
        flashrail_core::preferences::Preferences::load(&flashrail_core::preferences::path(
            temp.path(),
        ))
        .files
    };

    assert_eq!(
        runtime.block_on(search::index_folder(core, path.clone(), true)),
        Ok(vec![path.clone()])
    );
    assert_eq!(on_disk().roots, vec![path.clone()]);
    assert!(on_disk().index);
    assert_eq!(
        core.file_index.wanted_scope().roots,
        vec![folder.clone()],
        "the new folder scope did not reach file_index"
    );

    assert_eq!(
        runtime.block_on(search::index_folder(core, path, false)),
        Ok(Vec::new())
    );
    assert!(on_disk().roots.is_empty());
    assert_eq!(
        runtime.block_on(search::index_folder(core, "  ".into(), true)),
        Err("No folder given.".to_string())
    );
}

/// A file is opened through the platform; a path that is not there is refused before it.
#[test]
fn open_path() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let file = temp.path().join("notes.txt");
    std::fs::write(&file, b"x").expect("a file");
    let file = file.to_string_lossy().into_owned();
    let runtime = core.threads.handle();

    assert_eq!(
        runtime.block_on(search::open_path(core, file.clone())),
        Ok(())
    );
    assert!(runtime
        .block_on(search::open_path(
            core,
            temp.path().join("gone.txt").to_string_lossy().into_owned()
        ))
        .is_err());
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open {
            target: file,
            with: None
        }]
    );
}

/// A launcher row as the index holds one.
fn row(id: &str, title: &str) -> flashrail_core::registry::CommandRecord {
    serde_json::from_value(serde_json::json!({
        "id": id,
        "extension": "test",
        "extensionTitle": "Test",
        "command": id,
        "title": title,
        "mode": "builtin",
        "entrypoint": id,
    }))
    .expect("a command record")
}

/// The ids and titles of a list of results, in order.
fn titles(found: &[flashrail_core::registry::SearchResult]) -> Vec<(&str, &str)> {
    found
        .iter()
        .map(|one| (one.id.as_str(), one.title.as_str()))
        .collect()
}

/// Ranks the core's index with its aliases; a sum answers first; a switch says how it is set;
/// extensions behind lead the empty query.
#[test]
fn search_commands() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    runtime.block_on(flashrail_core::adopt_commands(
        core,
        vec![
            row("test:ledger", "Quillwort Ledger"),
            row("flashrail:private-mode", "Private Mode"),
        ],
        Some(flashrail_core::registry::Aliases::new(&[
            flashrail_core::registry::Alias {
                alias: "ql".into(),
                command: "test:ledger".into(),
            },
        ])),
    ));

    let found = runtime
        .block_on(search::search_commands(core, "quillwort".into()))
        .expect("searched");
    assert_eq!(titles(&found)[0], ("test:ledger", "Quillwort Ledger"));
    assert_eq!(found[0].alias.as_deref(), Some("ql"));

    let sum = runtime
        .block_on(search::search_commands(core, "2+3".into()))
        .expect("searched");
    assert_eq!(
        (sum[0].id.as_str(), sum[0].title.as_str()),
        ("flashrail:answer", "5")
    );

    core.privacy.set(true);
    let switch = runtime
        .block_on(search::search_commands(core, "private mode".into()))
        .expect("searched");
    let private = switch
        .iter()
        .find(|one| one.id == "flashrail:private-mode")
        .expect("the private mode row");
    assert_eq!(private.toggle, Some(true));

    core.extension_updates.record(
        temp.path(),
        vec![flashrail_core::store::updates::Behind {
            extension: "hacker-news".into(),
            listing: "hacker-news".into(),
            author: "someone".into(),
            folder: "extensions/hacker-news".into(),
            title: "Hacker News".into(),
            from: "1".into(),
            to: "2".into(),
        }],
        1,
    );
    let root = runtime
        .block_on(search::search_commands(core, String::new()))
        .expect("searched");
    assert_eq!(
        (
            root[0].id.as_str(),
            root[0].title.as_str(),
            root[0].subtitle.as_str()
        ),
        (
            "flashrail:extensions-behind",
            "Update 1 extension",
            "Hacker News"
        )
    );
}

/// Private mode answers how it is set; an id that is no switch answers nothing.
#[test]
fn system_states() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let ids = vec![
        "flashrail:private-mode".to_string(),
        "test:ledger".to_string(),
    ];

    core.privacy.set(true);
    assert_eq!(
        runtime.block_on(search::system_states(core, ids.clone())),
        Ok(vec![Some(true), None])
    );
    core.privacy.set(false);
    assert_eq!(
        runtime.block_on(search::system_states(core, ids)),
        Ok(vec![Some(false), None])
    );
}

/// Runs `ask` with the reading `seed` puts in the cache first, again if the reading aged out first.
fn seeded<T>(mut seed: impl FnMut(), mut ask: impl FnMut() -> Option<T>) -> T {
    for _ in 0..5 {
        seed();
        if let Some(answer) = ask() {
            return answer;
        }
    }
    panic!("the seeded reading never reached the command");
}

/// The programs playing sound come out of the core's reading: all of them for nothing typed,
/// ranked for a query.
#[test]
fn search_app_volume() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let session = |id: &str, name: &str| flashrail_core::app_volume::Session {
        id: id.into(),
        name: name.into(),
        volume: 0.5,
        muted: false,
        path: String::new(),
    };
    let playing = vec![
        session("a", "Quillwort Radio"),
        session("b", "Bramble Player"),
    ];
    let seed = || {
        core.fresh_volume.get(|| playing.clone());
    };

    let all = seeded(seed, || {
        let found = runtime
            .block_on(search::search_app_volume(core, String::new()))
            .ok()?;
        (found.len() == 2).then_some(found)
    });
    assert_eq!(
        titles(&all),
        vec![
            ("audio-session:a", "Quillwort Radio"),
            ("audio-session:b", "Bramble Player")
        ]
    );
    let one = seeded(seed, || {
        let found = runtime
            .block_on(search::search_app_volume(core, "bramble".into()))
            .ok()?;
        (!found.is_empty()).then_some(found)
    });
    assert_eq!(titles(&one), vec![("audio-session:b", "Bramble Player")]);
}

/// What is running comes out of the core's reading, the processes Windows needs left out.
#[test]
fn search_processes() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let process = |pid: u32, name: &str| flashrail_core::processes::Process {
        pid,
        name: name.into(),
        path: None,
        bytes: 1,
        visible: true,
    };
    let running = vec![
        process(41, "quillwort.exe"),
        process(42, "svchost.exe"),
        process(43, "bramble.exe"),
    ];
    let seed = || {
        core.fresh_processes.get(|| running.clone());
    };

    let all = seeded(seed, || {
        let found = runtime
            .block_on(search::search_processes(core, String::new()))
            .ok()?;
        (found.len() == 2).then_some(found)
    });
    assert_eq!(
        titles(&all),
        vec![
            ("process:41", "quillwort.exe"),
            ("process:43", "bramble.exe")
        ]
    );
    let one = seeded(seed, || {
        let found = runtime
            .block_on(search::search_processes(core, "bramble".into()))
            .ok()?;
        (!found.is_empty()).then_some(found)
    });
    assert_eq!(titles(&one), vec![("process:43", "bramble.exe")]);
}

/// The controls are read from the window in front before the summon, through the platform.
#[test]
fn search_controls() {
    use flashrail_core::controls::{Control, Kind};
    use flashrail_core::platform::WindowControls;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    assert_eq!(
        runtime
            .block_on(search::search_controls(core, String::new()))
            .map(|found| found.len()),
        Err("nothing was in front when Flashrail opened".to_string())
    );

    let control = |name: &str, key: &str| Control {
        window: 4242,
        name: name.into(),
        kind: Kind::Button,
        key: key.into(),
    };
    built.platform.set_in_front(
        4242,
        Ok(WindowControls {
            controls: vec![control("Save", "k1"), control("Cancel", "k2")],
            app: "Editor".into(),
            app_path: String::new(),
        }),
    );
    let all = runtime
        .block_on(search::search_controls(core, String::new()))
        .expect("read");
    assert_eq!(
        titles(&all),
        vec![("control:4242:k1", "Save"), ("control:4242:k2", "Cancel")]
    );
    assert_eq!(
        (all[0].subtitle.as_str(), all[0].extension_title.as_str()),
        ("Button", "Editor")
    );
    let one = runtime
        .block_on(search::search_controls(core, "canc".into()))
        .expect("read");
    assert_eq!(titles(&one), vec![("control:4242:k2", "Cancel")]);
    assert_eq!(
        built.platform.calls(),
        vec![
            PlatformCall::WindowControls(4242),
            PlatformCall::WindowControls(4242)
        ]
    );

    built
        .platform
        .set_in_front(7, Err("that window closed while it was being read".into()));
    assert_eq!(
        runtime
            .block_on(search::search_controls(core, String::new()))
            .map(|found| found.len()),
        Err("that window closed while it was being read".to_string())
    );
}

/// A window whose read never answers holds a controls search as long as a press would wait and
/// no longer, says so, and is read once however many keystrokes ask while it is out; once it
/// answers, the next search reads it again (L1FIX7 M10: each keystroke waited on its own read,
/// without a bound).
#[test]
fn a_controls_search_waits_on_a_window_that_stopped_answering_as_a_press_does() {
    use flashrail_core::controls::{Control, Kind, NOT_ANSWERING, PRESS_WAIT};
    use flashrail_core::platform::{ReadGate, WindowControls};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    built.platform.set_in_front(
        4242,
        Ok(WindowControls {
            controls: vec![Control {
                window: 4242,
                name: "Save".into(),
                kind: Kind::Button,
                key: "k1".into(),
            }],
            app: "Editor".into(),
            app_path: String::new(),
        }),
    );
    let gate = ReadGate::only("controls of 4242");
    built.platform.hold_reads(gate.clone());
    for keystroke in ["", "s"] {
        let asked = std::time::Instant::now();
        let answer = runtime
            .block_on(search::search_controls(core, keystroke.into()))
            .map(|found| found.len());
        let took = asked.elapsed();
        assert_eq!(
            answer,
            Err(NOT_ANSWERING.to_string()),
            "keystroke {keystroke:?}"
        );
        // The held read lets go at 60 s: an answer before 30 s was the search's own wait.
        assert!(
            took >= PRESS_WAIT && took < Duration::from_secs(30),
            "keystroke {keystroke:?} waited {took:?}, against a press's {PRESS_WAIT:?}"
        );
    }
    assert_eq!(
        gate.begun(),
        ["controls of 4242"],
        "a second keystroke started a second read of a window already being read"
    );
    gate.release();
    let until = std::time::Instant::now() + Duration::from_secs(20);
    while core.control_reads.in_flight() > 0 {
        assert!(
            std::time::Instant::now() < until,
            "the read let go did not end"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        runtime
            .block_on(search::search_controls(core, String::new()))
            .map(|found| found.len()),
        Ok(1)
    );
}

/// The desktop's windows, front first for nothing typed, ranked for a query.
#[test]
fn search_windows() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    let all = runtime
        .block_on(search::search_windows(core, String::new()))
        .expect("read");
    assert!(all.len() <= flashrail_core::registry::SEARCH_LIMIT);
    assert!(
        all.iter().all(|one| one.mode == "window"),
        "{:?}",
        titles(&all)
    );
    assert_eq!(
        runtime
            .block_on(search::search_windows(
                core,
                "zq no window is called this xq".into()
            ))
            .map(|found| found.len()),
        Ok(0)
    );
}

/// Emoji are found by name and wear the tone the preferences name; offered inline, only a few.
#[test]
fn search_emoji() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    let found = runtime
        .block_on(search::search_emoji(core, "party popper".into(), None))
        .expect("searched");
    assert_eq!(
        (found[0].title.as_str(), found[0].entrypoint.as_str()),
        ("party popper", "\u{1F389}")
    );
    let inline = runtime
        .block_on(search::search_emoji(
            core,
            "party popper".into(),
            Some(true),
        ))
        .expect("searched");
    assert!(!inline.is_empty() && inline.len() <= 4, "{}", inline.len());

    quiet(&built, |prefs| {
        prefs.emoji.tone = flashrail_core::emoji::Tone::Dark
    });
    let waving = runtime
        .block_on(search::search_emoji(core, "waving hand".into(), None))
        .expect("searched");
    assert_eq!(waving[0].entrypoint, "\u{1F44B}\u{1F3FF}");
}

/// A file in an indexed folder is found by name; browsers switched off read nothing.
#[test]
fn search_elsewhere() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let folder = temp.path().join("papers");
    std::fs::create_dir_all(&folder).expect("a folder");
    let file = folder.join("quillwort-ledger.txt");
    std::fs::write(&file, b"x").expect("a file in it");
    let folder = folder.to_string_lossy().into_owned();
    let file = file.to_string_lossy().into_owned();
    quiet(&built, |prefs| {
        prefs.files.roots.clear();
        prefs.files.enabled = true;
        prefs.files.only_in = vec![folder.clone()];
        prefs.browsers.enabled = false;
        prefs.browsers.tabs = false;
    });
    let runtime = core.threads.handle();
    runtime
        .block_on(search::index_folder(core, folder.clone(), true))
        .expect("indexed");
    core.file_index
        .set_test_rows(vec![flashrail_core::files::FileHit {
            name: "quillwort-ledger.txt".to_string(),
            path: file.clone(),
            is_dir: false,
            snippet: None,
            demoted: false,
        }]);

    // The files are handed back on their own as well, the same files (CB2B M4).
    let early: std::sync::Arc<std::sync::Mutex<Option<Vec<String>>>> = Default::default();
    let handed = std::sync::Arc::clone(&early);
    let first = Box::new(move |hits: Vec<flashrail_core::files::FileHit>| {
        *handed.lock().expect("handed") = Some(hits.into_iter().map(|hit| hit.path).collect());
    });
    let found = runtime
        .block_on(search::search_elsewhere(
            core,
            "quillwort".into(),
            Some(first),
            None,
        ))
        .expect("searched");
    assert_eq!(
        early.lock().expect("handed").clone(),
        Some(found.files.iter().map(|hit| hit.path.clone()).collect()),
        "the files were not handed back on their own"
    );
    assert_eq!(
        found.files.first().map(|hit| hit.path.as_str()),
        Some(file.as_str())
    );
    assert_eq!(
        found
            .files
            .iter()
            .filter(|hit| hit.path.eq_ignore_ascii_case(&file))
            .count(),
        1
    );
    assert!(found.pages.is_empty() && found.tabs.is_empty());

    // With the page search held (the browsers' lane busy with another making), the files are
    // handed back while it still waits (CB3 M10). The search is overtaken before the lane is let
    // go, so the held page search reads no browser of this PC's.
    quiet(&built, |prefs| {
        prefs.browsers.enabled = true;
        prefs.browsers.history = true;
        prefs.browsers.tabs = false;
    });
    let (busy, held) = std::sync::mpsc::channel::<()>();
    let (go, release) = std::sync::mpsc::channel::<()>();
    let lane = runtime.spawn(core.threads.lanes.browsers.run_if(
        || true,
        move || {
            let _ = busy.send(());
            let _ = release.recv_timeout(Duration::from_secs(30));
        },
    ));
    held.recv_timeout(Duration::from_secs(10))
        .expect("the lane held");
    let (handed, early) = std::sync::mpsc::channel::<usize>();
    let first = Box::new(move |hits: Vec<flashrail_core::files::FileHit>| {
        let _ = handed.send(hits.len());
    });
    let search = runtime.spawn(search::search_elsewhere(
        core,
        "quillwort".into(),
        Some(first),
        None,
    ));
    let files = early.recv_timeout(Duration::from_secs(10));
    let waiting = !search.is_finished();
    core.searching.begin();
    let _ = go.send(());
    let found = runtime.block_on(search).expect("ran").expect("searched");
    runtime.block_on(lane).expect("the lane's job");
    assert_eq!(
        files,
        Ok(1),
        "the files were not handed back while the pages waited"
    );
    assert!(waiting, "the pages answered before the lane was let go");
    assert!(found.pages.is_empty());

    // With the pages apart (D250), the answer, files and tabs, comes while the page search still
    // waits for the lane, and the pages come on their own once it is let go. Overtaken before
    // that, the held page search reads no browser of this PC's.
    let (busy, held) = std::sync::mpsc::channel::<()>();
    let (go, release) = std::sync::mpsc::channel::<()>();
    let lane = runtime.spawn(core.threads.lanes.browsers.run_if(
        || true,
        move || {
            let _ = busy.send(());
            let _ = release.recv_timeout(Duration::from_secs(30));
        },
    ));
    held.recv_timeout(Duration::from_secs(10))
        .expect("the lane held");
    let (apart, pages) = std::sync::mpsc::channel::<bool>();
    let answer = runtime.block_on(async {
        tokio::time::timeout(
            Duration::from_secs(3),
            search::search_elsewhere(
                core,
                "quillwort".into(),
                None,
                Some(Box::new(move |found| {
                    let _ = apart.send(found.is_ok());
                })),
            ),
        )
        .await
    });
    let pages_early = pages.try_recv().is_ok();
    core.searching.begin();
    let _ = go.send(());
    let answer = answer
        .expect("the files and tabs waited for the pages")
        .expect("searched");
    runtime.block_on(lane).expect("the lane's job");
    assert_eq!(answer.files.len(), 1);
    assert!(
        !pages_early,
        "the pages answered before the lane was let go"
    );
    assert_eq!(
        pages.recv_timeout(Duration::from_secs(10)),
        Ok(true),
        "the pages never came on their own"
    );
}
