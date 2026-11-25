//! `summon`: the brain's half of showing the launcher and of every way it goes away.

use std::time::{Duration, Instant};

use flashrail_core::presenter::{Call, Dismiss};
use flashrail_core::system::{Irreversible, Press};

use crate::support::core_in;

/// Waits, bounded, until the icon cache has stopped being written.
fn settled(core: &flashrail_core::core::Core) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while flashrail_core::summon::saving_icons(core) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Before the view shows: the summon's timer starts, a pending release is disarmed,
/// the window list is read behind; once it is up, the summon is timed and the focus
/// report withdrawn.
#[test]
fn show() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());

    // The release's moment comes after the summon, not after a time the summon might miss.
    let (go, release) = crate::support::release_when_told(built.core);
    let summon = built.core.history_copies.summon();
    flashrail_core::summon::show(built.core);
    flashrail_core::summon::shown(built.core, true);
    drop(go);
    // D247 b: the summon's first history search makes each history copy fresh.
    assert!(
        built.core.history_copies.summon() > summon,
        "a summon kept the history copies of the summon before"
    );

    let released = built
        .core
        .threads
        .handle()
        .block_on(release)
        .expect("the release timer ran to its end");
    assert!(!released, "a summon inside the grace period lets go of nothing");
    assert_eq!(
        built.core.timings.report().summons.len(),
        1,
        "the summon is timed from show to shown"
    );

    let deadline = Instant::now() + Duration::from_secs(10);
    while built.core.fresh_records.held().0.is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        built.core.fresh_records.held().0.is_some(),
        "the window list was read behind the summon"
    );
    assert!(
        built.shell.calls().is_empty(),
        "the brain's half asks the presenter for nothing: it is the presenter's own summon"
    );
}

/// However the launcher went away: the open question is dropped, the jump lists are
/// let go, the release is armed, and the icons are written behind the caller.
#[test]
fn went_away() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    assert_eq!(core.asked.press(Irreversible::EmptyRecycleBin), Press::Asks);
    core.fresh_jumplists.renew(Vec::new());
    assert!(core.fresh_jumplists.held().0.is_some());
    // On a thread of its own: extracting an icon initialises COM on the thread it runs on.
    let exe = std::env::current_exe().expect("this test").to_string_lossy().into_owned();
    std::thread::spawn(move || core.icons.data_uri(&exe))
        .join()
        .expect("the icon was looked up");

    let summon = core.history_copies.summon();
    flashrail_core::summon::went_away(core);
    settled(core);

    assert_eq!(core.launcher.went_away_count(), 1);
    assert!(
        core.history_copies.summon() > summon,
        "the summon's history copies were kept for the next one"
    );
    assert_eq!(
        core.asked.pressed_at(Irreversible::EmptyRecycleBin, Instant::now() + Duration::from_secs(1)),
        Press::Asks,
        "the question asked before the launcher went away is not answered after it"
    );
    assert!(core.fresh_jumplists.held().0.is_none(), "the jump lists were let go");
    assert!(
        temp.path().join("icons.json").exists(),
        "the icons extracted since the last time were written"
    );
    assert!(
        built.shell.calls().is_empty(),
        "going away asks the presenter for nothing: it already knows"
    );
}

/// A dismissal the brain starts: counted first, gone away once, one request to the presenter.
#[test]
fn dismiss() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    let before = core.launcher.stamp();
    drop(flashrail_core::summon::dismiss(core, Dismiss::Restore));
    settled(core);

    assert_eq!(core.launcher.stamp(), before + 1, "the dismissal was counted");
    assert_eq!(core.launcher.went_away_count(), 1);
    assert_eq!(built.shell.calls(), vec![Call::Dismiss(Dismiss::Restore)]);
}

/// A loss of focus dismisses when the setting says so, nothing holds the launcher,
/// and no dismissal has happened since it was stamped.
#[test]
fn blurred() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    assert!(core.dismiss_on_blur.wanted(), "dismissing on blur is the default");

    let stamped = core.launcher.stamp();
    assert!(flashrail_core::summon::blurred(core, stamped), "clicking away dismisses");
    assert_eq!(core.launcher.went_away_count(), 1);
    assert_eq!(core.launcher.stamp(), stamped + 1, "and is counted as a dismissal");

    let stale = core.launcher.stamp();
    drop(flashrail_core::summon::dismiss(core, Dismiss::Restore));
    assert!(
        !flashrail_core::summon::blurred(core, stale),
        "the loss of focus a dismissal caused is that dismissal's own"
    );
    assert_eq!(core.launcher.went_away_count(), 2, "one dismissal, one going away");

    let held = core
        .dismiss_on_blur
        .hold(flashrail_core::summon::Holder::Picker("session".to_string()));
    assert!(!flashrail_core::summon::blurred(core, core.launcher.stamp()), "a hold keeps it up");
    drop(held);

    core.dismiss_on_blur.set(false);
    assert!(
        !flashrail_core::summon::blurred(core, core.launcher.stamp()),
        "and so does the setting turned off"
    );
    settled(core);
    assert_eq!(
        built.shell.calls(),
        vec![Call::Dismiss(Dismiss::Restore)],
        "a blur is hidden by the presenter that saw it, so only the dismissal was sent"
    );
}
