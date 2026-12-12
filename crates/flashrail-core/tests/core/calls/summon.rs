//! `summon`: the brain's half of showing the launcher and of every way it goes away.

use std::time::{Duration, Instant};

use flashrail_core::presenter::{Call, Dismiss};
use flashrail_core::questions::{Answer, Asker, Question};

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

/// However the launcher went away: a card that lapses with it is taken back and one that stays
/// is kept, the jump lists are let go, the release is armed, and the icons are written behind the
/// caller.
#[test]
fn went_away() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    built.shell.show(flashrail_core::presenter::Window::Launcher);
    let lapsing = core.questions.ask(
        core,
        Question {
            lapses: true,
            ..Question::new(Asker::Flashrail("power"), "Shut Down?", "", "Shut Down")
        },
        None,
    );
    let staying = core.questions.ask(
        core,
        Question::new(Asker::Flashrail("quit-all"), "Quit All Applications", "", "Close Them"),
        None,
    );
    built.shell.hide(flashrail_core::presenter::Window::Launcher);
    built.shell.clear();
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
        crate::support::within(core, "the lapsing card's answer", lapsing),
        Answer::Withdrawn,
        "the card about the row outlived the launcher"
    );
    assert_eq!(
        core.questions.front().map(|front| front.id),
        Some(staying.id),
        "a question that stays through a hide went with it"
    );
    core.questions.withdraw(core, staying.id);
    built.shell.clear();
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

/// A program that takes the keyboard by itself leaves the launcher up where the loss would have
/// dismissed it, until it has done it too often, and never when the setting is off.
#[test]
fn stays() {
    use flashrail_core::summon::{stays, Holder, StayOpen};
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;
    let now = std::time::Instant::now();
    assert!(core.stay_open.wanted(), "staying open is the default");

    let stamped = core.launcher.stamp();
    assert!(stays(core, stamped, now));
    assert_eq!(core.launcher.stamp(), stamped, "nothing was dismissed");
    assert!(!stays(core, stamped + 1, now), "a stale loss is nobody's");

    let held = core.dismiss_on_blur.hold(Holder::Capture);
    assert!(!stays(core, stamped, now), "the capture overlay keeps the keyboard");
    drop(held);

    core.stay_open.set(false);
    assert!(!stays(core, stamped, now), "turned off");
    core.stay_open.set(true);
    for _ in 1..StayOpen::MOST {
        assert!(stays(core, stamped, now));
    }
    assert!(!stays(core, stamped, now), "a program that goes on taking it wins");
    assert!(flashrail_core::summon::blurred(core, stamped), "and the launcher is put away");
    settled(core);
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
        .hold(flashrail_core::summon::Holder::Capture);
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

/// What DWM holds as a window's dark-mode mark.
#[cfg(windows)]
fn marked_dark(hwnd: isize) -> bool {
    use windows::core::BOOL;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    let mut value = BOOL(0);
    // SAFETY: the attribute's value is a BOOL, read into a local of that size.
    unsafe {
        DwmGetWindowAttribute(
            HWND(hwnd as *mut core::ffi::c_void),
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &mut value as *mut _ as *mut core::ffi::c_void,
            std::mem::size_of::<BOOL>() as u32,
        )
        .expect("the dark-mode mark reads");
    }
    value.as_bool()
}

/// Spectral's window is marked dark for the compositor whatever Windows' app mode is, so its
/// acrylic is the dark sheet its glass was measured over (CHECK-DELTA-DIFF-CE M1); marked
/// light again by GPUI (a change of app mode), applying the backdrop or `dark_sheet` puts the
/// mark back. Frost follows the app mode.
#[cfg(windows)]
#[test]
fn spectral_marks_its_window_dark_whatever_the_app_mode() {
    use flashrail_core::preferences::{Backdrop, Theme};
    use windows::core::BOOL;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    let window = crate::support::OwnWindow::open(200, 100);
    let light = |hwnd: isize| {
        let value = BOOL(0);
        // SAFETY: as `marked_dark`, writing.
        unsafe {
            DwmSetWindowAttribute(
                HWND(hwnd as *mut core::ffi::c_void),
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &value as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<BOOL>() as u32,
            )
            .expect("marked light");
        }
    };
    light(window.hwnd);
    assert!(!marked_dark(window.hwnd), "the mark did not take");
    flashrail_core::summon::apply_backdrop(window.hwnd, Backdrop::Acrylic, 0, Theme::Spectral);
    assert!(marked_dark(window.hwnd), "Spectral's acrylic is laid on a window marked light");
    light(window.hwnd);
    assert!(flashrail_core::summon::dark_sheet(window.hwnd, Theme::Spectral));
    assert!(marked_dark(window.hwnd), "the mark is not put back after an app-mode change");
    // Frost is marked as the app mode is.
    let frost = flashrail_core::summon::dark_sheet(window.hwnd, Theme::FrostLight);
    assert_eq!(marked_dark(window.hwnd), frost, "Frost's mark is not the one answered");
}
