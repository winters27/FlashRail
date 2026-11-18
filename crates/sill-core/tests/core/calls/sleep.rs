//! `sleep`: twenty seconds after the launcher goes away, the extension views are let go.

use std::time::Duration;

use sill_core::presenter::{Call, Window};

use crate::support::core_in;

/// Arms a release on the core's runtime; only the newest one acts, and only when
/// nothing of Sill's is on screen.
#[test]
fn sleep_soon() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let wait = |release: tokio::task::JoinHandle<bool>| {
        core.threads.handle().block_on(release).expect("the timer ran")
    };

    sill_core::sleep::sleep_soon(core);
    let newest = sill_core::sleep::release_after(core, Duration::from_millis(50));
    assert!(wait(newest), "the newest release lets go once nothing is on screen");
    assert_eq!(
        built.shell.calls(),
        vec![Call::AnythingVisible],
        "it asked whether anything of Sill's is showing, and the twenty-second one has not acted"
    );

    built.shell.clear();
    let older = sill_core::sleep::release_after(core, Duration::from_millis(50));
    let newer = sill_core::sleep::release_after(core, Duration::from_millis(80));
    assert!(!wait(older), "arming again disarms the timer before it");
    assert!(wait(newer));

    built.shell.show(Window::Settings);
    let shown = sill_core::sleep::release_after(core, Duration::from_millis(50));
    assert!(!wait(shown), "a window of Sill's on screen keeps its views");
    assert!(
        core.threads.live().is_empty(),
        "a release that is waiting holds no thread of its own"
    );
}
