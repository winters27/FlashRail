//! `actions`: the services of the shipped actions.

pub mod clipboard;
pub mod conversation;
pub mod extension;
pub mod mcp;
pub mod note;
pub mod open;
pub mod press;
pub mod row;

use flashrail_core::action::ActionCtx;
use flashrail_core::object::{Object, ObjectKind};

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
            .block_on(flashrail_core::actions::notes_are_on(&ActionCtx::new(built.core)))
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
            .block_on(flashrail_core::actions::notes_are_on(&ActionCtx::new(built.core))),
        Ok(()),
        "the switch in the core's preferences lets a note action run"
    );
}

/// A history row in the core's clipboard history, and the object a panel would send for it.
fn a_history_row(core: &'static flashrail_core::core::Core, text: &str, html: Option<&str>) -> Object {
    use flashrail_core::clipboard::kind::Kind;
    use flashrail_core::clipboard::store::Recording;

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
        address: None,
        program: None,
    }
}

/// A history row is read back by its id, and anything else is refused by name.
#[test]
fn clipboard_entry_of() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let ctx = ActionCtx::new(built.core);
    let row = a_history_row(built.core, "the copied line", None);

    let (id, entry) = flashrail_core::actions::clipboard_entry_of(&ctx, &row).expect("the row is read");
    assert_eq!((id.to_string(), entry.text.as_str()), (row.id.clone(), "the copied line"));

    let gone = Object { id: "999".into(), ..row.clone() };
    assert_eq!(
        flashrail_core::actions::clipboard_entry_of(&ctx, &gone).err().as_deref(),
        Some("that entry is no longer in the history")
    );
    let unnamed = Object { id: "row".into(), ..row };
    assert_eq!(
        flashrail_core::actions::clipboard_entry_of(&ctx, &unnamed).err().as_deref(),
        Some("that clipboard row cannot be looked up")
    );
}

/// A row's formatting goes with it when it is copied again; anything not a row has no payload.
#[test]
fn stored_payload() {
    use flashrail_core::clipboard::write::Payload;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let ctx = ActionCtx::new(built.core);
    let rich = a_history_row(built.core, "bold words", Some("<b>bold words</b>"));

    assert_eq!(
        flashrail_core::actions::stored_payload(&ctx, &rich),
        Some(Payload::Rich {
            html: "<b>bold words</b>".into(),
            text: "bold words".into(),
        }),
        "the stored row, formatting and all"
    );
    let file = Object { kind: ObjectKind::File, ..rich };
    assert_eq!(flashrail_core::actions::stored_payload(&ctx, &file), None, "only a history row has one");
}

/// A media key drops the reading of what is playing, so the row shows the change.
#[test]
fn media_changed() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.core.fresh_media.renew(None);
    assert_eq!(built.core.fresh_media.held(), (Some(None), false), "a fresh reading is held");

    flashrail_core::actions::media_changed(&ActionCtx::new(built.core));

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
        address: None,
        program: None,
    };

    let said = built
        .core
        .threads
        .handle()
        .block_on(flashrail_core::actions::nudge(&ActionCtx::new(built.core), &object, |v| v + 0.1));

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

/// An extension command opens in the core's host, with what its extension was allowed, and its opening is timed.
#[test]
fn open_extension_command() {
    use flashrail_core::action::Capability;
    use flashrail_core::exthost::UiEvent;

    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    assert!(core.start(), "the core starts, and with it the window's events");
    let (_s, events) = crate::support::extension_ui(core);

    // Allowed ahead of time, as the install screen does: the worker's own
    // gate is handed that list when the command loads, and nothing is asked.
    core.grants.grant(
        core,
        "second-thoughts",
        &[Capability::FileRead, Capability::FileWrite, Capability::Network],
    );
    let record =
        crate::support::fixture_command("keeps-using-what-it-was-given.js", "second-thoughts");
    let ctx = ActionCtx::new(core);
    let opened = core
        .threads
        .handle()
        .block_on(flashrail_core::actions::open_extension_command(&ctx, &record, "Second Thoughts", None))
        .expect("the command opens");
    let _ends = crate::support::EndsHost(core);

    assert_eq!(opened.message, "Ran Second Thoughts");
    let session = opened.session.expect("a running command");
    let host = core
        .threads
        .handle()
        .block_on(flashrail_core::host::running_host(&core.host))
        .expect("the command started the core's host");
    assert_eq!(host.extension_of(&session).as_deref(), Some("second-thoughts"));

    crate::support::next_ui(&events, "the worker's report", |event| match event {
        UiEvent::Render { session: s, ops } if *s == session => {
            let ops = ops.to_string();
            assert!(!ops.contains("disk-refused"), "the worker was not handed its grants: {ops}");
            ops.contains("disk-reached").then_some(())
        }
        _ => None,
    });

    let opening = core
        .timings
        .report()
        .extensions
        .into_iter()
        .find(|one| one.name == "second-thoughts")
        .expect("the opening is timed, from the action to the first drawing");
    assert!(opening.cold.is_some() && opening.warm.is_none(), "the first opening starts the host");

    // A second opening of the same command finds the host already up.
    core.threads
        .handle()
        .block_on(flashrail_core::actions::open_extension_command(&ctx, &record, "Second Thoughts", None))
        .expect("the command opens again");
    crate::support::next_ui(&events, "the second worker's drawing", |event| match event {
        UiEvent::Render { session: s, .. } if *s != session => Some(()),
        _ => None,
    });
    let opening = core
        .timings
        .report()
        .extensions
        .into_iter()
        .find(|one| one.name == "second-thoughts")
        .expect("still timed");
    assert!(opening.warm.is_some(), "a second opening is a warm one");

    // A command whose required setting nobody filled in is refused by name.
    let mut needs_a_key = record.clone();
    needs_a_key.manifest = serde_json::from_value(serde_json::json!({
        "preferences": [{ "name": "apiKey", "title": "API Key", "type": "password", "required": true }]
    }))
    .ok();
    let refused = core.threads.handle().block_on(flashrail_core::actions::open_extension_command(
        &ctx,
        &needs_a_key,
        "Second Thoughts",
        None,
    ));
    assert_eq!(
        refused.err().as_deref(),
        Some("Second Thoughts needs API Key before it can run. Set it in Settings, under Extensions.")
    );
}

