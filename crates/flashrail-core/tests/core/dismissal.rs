//! One dismissal, one going away; one owner of whether clicking away dismisses.

use flashrail_core::presenter::Dismiss;
use flashrail_core::summon::{DismissOnBlur, Holder};

use crate::support::core_in;

/// The extension picker holds the launcher up and leaves the setting alone, so
/// somebody who turned dismissing off does not find it turned back on.
#[test]
fn the_picker_leaves_the_setting_alone() {
    let blur = DismissOnBlur::new(false, false);
    {
        let _held = blur.hold(Holder::Picker("one".to_string()));
        assert!(!blur.dismisses());
    }
    assert!(!blur.wanted(), "the picker wrote the setting");
    assert!(!blur.dismisses());
}

/// Holds overlap: the launcher is let go only when the last one is.
#[test]
fn overlapping_holds_each_keep_the_launcher_up() {
    let blur = DismissOnBlur::new(true, false);
    let capture = blur.hold(Holder::Capture);
    let first = blur.hold(Holder::Picker("one".to_string()));
    let again = blur.hold(Holder::Picker("one".to_string()));
    drop(capture);
    assert!(!blur.dismisses(), "two picker holds remain");
    drop(first);
    assert!(!blur.dismisses(), "the same holder twice is two holds");
    drop(again);
    assert!(blur.dismisses());
}

/// The environment's switch outlives every save of the setting.
#[test]
fn turned_off_for_the_run_survives_a_save() {
    let blur = DismissOnBlur::new(true, true);
    assert!(!blur.dismisses());
    blur.set(true);
    assert!(!blur.dismisses(), "a save turned dismissing back on for a run that had it off");
    assert!(blur.wanted(), "while the setting itself says what was saved");
}

/// A capture begun twice and ended once leaves the launcher dismissable.
#[test]
fn a_capture_begun_twice_ends_once() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    flashrail_core::keep_main_through_capture(built.core);
    flashrail_core::keep_main_through_capture(built.core);
    flashrail_core::capture_over(built.core);
    built.shell.run_pending();
    assert!(built.core.dismiss_on_blur.dismisses());
}

/// A loss of focus stamped before a dismissal does not run the going away a second time.
#[test]
fn a_dismissal_while_a_deactivation_is_queued_goes_away_once() {
    let temp = crate::support::data_dir();
    let built = core_in(temp.path());
    let core = built.core;

    let queued = core.launcher.stamp();
    drop(flashrail_core::summon::dismiss(core, Dismiss::Restore));
    assert!(!flashrail_core::summon::blurred(core, queued));
    assert_eq!(core.launcher.went_away_count(), 1);

    let fresh = core.launcher.stamp();
    assert!(flashrail_core::summon::blurred(core, fresh), "a loss of focus after it is news");
    assert!(!flashrail_core::summon::blurred(core, fresh), "and only once");
    assert_eq!(core.launcher.went_away_count(), 2);
}
