//! `commands::store`: the catalogue the core holds while the store is open.

use std::sync::Arc;
use std::time::{Duration, Instant};

use sill_core::store::catalog::Catalog;

use crate::support::core_in;

fn catalog() -> Arc<Catalog> {
    Arc::new(Catalog {
        format: 1,
        fetched_at: 1_700_000_000,
        listings: Vec::new(),
    })
}

/// One timer at a time, and a catalogue nobody reaches for is let go once it has sat idle.
#[test]
fn start_idle_watchdog() {
    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let core = built.core;

    core.store.hold(catalog());
    assert!(
        sill_core::commands::store::start_idle_watchdog(core),
        "the first catalogue held starts the timer"
    );
    assert!(
        !sill_core::commands::store::start_idle_watchdog(core),
        "a second open starts no second timer"
    );
    assert!(core.store.held().is_some(), "a catalogue just held is kept for five minutes");
}

/// The same timer, looking every 20 ms and letting go after 100 ms of nobody reaching.
#[test]
fn start_idle_watchdog_lets_go_when_idle() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    core.store.hold(catalog());
    assert!(sill_core::commands::store::watch_idle(
        core,
        Duration::from_millis(20),
        Duration::from_millis(100)
    ));

    let deadline = Instant::now() + Duration::from_secs(10);
    while core.store.idle_for().is_some() {
        assert!(Instant::now() < deadline, "the idle catalogue was never let go");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(core.store.held().is_none(), "the catalogue is gone");
    assert!(
        sill_core::commands::store::watch_idle(core, Duration::from_millis(20), Duration::from_millis(100)),
        "the ended timer can be started again"
    );
}
