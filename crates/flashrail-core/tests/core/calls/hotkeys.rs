//! `hotkeys`: what a summon does after it, by how it was heard.

use std::time::{Duration, Instant};

use flashrail_core::presenter::{Call, Summon};

use crate::support::core_in;

/// A core with everything the hook serves off, so a check it makes finds the hook unwanted and
/// installs nothing here.
fn quiet() -> (crate::support::DataDir, crate::support::Built) {
    let temp = crate::support::data_dir();
    std::fs::write(temp.path().join("preferences.json"), crate::support::QUIET_PREFS_JSON)
        .expect("the preferences are written");
    let built = core_in(temp.path());
    assert!(!built.core.expander.wanted());
    (temp, built)
}

fn toggled(built: &crate::support::Built) -> bool {
    built
        .shell
        .calls()
        .iter()
        .any(|call| matches!(call, Call::Summon(Summon::Toggle { .. })))
}

/// Within 20 s, `holds`; fails naming `what`.
fn within(what: &str, holds: impl Fn() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !holds() {
        assert!(Instant::now() < deadline, "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Flashrail launched again summons it and then checks the keyboard hook (a tap that opened Start
/// instead is how a dead hook shows, and launching Flashrail from Start the usual answer); a
/// Windows-key summon, which only a live hook hears, checks nothing.
#[test]
fn a_second_launch_summon_checks_the_hook() {
    let (_temp, built) = quiet();
    flashrail_core::summon::from_a_second_launch(built.core);
    within("the second launch summoned", || toggled(&built));
    within("the second launch checked the hook", || {
        built.core.hook_watch.last_seen().0.is_some()
    });

    let (_tap, tap) = quiet();
    flashrail_core::hotkeys::dispatch(
        tap.core,
        flashrail_core::hotkeys::Target::Summon,
        flashrail_core::hotkeys::Heard::ByWindowsKey,
        Instant::now(),
    );
    within("the Windows key summoned", || toggled(&tap));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(tap.core.hook_watch.last_seen(), (None, None), "a Windows-key summon checked");
}

/// W1b m1: a case's core never puts the real keyboard hook on the machine, by whatever path it
/// arms: `arm` itself refuses, naming its caller, and so does a second launch's hook check with
/// the hook wanted, the path that armed one in W1.
#[cfg(windows)]
#[test]
fn a_cases_core_never_arms_the_real_keyboard_hook() {
    use flashrail_core::snippets::expander::{arm, armed, stop};
    let (_temp, built) = quiet();
    let core = built.core;
    let refused = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| arm(core)));
    let Err(refused) = refused else {
        stop(&core.expander);
        panic!("a case's core armed the real keyboard hook");
    };
    let said = refused
        .downcast_ref::<String>()
        .cloned()
        .unwrap_or_default();
    assert!(said.contains("hotkeys.rs"), "the refusal names no caller: {said}");

    core.expander.set_enabled(true);
    assert!(core.expander.wanted());
    flashrail_core::summon::from_a_second_launch(core);
    within("the second launch checked the hook", || {
        core.hook_watch.last_seen().0.is_some()
    });
    std::thread::sleep(Duration::from_millis(300));
    let installed = armed(&core.expander);
    core.expander.set_enabled(false);
    stop(&core.expander);
    assert!(!installed, "a second launch's hook check armed the real keyboard hook");
}
