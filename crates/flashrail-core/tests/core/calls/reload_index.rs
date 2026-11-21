//! The crate root's `reload_index`: a scan of the machine on the core's runtime, one at a time.

use std::time::Duration;

use crate::support::core_in;

/// Two requests while the first scan runs are one more scan, each announced with what it found.
///
/// A real scan: Flashrail's own rows, the Start apps through PowerShell and the
/// shortcuts on this machine. It reads and starts nothing else.
#[test]
fn a_request_during_a_scan_runs_one_more() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core.bus.subscribe::<flashrail_core::RegistryUpdated>(move |total| {
        let _ = tx.lock().unwrap().send(*total);
    });

    flashrail_core::reload_index(core);
    flashrail_core::reload_index(core);
    flashrail_core::reload_index(core);

    let first = rx.recv_timeout(Duration::from_secs(120)).expect("the first scan finished");
    let second = rx.recv_timeout(Duration::from_secs(120)).expect("the repeat finished");
    assert!(
        rx.recv_timeout(Duration::from_secs(2)).is_err(),
        "the two requests made during the first scan were one repeat, not two"
    );

    let builtins = flashrail_core::registry::builtins();
    assert!(first >= builtins.len(), "Flashrail's own rows are always found");
    assert_eq!(second, core.registry.index().commands.len(), "the count is what was adopted");
    for own in &builtins {
        assert!(
            core.registry.index().commands.iter().any(|one| one.id == own.id),
            "{} is in the index",
            own.id
        );
    }
}
