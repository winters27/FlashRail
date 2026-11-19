//! The snippet hook's lifetime.
//!
//! This installs a real low-level keyboard hook for a moment. That is the
//! thing under test and there is no way to check it without one; the hook
//! passes every key straight through while it is up, because expansion is
//! never switched on here.
//!
//! Which is why it is still a binary of its own, now that the rest of the
//! suite has moved into the library. The header used to give the dialog-plugin
//! manifest as the reason and that is not the reason: `WH_KEYBOARD_LL` is
//! system-wide while it is installed, and **Windows silently removes a hook
//! that takes too long to answer**. Arming one inside a process that is running
//! fifteen hundred other tests in parallel makes every keystroke on the machine
//! wait behind them, and makes the thing under test depend on how busy the
//! machine is. A process that does nothing else is worth one link.

#![cfg(windows)]

use std::time::{Duration, Instant};

use std::sync::Arc;

use sill_core::core::{Config, Core};
use sill_core::paths::{Install, Paths};
use sill_core::platform::FakePlatform;
use sill_core::presenter::FakeShell;
use sill_core::snippets::expander::{arm, armed, facts, stop, Expander};

/// A core of its own on the fakes, whose expander a case arms.
///
/// The hook belongs to the core it reaches through, so each case gets one.
/// Its data folder is under the target folder, as the core binary's are, and
/// outlives the case with the core; each run first removes the folders
/// earlier runs left, passing over any touched in the last ten minutes.
fn fresh_core() -> &'static Core {
    static SWEPT: std::sync::Once = std::sync::Once::new();
    let root = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("expander-data");
    SWEPT.call_once(|| {
        let Ok(entries) = std::fs::read_dir(&root) else {
            return;
        };
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|at| at.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(600));
            if old {
                let _ = std::fs::remove_dir_all(entry.path());
            }
        }
    });
    std::fs::create_dir_all(&root).expect("the data folders' parent");
    let data = tempfile::Builder::new()
        .prefix("core-")
        .tempdir_in(&root)
        .expect("a data folder")
        .keep();
    let paths = Paths::new(
        data.clone(),
        Install::Development,
        &data,
        &sill_core::paths::workspace_root(),
    );
    Core::build(
        Config {
            paths,
            startup: Arc::new(sill_core::startup::FakeStartup::new()),
        },
        Arc::new(FakeShell::new()),
        Arc::new(FakePlatform::new()),
    )
    .expect("a core builds on the fakes")
}

/// Hook cases that install the dictation hook take turns: it is one per process.
static ONE_HOOK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Waits, bounded, for `done`.
fn until(done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if done() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    done()
}

