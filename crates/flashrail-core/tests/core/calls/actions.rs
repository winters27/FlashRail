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

/// What an irreversible row does, through the seam that never does it: a counter stands in for
/// the machine, which a case that ran the real thing would switch off or empty.
fn counting() -> (
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    impl FnOnce(&'static flashrail_core::core::Core) -> Result<String, String> + Send + 'static,
) {
    let done = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let saw = done.clone();
    (done, move |_| {
        saw.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok("Done.".to_string())
    })
}

/// The launcher was put away since the case last cleared the shell's calls.
fn dismissed(built: &crate::support::Built) -> bool {
    built.shell.calls().contains(&flashrail_core::presenter::Call::Dismiss(
        flashrail_core::presenter::Dismiss::Restore,
    ))
}

/// An irreversible row asks a card first and does nothing until its confirm button is pressed;
/// then the launcher is put away.
#[test]
fn once_answered() {
    use flashrail_core::questions::Answer;
    use flashrail_core::recycle_bin::Held;
    use flashrail_core::system::Irreversible;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let bin = Irreversible::EmptyRecycleBin(Held {
        bytes: 4_000_000_000,
        items: 412,
    });

    let (done, apply) = counting();
    let asking = runtime.spawn(async move {
        flashrail_core::actions::once_answered_by(&ActionCtx::new(core), bin, apply).await
    });
    let front = crate::support::front(core);
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 0, "it ran before the answer");
    assert!(!dismissed(&built), "the launcher went away before the answer");
    core.questions.answer(core, front.id, Answer::Confirmed);
    let answered = crate::support::within(core, "the asking", asking).expect("ran").expect("the answer is done");
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 1, "the confirm did it");
    assert_eq!(answered.message, "Done.");
    assert!(dismissed(&built), "and then the launcher got out of the way");
}

/// A power row asks a destructive card, Cancel focused, that lapses when the launcher hides;
/// only its confirm button runs it. Sleep asks nothing (M4, D294).
#[test]
fn a_power_row_asks_a_card_and_only_confirm_runs_it() {
    use flashrail_core::questions::Answer;
    use flashrail_core::system::{Irreversible, Power};

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let ask = |power: Power| {
        let (done, apply) = counting();
        let asking = runtime.spawn(async move {
            flashrail_core::actions::once_answered_by(&ActionCtx::new(core), Irreversible::Power(power), apply)
                .await
        });
        (done, asking)
    };

    // Cancel: nothing happens, and the launcher stays.
    let (done, asking) = ask(Power::Shutdown);
    let front = crate::support::front(core);
    assert_eq!(
        (front.title.as_str(), front.text.as_str(), front.confirm.as_str(), front.destructive),
        ("Shut Down?", "Unsaved work in open programs may be lost.", "Shut Down", true)
    );
    core.questions.answer(core, front.id, Answer::Cancelled);
    let said = crate::support::within(core, "the asking", asking).expect("ran").expect("asked");
    assert_eq!(said.message, "Nothing was changed");
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 0, "a Cancel shut the machine down");
    assert!(!dismissed(&built));

    // The launcher hiding: the card lapses, and nothing happens.
    let (done, asking) = ask(Power::Restart);
    crate::support::front(core);
    flashrail_core::summon::went_away(core);
    crate::support::within(core, "the asking", asking).expect("ran").expect("asked");
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 0, "a hide restarted the machine");
    assert!(core.questions.front().is_none(), "the card outlived the launcher");

    // Confirm: it runs, once, and the launcher goes.
    let (done, asking) = ask(Power::SignOut);
    let front = crate::support::front(core);
    core.questions.answer(core, front.id, Answer::Confirmed);
    crate::support::within(core, "the asking", asking).expect("ran").expect("done");
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(dismissed(&built));

    // Sleep loses nothing and asks nothing.
    let (done, asking) = ask(Power::Sleep);
    crate::support::within(core, "the asking", asking).expect("ran").expect("done");
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 1, "sleep asked first");
}

