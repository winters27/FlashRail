//! `apps`: the registry and Start apps query of the index build.

use crate::support::core_in;

/// The Apps folder scan is one PowerShell query, started by the function it is
/// handed with no window of its own, and what it prints becomes the rows.
#[test]
fn scan_apps_folder() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let asked = std::sync::Mutex::new(Vec::new());
    let start = |spec: &flashrail_core::helper::Spec, tree: Option<&flashrail_core::job::Job>| {
        asked
            .lock()
            .unwrap()
            .push((spec.program().to_os_string(), spec.flags()));
        built.core.spawn_helper(spec, tree)
    };
    let found = flashrail_core::apps::scan_apps_folder(&start);

    assert_eq!(
        *asked.lock().unwrap(),
        vec![(
            std::ffi::OsString::from("powershell.exe"),
            flashrail_core::helper::CREATE_NO_WINDOW
        )],
        "one query, opening no window"
    );
    assert!(!found.is_empty(), "every Windows machine has Start apps");
    assert!(
        found.iter().all(|one| !one.name.trim().is_empty() && !one.path.is_empty()),
        "every row has a name and something to open"
    );
}
