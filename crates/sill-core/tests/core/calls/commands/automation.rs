//! `commands::automation`: what a trigger may run is decided against the core's actions,
//! before anything is written to Task Scheduler.
//!
//! Only the refusals run here: a trigger that passes is written into this
//! machine's Task Scheduler, which no case does.

use sill_core::automation::{Trigger, When};

use crate::support::core_in;

fn trigger(action: &str, target: &str, kind: Option<&str>) -> Trigger {
    Trigger {
        name: "Morning".into(),
        action: action.into(),
        target: target.into(),
        kind: kind.map(str::to_string),
        argument: None,
        when: When::AtLogon,
    }
}

#[test]
fn schedule() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let file = temp.path().join("notes.txt");
    std::fs::write(&file, b"x").expect("a file to act on");
    let file = file.to_string_lossy().into_owned();
    let runtime = core.threads.handle();
    let asked = |trigger: Trigger| {
        runtime.block_on(sill_core::commands::automation::schedule(core, trigger))
    };

    assert_eq!(
        asked(trigger("test.nothing", &file, None)),
        Err("Sill has no action called test.nothing.".to_string()),
        "an id the core's registry does not have"
    );

    let refused = asked(trigger("sill.file.rename", &file, None)).expect_err("a rename writes files");
    assert!(
        refused.starts_with("Sill will not schedule sill.file.rename, because"),
        "{refused}"
    );

    assert_eq!(
        asked(trigger("sill.row.preferences", "words", Some("text"))),
        Err("Open Preferences cannot be done to words.".to_string()),
        "an action that does not take that kind of thing"
    );
}
