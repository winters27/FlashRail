//! `commands::extension_updates`: an extension about to be replaced is put down first.

use sill_core::action::ActionCtx;

use crate::support::{core_in, fixture_command, within, EndsHost};

/// Every running command of the extension is unloaded, and only of that extension.
#[test]
fn quiesce() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    // No host: nothing to put down, and none is started to be told so.
    within(core, "a quiesce with nothing running", sill_core::commands::extension_updates::quiesce(core, "fixture"));
    assert!(within(core, "the host", sill_core::host::running_host(&core.host)).is_none());

    let ctx = ActionCtx::new(core);
    let open = |extension: &str| {
        within(
            core,
            "the command to open",
            sill_core::actions::open_extension_command(
                &ctx,
                &fixture_command("list-command.js", extension),
                extension,
                None,
            ),
        )
        .expect("the command opens")
        .session
        .expect("a running command")
    };
    let updated = open("fixture");
    let _ends = EndsHost(core);
    let kept = open("bystander");

    within(core, "the quiesce", sill_core::commands::extension_updates::quiesce(core, "fixture"));

    let host = within(core, "the host", sill_core::host::running_host(&core.host))
        .expect("putting one extension down leaves the host running");
    assert_eq!(host.extension_of(&updated), None, "the extension being updated was put down");
    assert_eq!(host.extension_of(&kept).as_deref(), Some("bystander"), "and nothing else was");
}
