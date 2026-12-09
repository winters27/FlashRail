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
            "Nothing is set up to answer yet. Set one up in Settings.",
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

    let refused = run(row(
        "script:demo",
        "script",
        "Demo Script",
        "",
    ))
    .expect("a view not drawn is refused, not failed");
    assert_eq!(
        refused.message,
        "A script's arguments and output is not in FlashRail yet"
    );
    assert_eq!(refused.follow, Follow::NotDrawn);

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
    assert_eq!(store.follow, Follow::OpenStore { updates: false });

    let store_upd = run(row(
        "flashrail:store-updates",
        "builtin",
        "Update Extensions",
        "",
    ))
    .expect("Extension Store updates opens natively");
    assert_eq!(store_upd.follow, Follow::OpenStore { updates: true });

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
