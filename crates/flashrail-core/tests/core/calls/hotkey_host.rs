//! `hotkey_host`: each key is registered on the UI thread, mapped to what it does, and
//! a refusal is kept for the row that set it.

use std::time::{Duration, Instant};

use flashrail_core::bindings::{Binding, Source};
use flashrail_core::hotkeys::Target;
use flashrail_core::platform::{PlatformCall, PlatformEvent};
use flashrail_core::presenter::{Call, Summon};

use crate::support::core_in;

fn binding(accelerator: &str, action: &str) -> Binding {
    Binding {
        accelerator: accelerator.to_string(),
        action: action.to_string(),
        source: Source::Clipboard,
        replace: false,
        argument: None,
    }
}

fn register_call(chord: &str) -> PlatformCall {
    PlatformCall::RegisterHotkey(chord.to_string())
}

/// Waits until the presenter has been asked for something matching `wanted`; the 20 s only turns
/// a request that never comes into a failure.
fn asked(built: &crate::support::Built, wanted: impl Fn(&Call) -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if built.shell.calls().iter().any(&wanted) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

/// Nothing is registered until the UI thread runs the job; a refused key is noted
/// and not mapped; an empty one is a key switched off and never asked for.
#[test]
fn register() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.platform.refuse("Ctrl+Alt+F22");

    flashrail_core::hotkey_host::register(built.core, "Ctrl+Alt+F21", Target::Switcher);
    flashrail_core::hotkey_host::register(built.core, "Ctrl+Alt+F22", Target::Capture);
    flashrail_core::hotkey_host::register(built.core, "  ", Target::CaptureScreen);
    assert!(built.platform.calls().is_empty(), "registered off the UI thread");

    assert_eq!(built.shell.run_pending(), 2);
    assert_eq!(
        built.platform.calls(),
        vec![register_call("Ctrl+Alt+F21"), register_call("Ctrl+Alt+F22")]
    );
    assert_eq!(built.core.hotkeys.registered(), vec!["Ctrl+Alt+F21".to_string()]);
    assert_eq!(built.core.hotkeys.conflicts.all(), vec!["Ctrl+Alt+F22".to_string()]);
    assert!(matches!(built.core.hotkeys.target(1), Some(Target::Switcher)));
}

/// A released key is let go under the id it was registered with, and maps to nothing.
#[test]
fn release() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    flashrail_core::hotkey_host::register(built.core, "Ctrl+Alt+F21", Target::Switcher);
    flashrail_core::hotkey_host::release(built.core, "Ctrl+Alt+F21");
    flashrail_core::hotkey_host::release(built.core, "Ctrl+Alt+F20");
    built.shell.run_pending();

    assert_eq!(
        built.platform.calls(),
        vec![register_call("Ctrl+Alt+F21"), PlatformCall::ReleaseHotkey(1)]
    );
    assert!(built.core.hotkeys.registered().is_empty());
    assert!(built.core.hotkeys.target(1).is_none());
}

/// A refused summon key raises its trouble nowhere here, and a rebind to a key that
/// works withdraws the one standing.
#[test]
fn rebind() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    built.platform.refuse("Alt+Space");
    flashrail_core::status::report(built.core, "summon-hotkey", "planted", None);

    flashrail_core::hotkey_host::register(built.core, "Alt+Space", Target::Summon);
    flashrail_core::hotkey_host::rebind(built.core, "Alt+Space", "Ctrl+Alt+F21", Target::Summon);
    built.shell.run_pending();

    assert_eq!(
        built.platform.calls(),
        vec![register_call("Alt+Space"), register_call("Ctrl+Alt+F21")],
        "a key Windows refused had nothing to release"
    );
    assert_eq!(built.core.hotkeys.registered(), vec!["Ctrl+Alt+F21".to_string()]);
    assert!(
        built.core.status.all().iter().all(|one| one.id != "summon-hotkey"),
        "the summon trouble stands after a rebind that worked"
    );
}

/// Only the bindings that changed are touched: a gone one released, a changed one
/// released and registered again, a new one registered, an unchanged one left.
#[test]
fn apply_bindings() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let kept = binding("Ctrl+Alt+F17", "flashrail.text.upper");
    let gone = binding("Ctrl+Alt+F18", "flashrail.text.lower");
    let changed = binding("Ctrl+Alt+F19", "flashrail.text.title");
    let previous = vec![kept.clone(), gone.clone(), changed.clone()];
    flashrail_core::hotkey_host::apply_bindings(built.core, &[], &previous);
    built.shell.run_pending();

    let now = vec![
        kept.clone(),
        binding("Ctrl+Alt+F19", "flashrail.text.tidy"),
        binding("Ctrl+Alt+F20", "flashrail.text.upper"),
    ];
    flashrail_core::hotkey_host::apply_bindings(built.core, &previous, &now);
    built.shell.run_pending();

    assert_eq!(
        built.platform.calls()[3..].to_vec(),
        vec![
            PlatformCall::ReleaseHotkey(2),
            PlatformCall::ReleaseHotkey(3),
            register_call("Ctrl+Alt+F19"),
            register_call("Ctrl+Alt+F20"),
        ]
    );
    assert_eq!(
        built.core.hotkeys.registered(),
        vec![
            "Ctrl+Alt+F17".to_string(),
            "Ctrl+Alt+F19".to_string(),
            "Ctrl+Alt+F20".to_string()
        ]
    );
    match built.core.hotkeys.target(4) {
        Some(Target::Binding(binding)) => assert_eq!(binding.action, "flashrail.text.tidy"),
        other => panic!("the changed key does {other:?}"),
    }
}

/// A press of a registered key does what it was registered for.
#[test]
fn pressed() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    flashrail_core::hotkey_host::register(built.core, "Ctrl+Alt+F21", Target::Switcher);
    built.shell.run_pending();

    flashrail_core::hotkey_host::pressed(built.core, 1, std::time::Instant::now());

    assert!(
        asked(&built, |call| matches!(call, Call::Summon(Summon::Switcher))),
        "the switcher key did not show the switcher: {:?}",
        built.shell.calls()
    );
}

/// At start every key the preferences name is registered and the platform's events
/// are read: a summon press toggles the launcher. A quit wakes the reader, which
/// ends with the stop.
#[test]
fn start() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    assert!(built.core.start());
    built.shell.run_pending();
    assert_eq!(built.platform.calls().first(), Some(&register_call("Alt+Space")));
    assert_eq!(
        built.core.hotkeys.registered().first().map(String::as_str),
        Some("Alt+Space")
    );

    // A press a registration heard checks the hook afterwards: with nothing wanting it, that
    // check installs no real hook here (M5), which with the defaults would mask the Windows key.
    built.core.expander.set_windows_key(false);
    built.core.expander.set_hotkeys(Vec::new());
    // Pressed a while before it is read: the summon is timed from the press.
    let at = std::time::Instant::now() - std::time::Duration::from_millis(250);
    built.platform.raise(PlatformEvent::Hotkey(1, at));
    assert!(
        asked(&built, |call| matches!(call, Call::Summon(Summon::Toggle { pressed_at }) if *pressed_at == at)),
        "the summon press did not reach the launcher stamped with its press: {:?}",
        built.shell.calls()
    );

    let report = built.core.shutdown();
    assert!(
        !report.not_stopped.iter().any(|name| name == "flashrail-platform-events"),
        "the events reader held the quit: {report:?}"
    );
}
