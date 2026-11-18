//! `actions`: the services of the shipped actions.

pub mod extension;
pub mod mcp;

use sill_core::action::ActionCtx;
use sill_core::object::{Object, ObjectKind};

use crate::support::core_in;

/// Notes are a prototype behind a switch, and every path to a note action asks it.
#[test]
fn notes_are_on() {
    let off = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(off.path());
    assert_eq!(
        built
            .core
            .threads
            .handle()
            .block_on(sill_core::actions::notes_are_on(&ActionCtx::new(built.core)))
            .err()
            .as_deref(),
        Some("Notes are switched off. Turn them on in Settings, under General."),
        "notes are off until somebody turns them on"
    );

    let on = tempfile::tempdir().expect("a temporary folder");
    std::fs::write(on.path().join("preferences.json"), r#"{ "general": { "notes": true } }"#)
        .expect("the preferences are written");
    let built = core_in(on.path());
    assert_eq!(
        built
            .core
            .threads
            .handle()
            .block_on(sill_core::actions::notes_are_on(&ActionCtx::new(built.core))),
        Ok(()),
        "the switch in the core's preferences lets a note action run"
    );
}

/// A media key drops the reading of what is playing, so the row shows the change.
#[test]
fn media_changed() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());
    built.core.fresh_media.renew(None);
    assert_eq!(built.core.fresh_media.held(), (Some(None), false), "a fresh reading is held");

    sill_core::actions::media_changed(&ActionCtx::new(built.core));

    assert_eq!(
        built.core.fresh_media.held(),
        (None, true),
        "the reading is gone, so the next one is taken fresh"
    );
}

/// A program that stopped playing since its row was drawn is said to have, and nothing is set.
#[test]
fn nudge() {
    let temp = tempfile::tempdir().expect("a temporary folder");
    let built = core_in(temp.path());
    // Nothing is playing, as of a reading taken a moment ago.
    built.core.fresh_volume.renew(Vec::new());
    let object = Object {
        kind: ObjectKind::AudioSession,
        id: "session:player".into(),
        target: "player".into(),
        title: "Player".into(),
        mode: String::new(),
    };

    let said = built
        .core
        .threads
        .handle()
        .block_on(sill_core::actions::nudge(&ActionCtx::new(built.core), &object, |v| v + 0.1));

    assert_eq!(
        said.err().as_deref(),
        Some("that program is not playing anything any more"),
        "the reading the core holds is the one asked"
    );
    assert_eq!(
        built.core.fresh_volume.held().0.map(|held| held.len()),
        Some(0),
        "a refused nudge changed nothing, so the reading is kept"
    );
}
