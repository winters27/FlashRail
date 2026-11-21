//! `commands::notes`: the notes window's three commands, behind their switch.

use flashrail_core::commands::notes;
use flashrail_core::core::Core;

use crate::support::core_in;

/// A core whose preferences have notes switched on or off, written before it is built.
fn with_notes(on: bool) -> (crate::support::DataDir, &'static Core) {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        format!(r#"{{ "general": {{ "notes": {on} }} }}"#),
    )
    .expect("the preferences");
    let core = core_in(temp.path()).core;
    (temp, core)
}

const OFF: &str = "Notes are switched off.";

/// Switched off, nothing is read; on, a written note reads back and one never written is nothing.
#[test]
fn note_read() {
    let (_off_folder, off) = with_notes(false);
    assert_eq!(
        off.threads.handle().block_on(notes::note_read(off, "any".into())),
        Err(OFF.to_string())
    );

    let (_folder, core) = with_notes(true);
    let runtime = core.threads.handle();
    let note = runtime.block_on(notes::note_write(core, String::new(), "Buy moss".into())).expect("written");
    assert_eq!(runtime.block_on(notes::note_read(core, note.id.clone())), Ok(Some(note)));
    assert_eq!(runtime.block_on(notes::note_read(core, "never".into())), Ok(None));
}

/// A new note gets an id; writing that id again changes the same note rather than making another.
#[test]
fn note_write() {
    let (_off_folder, off) = with_notes(false);
    assert_eq!(
        off.threads.handle().block_on(notes::note_write(off, String::new(), "x".into())),
        Err(OFF.to_string())
    );

    let (_folder, core) = with_notes(true);
    let runtime = core.threads.handle();
    let first = runtime.block_on(notes::note_write(core, String::new(), "Buy moss".into())).expect("written");
    assert!(!first.id.is_empty(), "a new note has an id");
    assert_eq!(first.text, "Buy moss");

    let again = runtime
        .block_on(notes::note_write(core, first.id.clone(), "Buy more moss".into()))
        .expect("written");
    assert_eq!((again.id.as_str(), again.text.as_str()), (first.id.as_str(), "Buy more moss"));
    assert_eq!(core.notes.all(core).len(), 1, "one note, not two");
}

/// A note goes once; asking again is no error and says nothing was there.
#[test]
fn note_forget() {
    let (_off_folder, off) = with_notes(false);
    assert_eq!(
        off.threads.handle().block_on(notes::note_forget(off, "any".into())),
        Err(OFF.to_string())
    );

    let (_folder, core) = with_notes(true);
    let runtime = core.threads.handle();
    let note = runtime.block_on(notes::note_write(core, String::new(), "Buy moss".into())).expect("written");
    assert_eq!(runtime.block_on(notes::note_forget(core, note.id.clone())), Ok(true));
    assert_eq!(runtime.block_on(notes::note_forget(core, note.id.clone())), Ok(false));
    assert_eq!(runtime.block_on(notes::note_read(core, note.id)), Ok(None));
}