/// Emptying the bin asks a card that names what goes (M4).
#[test]
fn the_bin_card_names_what_goes() {
    use flashrail_core::questions::Answer;
    use flashrail_core::recycle_bin::Held;
    use flashrail_core::system::Irreversible;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let (done, apply) = counting();
    let bin = Irreversible::EmptyRecycleBin(Held {
        bytes: 3_972_844_749,
        items: 412,
    });
    let asking = runtime.spawn(async move {
        flashrail_core::actions::once_answered_by(&ActionCtx::new(core), bin, apply).await
    });
    let front = crate::support::front(core);
    assert_eq!(
        (front.title.as_str(), front.text.as_str(), front.confirm.as_str(), front.destructive),
        (
            "Empty Recycle Bin?",
            "Permanently delete 3.7 GB in 412 items. This cannot be undone.",
            "Empty",
            true
        )
    );
    core.questions.answer(core, front.id, Answer::Cancelled);
    crate::support::within(core, "the asking", asking).expect("ran").expect("asked");
    assert_eq!(done.load(std::sync::atomic::Ordering::SeqCst), 0);
    drop(built);
}

/// Quit All asks in the launcher, which stays up while it asks, and is put away only after a yes,
/// so the programs' own save prompts come forward.
#[test]
fn quit_all_asks_in_the_launcher_and_dismisses_only_after_yes() {
    use flashrail_core::questions::Answer;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let ask = || {
        let closed = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let saw = closed.clone();
        let asking = runtime.spawn(async move {
            flashrail_core::actions::quit_all_asked(&ActionCtx::new(core), 7, move || {
                saw.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Ok("Asked 7 programs to close".to_string())
            })
            .await
        });
        (closed, asking)
    };

    let (closed, asking) = ask();
    let front = crate::support::front(core);
    assert_eq!(
        (front.title.as_str(), front.text.as_str(), front.confirm.as_str(), front.destructive),
        (
            "Quit All Applications",
            "Ask 7 programs to close? Any with unsaved work will ask you first.",
            "Close Them",
            true
        )
    );
    assert!(!dismissed(&built), "the launcher went away before the question");
    core.questions.answer(core, front.id, Answer::Cancelled);
    let said = crate::support::within(core, "the asking", asking).expect("ran").expect("asked");
    assert_eq!(said.message, "Left everything open");
    assert_eq!(closed.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(!dismissed(&built), "a Cancel put the launcher away");

    let (closed, asking) = ask();
    let front = crate::support::front(core);
    assert!(!dismissed(&built));
    core.questions.answer(core, front.id, Answer::Confirmed);
    let said = crate::support::within(core, "the asking", asking).expect("ran").expect("asked");
    assert_eq!(said.message, "Asked 7 programs to close");
    assert_eq!(closed.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert!(dismissed(&built), "a yes left the launcher over the programs' own prompts");
}

/// A display row, for the mode `width` x `height` at `hz` on the case's stand-in display.
fn display_row(width: u32, height: u32, hz: u32) -> (flashrail_core::displays::Mode, Object) {
    let mode = flashrail_core::displays::Mode {
        device: r"\\.\DISPLAY1".to_string(),
        display: 1,
        width,
        height,
        hz,
        current: false,
    };
    let row = Object {
        kind: ObjectKind::DisplayMode,
        id: "display-mode".into(),
        target: flashrail_core::displays::target_of(&mode),
        title: flashrail_core::displays::said(&mode),
        mode: "display".into(),
        address: None,
        program: None,
    };
    (mode, row)
}

/// Runs the display row `row` through the registry, as Enter on it does.
async fn use_mode(
    core: &'static flashrail_core::core::Core,
    row: Object,
) -> Result<flashrail_core::action::Outcome, String> {
    let registry = flashrail_core::actions::builtins();
    let action = registry.get("flashrail.display.setMode").expect("the action is shipped");
    registry.perform(&ActionCtx::new(core), action.as_ref(), &row).await
}

/// A mode is tried dynamically (flags 0, nothing written) and saved only on Keep
/// (`CDS_UPDATEREGISTRY`); a Revert applies the mode before with flags 0. The launcher stays,
/// placed again on its display, and the card counts down.
#[test]
fn a_display_mode_is_tried_dynamically_and_saved_only_on_keep() {
    use flashrail_core::displays::Commit;
    use flashrail_core::presenter::Call;
    use flashrail_core::questions::Answer;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let (wanted, row) = display_row(1920, 1080, 60);
    let modes = |built: &crate::support::Built| -> Vec<(u32, Commit)> {
        built.displays.calls().into_iter().map(|(_, mode, commit)| (mode.width, commit)).collect()
    };

    let trying = runtime.spawn(use_mode(core, row.clone()));
    let front = crate::support::front(core);
    assert_eq!(modes(&built), vec![(1920, Commit::Try)], "tried with the registry written");
    assert_eq!(
        (front.title.as_str(), front.text.as_str(), front.confirm.as_str(), front.cancel.as_str()),
        ("Keep these display settings?", "1920 x 1080, 60 Hz", "Keep", "Revert")
    );
    assert!(!front.destructive && front.deadline.is_some());
    assert!(
        built.shell.calls().iter().any(|call| matches!(call, Call::ResizeLauncher(_))),
        "the launcher was not placed again on its display"
    );
    assert!(!dismissed(&built), "the launcher went away to ask");
    core.questions.answer(core, front.id, Answer::Confirmed);
    let kept = crate::support::within(core, "the mode tried", trying).expect("ran").expect("kept");
    assert_eq!(kept.message, "Set 1920 x 1080, 60 Hz");
    assert_eq!(modes(&built), vec![(1920, Commit::Try), (1920, Commit::Keep)]);

    let reverting = runtime.spawn(use_mode(core, row));
    let front = crate::support::front(core);
    core.questions.answer(core, front.id, Answer::Cancelled);
    let reverted = crate::support::within(core, "the mode reverted", reverting).expect("ran").expect("reverted");
    // The stand-in shows the kept mode now, so the try's revert puts that back, dynamically.
    assert_eq!(
        reverted.message,
        format!("Put back {}", flashrail_core::displays::said(&wanted))
    );
    assert_eq!(
        modes(&built)[2..],
        [(1920, Commit::Try), (1920, Commit::Try)],
        "a revert wrote the registry"
    );
}

/// At its deadline the display question reverts the mode, hidden or shown, and says so; the
/// late-Keep box is gone with the box. Paused time, so fifteen seconds pass at once.
#[test]
fn a_display_mode_reverts_at_its_deadline_with_the_launcher_hidden() {
    use flashrail_core::displays::Commit;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let (_, row) = display_row(1920, 1080, 60);
    // The person clicked away: the launcher is hidden while the card counts.
    drop(flashrail_core::summon::dismiss(core, flashrail_core::presenter::Dismiss::Blur));
    let paused = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("a paused runtime");
    let outcome = paused.block_on(use_mode(core, row)).expect("reverted");
    assert_eq!(outcome.message, "Put back 2560 x 1440, 144 Hz");
    let commits: Vec<(u32, Commit)> = built
        .displays
        .calls()
        .into_iter()
        .map(|(_, mode, commit)| (mode.width, commit))
        .collect();
    assert_eq!(commits, vec![(1920, Commit::Try), (2560, Commit::Try)]);
}

/// At its deadline the display question takes its own card back: nothing is left on screen for
/// a late Keep to press (R2-SOURCES m14).
#[test]
fn a_display_question_withdraws_itself_at_its_deadline() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let (_, row) = display_row(1920, 1080, 60);
    let fronts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let into = fronts.clone();
    let _heard = core
        .bus
        .subscribe::<flashrail_core::questions::QuestionChanged>(move |front| {
            into.lock().unwrap().push(front.as_ref().map(|front| front.title.clone()));
        });
    let paused = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .expect("a paused runtime");
    paused.block_on(use_mode(core, row)).expect("reverted");
    assert!(core.questions.front().is_none(), "the card outlived its deadline");
    assert_eq!(
        *fronts.lock().unwrap(),
        vec![Some("Keep these display settings?".to_string()), None],
        "the card was not taken back at its deadline"
    );
    drop(built);
}

/// Undoing a kept mode applies the mode before the try and saves it; what the Keep answered is
/// never taken for the mode to go back to (m6).
#[test]
fn undoing_a_kept_mode_saves_the_old_one() {
    use flashrail_core::displays::Commit;
    use flashrail_core::questions::Answer;

    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    let (_, row) = display_row(1920, 1080, 60);
    let trying = runtime.spawn(use_mode(core, row));
    let front = crate::support::front(core);
    core.questions.answer(core, front.id, Answer::Confirmed);
    let kept = crate::support::within(core, "the mode tried", trying).expect("ran").expect("kept");
    let undo = kept.undo.expect("a kept mode can be undone");
    flashrail_core::action::undo(core, &undo).expect("undone");
    let last = built.displays.calls().pop().expect("the undo set a mode");
    assert_eq!(
        (last.1.width, last.1.height, last.1.hz, last.2),
        (2560, 1440, 144, Commit::Keep),
        "the undo did not save the mode before the try"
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
