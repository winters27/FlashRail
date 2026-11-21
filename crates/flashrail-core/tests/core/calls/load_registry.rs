//! The crate root's `load_registry`: last run's index at once, then a scan that replaces it whole.

use std::time::Duration;

use flashrail_core::registry::CommandRecord;

use crate::support::core_in;

/// A row only last run's cache knows about.
fn uninstalled() -> CommandRecord {
    serde_json::from_value(serde_json::json!({
        "id": "app:gone",
        "extension": "apps",
        "extensionTitle": "Application",
        "command": "gone",
        "title": "Gone Since",
        "mode": "app",
        "entrypoint": "C:\\Program Files\\Gone\\gone.exe",
    }))
    .expect("a command record")
}

/// The cache is shown and announced as 0, the scan replaces it, and the cache is written again.
///
/// A real scan of the machine, as `reload_index`'s case says.
#[test]
fn shows_the_cache_then_the_scan() {
    let _spawning = crate::support::SPAWNING.lock().unwrap_or_else(|e| e.into_inner());
    let temp = crate::support::data_dir();
    let cache = flashrail_core::registry::cache_path(temp.path());
    let text = flashrail_core::registry::cache_text(&[uninstalled()]).expect("the cache text");
    flashrail_core::registry::write_cache(&cache, &text).expect("the cache is written");
    let built = core_in(temp.path());
    let core = built.core;
    let (tx, rx) = std::sync::mpsc::channel();
    let tx = std::sync::Mutex::new(tx);
    let _heard = core.bus.subscribe::<flashrail_core::RegistryUpdated>(move |total| {
        let _ = tx.lock().unwrap().send(*total);
    });

    flashrail_core::load_registry(core);

    assert_eq!(rx.recv_timeout(Duration::from_secs(30)), Ok(0), "last run's index first");
    let total = rx.recv_timeout(Duration::from_secs(120)).expect("the scan finished");
    let index = core.registry.index();
    assert_eq!(total, index.commands.len());
    assert!(
        !index.commands.iter().any(|one| one.id == "app:gone"),
        "the scan replaced the cache rather than merging into it"
    );
    assert_eq!(
        core.registry.ranking().path,
        flashrail_core::registry::frecency_path(temp.path()),
        "a launch records into this data folder's ranking"
    );
    // Written on the blocking pool beside the announcement, so given a moment.
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while flashrail_core::registry::load_cache(&cache).iter().any(|one| one.id == "app:gone") {
        assert!(
            std::time::Instant::now() < deadline,
            "the cache was never written again from the scan"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
