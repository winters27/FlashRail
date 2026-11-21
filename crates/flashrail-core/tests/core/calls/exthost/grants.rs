//! `exthost::grants`: a permission is asked on a card once, written down, and told to a running command.

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use flashrail_core::action::{ActionCtx, Capability};
use flashrail_core::ai::approval::Asking;
use flashrail_core::core::Core;
use flashrail_core::exthost::UiEvent;

use crate::support::{core_in, EndsHost};

/// Answers the next cards raised, in turn, as a person would, and hands back the cards.
///
/// A card is up before its waiter is listening, so each answer is given until
/// the card is taken down, which only the waiter does.
fn answer(core: &'static Core, answers: Vec<bool>) -> JoinHandle<Vec<Asking>> {
    std::thread::spawn(move || {
        let mut seen: Vec<Asking> = Vec::new();
        for allowed in answers {
            let deadline = Instant::now() + Duration::from_secs(10);
            let card = loop {
                match core.approval.outstanding() {
                    Some(card) if !seen.iter().any(|old| old.id == card.id) => break card,
                    _ => {
                        assert!(Instant::now() < deadline, "no card was raised");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            };
            while core.approval.outstanding().is_some_and(|up| up.id == card.id) {
                core.approval.decide(&card.id, allowed);
                std::thread::sleep(Duration::from_millis(5));
            }
            seen.push(card);
        }
        seen
    })
}

/// What the data folder's grants file says one extension holds, read as the next start reads it.
fn written(core: &Core, extension: &str) -> Vec<Capability> {
    flashrail_core::exthost::grants::Grants::open(core.paths.data_dir()).held(extension)
}

/// A card per capability not already held: a yes is remembered and written down, a no is neither.
#[test]
fn allow() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    let answering = answer(core, vec![true, false]);
    let first = core.threads.handle().block_on(core.grants.allow(
        core,
        "raycast/clipboard",
        &[Capability::Ui, Capability::ClipboardRead],
    ));
    let refused = core.threads.handle().block_on(core.grants.allow(
        core,
        "raycast/clipboard",
        &[Capability::ClipboardRead, Capability::ClipboardWrite],
    ));
    let cards = answering.join().expect("both cards were answered");

    assert_eq!(first, Ok(()), "a yes allows it");
    assert_eq!(
        refused.err().as_deref(),
        Some("raycast/clipboard is not allowed to change what is on your clipboard. Grant it in Settings, under Extensions."),
        "a no names what was refused and where to grant it"
    );
    assert_eq!(cards.len(), 2, "drawing is never asked about, and a held permission is not asked again");
    assert_eq!(cards[0].title, "raycast/clipboard wants permission");
    assert_eq!(cards[0].subject, "read your clipboard, including its history");
    assert_eq!(cards[1].subject, "change what is on your clipboard");
    assert_eq!(
        core.grants.held("raycast/clipboard"),
        vec![Capability::ClipboardRead],
        "a refusal is not written down"
    );
    assert_eq!(written(core, "raycast/clipboard"), vec![Capability::ClipboardRead]);
}

/// One card for a module's whole cost, in the gate's own words; a yes holds every part of it.
#[test]
fn allow_together() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    let answering = answer(core, vec![true]);
    let allowed = core.threads.handle().block_on(core.grants.allow_together(
        core,
        "raycast/files",
        &[Capability::FileRead, Capability::FileWrite],
        "read and change files directly",
    ));
    let cards = answering.join().expect("the card was answered");

    assert_eq!(allowed, Ok(()));
    assert_eq!(cards.len(), 1, "one card for the module");
    assert_eq!(cards[0].subject, "read and change files directly");
    assert_eq!(
        core.grants.held("raycast/files"),
        vec![Capability::FileRead, Capability::FileWrite]
    );

    // Everything is held now, so nothing is asked.
    let again = core.threads.handle().block_on(core.grants.allow_together(
        core,
        "raycast/files",
        &[Capability::FileRead, Capability::FileWrite],
        "read and change files directly",
    ));
    assert_eq!(again, Ok(()));
    assert_eq!(core.approval.outstanding(), None, "no second card");
}

