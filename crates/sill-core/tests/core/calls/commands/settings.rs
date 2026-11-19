//! `commands::settings`: the key reference reads what Windows refused from the core.

use sill_core::hotkeys::Target;

use crate::support::core_in;

/// The summon key Windows refused is drawn as refused, on the first line of the sheet.
#[test]
fn reference_sections() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let runtime = built.core.threads.handle();

    let before = runtime.block_on(sill_core::commands::settings::reference_sections(built.core));
    assert_eq!(before[0].title, sill_core::keysheet::OPENING);
    assert_eq!(before[0].keys[0].chord, "Alt+Space");
    assert!(!before[0].keys[0].refused);

    built.platform.refuse("Alt+Space");
    sill_core::hotkey_host::register(built.core, "Alt+Space", Target::Summon);
    built.shell.run_pending();

    let after = runtime.block_on(sill_core::commands::settings::reference_sections(built.core));
    assert_eq!(after[0].keys[0].chord, "Alt+Space");
    assert!(after[0].keys[0].refused, "the refused summon key is drawn as working");
}
