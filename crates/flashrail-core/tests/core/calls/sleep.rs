//! `sleep`: twenty seconds after the launcher goes away, the extension views are let go.

use std::time::Duration;

use flashrail_core::presenter::{Call, Window};

use crate::support::core_in;

/// Arms a release on the core's runtime; only the newest one acts, and only when
/// nothing of Flashrail's is on screen.
#[test]
fn sleep_soon() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let wait = |release: tokio::task::JoinHandle<bool>| {
        core.threads.handle().block_on(release).expect("the timer ran")
    };

    flashrail_core::sleep::sleep_soon(core);
    let newest = flashrail_core::sleep::release_after(core, Duration::from_millis(50));
    assert!(wait(newest), "the newest release lets go once nothing is on screen");
    assert_eq!(
        built.shell.calls(),
        vec![Call::AnythingVisible],
        "it asked whether anything of Flashrail's is showing, and the twenty-second one has not acted"
    );

    built.shell.clear();
    // Both armed before either's moment comes, however long the arming takes.
    let (go_older, older) = crate::support::release_when_told(core);
    let (go_newer, newer) = crate::support::release_when_told(core);
    drop(go_older);
    drop(go_newer);
    assert!(!wait(older), "arming again disarms the timer before it");
    assert!(wait(newer));

    built.shell.show(Window::Settings);
    let shown = flashrail_core::sleep::release_after(core, Duration::from_millis(50));
    assert!(!wait(shown), "a window of Flashrail's on screen keeps its views");
    assert!(
        core.threads.live().is_empty(),
        "a release that is waiting holds no thread of its own"
    );
}
