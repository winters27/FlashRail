//! F1.6 integration tests: native `flashrail-index` wired into `flashrail-core`,
//! shared `MemoryState`, legacy cleanup, LOCK busy handling, D332 scope plumbing,
//! AI `find_files`, move destinations, Recent filtering, and whole-machine drive toggles.

use std::sync::Arc;
use std::time::{Duration, Instant};

use flashrail_core::catalog::MatchOptions;
use flashrail_core::core::{Config, Core};
use flashrail_core::file_index::{build_engine_scope, FileIndex};
use flashrail_core::files::{FileHit, Missing};
use flashrail_core::paths::{Install, Paths};
use flashrail_core::platform::{FakePlatform, MemoryStatus};
use flashrail_core::preferences::FileSearch;
use flashrail_core::presenter::FakeShell;
use flashrail_core::startup::{FakeStartup, StartupCall};

fn make_core(dir: &std::path::Path) -> (&'static Core, Arc<FakePlatform>, Arc<FakeStartup>) {
    let paths = Paths::new(
        dir.to_path_buf(),
        Install::Development,
        dir,
        &flashrail_core::paths::workspace_root(),
    );
    let startup = Arc::new(FakeStartup::new());
    let platform = Arc::new(FakePlatform::new());
    let shell = Arc::new(FakeShell::new());
    let core = Core::build(
        Config {
            paths,
            startup: startup.clone(),
        },
        shell,
        platform.clone(),
    )
    .expect("core builds on fakes");
    (core, platform, startup)
}

/// One shared `MemoryState` between `Core`, `resources::after_a_hide`, and `flashrail-index`,
/// stepping monotonically across `Calm -> Pressure -> Critical -> Pressure -> Calm` (F1.6 C3).
#[test]
fn memory_state_is_one_reading() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, platform, _) = make_core(dir.path());

    platform.set_memory(Some(MemoryStatus::EASY));
    flashrail_core::resources::after_a_hide(core);
    assert_eq!(
        core.memory.state(),
        flashrail_index::engine::memory::State::Calm
    );

    platform.set_memory(Some(MemoryStatus::TIGHT));
    flashrail_core::resources::after_a_hide(core);
    assert_eq!(
        core.memory.state(),
        flashrail_index::engine::memory::State::Pressure
    );

    platform.set_memory(Some(MemoryStatus::CRITICAL));
    flashrail_core::resources::after_a_hide(core);
    assert_eq!(
        core.memory.state(),
        flashrail_index::engine::memory::State::Critical
    );

    // None reading bails early without mutating state (Round 2 m4).
    platform.set_memory(None);
    flashrail_core::resources::after_a_hide(core);
    assert_eq!(
        core.memory.state(),
        flashrail_index::engine::memory::State::Critical
    );

    // Recovering via EASY steps Critical -> Pressure -> Calm under Windows hysteresis rules.
    platform.set_memory(Some(MemoryStatus::EASY));
    flashrail_core::resources::after_a_hide(core);
    assert_eq!(
        core.memory.state(),
        flashrail_index::engine::memory::State::Pressure
    );
    flashrail_core::resources::after_a_hide(core);
    assert_eq!(
        core.memory.state(),
        flashrail_index::engine::memory::State::Calm
    );

    core.shutdown();
}

/// Legacy `file-index.bin` and `file-index.writing` are both deleted on migration.
#[test]
fn migration_deletes_both_old_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let bin = dir.path().join("file-index.bin");
    let writing = dir.path().join("file-index.writing");
    std::fs::write(&bin, b"old-bin").expect("write bin");
    std::fs::write(&writing, b"old-writing").expect("write writing");

    FileIndex::remove_legacy_files(dir.path());

    assert!(!bin.exists(), "file-index.bin was not deleted");
    assert!(!writing.exists(), "file-index.writing was not deleted");
}

/// Building a core (and even starting it under `FakeStartup`) starts zero `flashrail-index`
/// threads and never crawls the host machine (F1.6 Round 2 M3).
#[test]
fn test_cores_never_crawl_the_machine() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, _, startup) = make_core(dir.path());

    assert!(
        !core.file_index.is_started(),
        "Core::build must not start file_index"
    );
    assert!(
        !dir.path().join("file-index").exists(),
        "Core::build must not create file-index dir"
    );

    assert!(core.start());
    let deadline = Instant::now() + Duration::from_secs(5);
    while !startup
        .calls()
        .iter()
        .any(|c| matches!(c, StartupCall::IndexFiles(_)))
    {
        assert!(
            Instant::now() < deadline,
            "startup reads never reached index_files"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        !core.file_index.is_started(),
        "FakeStartup must record IndexFiles without spawning flashrail-index threads"
    );
    core.shutdown();
}

