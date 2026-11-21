//! `commands::update`: what the two windows ask about a newer Flashrail.
//!
//! No case asks GitHub: each check here is one the core's state says not to
//! make, and `update::check_at`'s own cases answer the asking from 127.0.0.1.

use flashrail_core::commands::update as commands;
use flashrail_core::presenter::Call;
use flashrail_core::update::{self, Progress};

use crate::support::core_in;

/// A window that opens reads what the core holds and the version running, and asks nothing.
#[test]
fn update_state() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let fresh = commands::update_state(core);
    assert_eq!(fresh.progress, Progress::Unknown);
    assert_eq!(fresh.current, env!("CARGO_PKG_VERSION"));
    assert!(!fresh.checked_recently);

    let found = Progress::Available {
        version: "9.9.9".into(),
        notes: None,
    };
    update::announce(core, found.clone());
    assert_eq!(commands::update_state(core).progress, found);
}

/// A found update stays found on a summon, and nothing asks again while one downloads, even pressed.
#[test]
fn check_for_update() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let runtime = core.threads.handle();

    let found = Progress::Available {
        version: "9.9.9".into(),
        notes: None,
    };
    update::announce(core, found.clone());
    runtime.block_on(commands::check_for_update(core, false));
    assert_eq!(core.updates.read(), (found, false), "not asked again, and no answer recorded");

    let downloading = Progress::Downloading {
        version: "9.9.9".into(),
        percent: Some(40),
    };
    update::announce(core, downloading.clone());
    runtime.block_on(commands::check_for_update(core, true));
    assert_eq!(core.updates.read(), (downloading, false));
}

/// This build installs nothing itself, and says where the newer one is.
#[test]
fn install_update() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    assert_eq!(
        core.threads.handle().block_on(commands::install_update()),
        Err("Flashrail cannot install its own updates in this build; the newer version is on its releases page".to_string())
    );
}

/// The presenter is asked to restart Flashrail, and nothing else.
#[test]
fn restart_for_update() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    commands::restart_for_update(built.core);

    assert_eq!(built.shell.calls(), vec![Call::Restart]);
}
