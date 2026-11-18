//! `host`: the extension host lets go of what nobody can see.

use sill_core::action::ActionCtx;
use sill_core::exthost::UiEvent;

use crate::support::{core_in, EndsHost};

/// A launcher put away for good closes every loaded view, and says so before the view is gone.
#[test]
fn release_views() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    // Nothing running: nothing to let go of, and it returns at once.
    let (_s, events) = crate::support::extension_ui(core);
    sill_core::host::release_views(core);
    assert!(events.try_recv().is_err(), "a closing was said with no host running");

    let opened = core
        .threads
        .handle()
        .block_on(sill_core::actions::open_extension_command(
            &ActionCtx::new(core),
            &crate::support::fixture_command("list-command.js", "fixture"),
            "Fixture",
            None,
        ))
        .expect("the command opens");
    let _ends = EndsHost(core);
    let session = opened.session.expect("a running command");

    sill_core::host::release_views(core);

    let closed = crate::support::next_ui(&events, "the view being closed", |event| match event {
        UiEvent::Closed { session, reason } => Some((session.clone(), reason.clone())),
        _ => None,
    });
    assert_eq!(closed, (session.clone(), "the launcher was put away".to_string()));

    let host = core
        .threads
        .handle()
        .block_on(sill_core::host::running_host(&core.host))
        .expect("letting go of the views leaves the host running");
    assert!(host.view_session_ids().is_empty(), "the view was unloaded");
    assert_eq!(host.extension_of(&session), None);
}
