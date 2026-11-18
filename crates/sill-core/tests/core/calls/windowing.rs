//! `windowing`: the open windows are read off the caller's thread, once at a time, into the core's cache.

use std::time::{Duration, Instant};

use crate::support::core_in;

/// Waits, bounded, until a reading has landed in the core's cache.
fn landed(core: &sill_core::core::Core) -> bool {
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
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());

    assert!(
        sill_core::windowing::recent_records(built.core).is_empty(),
        "before any reading the answer is empty, not waited for"
    );
    assert!(landed(built.core), "the stale cache started a reading behind the call");
    assert!(!built.core.fresh_records.held().1, "the reading is fresh");
}

#[test]
fn refresh_behind() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());

    let somebody = built.core.fresh_records.claim().expect("nobody is reading yet");
    sill_core::windowing::refresh_behind(built.core);
    assert!(
        !built
            .core
            .threads
            .live()
            .iter()
            .any(|(name, _)| name == "sill-window-list"),
        "a second reading does not start while one is being taken"
    );
    drop(somebody);

    sill_core::windowing::refresh_behind(built.core);
    assert!(landed(built.core), "the reading lands in the core's cache");
}