/// Holding `<data_dir>/file-index/LOCK` causes `FileIndex::start` to surface `Missing::Busy`
/// and report the `file-index-busy` trouble instead of racing another FlashRail process.
#[test]
#[cfg(windows)]
fn index_busy_when_lock_held() {
    use flashrail_index::platform::windows::store::WinStorage;
    use flashrail_index::platform::Storage;

    let dir = tempfile::tempdir().expect("tempdir");
    let idx_dir = dir.path().join("file-index");
    let mut holder = WinStorage::open(&idx_dir).expect("open holder storage");
    holder.lock(1).expect("acquire real LOCK");

    let (core, _, _) = make_core(dir.path());
    let mut settings = FileSearch::default();
    settings.index = false;
    core.file_index.start(core, 1, settings);

    let deadline = Instant::now() + Duration::from_secs(5);
    while !core.file_index.is_busy_locked() {
        assert!(
            Instant::now() < deadline,
            "file_index did not observe LOCK contention"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let missing = core
        .threads
        .handle()
        .block_on(flashrail_core::commands::search::file_search_missing(core))
        .expect("missing check");
    assert_eq!(missing, Some(Missing::Busy));
    assert!(
        core.status.all().iter().any(|t| t.id == "file-index-busy"),
        "LOCK contention must raise file-index-busy status trouble"
    );

    core.shutdown();
    drop(holder);
}

/// `FileIndex::search` genuinely executes on the dedicated `flashrail-index-search` OS thread
/// (off Tokio workers) against a real pinned NTFS `Engine` + `WinMapReader`, honoring `only_in`,
/// `match_case`, `match_path`, and `regex` (F1.6 M9).
#[test]
#[cfg(windows)]
fn search_runs_off_the_workers() {
    use flashrail_index::engine::follow::{Engine, Inputs, Woke};
    use flashrail_index::engine::index::Bounds;
    use flashrail_index::engine::index::Scope;
    use flashrail_index::platform::windows::runtime::WinPlatform;
    use flashrail_index::platform::SourceKind;

    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().join("tree");
    let alpha = root.join("alpha");
    let beta = root.join("beta");
    let reports_dir = root.join("Reports");
    std::fs::create_dir_all(&alpha).expect("alpha");
    std::fs::create_dir_all(&beta).expect("beta");
    std::fs::create_dir_all(&reports_dir).expect("Reports");
    std::fs::write(alpha.join("Report.rs"), b"fn main() {}").expect("Report.rs");
    std::fs::write(beta.join("report.txt"), b"hello").expect("report.txt");

    let (core, _, _) = make_core(dir.path());
    let index_dir = dir.path().join("pinned-store");
    let (mut plat, _unit) =
        WinPlatform::open_pinned(&index_dir, 1, &root, SourceKind::Watch).expect("open_pinned");
    let root_str = root.to_string_lossy().into_owned();
    let scope = Scope {
        roots: vec![root_str],
        implicit: Vec::new(),
        excluded: Vec::new(),
        drop_system: false,
        noise_version: 1,
        defaults_version: 1,
    };
    let mut engine = Engine::open_with_memory(
        &mut plat,
        std::process::id(),
        scope,
        Inputs::default(),
        Bounds::FULL,
        Arc::clone(&core.memory),
    )
    .expect("open pinned engine");
    for _ in 0..64 {
        if engine.wake(&mut plat) == Woke::Idle && engine.settled() {
            break;
        }
    }
    assert!(engine.settled(), "pinned engine must settle");

    core.file_index
        .attach_searcher_for_test(core, engine.search(), plat.storage.map_reader());

    let seen_thread = Arc::new(std::sync::Mutex::new(None::<String>));
    let capture = Arc::clone(&seen_thread);
    let stop: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || {
        let mut slot = capture.lock().unwrap();
        if slot.is_none() {
            *slot = std::thread::current().name().map(str::to_string);
        }
        false
    });

    let rt = core.threads.handle();
    let alpha_str = alpha.to_string_lossy().into_owned();
    let case_hits = rt.block_on(core.file_index.search(
        "Report".into(),
        vec![alpha_str],
        10,
        MatchOptions {
            match_path: false,
            match_case: true,
            regex: false,
        },
        Arc::clone(&stop),
    ));
    assert_eq!(
        case_hits.len(),
        1,
        "expected only alpha\\Report.rs: {case_hits:?}"
    );
    assert!(case_hits[0].path.ends_with(r"\alpha\Report.rs"));
    assert_eq!(
        seen_thread.lock().unwrap().as_deref(),
        Some("flashrail-index-search"),
        "FileIndex::search must execute on the dedicated flashrail-index-search thread, not Tokio workers"
    );

    let regex_hits = rt.block_on(core.file_index.search(
        r"alpha\\Report\.rs$".into(),
        Vec::new(),
        10,
        MatchOptions {
            match_path: true,
            match_case: false,
            regex: true,
        },
        stop,
    ));
    assert_eq!(regex_hits.len(), 1, "expected regex hit: {regex_hits:?}");
    assert!(regex_hits[0].path.ends_with(r"\alpha\Report.rs"));

    core.shutdown();
    drop(engine);
    drop(plat);
}

/// AI `find_files` and move `search_destinations` both read FlashRail's native file index.
#[test]
fn find_files_and_search_destinations_use_native_index() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, _, _) = make_core(dir.path());
    core.file_index.set_test_rows(vec![
        FileHit {
            name: "invoice-2026.pdf".into(),
            path: r"C:\Users\me\Documents\invoice-2026.pdf".into(),
            is_dir: false,
            snippet: None,
            demoted: false,
        },
        FileHit {
            name: "Invoices".into(),
            path: r"C:\Users\me\Documents\Invoices".into(),
            is_dir: true,
            snippet: None,
            demoted: false,
        },
    ]);

    let rt = core.threads.handle();
    let ai_out = rt.block_on(flashrail_core::ai::tools::run(
        core,
        "find_files",
        &serde_json::json!({ "query": "invoice" }),
    ));
    assert_eq!(ai_out["found"], 2, "find_files answer: {ai_out}");

    let dests = rt
        .block_on(flashrail_core::commands::launch::search_destinations(
            core,
            "Invoices".into(),
            r"C:\Users\me\Desktop\draft.pdf".into(),
        ))
        .expect("search_destinations");
    assert!(
        dests
            .iter()
            .any(|row| row.entrypoint == r"C:\Users\me\Documents\Invoices"),
        "destination folder missing from native index: {dests:?}"
    );

    core.shutdown();
}

