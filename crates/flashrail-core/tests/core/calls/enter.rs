//! `launcher::enter`: Enter on a result row, carried out by the brain.

use flashrail_core::launcher::enter::{open as enter_open, Follow};
use flashrail_core::launcher::rows::Row;

use crate::support::core_in;

fn row(id: &str, mode: &str, title: &str, subtitle: &str) -> Row {
    Row {
        id: id.to_string(),
        title: title.to_string(),
        mode: mode.to_string(),
        subtitle: subtitle.to_string(),
        target: title.to_string(),
        ..Row::default()
    }
}

/// **Quick AI's fallback asks what was typed as Tab asks it** (D235): with nobody set up to
/// answer, the status line says so and how to set one up, the launcher stays, and nothing is
/// counted.
#[test]
fn quick_ai_asks_as_tab_asks() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let asked = built
        .core
        .threads
        .handle()
        .block_on(enter_open(
            built.core,
            row("fallback:quickAi", "websearch", "Quick AI", ""),
            "qqzzv".to_string(),
        ))
        .expect("Quick AI failed");
    assert_eq!(
        (asked.message.as_str(), asked.follow),
        (
            "No AI key yet. Add one in Settings: Google AI Studio gives one with a free plan in most countries.",
            Follow::Nothing
        )
    );
    assert_eq!(
        built
            .core
            .registry
            .ranking()
            .frecency
            .count("fallback:quickAi"),
        0
    );
    assert!(
        built.platform.calls().is_empty(),
        "Quick AI opened something"
    );
}

/// An answer is copied by its own action, with the sum it answers; a row whose view is not
/// drawn natively is refused by name; a row with no rule of its own goes through the index,
/// which says so for an id it does not hold.
#[test]
fn open() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let run = |r: Row| {
        built
            .core
            .threads
            .handle()
            .block_on(enter_open(built.core, r, "2+2".to_string()))
    };

    let copied = run(row("answer:2+2", "answer", "4", "2+2")).expect("the answer is copied");
    assert_eq!(copied.follow, Follow::Nothing);
    assert_eq!(
        built.platform.clipboard().text.as_deref(),
        Some("4"),
        "Enter on an answer did not copy it"
    );

    let script = run(row(
        "script:demo",
        "script",
        "Demo Script",
        "",
    ))
    .expect("Enter on a script opens the native script runner");
    assert_eq!(
        script.follow,
        Follow::RunScript {
            path: "Demo Script".to_string(),
            title: "Demo Script".to_string(),
            args: Vec::new(),
        }
    );

    let ql = run(row(
        "quicklink:gh",
        "quicklink-arg",
        "GitHub Search",
        "https://github.com/search?q={query}",
    ))
    .expect("Enter on a quicklink with a hole prompts natively");
    assert_eq!(
        ql.follow,
        Follow::FillQuicklink {
            id: "GitHub Search".to_string(),
            title: "GitHub Search".to_string(),
            link: "https://github.com/search?q={query}".to_string(),
        }
    );

    let app_vol = run(row(
        "flashrail:appVolume",
        "builtin",
        "App Volume",
        "",
    ))
    .expect("App Volume opens natively");
    assert_eq!(app_vol.follow, Follow::OpenAppVolume);

    let procs = run(row("flashrail:processes", "builtin", "Processes", ""))
        .expect("Processes opens natively");
    assert_eq!(procs.follow, Follow::OpenProcesses);

    let controls = run(row(
        "flashrail:controls",
        "builtin",
        "Press On Screen",
        "",
    ))
    .expect("Window Controls opens natively");
    assert_eq!(controls.follow, Follow::OpenControls);

    let ws = run(row(
        "flashrail:save-workspace",
        "builtin",
        "Save Workspace",
        "",
    ))
    .expect("Save Workspace opens natively");
    assert_eq!(ws.follow, Follow::OpenSaveWorkspace);

    let widgets = run(row("flashrail:widgets", "builtin", "Widgets", ""))
        .expect("Widgets opens natively");
    assert_eq!(widgets.follow, Follow::OpenWidgets);

    let store = run(row("flashrail:store", "builtin", "Extension Store", ""))
        .expect("Extension Store opens natively");
    assert_eq!(store.follow, Follow::OpenStore { updates: false, widgets: false });

    let store_upd = run(row(
        "flashrail:store-updates",
        "builtin",
        "Update Extensions",
        "",
    ))
    .expect("Extension Store updates opens natively");
    assert_eq!(store_upd.follow, Follow::OpenStore { updates: true, widgets: false });

    let widget_store = run(row("flashrail:store-widgets", "builtin", "Widget Store", ""))
        .expect("the Widget Store opens natively");
    assert_eq!(
        widget_store.follow,
        Follow::OpenStore { updates: false, widgets: true }
    );

    let clipboard = run(row(
        "flashrail:clipboard",
        "builtin",
        "Clipboard History",
        "",
    ))
    .expect("Clipboard History opens natively");
    assert_eq!(clipboard.follow, Follow::OpenClipboard);

    let emoji = run(row("flashrail:emoji", "builtin", "Emoji Picker", ""))
        .expect("Emoji Picker opens natively");
    assert_eq!(emoji.follow, Follow::OpenEmoji);

    // Conversations, with nothing asked yet, says so and stays; once something was asked it
    // opens the native AI Chat window focused on the conversations list.
    let conversations = || row("flashrail:conversations", "builtin", "Conversations", "");
    let nothing = run(conversations()).expect("Conversations with nothing asked failed");
    assert_eq!(
        (nothing.message.as_str(), nothing.follow),
        ("Nothing has been asked yet.", Follow::Nothing)
    );
    assert_eq!(
        built
            .core
            .registry
            .ranking()
            .frecency
            .count("flashrail:conversations"),
        1,
        "Enter on Conversations with nothing asked was not counted as a use"
    );
    built.shell.draws(flashrail_core::presenter::Window::Ask);
    built.core.chat.begin("what is the time", 0);
    let asked = run(conversations()).expect("Conversations failed");
    assert_eq!((asked.message.as_str(), asked.follow), ("", Follow::Nothing));

    assert_eq!(
        run(row("app:nowhere", "app", "Nowhere", "")),
        Err("Could not open: no such command: app:nowhere".to_string())
    );
}

