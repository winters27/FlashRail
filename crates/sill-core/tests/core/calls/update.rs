//! `update`: where the check for a newer Sill has got to.

use sill_core::update::{Progress, UpdateChanged};

/// A change is held by the core and published once; the same state again is not news.
#[test]
fn announce() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let into = seen.clone();
    let _listening = core
        .bus
        .subscribe::<UpdateChanged>(move |progress| into.lock().unwrap().push(progress.clone()));

    let found = Progress::Available {
        version: "9.9.9".to_string(),
        notes: None,
    };
    sill_core::update::announce(core, found.clone());
    sill_core::update::announce(core, found.clone());
    sill_core::update::announce(core, Progress::UpToDate);

    assert_eq!(*seen.lock().unwrap(), vec![found, Progress::UpToDate]);
    assert_eq!(core.updates.read().0, Progress::UpToDate);
}

/// A window that opens reads what the core holds, and the version running.
#[test]
fn state() {
    let temp = crate::support::data_dir();
    let core = crate::support::core_in(temp.path()).core;

    let fresh = sill_core::update::state(core);
    assert_eq!(fresh.progress, Progress::Unknown);
    assert_eq!(fresh.current, env!("CARGO_PKG_VERSION"));
    assert!(!fresh.checked_recently);

    let ready = Progress::Ready {
        version: "9.9.9".to_string(),
    };
    sill_core::update::announce(core, ready.clone());
    assert_eq!(sill_core::update::state(core).progress, ready);
}
