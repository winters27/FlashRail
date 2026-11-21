//! `commands::automation`: what a trigger may run is decided against the core's actions,
//! before anything is written to Task Scheduler.
//!
//! Only the refusals run here: a trigger that passes is written into this
//! machine's Task Scheduler, and a removal that passes removes one, which no
//! case does. Flashrail's folder there is read, and never written.

use flashrail_core::automation::{Trigger, When};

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
        runtime.block_on(flashrail_core::commands::automation::schedule(core, trigger))
    };

    assert_eq!(
        asked(trigger("test.nothing", &file, None)),
        Err("Flashrail has no action called test.nothing.".to_string()),
        "an id the core's registry does not have"
    );

    let refused = asked(trigger("flashrail.file.rename", &file, None)).expect_err("a rename writes files");
    assert!(
        refused.starts_with("Flashrail will not schedule flashrail.file.rename, because"),
        "{refused}"
    );

    assert_eq!(
        asked(trigger("flashrail.row.preferences", "words", Some("text"))),
        Err("Open Preferences cannot be done to words.".to_string()),
        "an action that does not take that kind of thing"
    );
}

/// Offered are exactly the core's actions that never stop to ask: opening preferences is, renaming a file is not.
#[test]
fn schedulable() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let offered: Vec<String> = flashrail_core::commands::automation::schedulable(core)
        .into_iter()
        .map(|offer| offer.id)
        .collect();

    assert!(offered.contains(&"flashrail.row.preferences".to_string()), "{offered:?}");
    assert!(!offered.contains(&"flashrail.file.rename".to_string()), "a rename writes files");
    let expected: Vec<String> = core
        .actions
        .all()
        .into_iter()
        .map(|(id, _, _)| id)
        .filter(|id| {
            let found = core.actions.get(id).expect("listed");
            flashrail_core::automation::may_schedule(id, found.capabilities()).is_ok()
        })
        .collect();
    assert_eq!(offered, expected);
}

/// A name that could not be one of Flashrail's tasks is refused before Task Scheduler is asked.
#[test]
fn unschedule() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;
    let runtime = core.threads.handle();
    let removed = |name: &str| runtime.block_on(flashrail_core::commands::automation::unschedule(name.to_string()));

    assert_eq!(removed("  "), Err("Give the trigger a name.".to_string()));
    assert_eq!(removed(r"..\Microsoft\Defrag"), Err(r"A trigger's name cannot contain \.".to_string()));
}

/// Flashrail's folder in Task Scheduler, read and never written: each row is vouched for or says why not.
#[test]
fn automations() {
    let temp = crate::support::data_dir();
    let core = core_in(temp.path()).core;

    let rows = core
        .threads
        .handle()
        .block_on(flashrail_core::commands::automation::automations(core))
        .expect("the folder reads, or is absent and empty");

    for row in rows {
        assert_eq!(
            row.title.is_some() && row.target.is_some(),
            row.suspect.is_none(),
            "a row is vouched for or suspect, never both: {row:?}"
        );
    }
}
