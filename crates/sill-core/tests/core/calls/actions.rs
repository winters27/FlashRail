//! `actions`: the services of the shipped actions.

pub mod extension;
pub mod mcp;

use sill_core::action::ActionCtx;
use sill_core::object::{Object, ObjectKind};

use crate::support::core_in;

/// Notes are a prototype behind a switch, and every path to a note action asks it.
#[test]
fn notes_are_on() {
    let off = crate::support::data_dir();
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

    let on = crate::support::data_dir();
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

/// A history row in the core's clipboard history, and the object a panel would send for it.
fn a_history_row(core: &'static sill_core::core::Core, text: &str, html: Option<&str>) -> Object {
    use sill_core::clipboard::kind::Kind;
    use sill_core::clipboard::store::Recording;

    let id = core
        .clipboard_history
        .as_ref()
        .expect("the history opens in the data folder")
        .store()
        .record(Recording {
            hash: text,
            kind: Kind::Text,
            text,
            html,
            app: None,
            app_path: None,
            bytes: text.len() as i64,
            now: 1_700_000_000,
        })
        .expect("a row is recorded");
    Object {
        kind: ObjectKind::ClipboardEntry,
        id: id.to_string(),
        target: text.into(),
        title: text.into(),
        mode: String::new(),
    }
}

/// A history row is read back by its id, and anything else is refused by name.
#[test]
fn clipboard_entry_of() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let ctx = ActionCtx::new(built.core);
    let row = a_history_row(built.core, "the copied line", None);

    let (id, entry) = sill_core::actions::clipboard_entry_of(&ctx, &row).expect("the row is read");
    assert_eq!((id.to_string(), entry.text.as_str()), (row.id.clone(), "the copied line"));

    let gone = Object { id: "999".into(), ..row.clone() };
    assert_eq!(
        sill_core::actions::clipboard_entry_of(&ctx, &gone).err().as_deref(),
        Some("that entry is no longer in the history")
    );
    let unnamed = Object { id: "row".into(), ..row };
    assert_eq!(
        sill_core::actions::clipboard_entry_of(&ctx, &unnamed).err().as_deref(),
        Some("that clipboard row cannot be looked up")
    );
}

/// A row's formatting goes with it when it is copied again; anything not a row has no payload.
#[test]
fn stored_payload() {
    use sill_core::clipboard::write::Payload;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let ctx = ActionCtx::new(built.core);
    let rich = a_history_row(built.core, "bold words", Some("<b>bold words</b>"));

    assert_eq!(
        sill_core::actions::stored_payload(&ctx, &rich),
        Some(Payload::Rich {
            html: "<b>bold words</b>".into(),
            text: "bold words".into(),
        }),
        "the stored row, formatting and all"
    );
    let file = Object { kind: ObjectKind::File, ..rich };
    assert_eq!(sill_core::actions::stored_payload(&ctx, &file), None, "only a history row has one");
}

/// A media key drops the reading of what is playing, so the row shows the change.
#[test]
fn media_changed() {
    let temp = crate::support::data_dir();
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
    let temp = crate::support::data_dir();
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
