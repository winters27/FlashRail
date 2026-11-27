//! `pickers`: Windows' own pickers, shown unowned with the launcher put away first.

use std::time::{Duration, Instant};

use flashrail_core::pickers::{pick, Back};
use flashrail_core::presenter::{Call, DialogAnswer, DialogRequest, Dismiss};

use crate::support::core_in;

fn chosen() -> DialogAnswer {
    DialogAnswer::Paths(vec![std::path::PathBuf::from(r"C:\Chosen")])
}

/// The launcher is put away, then the picker is shown: in that order, and nothing in between.
#[test]
fn a_picker_puts_the_launcher_away_first() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    built.shell.answer(chosen());
    let request = DialogRequest::pick_folder("Choose a folder");
    let answer = core
        .threads
        .handle()
        .block_on(pick(core, request.clone(), Back::Stay));
    assert_eq!(answer, chosen());
    assert_eq!(
        built.shell.calls(),
        vec![Call::Dismiss(Dismiss::Restore), Call::Dialog(request)]
    );
}

/// A session no command runs: a form's picker for it counts as open and summons nothing after.
const FORM: &str = "form";

/// A picker open holds nothing on screen: the launcher is away, and no hold stops a click away
/// from dismissing it (m10).
#[test]
fn a_form_picker_holds_nothing() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let answer = built.shell.answer_later();
    let picking = core.threads.handle().spawn(pick(
        core,
        DialogRequest::pick_folder("Choose a folder"),
        Back::ToView(FORM.into()),
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    while core.pickers.count() == 0 {
        assert!(Instant::now() < deadline, "the picker never opened");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        !core.dismiss_on_blur.held(),
        "an open picker holds the launcher on screen"
    );
    let _ = answer.send(chosen());
    assert_eq!(
        crate::support::within(core, "the pick", picking).expect("the pick ended"),
        chosen()
    );
    assert_eq!(core.pickers.count(), 0);
}

/// An extension form's picker brings the launcher back to the form once it answers, while its
/// command still runs; for a command that has ended, nothing is summoned.
#[test]
fn an_extension_form_picker_brings_its_view_back() {
    use flashrail_core::action::ActionCtx;
    use flashrail_core::presenter::Summon;

    let _alone = crate::support::SPAWNING
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "hotkey": { "open": [], "switcher": "", "capture": "", "captureScreen": "" } }"#,
    )
    .expect("the preferences are written");
    let built = core_in(temp.path());
    let core = built.core;
    let opened = crate::support::within(
        core,
        "the command to open",
        flashrail_core::actions::open_extension_command(
            &ActionCtx::new(core),
            &crate::support::fixture_command("list-command.js", "fruit"),
            "fruit",
            None,
        ),
    )
    .expect("the command opens");
    let _ends = crate::support::EndsHost(core);
    let session = opened.session.expect("a running command");

    built.shell.clear();
    built.shell.answer(chosen());
    let answer = crate::support::within(
        core,
        "the picker",
        pick(
            core,
            DialogRequest::pick_folder("Choose a folder"),
            Back::ToView(session),
        ),
    );
    assert_eq!(answer, chosen());
    let calls = built.shell.calls();
    let at = |wanted: fn(&Call) -> bool| calls.iter().position(wanted);
    let dialog = at(|call| matches!(call, Call::Dialog(_))).expect("the picker was shown");
    let back = at(|call| matches!(call, Call::Summon(Summon::Show { .. })))
        .expect("the launcher did not come back to the form");
    assert!(
        back > dialog,
        "the launcher came back before the picker answered"
    );

    built.shell.clear();
    built.shell.answer(chosen());
    crate::support::within(
        core,
        "the picker",
        pick(
            core,
            DialogRequest::pick_folder("Choose a folder"),
            Back::ToView("ended".into()),
        ),
    );
    assert!(
        !built
            .shell
            .calls()
            .iter()
            .any(|call| matches!(call, Call::Summon(_))),
        "a picker for an ended command summoned the launcher"
    );
}

/// W1b (CHECK-DELTA-DIFF-CS3 m3): a picker of Flashrail's own left open (Import Settings here)
/// holds neither the views' release nor the extension host: no extension waits on it.
#[test]
fn flashrails_own_picker_left_open_holds_nothing_resident() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    core.launcher.set_release_after(Duration::from_millis(50));
    let answer = built.shell.answer_later();
    let picking = runtime.spawn(pick(
        core,
        DialogRequest::pick_file("Import Settings", "Settings", &["json"]),
        Back::Stay,
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    while !built
        .shell
        .calls()
        .iter()
        .any(|call| matches!(call, Call::Dialog(_)))
    {
        assert!(Instant::now() < deadline, "the picker never opened");
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        !flashrail_core::sleep::extension_waits(core),
        "Flashrail's own picker counts as an extension waiting"
    );
    let release = flashrail_core::sleep::release_after(core, Duration::from_millis(50));
    assert!(
        runtime.block_on(release).expect("the timer ran"),
        "the views were kept while Flashrail's own picker was open"
    );
    let _ = answer.send(DialogAnswer::Paths(Vec::new()));
    crate::support::within(core, "the pick", picking).expect("the pick ended");
}

/// While a picker is open, a hide's release lets go of no view; once it closes with the
/// launcher hidden, the release is armed again (M2).
#[test]
fn a_form_outlives_the_release_while_its_picker_is_open() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let runtime = core.threads.handle();
    core.launcher.set_release_after(Duration::from_millis(50));
    let answer = built.shell.answer_later();
    let picking = runtime.spawn(pick(
        core,
        DialogRequest::pick_file("Choose a file", "Files", &["txt"]),
        Back::ToView(FORM.into()),
    ));
    let deadline = Instant::now() + Duration::from_secs(5);
    while core.pickers.count() == 0 {
        assert!(Instant::now() < deadline, "the picker never opened");
        std::thread::sleep(Duration::from_millis(2));
    }
    let release = flashrail_core::sleep::release_after(core, Duration::from_millis(50));
    assert!(
        !runtime.block_on(release).expect("the timer ran"),
        "the views were let go while a picker was open"
    );

    built.shell.clear();
    let _ = answer.send(chosen());
    crate::support::within(core, "the pick", picking).expect("the pick ended");
    let deadline = Instant::now() + Duration::from_secs(5);
    while !built.shell.calls().contains(&Call::AnythingVisible) {
        assert!(
            Instant::now() < deadline,
            "no release was armed once the picker closed"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}
