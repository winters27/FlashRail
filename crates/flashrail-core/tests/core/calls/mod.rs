//! One case per function converted to take the core, named `calls::<module>::<function>`.
//!
//! Each runs the converted function on a core built on the fakes in a
//! temporary folder and checks what v0.4.8 made observable: what it wrote,
//! what it published, what it asked the presenter or the platform for.
//! `scripts/command-bodies.mjs` holds every converted name to a case here
//! that passed.

pub mod action;
pub mod actions;
pub mod activity;
pub mod adopt_commands;
pub mod ai;
pub mod apps;
pub mod apps_watch;
pub mod autostart;
pub mod bindings;
pub mod clipboard;
pub mod commands;
pub mod dictation;
pub mod enter;
pub mod exthost;
pub mod host;
pub mod host_bridge;
pub mod hotkey_host;
pub mod hotkeys;
pub mod load_registry;
pub mod outside;
pub mod pickers;
pub mod placement;
pub mod preferences;
pub mod presenter;
pub mod privacy;
pub mod questions;
pub mod quicklinks;
pub mod reach;
pub mod readopt_commands;
pub mod reload_index;
pub mod reload_quicklinks;
pub mod reload_scripts;
pub mod reload_snippets;
pub mod selection;
pub mod session;
pub mod shell;
pub mod sleep;
pub mod snippets;
pub mod startup;
pub mod state;
pub mod status;
pub mod stores;
pub mod summon;
pub mod system;
pub mod system_menu;
pub mod terminals;
pub mod tray;
pub mod tts;
pub mod update;
pub mod windowing;

use flashrail_core::presenter::Call;

/// The crate root's: the launcher is sized from the appearance preference, its width
/// kept between 560 and 1100.
#[test]
fn apply_window_size() {
    use flashrail_core::presenter::LauncherSize;

    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let mut appearance = flashrail_core::preferences::Appearance::default();

    appearance.window_width = 2000;
    flashrail_core::apply_window_size(built.core, &appearance);
    appearance.window_width = 640;
    flashrail_core::apply_window_size(built.core, &appearance);

    // Raycast's 475, the default nine rows.
    let height = 475.0;
    assert_eq!(
        built.shell.calls(),
        vec![
            Call::ResizeLauncher(LauncherSize {
                width: 1100.0,
                height,
                compact: None,
            }),
            Call::ResizeLauncher(LauncherSize {
                width: 640.0,
                height,
                compact: None,
            }),
        ]
    );
}

/// The crate root's: a capture overlay holds the launcher on screen, once however
/// often it asks.
#[test]
fn keep_main_through_capture() {
    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let core = built.core;

    flashrail_core::keep_main_through_capture(core);
    flashrail_core::keep_main_through_capture(core);
    assert!(
        core.dismiss_on_blur.held(),
        "the overlay taking the keyboard is not clicking away"
    );
    assert!(!core.dismiss_on_blur.dismisses());
    assert!(
        core.dismiss_on_blur.wanted(),
        "the setting is left as it was"
    );

    flashrail_core::capture_over(core);
    built.shell.run_pending();
    assert!(
        core.dismiss_on_blur.dismisses(),
        "a second hold replaced the first, so one end lets go"
    );
}

/// The crate root's: the overlay is down, the launcher gets the keyboard back and
/// clicking away dismisses it again.
#[test]
fn capture_over() {
    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let core = built.core;

    flashrail_core::keep_main_through_capture(core);
    flashrail_core::capture_over(core);
    assert_eq!(
        built.shell.calls(),
        vec![Call::RefocusLauncher, Call::RunOnMain]
    );
    assert!(
        !core.dismiss_on_blur.dismisses(),
        "the hold was let go before the launcher had the keyboard back"
    );
    built.shell.run_pending();
    assert!(
        core.dismiss_on_blur.dismisses(),
        "the hold was never let go"
    );

    flashrail_core::capture_over(core);
    built.shell.run_pending();
    assert!(
        core.dismiss_on_blur.dismisses(),
        "an end with no capture holding lets go of nothing it did not take"
    );
}

/// The crate root's: a summon key Windows refused is a trouble, and the settings
/// open at its row, except on a first run, where the welcome says it, and while the Windows key
/// opens Flashrail too, which leaves a way in.
#[test]
fn report_summon_trouble() {
    use flashrail_core::hotkeys::Target;
    use flashrail_core::presenter::Window;

    // A data folder with no settings file is a first run; one with a file is not.
    let refused = |first: bool, windows_key: bool| {
        let temp = crate::support::data_dir();
        if !first {
            std::fs::write(temp.path().join("preferences.json"), "{}").expect("a settings file");
        }
        let built = crate::support::core_in(temp.path());
        assert_eq!(built.core.first_run.owed(), first);
        flashrail_core::report_summon_trouble(built.core, "Alt+Space", windows_key);
        assert!(
            built.shell.calls().is_empty(),
            "a key that was never refused reported something"
        );

        built.platform.refuse("Alt+Space");
        flashrail_core::hotkey_host::register(built.core, "Alt+Space", Target::Summon);
        built.shell.run_pending();
        built.shell.clear();

        flashrail_core::report_summon_trouble(built.core, "Alt+Space", windows_key);
        assert!(
            built
                .core
                .status
                .all()
                .iter()
                .any(|one| one.id == "summon-hotkey"),
            "the refused summon key raised no trouble"
        );
        // The report also queues the tray's tooltip; only the windows opened count here.
        let opened: Vec<Call> = built
            .shell
            .calls()
            .into_iter()
            .filter(|call| matches!(call, Call::Open(..)))
            .collect();
        (temp, opened)
    };

    let (_first, opened) = refused(true, false);
    assert!(
        opened.is_empty(),
        "a first run opened settings over the welcome"
    );

    let (_later, opened) = refused(false, false);
    assert_eq!(
        opened,
        vec![Call::Open(
            Window::Settings,
            "settings?section=general".to_string()
        )]
    );

    let (_beside, opened) = refused(false, true);
    assert!(
        opened.is_empty(),
        "settings opened over a refused chord with the Windows key working"
    );
}

/// The crate root's `FirstRun`, as the core holds it: a folder with no settings file owes a
/// welcome, answerable once the summon key's registration has run, and handed over once.
#[test]
fn first_run() {
    let temp = crate::support::data_dir();
    let built = crate::support::core_in(temp.path());
    let first = &built.core.first_run;
    assert!(first.owed());
    assert!(
        !first.answerable(),
        "nothing has asked Windows for the summon key yet"
    );
    assert!(!first.take());

    flashrail_core::hotkey_host::start(
        built.core,
        &flashrail_core::preferences::Preferences::default(),
    );
    assert!(
        !first.answerable(),
        "queued behind the registration, not before it"
    );
    built.shell.run_pending();
    assert!(first.answerable());
    assert!(first.take(), "the welcome is handed over");
    assert!(!first.take(), "and only once");

    let set_up = crate::support::data_dir();
    std::fs::write(set_up.path().join("preferences.json"), "{}").expect("a settings file");
    assert!(!crate::support::core_in(set_up.path()).core.first_run.owed());
}
