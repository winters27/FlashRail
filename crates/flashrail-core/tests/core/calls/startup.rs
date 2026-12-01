//! `startup`: every duty of the start, in order, each reached and each doing what it says, on the fakes.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use flashrail_core::paths::Install;
use flashrail_core::platform::{PlatformCall, RunEntry};
use flashrail_core::presenter::{Call, Summon, Window};
use flashrail_core::startup::{FakeStartup, StartupCall};

use crate::support::{core_in, core_with, Built};

/// How long a case waits for what the start left to its blocking task.
const WITHIN: Duration = Duration::from_secs(10);

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + WITHIN;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn started_on(prefs: &str) -> (crate::support::DataDir, Built) {
    let temp = crate::support::data_dir();
    std::fs::write(temp.path().join("preferences.json"), prefs).expect("the preferences");
    let built = core_in(temp.path());
    assert!(built.core.start(), "the core starts");
    built.shell.run_pending();
    (temp, built)
}

fn trouble(built: &Built, id: &str) -> bool {
    built.core.status.all().iter().any(|one| one.id == id)
}

/// The start reaches every duty in this order, the summon key first and
/// nothing read before it.
#[test]
fn run() {
    let (_temp, built) = started_on("{}");

    assert_eq!(
        built.startup.reached(),
        vec![
            "hotkeys",
            "look",
            "tray",
            "extension events",
            "summon answer",
            "keyboard hook",
            "clipboard",
            "dictation",
            "private mode",
            "settings file",
            "index",
            "reads",
            "memory",
            "link",
        ]
    );
    assert_eq!(
        built.platform.calls().first(),
        Some(&PlatformCall::RegisterHotkey("Alt+Space".to_string())),
        "the summon key is the first thing asked of Windows"
    );
}

/// With somebody holding the preferences, the start still registers every
/// key, from the preferences as the core was built with them.
#[test]
fn a_busy_preferences_lock_still_registers_the_keys() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "hotkey": { "open": ["Ctrl+Alt+F20"] } }"#,
    )
    .expect("the preferences");
    let built = core_in(temp.path());
    let held = built
        .core
        .prefs
        .inner
        .try_lock()
        .expect("nobody holds it yet");

    assert!(built.core.start());
    built.shell.run_pending();
    drop(held);

    assert!(
        built
            .platform
            .calls()
            .contains(&PlatformCall::RegisterHotkey("Ctrl+Alt+F20".to_string())),
        "no summon key while the preferences were busy: {:?}",
        built.platform.calls()
    );
}

/// The windows are restyled and the launcher sized from the preferences.
#[test]
fn look() {
    let (_temp, built) = started_on("{}");
    let calls = built.shell.calls();
    assert!(
        calls.iter().any(|call| matches!(call, Call::Restyle(_))),
        "{calls:?}"
    );
    assert!(
        calls
            .iter()
            .any(|call| matches!(call, Call::ResizeLauncher(_))),
        "{calls:?}"
    );
}

/// A first run is welcomed once the summon key has been answered, and its
/// settings file is written; a later run is not welcomed and its file is left
/// as it was.
#[test]
fn summon_answer_and_first_settings() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    assert!(built.core.start());
    built.shell.run_pending();
    assert!(
        built.shell.calls().contains(&Call::Summon(Summon::Welcome)),
        "a first run was not welcomed: {:?}",
        built.shell.calls()
    );
    let file = temp.path().join("preferences.json");
    until("a first run wrote no settings file", || file.exists());

    // A file already as this build writes its stamps, so reading it writes nothing back.
    let current = r#"{"appearance":{"visibleRows":7},"version":1,"migrated":8}"#;
    let (later, built) = started_on(current);
    assert!(!built.shell.calls().contains(&Call::Summon(Summon::Welcome)));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(
        std::fs::read_to_string(later.path().join("preferences.json")).expect("the file"),
        current,
        "a later run put the settings through a save"
    );
    assert!(!trouble(&built, flashrail_core::startup::SETTINGS_REFUSED));
}

