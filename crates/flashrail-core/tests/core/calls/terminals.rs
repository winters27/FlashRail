//! `terminals`: the terminal profiles a query can open.

use flashrail_core::terminals::Profile;

use crate::support::core_in;

/// The profiles come from the reading the core holds while it is fresh, and a
/// new reading of the machine is held there for the next query.
#[test]
fn now() {
    // Reading the machine starts wsl.exe where the registry has no list.
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    let seeded = vec![Profile {
        name: "Seeded shell".to_string(),
        default: true,
        distribution: false,
    }];
    built.core.fresh_terminals.renew(seeded.clone());
    assert_eq!(
        flashrail_core::terminals::now(built.core),
        seeded,
        "a fresh reading held by the core answers without reading the machine"
    );

    built.core.fresh_terminals.forget();
    let read = flashrail_core::terminals::now(built.core);
    assert_eq!(
        built.core.fresh_terminals.held().0,
        Some(read),
        "the machine's reading is held by the core for the next query"
    );
}