/// What an extension holds is what the core's store holds for it, and a new core reads it back.
#[test]
fn for_extension() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    core.grants
        .grant(core, "raycast/window", &[Capability::SystemControl]);

    assert_eq!(
        flashrail_core::exthost::grants::for_extension(core, "raycast/window"),
        vec![Capability::SystemControl]
    );
    assert!(
        flashrail_core::exthost::grants::for_extension(core, "raycast/other").is_empty(),
        "an extension nobody granted anything can draw and nothing else"
    );

    let again = core_in(temp.path());
    assert_eq!(
        flashrail_core::exthost::grants::for_extension(again.core, "raycast/window"),
        vec![Capability::SystemControl],
        "the grant was written down and read back"
    );
}

/// A command already running is told what its extension now holds, and no host is started to say it.
#[test]
fn announce() {
    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    // Nothing is running: telling it starts nothing.
    core.threads
        .handle()
        .block_on(core.grants.announce(core, "second-thoughts"))
        .expect("the announcement ran");
    assert!(
        core.threads
            .handle()
            .block_on(flashrail_core::host::running_host(&core.host))
            .is_none(),
        "announcing started the extension host"
    );

    assert!(core.start(), "the core starts, and with it the window's events");
    let (_s, events) = crate::support::extension_ui(core);
    core.grants.grant(
        core,
        "second-thoughts",
        &[Capability::FileRead, Capability::FileWrite, Capability::Network],
    );

    let record =
        crate::support::fixture_command("keeps-using-what-it-was-given.js", "second-thoughts");
    let opened = core
        .threads
        .handle()
        .block_on(flashrail_core::actions::open_extension_command(
            &ActionCtx::new(core),
            &record,
            "Second Thoughts",
            None,
        ))
        .expect("the command opens");
    let _ends = EndsHost(core);
    let session = opened.session.expect("a running command");

    // The action is drawn with the first render, and the report arrives in a later one.
    let mut handler = None;
    crate::support::next_ui(&events, "the granted worker's report", |event| match event {
        UiEvent::Render { session: s, ops } if *s == session => {
            let ops = ops.to_string();
            if handler.is_none() {
                handler = handler_in(&ops);
            }
            ops.contains("disk-reached").then_some(())
        }
        _ => None,
    });
    let handler = handler.expect("an action was drawn");

    core.grants
        .revoke(core, "second-thoughts", &Capability::FileRead);
    crate::support::within(
        core,
        "the announcement",
        core.grants.announce(core, "second-thoughts"),
    )
    .expect("the announcement ran");

    let host = crate::support::within(
        core,
        "the host",
        flashrail_core::host::running_host(&core.host),
    )
    .expect("the host is still running");

    // The same worker, trying again, no longer holds the disk: it is asked
    // for it on a card, and a no is what it reports.
    let answering = answer(core, vec![false]);
    crate::support::within(
        core,
        "the action",
        host.activate_handler(&session, &handler, serde_json::json!([])),
    )
    .expect("the action is run");
    let cards = answering.join().expect("the card was answered");
    assert_eq!(cards[0].title, "second-thoughts wants permission");
    assert_eq!(cards[0].subject, "read and change files directly", "one card for the module, in the gate's words");

    crate::support::next_ui(&events, "the revoked worker's report", |event| match event {
        UiEvent::Render { session: s, ops } if *s == session => {
            ops.to_string().contains("disk-refused").then_some(())
        }
        _ => None,
    });
}

/// The first action handler drawn in a render's operations, if it draws one.
fn handler_in(ops: &str) -> Option<String> {
    let at = ops.find("\"$handler\":\"")? + "\"$handler\":\"".len();
    ops[at..].split('"').next().map(str::to_string)
}