/// Waits for the hook's thread to reach a state, rather than sleeping and
/// hoping. Starting and stopping a thread are not instant, and a fixed sleep
/// is either flaky or slow.
fn settle(expander: &Expander, want: bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline {
        if armed(expander) == want {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    armed(expander) == want
}

#[test]
fn switching_expansion_off_takes_the_hook_out_rather_than_muting_it() {
    // The whole point of the change. A low-level keyboard hook is called for
    // every keystroke on the machine, in every application. Leaving it
    // installed and teaching it to ignore everything means Sill is still in
    // the path of every key the user presses in order to do nothing.
    let core = fresh_core();
    let expander = &core.expander;
    assert!(!armed(&expander), "armed before anything started it");

    arm(core);
    assert!(settle(&expander, true), "the hook never went in");

    stop(&expander);
    assert!(settle(&expander, false), "the hook is still installed");
}

#[test]
fn arming_twice_does_not_start_two_hooks() {
    // Every settings save calls this, so it is reached far more often than it
    // is meant to do anything. Two hooks would mean every keystroke handled
    // twice, and only one of them ever removed.
    let core = fresh_core();
    let expander = &core.expander;

    arm(core);
    assert!(settle(&expander, true));

    arm(core);
    arm(core);

    stop(&expander);
    assert!(
        settle(&expander, false),
        "one stop did not undo it, so more than one was started"
    );
}

#[test]
fn stopping_something_that_was_never_started_is_harmless() {
    // Reached on every save while expansion has always been off, which is the
    // ordinary case for anyone not using snippets.
    let core = fresh_core();
    let expander = &core.expander;

    stop(&expander);
    stop(&expander);

    assert!(!armed(&expander));
}

#[test]
fn it_can_be_started_again_after_being_stopped() {
    // Switching a setting off and back on is a thing people do, and a stop
    // that left the running flag set would make the second start silently do
    // nothing.
    let core = fresh_core();
    let expander = &core.expander;

    arm(core);
    assert!(settle(&expander, true));
    stop(&expander);
    assert!(settle(&expander, false));

    arm(core);
    assert!(settle(&expander, true), "it would not start a second time");

    stop(&expander);
    assert!(settle(&expander, false));
}

/// The hook reports what it believes and what actually happened, separately.
///
/// Windows removes a low-level hook whose callback runs long and tells nobody:
/// the thread stays parked, the handle stays valid, and `armed` keeps
/// answering true while every keyword quietly stops firing. A count beside the
/// flag is the only thing that can tell that apart from "the keyword is
/// wrong", which is why the dictation hook has had one since the day its
/// trigger died for two silent reasons at once.
///
/// Nothing here types, so the count stays where it starts. What is asserted is
/// that the two facts are reported independently, which is the property the
/// diagnosis needs.
#[test]
fn the_hook_reports_installation_and_keystrokes_separately() {
    let core = fresh_core();
    let expander = &core.expander;

    let (installed, before) = facts(&expander);
    assert!(!installed, "nothing is installed yet");

    arm(core);
    assert!(settle(&expander, true));

    let (installed, after) = facts(&expander);
    assert!(installed, "it says it is installed");
    assert!(
        after >= before,
        "the count never goes backwards, so a reading can be compared with an \
         earlier one to see whether keys are still arriving"
    );

    stop(&expander);
    assert!(settle(&expander, false));

    let (installed, _) = facts(&expander);
    assert!(!installed, "and it stops claiming to be installed");
}

/// The cases for the functions that take the core and install or check a hook.
///
/// Here rather than in the core binary for the reason at the top: each puts a
/// real low-level keyboard hook on the machine for a moment and takes it out
/// before it ends. The snippet hook passes every key through (no snippet, no
/// hotkey); the dictation hook answers only to Ctrl+Alt+Shift+F23, which no
/// keyboard has.
mod calls {
    use super::*;
    use sill_core::dictation::hotkey::HotkeyListener;
    use sill_core::dictation::models::DictationSettings;
    use sill_core::hooks::Cause;

    fn dictation_on() -> DictationSettings {
        DictationSettings {
            enabled: true,
            shortcut_modifier: "Ctrl+Alt+Shift".to_string(),
            shortcut_key: "F23".to_string(),
            ..DictationSettings::default()
        }
    }

    fn troubles(core: &'static Core) -> Vec<String> {
        core.status.all().into_iter().map(|t| t.id).collect()
    }

    /// The crate root's: dictation switched on arms its hook, and off takes it out.
    #[test]
    fn apply_dictation() {
        let _one = ONE_HOOK.lock().unwrap_or_else(|p| p.into_inner());
        let core = fresh_core();

        sill_core::apply_dictation(core, &dictation_on(), false);
        assert!(HotkeyListener::state().installed, "switched on, the hook is in");
        assert!(core.dictation.settings().enabled);

        sill_core::apply_dictation(core, &DictationSettings::default(), false);
        assert!(
            until(|| !HotkeyListener::state().installed),
            "switched off, the hook is still in"
        );
    }

    pub mod dictation {
        pub mod service {
            use super::super::*;

            /// The hook goes in on a registered thread, and comes out when it is disabled.
            #[test]
            fn enable_hotkey() {
                let _one = ONE_HOOK.lock().unwrap_or_else(|p| p.into_inner());
                let core = fresh_core();
                let chord =
                    sill_core::dictation::hotkey::chord_from_shortcut("Ctrl+Alt+Shift", "F23")
                        .expect("a chord");

                core.dictation
                    .enable_hotkey(core, chord)
                    .expect("the hook is installed");
                assert!(HotkeyListener::state().installed);
                assert!(
                    core.threads
                        .live()
                        .iter()
                        .any(|(name, _)| name == "dictation-hotkey"),
                    "the hook's thread is in the register: {:?}",
                    core.threads.live()
                );

                core.dictation.disable_hotkey();
                assert!(
                    until(|| !HotkeyListener::state().installed),
                    "disabled, the hook is still in"
                );
            }
        }
    }

    pub mod hooks {
        use super::*;

        /// Nothing wants either hook, so a check installs nothing and reports nothing.
        #[test]
        fn check() {
            let _one = ONE_HOOK.lock().unwrap_or_else(|p| p.into_inner());
            let core = fresh_core();
            // The summon key is one of the hook's hotkeys by default, which
            // alone makes the hook wanted.
            core.expander.set_hotkeys(Vec::new());
            assert!(!core.expander.wanted());

            sill_core::hooks::check(core, Cause::Typed);
            sill_core::hooks::check(core, Cause::Woke);

            assert!(!armed(&core.expander), "an unwanted snippet hook went in");
            assert!(!HotkeyListener::state().installed, "an unwanted dictation hook went in");
            assert!(core.threads.live().is_empty(), "{:?}", core.threads.live());
        }

        /// A wanted snippet hook that is missing is installed by the check, and the
        /// trouble is withdrawn.
        #[test]
        fn snippet_hook() {
            let _one = ONE_HOOK.lock().unwrap_or_else(|p| p.into_inner());
            let core = fresh_core();
            core.expander.set_enabled(true);
            sill_core::status::report(core, "snippet-hook", "planted", None);

            sill_core::hooks::check(core, Cause::Typed);

            assert!(until(|| armed(&core.expander)), "the check did not install it");
            assert!(
                until(|| !troubles(core).contains(&"snippet-hook".to_string())),
                "the trouble stands: {:?}",
                troubles(core)
            );

            stop(&core.expander);
            assert!(settle(&core.expander, false));
        }

        /// A dictation hook that is wanted and missing is installed by the check.
        #[test]
        fn dictation_hook() {
            let _one = ONE_HOOK.lock().unwrap_or_else(|p| p.into_inner());
            let core = fresh_core();
            core.dictation.set_settings(dictation_on());

            sill_core::hooks::check(core, Cause::Woke);

            assert!(
                until(|| HotkeyListener::state().installed),
                "the check did not install it"
            );

            core.dictation.disable_hotkey();
            assert!(until(|| !HotkeyListener::state().installed));
        }
    }

    pub mod commands {
        pub mod settings {
            use super::super::*;

            /// A key bound to a row is saved, registered and heard by the hook, and unbinding
            /// it with every other key off takes the hook out.
            #[test]
            fn set_command_hotkey() {
                use sill_core::commands::settings::{set_command_hotkey, set_preferences};

                let _one = ONE_HOOK.lock().unwrap_or_else(|p| p.into_inner());
                let core = fresh_core();
                let runtime = core.threads.handle();

                let saved = runtime
                    .block_on(set_command_hotkey(
                        core,
                        "app:editor".into(),
                        "Ctrl+Alt+Shift+F22".into(),
                    ))
                    .expect("the key is bound");
                assert_eq!(saved.bindings.len(), 1);
                assert_eq!(saved.bindings[0].accelerator, "Ctrl+Alt+Shift+F22");
                let on_disk = sill_core::preferences::Preferences::load(
                    &sill_core::preferences::path(core.paths.data_dir()),
                );
                assert_eq!(on_disk.bindings, saved.bindings, "the file in the data folder");
                assert!(settle(&core.expander, true), "the hook answers to the new key");

                let mut quiet = runtime
                    .block_on(set_command_hotkey(core, "app:editor".into(), "".into()))
                    .expect("the key is unbound");
                assert!(quiet.bindings.is_empty());
                quiet.hotkey.summon.clear();
                quiet.hotkey.switcher.clear();
                quiet.hotkey.capture.clear();
                quiet.hotkey.capture_screen.clear();
                runtime
                    .block_on(set_preferences(core, quiet))
                    .expect("every key off");
                assert!(settle(&core.expander, false), "nothing wants the hook");
            }
        }
    }
}
