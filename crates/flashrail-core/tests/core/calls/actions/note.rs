//! The shipped note actions work on the core's notes, kept in its data folder.

use flashrail_core::action::{ActionCtx, Outcome};
use flashrail_core::object::{Object, ObjectKind};
use flashrail_core::presenter::{Call, Window};

use crate::support::{core_in, Built};

/// A core whose preferences have notes switched on.
fn with_notes(temp: &crate::support::DataDir) -> Built {
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "general": { "notes": true } }"#,
    )
    .expect("the preferences are written");
    core_in(temp.path())
}

fn note(id: &str) -> Object {
    Object {
        kind: ObjectKind::Note,
        id: id.into(),
        target: id.into(),
        title: "a note".into(),
        mode: "test".into(),
        address: None,
        program: None,
    }
}

fn run(built: &Built, id: &str, object: &Object) -> Result<Outcome, String> {
    let registry = flashrail_core::actions::builtins();
    let action = registry.get(id).expect("the action is shipped");
    built
        .core
        .threads
        .handle()
        .block_on(registry.perform(&ActionCtx::new(built.core), action.as_ref(), object))
}

/// A note is copied whole, and named by its first line.
#[test]
fn copy() {
    let temp = crate::support::data_dir();
    let built = with_notes(&temp);
    let core = built.core;
    let written = core
        .notes
        .write(core, "", "Shopping\nmilk", 1_700_000_000)
        .expect("the note is written");

    assert_eq!(
        run(&built, "flashrail.note.copy", &note(&written.id)).map(|done| done.message),
        Ok("Copied Shopping".to_string())
    );
    assert_eq!(built.platform.clipboard().text.as_deref(), Some("Shopping\nmilk"));
    assert_eq!(
        run(&built, "flashrail.note.copy", &note("missing")).map(|done| done.message),
        Err("There is no note called missing.".to_string())
    );
}

/// An empty target makes a note and opens the window on it; the file holds it.
#[test]
fn open() {
    let temp = crate::support::data_dir();
    let built = with_notes(&temp);
    built.shell.draws(Window::Note);

    assert_eq!(
        run(&built, "flashrail.note.open", &note("")).map(|done| done.message),
        Ok("Opened Empty note".to_string())
    );

    let core = built.core;
    let made = core.notes.all(core);
    assert_eq!(made.len(), 1, "one note was made");
    assert_eq!(
        built.shell.calls(),
        vec![Call::Open(Window::Note, format!("note?id={}", made[0].id))]
    );
    let saved = std::fs::read_to_string(temp.path().join("notes.json")).expect("the notes file");
    assert!(saved.contains(&made[0].id), "the note is in the data folder's file");
}