/// `build_engine_scope` maps D332 switches into `Filters.skips`, keeps `drop_system = false`,
/// and returns an empty `Scope` when `settings.index == false` (F1.6 C4 + Round 2 M1).
#[test]
fn d332_scope_change_reaches_engine_and_disabled_crawls_nothing() {
    let mut settings = FileSearch::default();
    settings.index = false;
    settings.roots = vec![r"C:\Work".into()];
    let (empty_scope, _) = build_engine_scope(&settings, &[r"C:\".into()]);
    assert!(
        empty_scope.roots.is_empty(),
        "disabled index must have no roots"
    );
    assert!(
        empty_scope.implicit.is_empty(),
        "disabled index must have no implicit volumes"
    );

    settings.index = true;
    settings.follow_ignore_rules = false;
    settings.skip_junk_folders = false;
    settings.skip_hidden = true;
    let (scope, filters) = build_engine_scope(&settings, &[r"C:\".into()]);
    assert!(
        !scope.drop_system,
        "D313: system folders must be demoted, never dropped"
    );
    assert!(!filters.skips.rules);
    assert!(!filters.skips.junk);
    assert!(filters.skips.hidden);
    assert!(
        scope
            .implicit
            .iter()
            .any(|p| p.eq_ignore_ascii_case(r"C:\")),
        "fixed volume must appear in implicit scope: {:?}",
        scope.implicit
    );
}

/// Toggling a fixed drive OFF via `index_folder` excludes it via `excluded_folders` without
/// turning off `files.index` globally; toggling it back ON removes the exclusion (Round 2 M2).
#[test]
#[cfg(windows)]
fn fixed_drive_toggle_preserves_index_and_updates_exclusions() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (core, _, _) = make_core(dir.path());
    let rt = core.threads.handle();

    let drives = rt
        .block_on(flashrail_core::commands::search::list_drives(core))
        .expect("list_drives");
    let Some(fixed) = drives
        .iter()
        .find(|d| d.kind == flashrail_core::catalog::Kind::Fixed)
    else {
        return;
    };
    assert!(fixed.indexed, "fixed drive should start indexed by default");

    rt.block_on(flashrail_core::commands::search::index_folder(
        core,
        fixed.root.clone(),
        false,
    ))
    .expect("toggle fixed drive off");

    let after_off = flashrail_core::preferences::Preferences::load(
        &flashrail_core::preferences::path(dir.path()),
    )
    .files;
    assert!(
        after_off.index,
        "toggling one fixed drive off must not disable files.index globally"
    );
    assert!(
        after_off
            .excluded_folders
            .iter()
            .any(|e| flashrail_core::catalog::same_folder(e, &fixed.root)),
        "toggled-off fixed drive must appear in excluded_folders: {:?}",
        after_off.excluded_folders
    );

    let drives_off = rt
        .block_on(flashrail_core::commands::search::list_drives(core))
        .expect("list_drives after off");
    let fixed_off = drives_off
        .iter()
        .find(|d| flashrail_core::catalog::same_folder(&d.root, &fixed.root))
        .expect("fixed drive still listed");
    assert!(
        !fixed_off.indexed,
        "excluded fixed drive must read as unindexed"
    );

    rt.block_on(flashrail_core::commands::search::index_folder(
        core,
        fixed.root.clone(),
        true,
    ))
    .expect("toggle fixed drive back on");

    let after_on = flashrail_core::preferences::Preferences::load(
        &flashrail_core::preferences::path(dir.path()),
    )
    .files;
    assert!(
        !after_on
            .excluded_folders
            .iter()
            .any(|e| flashrail_core::catalog::same_folder(e, &fixed.root)),
        "toggled-on fixed drive must be removed from excluded_folders"
    );

    core.shutdown();
}

/// A Windows Recent shortcut whose target passes through a directory junction canonicalizes to
/// the real NTFS path before `blend`, so the file appears once rather than duplicated (F1.6 M9).
#[test]
#[cfg(windows)]
fn recent_through_a_junction_dedups() {
    let dir = tempfile::tempdir().expect("tempdir");
    let real_dir = dir.path().join("real_folder");
    let link_dir = dir.path().join("link_folder");
    std::fs::create_dir_all(&real_dir).expect("real_dir");
    let real_file = real_dir.join("junction_notes.txt");
    std::fs::write(&real_file, b"hello junction").expect("real_file");

    let mut spec = flashrail_core::helper::Spec::new("cmd.exe");
    spec.args([
        "/d",
        "/c",
        "mklink",
        "/J",
        &link_dir.to_string_lossy(),
        &real_dir.to_string_lossy(),
    ])
    .creation_flags(flashrail_core::helper::CREATE_NO_WINDOW);
    let mut child =
        flashrail_core::helper::spawn_helper(None, None, &spec).expect("spawn mklink /J");
    let status = child.wait().expect("wait mklink /J");
    assert!(status.success(), "mklink /J failed: {status:?}");

    let via_junction = link_dir.join("junction_notes.txt");
    let canonical_real = flashrail_core::files::canonical_path(&real_file.to_string_lossy());
    let canonical_link = flashrail_core::files::canonical_path(&via_junction.to_string_lossy());
    assert!(
        canonical_real.eq_ignore_ascii_case(&canonical_link),
        "canonical_spelling must resolve junction: real={canonical_real} link={canonical_link}"
    );

    let indexed = vec![FileHit {
        name: "junction_notes.txt".into(),
        path: canonical_real.clone(),
        is_dir: false,
        snippet: None,
        demoted: false,
    }];
    let recent = vec![FileHit {
        name: "junction_notes.txt".into(),
        path: canonical_link,
        is_dir: false,
        snippet: None,
        demoted: false,
    }];
    let blended = flashrail_core::commands::search::blend(indexed, recent, "junction_notes", 10);
    assert_eq!(
        blended.len(),
        1,
        "junction alias from Recent must dedup against indexed real path: {blended:?}"
    );
    assert!(blended[0].path.eq_ignore_ascii_case(&canonical_real));
}
