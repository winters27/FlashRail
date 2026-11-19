//! `commands::search`: what the launcher and the settings window ask the core outside a search.

use std::time::Duration;

use sill_core::commands::search as search;
use sill_core::platform::PlatformCall;

use crate::support::{core_in, Built};

fn quiet(built: &Built, change: impl FnOnce(&mut sill_core::preferences::Preferences)) {
    let core = built.core;
    let runtime = core.threads.handle();
    let mut prefs = runtime.block_on(async { core.prefs.inner.lock().await.clone() });
    // Every hotkey off, so the save installs no keyboard hook in this binary.
    prefs.hotkey.summon.clear();
    prefs.hotkey.switcher.clear();
    prefs.hotkey.capture.clear();
    prefs.hotkey.capture_screen.clear();
    change(&mut prefs);
    runtime
        .block_on(sill_core::commands::settings::set_preferences(core, prefs))
        .expect("saved");
}

/// No picture for an id that is no window, and none at all in private mode.
#[test]
fn window_preview() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();

    assert_eq!(runtime.block_on(search::window_preview(core, "not a window".into())), Ok(None));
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

    let look = runtime
        .block_on(search::file_preview(core, path.clone()))
        .expect("the look ran")
        .expect("a text file has a look");
    assert_eq!((look.kind, look.body.as_str()), ("text", "milk\neggs\n"));

    std::fs::write(&file, "bread\n").expect("the file changes");
    let kept = runtime.block_on(search::file_preview(core, path.clone())).expect("ran");
    assert_eq!(kept.map(|look| look.body).as_deref(), Some("milk\neggs\n"), "kept until forgotten");
    search::forget_file_previews(core);
    let fresh = runtime.block_on(search::file_preview(core, path)).expect("ran");
    assert_eq!(fresh.map(|look| look.body).as_deref(), Some("bread\n"));
}

/// What the page measured lands in the core's timings; an unknown name is refused.
#[test]
fn painted() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(search::painted(core, "keystrokeAnswered".into(), vec![1_000, 3_000]), Ok(()));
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
    assert!(report.summons.is_empty(), "no summon was in flight to finish");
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

/// The answers that need nothing of the core read the machine and Sill's own tables.
#[test]
fn list_monitors() {
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    assert!(!runtime.block_on(search::list_monitors()).expect("read").is_empty());
    let engines = runtime.block_on(search::search_engines()).expect("read");
    assert_eq!(engines.len(), sill_core::websearch::ENGINES.len());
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
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    let found = runtime.block_on(search::default_browser()).expect("read");
    assert!(found.is_none_or(|path| path.to_lowercase().ends_with(".exe")));
}

#[test]
fn search_engines() {
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
    assert!(runtime
        .block_on(search::search_engines())
        .expect("read")
        .iter()
        .any(|engine| engine.url.contains("{query}")));
}

#[test]
fn browser_profiles() {
    let runtime = tokio::runtime::Builder::new_current_thread().build().expect("a runtime");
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

/// File search switched off has nothing missing and nothing to start; the first scan is building.
#[test]
fn file_search_missing() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    quiet(&built, |prefs| prefs.files.enabled = false);
    let runtime = core.threads.handle();

    assert_eq!(runtime.block_on(search::file_search_missing(core)), Ok(None));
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
    assert!(search::index_building(built.core), "a core that has read nothing is still reading");
}

/// Everything is started through the platform when it is installed, and refused when it is not.
#[test]
fn start_everything() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let answer = core.threads.handle().block_on(search::start_everything(core));
    match sill_core::files::EVERYTHING
        .iter()
        .find(|path| std::path::Path::new(path).is_file())
    {
        Some(program) => {
            assert_eq!(answer, Ok("Starting whole drive search.".to_string()));
            assert_eq!(
                built.platform.calls(),
                vec![PlatformCall::Open {
                    target: program.to_string(),
                    with: None
                }]
            );
        }
        None => {
            assert_eq!(answer, Err("Cannot find it to start.".to_string()));
            assert!(built.platform.calls().is_empty());
        }
    }
}

/// The drives are this machine's, and the one a named root is on reads as indexed.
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

    let drives = core.threads.handle().block_on(search::list_drives(core)).expect("read");
    let letter = root[..2].to_uppercase();
    assert!(
        drives.iter().any(|drive| drive.root.to_uppercase().starts_with(&letter)),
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
        sill_core::preferences::Preferences::load(&sill_core::preferences::path(temp.path())).files
    };

    assert_eq!(
        runtime.block_on(search::index_folder(core, path.clone(), true)),
        Ok(vec![path.clone()])
    );
    assert_eq!(on_disk().roots, vec![path.clone()]);
    assert!(on_disk().index);
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while core.catalog.indexed() == 0 {
        assert!(std::time::Instant::now() < deadline, "the folder was never walked");
        std::thread::sleep(Duration::from_millis(20));
    }

    assert_eq!(runtime.block_on(search::index_folder(core, path, false)), Ok(Vec::new()));
    assert!(!on_disk().index, "no folders is no index");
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

    assert_eq!(runtime.block_on(search::open_path(core, file.clone())), Ok(()));
    assert!(runtime
        .block_on(search::open_path(core, temp.path().join("gone.txt").to_string_lossy().into_owned()))
        .is_err());
    assert_eq!(
        built.platform.calls(),
        vec![PlatformCall::Open { target: file, with: None }]
    );
}