/// An irreversible row asks first; only a second press after a pause does it, and
/// then the launcher is put away.
#[test]
fn once_answered() {
    use flashrail_core::presenter::{Call, Dismiss};
    use flashrail_core::system::Irreversible;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let ctx = ActionCtx::new(core);
    let runtime = core.threads.handle();

    let asked = runtime.block_on(flashrail_core::actions::once_answered(
        &ctx,
        Irreversible::EmptyRecycleBin,
        "Empty the recycle bin? Press again to confirm.".to_string(),
    ))
    .expect("asking does not fail");
    assert_eq!(asked.message, "Empty the recycle bin? Press again to confirm.");
    assert!(built.shell.calls().is_empty(), "a question keeps the launcher up to be answered");

    // Asked long enough ago to be answered, as a second press after a pause is.
    core.asked.pressed_at(
        Irreversible::EmptyRecycleBin,
        std::time::Instant::now() - std::time::Duration::from_secs(2),
    );
    let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let saw = done.clone();
    let answered = runtime.block_on(flashrail_core::actions::once_answered_by(
        &ctx,
        Irreversible::EmptyRecycleBin,
        "Empty the recycle bin? Press again to confirm.".to_string(),
        move |_| {
            saw.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok("Emptied.".to_string())
        },
    ))
    .expect("the answer is done");
    assert!(done.load(std::sync::atomic::Ordering::SeqCst), "the second press did it");
    assert_eq!(answered.message, "Emptied.");
    assert_eq!(
        built.shell.calls(),
        vec![Call::Dismiss(Dismiss::Restore)],
        "and then the launcher got out of the way"
    );
}

/// Flashrail's own private-mode row flips the setting through the settings save, and says what it is now.
#[test]
fn run() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    // Every hotkey off first, so the save this row makes installs no keyboard hook here.
    let mut prefs = runtime.block_on(async { core.prefs.inner.lock().await.clone() });
    prefs.hotkey.summon.clear();
    prefs.hotkey.switcher.clear();
    prefs.hotkey.capture.clear();
    prefs.hotkey.capture_screen.clear();
    runtime
        .block_on(flashrail_core::commands::settings::set_preferences(core, prefs))
        .expect("the hotkeys are off");

    let registry = flashrail_core::actions::builtins();
    let action = registry.get("flashrail.runBuiltin").expect("the action is shipped");
    let row = Object {
        kind: ObjectKind::Builtin,
        id: "private".into(),
        target: flashrail_core::registry::PRIVATE_MODE.into(),
        title: "Private Mode".into(),
        mode: "builtin".into(),
        address: None,
        program: None,
    };
    let said = runtime
        .block_on(registry.perform(&ActionCtx::new(core), action.as_ref(), &row))
        .map(|done| done.message);

    assert_eq!(
        said.as_deref(),
        Ok("Private mode on. The clipboard history, dictation and screen capture are paused.")
    );
    assert!(core.privacy.paused(), "the capture mirror reads private");
    let on_disk = flashrail_core::preferences::Preferences::load(&flashrail_core::preferences::path(temp.path()));
    assert!(on_disk.privacy.paused, "the file in the data folder says so");
}