#[test]
fn capture_delay_last_region_and_annotate_rows_dispatch_through_enter() {
    use flashrail_core::platform::FakeScreen;
    use flashrail_core::presenter::{Call, Window};

    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "screenshot": { "after": "copy" } }"#,
    )
    .expect("prefs");
    let built = core_in(temp.path());
    let core = built.core;
    built.shell.draws(Window::Capture);
    built.platform.set_screen(FakeScreen {
        area: (0, 0, 8, 6),
        bgra: [5, 10, 15, 255],
    });
    let run = |r: Row| {
        core.threads
            .handle()
            .block_on(enter_open(core, r, String::new()))
    };

    for (id, secs) in [
        ("flashrail:capture-delay-3", 3u32),
        ("flashrail:capture-delay-5", 5u32),
        ("flashrail:capture-delay-10", 10u32),
    ] {
        let opened = run(row(id, "builtin", "Capture delayed", "")).expect("delay starts");
        assert_eq!(opened.follow, Follow::Nothing);
        assert!(
            built
                .shell
                .calls()
                .contains(&Call::Open(Window::Capture, format!("countdown:{secs}"))),
            "expected countdown:{secs}"
        );
        assert!(flashrail_core::commands::system::cancel_countdown(core));
        built.shell.clear();
    }

    let missing_region = run(row(
        "flashrail:capture-last-region",
        "builtin",
        "Capture Last Region",
        "",
    ));
    assert_eq!(
        missing_region,
        Err(flashrail_core::commands::system::NO_LAST_REGION.to_string())
    );

    flashrail_core::commands::system::remember_region(core, (1, 1, 4, 3)).expect("remember");
    core.workers
        .call(&core.threads, flashrail_core::workers::WorkerKind::SaveCopy, || Ok(()))
        .expect("flushed");
    let captured = run(row(
        "flashrail:capture-last-region",
        "builtin",
        "Capture Last Region",
        "",
    ))
    .expect("last region captured");
    assert_eq!(captured.message, "Copied a 4x3 picture");
    assert_eq!(core.recent.load_entries(core).expect("recent").len(), 1);

    let not_native = run(row(
        "flashrail:annotate-last-recording",
        "builtin",
        "Annotate Last Recording",
        "",
    ));
    assert!(not_native.is_err());

    built.shell.draws(Window::Markup);
    let no_recording = run(row(
        "flashrail:annotate-last-recording",
        "builtin",
        "Annotate Last Recording",
        "",
    ));
    assert_eq!(
        no_recording,
        Err(flashrail_core::commands::system::NO_RECORDING_FOUND.to_string())
    );
}
