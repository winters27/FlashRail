//! `windowing`: the open windows are read off the caller's thread, once at a time, into the core's cache.

use std::time::{Duration, Instant};

use crate::support::core_in;

/// Waits, bounded, until a reading has landed in the core's cache.
fn landed(core: &flashrail_core::core::Core) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        if core.fresh_records.held().0.is_some() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn recent_records() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    assert!(
        flashrail_core::windowing::recent_records(built.core).is_empty(),
        "before any reading the answer is empty, not waited for"
    );
    assert!(landed(built.core), "the stale cache started a reading behind the call");
    assert!(!built.core.fresh_records.held().1, "the reading is fresh");
}

#[test]
fn refresh_behind() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let somebody = built.core.fresh_records.claim().expect("nobody is reading yet");
    flashrail_core::windowing::refresh_behind(built.core);
    assert!(
        !built
            .core
            .threads
            .live()
            .iter()
            .any(|(name, _)| name == "flashrail-window-list"),
        "a second reading does not start while one is being taken"
    );
    drop(somebody);

    flashrail_core::windowing::refresh_behind(built.core);
    assert!(landed(built.core), "the reading lands in the core's cache");
}

/// The reading is the platform's list of open windows, one row each in its order, so a core on
/// the fake platform never reads the desktop it runs on.
#[test]
fn refresh_behind_reads_the_platforms_windows() {
    use flashrail_core::platform::FakePlatform;
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.platform.set_open_windows(vec![
        FakePlatform::window(11, "Notes", "Notepad"),
        FakePlatform::window(12, "", "Calculator"),
    ]);

    flashrail_core::windowing::refresh_behind(built.core);
    assert!(landed(built.core), "the reading lands in the core's cache");
    let rows: Vec<(String, String, String)> = built
        .core
        .fresh_records
        .held()
        .0
        .unwrap_or_default()
        .into_iter()
        .map(|row| (row.id, row.title, row.subtitle))
        .collect();
    assert_eq!(
        rows,
        [
            ("window:11".into(), "Notes".into(), "Notepad".into()),
            ("window:12".into(), "Calculator".into(), "Calculator".into()),
        ],
        "the cache holds a row for each of the platform's windows, and only those"
    );
}
