//! `CoreBrain`'s asks that read somebody's paths, driven on a core built on the fakes: Tab's folder
//! read, the preview's file read and a row's icon each reach the core's table of reads, so a share
//! that has stopped answering leaves the runtime's workers free. The views cases run over a fake
//! brain, which has no core to ask.

use std::sync::Arc;
use std::time::Duration;

use flashrail_core::core::{Config, Core};
use flashrail_core::paths::{Install, Paths};
use flashrail_core::platform::{FakePlatform, ReadGate};
use flashrail_core::presenter::FakeShell;
use flashrail_core::startup::FakeStartup;
use flashrail_native::ui::brain::{Brain, CoreBrain};

fn core_on_the_fakes(name: &str) -> (&'static Core, Arc<FakePlatform>, std::path::PathBuf) {
    let data = std::env::temp_dir().join(format!("flashrail-brain-{name}-{}", std::process::id()));
    std::fs::create_dir_all(&data).expect("a data folder");
    let paths = Paths::new(
        data.clone(),
        Install::Development,
        &data,
        &flashrail_core::paths::workspace_root(),
    );
    let platform = Arc::new(FakePlatform::new());
    let core = Core::build(
        Config {
            paths,
            startup: Arc::new(FakeStartup::new()),
        },
        Arc::new(FakeShell::new()),
        platform.clone(),
    )
    .expect("a core on the fakes");
    (core, platform, data)
}

/// Twelve asks (a Tab, a preview and an icon for each of four shares) through the brain's own
/// methods, every read stuck: all twelve reads begin and the runtime's four workers stay free. A
/// method that goes back to reading inline starts fewer reads through the table, or holds a
/// worker, and the case ends red.
#[test]
fn the_brains_asks_that_read_paths_leave_the_runtimes_workers_free() {
    let (core, platform, data) = core_on_the_fakes("reads");
    let gate = ReadGate::shares();
    platform.hold_reads(gate.clone());
    let brain = CoreBrain(core);
    let handle = core.threads.handle().clone();
    let asks: Vec<_> = (0..4)
        .map(|n| {
            let tab = brain.complete_path(format!(r"\\nas{n}\share\Do"));
            let look = brain.file_preview(format!(r"\\nas{n}\share\notes.txt"));
            let icon = brain.icon(format!(r"\\nas{n}\share\app.exe"));
            let handle = handle.clone();
            std::thread::spawn(move || {
                handle.block_on(async { (tab.await, look.await, icon.await) })
            })
        })
        .collect();
    // The 20 s only turns reads that never begin into a failure.
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while gate.begun().len() < 12 && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(gate.begun().len(), 12, "a read did not go through the core's tables");
    // Waited for on this thread, not on the runtime, whose own timers a blocked worker stops.
    let (done, answered) = std::sync::mpsc::channel();
    handle.spawn(async move {
        let _ = done.send(7);
    });
    // The reads are let go only after this answers, so a task that waits on a worker a read
    // holds never answers; the 20 s only turns that hang into a failure.
    assert_eq!(
        answered.recv_timeout(Duration::from_secs(20)),
        Ok(7),
        "a task never got a worker: a read holds one"
    );
    gate.release();
    for ask in asks {
        let (tab, look, icon) = ask.join().expect("an ask");
        assert_eq!(tab, None, "a share that is not there completes nothing");
        assert_eq!(look, Ok(None));
        assert_eq!(icon, Ok(None));
    }
    core.shutdown();
    // The data folder was made for this case alone.
    let _ = std::fs::remove_dir_all(&data);
}

/// **The web search rows wear the browser the search opens in, decided as the open decides it**
/// (CB3B m5): with a browser picked that the platform lists, its program is the mark on every web
/// search row; once the platform no longer lists it, the rows wear another mark, as the open then
/// goes to the default browser.
#[test]
fn the_web_search_rows_wear_the_picked_browser_the_platform_lists() {
    let (core, platform, data) = core_on_the_fakes("picked");
    let program = data.join("Stand-in.exe");
    std::fs::write(&program, b"a stand-in browser").expect("a program");
    platform.set_installed_browsers(vec![("Stand-in".to_string(), program.clone())]);
    let handle = core.threads.handle().clone();
    handle.block_on(async {
        core.prefs.inner.lock().await.search.web_browser = "Stand-in".to_string();
    });
    let brain = CoreBrain(core);
    let marks = || -> Vec<String> {
        handle
            .block_on(brain.offers("weather tomorrow".to_string()))
            .iter()
            .filter(|row| {
                row.id.starts_with(flashrail_core::websearch::ROW_PREFIX)
                    && row.id != flashrail_core::websearch::QUICK_AI_ROW
            })
            .map(|row| format!("{:?}", row.icon))
            .collect()
    };
    let picked = marks();
    assert!(!picked.is_empty(), "no web search rows were offered");
    assert!(
        picked.iter().all(|mark| mark.contains("Stand-in.exe")),
        "a web search row did not wear the picked browser: {picked:?}"
    );
    platform.set_installed_browsers(Vec::new());
    let gone = marks();
    assert!(
        gone.iter().all(|mark| !mark.contains("Stand-in.exe")),
        "a web search row wore a browser the platform no longer lists: {gone:?}"
    );
    core.shutdown();
    let _ = std::fs::remove_dir_all(&data);
}

/// **A page search that failed is said in the log, not dropped** (CB4B m3): the pages a search
/// outside the index handed apart become rows; a failure answers no pages and a line to say,
/// with no footer; a search that stopped before its pages (its sender dropped) says nothing.
#[test]
fn a_page_search_that_failed_is_said_in_the_log() {
    use flashrail_core::commands::search::PagesFound;
    use flashrail_native::ui::brain::found_pages;
    let page = flashrail_core::browsers::Hit {
        title: "Fire safety".into(),
        url: "https://fire.example/".into(),
        browser: "Edge".into(),
        bookmark: false,
        visits: 1,
        icon: None,
    };
    let (found, said) = found_pages(Some(Ok(PagesFound { pages: vec![page] })), "fire");
    assert_eq!(found.rows.len(), 1);
    assert_eq!(said, None);
    let failed = Some(Err("the browser search lane is closed".to_string()));
    let (found, said) = found_pages(failed, "fire");
    assert!(found.rows.is_empty());
    assert!(
        said.as_deref()
            .is_some_and(|line| line.contains("the browser search lane is closed")),
        "a page search that failed was not said: {said:?}"
    );
    let (found, said) = found_pages(None, "fire");
    assert!(found.rows.is_empty() && said.is_none());
}
