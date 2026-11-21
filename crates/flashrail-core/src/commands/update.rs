//! What the two windows call to ask about a newer Flashrail.
//!
//! Thin on purpose. Every decision about when to ask, what counts as news and
//! what to hold on to lives in [`crate::update`], so that the launcher and the
//! settings window cannot answer the question differently. These are the doors
//! into it.

use crate::core::Core;
use crate::update::{self, UpdateState};

/// The current state, for a window that has just opened.
///
/// Never asks anything. A window drawing itself must not be the thing that
/// opens a socket, or every summon would wait on the network before the list
/// appeared.
pub fn update_state(core: &'static Core) -> UpdateState {
    update::state(core)
}

/// Asks whether there is a newer Flashrail.
///
/// `force` is the button in settings, which means somebody is looking at the
/// answer and is entitled to a fresh one. Without it this is the summon path
/// and does nothing at all unless a day has passed.
pub async fn check_for_update(core: &'static Core, force: bool) {
    update::check(core, force).await;
}

/// Downloads the newer Flashrail and runs its installer.
///
/// Returns an error the caller can show, but the state is announced either
/// way: the chin is watching `flashrail://update-changed` and would otherwise sit
/// on "downloading" after a failure that only the caller heard about.
pub async fn install_update() -> Result<(), String> {
    update::install()
}

/// Closes Flashrail and starts it again, for an update already installed.
///
/// The presenter's restart ends this process, which is why this takes no
/// result: a caller waiting on it would wait for a process that is gone. The
/// window treats it as fire and forget for the same reason.
///
/// Reached only from the `ready` state. On Windows the installer usually takes
/// the process down itself, so this is the path for the case where it did not.
pub fn restart_for_update(core: &'static Core) {
    core.shell.restart();
}