/// A summon key Windows refused is said, and the settings open at its row; with the Windows key
/// a way in too, it is said and nothing opens over it.
#[test]
fn summon_answer_refused() {
    let refused = |file: &str| {
        let temp = crate::support::data_dir();
        std::fs::write(temp.path().join("preferences.json"), file).expect("the preferences");
        let built = core_in(temp.path());
        built.platform.refuse("Alt+Space");
        assert!(built.core.start());
        built.shell.run_pending();
        assert!(
            trouble(&built, "summon-hotkey"),
            "the refused key raised nothing"
        );
        let opened = built.shell.calls().contains(&Call::Open(
            Window::Settings,
            "settings?section=general".to_string(),
        ));
        (temp, opened)
    };

    let (_alone, opened) = refused(r#"{ "hotkey": { "open": ["Alt+Space"] } }"#);
    assert!(opened, "the only way in was refused and nothing said where to fix it");
    let (_beside, opened) = refused("{}");
    assert!(!opened, "the settings opened over a refused chord with the Windows key working");
}

/// The keyboard hook is asked for when something wants it (the summon key
/// alone does, by default), and not when nothing does.
#[test]
fn keyboard_hook() {
    let (_temp, wanted) = started_on("{}");
    assert!(wanted
        .startup
        .calls()
        .contains(&StartupCall::ArmKeyboardHook));

    let (_temp, unwanted) = started_on(
        r#"{ "hotkey": { "open": [], "switcher": "", "capture": "", "captureScreen": "" } }"#,
    );
    assert!(!unwanted
        .startup
        .calls()
        .contains(&StartupCall::ArmKeyboardHook));
}

/// Dictation's hook is applied from the preferences, and private mode switches it off.
#[test]
fn dictation() {
    let (_temp, on) = started_on(r#"{ "dictation": { "enabled": true } }"#);
    assert!(on.startup.calls().contains(&StartupCall::ApplyDictation {
        enabled: true,
        paused: false
    }));

    let (_temp, private) =
        started_on(r#"{ "dictation": { "enabled": true }, "privacy": { "paused": true } }"#);
    assert!(private
        .startup
        .calls()
        .contains(&StartupCall::ApplyDictation {
            enabled: false,
            paused: true
        }));
}

/// Private mode puts up its standing sign at start, and no sign stands without it.
#[test]
fn private_mode() {
    let (_temp, private) = started_on(r#"{ "privacy": { "paused": true } }"#);
    assert!(trouble(&private, flashrail_core::privacy::REPORT));

    let (_temp, open) = started_on("{}");
    assert!(!trouble(&open, flashrail_core::privacy::REPORT));
}

/// Last run's index and the scan are asked for.
#[test]
fn index() {
    let (_temp, built) = started_on("{}");
    assert!(built.startup.calls().contains(&StartupCall::LoadIndex));
}

/// The blocking task watches the install folders with the person's own, walks
/// the indexed folders, and fills the snippets and quicklinks.
#[test]
fn reads() {
    let temp = crate::support::data_dir();
    let mine = temp.path().join("My Tools");
    let indexed = temp.path().join("Indexed");
    std::fs::create_dir_all(&indexed).expect("a folder to index");
    let prefs = serde_json::json!({
        "sources": { "folders": [mine.to_string_lossy()] },
        "files": { "index": true, "roots": [indexed.to_string_lossy()] },
    });
    std::fs::write(temp.path().join("preferences.json"), prefs.to_string()).expect("prefs");
    let built = core_in(temp.path());
    let snippet: flashrail_core::snippets::store::Snippet = serde_json::from_value(serde_json::json!({
        "id": "s1", "name": "Sign off", "keyword": ";sig", "content": "Best, Ada",
    }))
    .expect("a snippet");
    flashrail_core::snippets::store::save(&flashrail_core::snippets::store::path(built.core), &[snippet])
        .expect("the snippet is saved");
    assert!(built.core.start());

    until("the indexed folders were never walked", || {
        built
            .startup
            .calls()
            .contains(&StartupCall::IndexFiles(vec![indexed.clone()]))
    });
    let watched: Vec<PathBuf> = built
        .startup
        .calls()
        .into_iter()
        .find_map(|call| match call {
            StartupCall::WatchInstalls(roots) => Some(roots),
            _ => None,
        })
        .expect("the install folders were not watched");
    assert!(
        watched.contains(&mine),
        "the person's own folder is not watched: {watched:?}"
    );
    until("the snippets never reached the index", || {
        !built.core.registry.index().snippets.is_empty()
    });
}

/// **The start removes what the history copies' folder holds that no copy needs** (D247 a): the
/// byte budget's files the builds before D247 kept, in both layouts and the ledger before them,
/// and a whole making's leftover; a copy stays.
#[test]
fn the_history_copy_budgets_files_are_removed_at_start() {
    let temp = crate::support::data_dir();
    let copies = temp.path().join("browser-copies");
    std::fs::create_dir_all(&copies).expect("the copies' folder");
    let left = [
        "copies.budget",
        "copies.budget2",
        "copies.ledger",
        "copies.ledger.lock",
        "0123456789abcdef-History.whole",
    ];
    for name in left {
        std::fs::write(copies.join(name), b"left by an older build").expect("a leftover");
    }
    let copy = copies.join("0123456789abcdef-History");
    std::fs::write(&copy, b"a copy").expect("a copy");
    let built = core_in(temp.path());
    assert!(built.core.start());
    until("what an older build left was kept at start", || {
        left.iter().all(|name| !copies.join(name).exists())
    });
    assert!(copy.exists(), "a copy was removed at start");
}

/// The login entry is reconciled at start: an installed Flashrail rewrites v0.4.8's unquoted value.
#[test]
fn autostart() {
    let temp = crate::support::data_dir();
    std::fs::write(
        temp.path().join("preferences.json"),
        r#"{ "general": { "openAtLogin": true } }"#,
    )
    .expect("the preferences");
    let built = core_with(temp.path(), Install::Shipped, FakeStartup::new());
    let program = flashrail_supervisor::program();
    built.platform.set_run_entry(RunEntry {
        command: Some(program.to_string_lossy().into_owned()),
        approved: Some(flashrail_core::autostart::APPROVED_ON.to_vec()),
    });
    assert!(built.core.start());

    let quoted = flashrail_core::autostart::command_for(&program);
    until("the login entry was not reconciled", || {
        built
            .platform
            .calls()
            .contains(&PlatformCall::WriteRunCommand(Some(quoted.clone())))
    });
}

/// The command line the process started with is acted on: a link it cannot read is refused out loud.
#[test]
fn link() {
    let temp = crate::support::data_dir();
    let startup = FakeStartup::with_args(vec![
        "flashrail.exe".to_string(),
        "flashrail://run".to_string(),
    ]);
    let built = core_with(temp.path(), Install::Development, startup);
    assert!(built.core.start());

    assert!(built.startup.calls().contains(&StartupCall::Args));
    until("the start's own link was not read", || {
        trouble(&built, "outside:refused")
    });
}
